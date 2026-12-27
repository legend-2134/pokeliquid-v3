//! End-to-end test: real `ark_groth16::Groth16::<Bn254>::prove` -> EIP-197 encoding ->
//! native `sol_alt_bn128_group_op` verification inside compiled `pl_oracle.so` on LiteSVM!

use ark_bn254::Bn254;
use ark_groth16::Groth16;
use ark_snark::SNARK;
use ark_std::rand::{rngs::StdRng, SeedableRng};
use litesvm::LiteSVM;
use pokeliquid_zktls_prover::circuit::ZkTlsOracleCircuit;
use pokeliquid_zktls_prover::encode::{encode_proof_solana, encode_vk_solana, vk_sha256};
use sha2::{Digest, Sha256};
use solana_account::Account;
use solana_address::Address;
use solana_clock::Clock;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::Transaction;
use solana_transaction_error::TransactionError;
use std::path::Path;

const SYSTEM_PROG: Address = Address::new_from_array([0u8; 32]);
const ORACLE_PROG_ID: Address = Address::new_from_array([0xA1; 32]);

#[test]
fn test_real_ark_groth16_circuit_proof_verifies_on_pl_oracle_so() {
    let mut svm = LiteSVM::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let oracle_so =
        std::fs::read(root.join("programs/pl-oracle/target/deploy/pl_oracle.so")).unwrap();
    svm.add_program(ORACLE_PROG_ID, &oracle_so).unwrap();

    let mut clk = svm.get_sysvar::<Clock>();
    clk.slot = 1000;
    svm.set_sysvar(&clk);

    let payer = Keypair::new();
    svm.airdrop(&payer.pubkey(), 10_000_000_000).unwrap();

    // 1. Real Groth16 BN254 circuit setup (generates real PK + 704-byte Solana VK)
    let mut rng = StdRng::seed_from_u64(0x504F4B45_56330001);
    let (pk, vk) =
        Groth16::<Bn254>::circuit_specific_setup(ZkTlsOracleCircuit::empty(), &mut rng)
            .expect("groth16 setup");
    let vk_bytes = encode_vk_solana(&vk);
    let vk_hash = vk_sha256(&vk_bytes);

    let vk_addr = Address::new_unique();
    svm.set_account(
        vk_addr,
        Account {
            lamports: 10_000_000,
            data: vk_bytes.to_vec(),
            owner: SYSTEM_PROG,
            executable: false,
            rent_epoch: 0,
        },
    )
    .unwrap();

    // 2. InitOracle in Groth16 mode pinning sha256(vk_bytes)
    let market_id: [u8; 32] =
        Sha256::digest(b"mpapi.tcgplayer.com:517045:Foil").into();
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);

    let mut init_data = Vec::with_capacity(114);
    init_data.push(0u8);
    init_data.extend_from_slice(&market_id);
    init_data.extend_from_slice(&vk_hash);
    init_data.extend_from_slice(&5u64.to_le_bytes());
    init_data.extend_from_slice(&1000u64.to_le_bytes());
    init_data.extend_from_slice(&5000u64.to_le_bytes());
    init_data.extend_from_slice(&50u64.to_le_bytes());
    init_data.extend_from_slice(&100u64.to_le_bytes());
    init_data.extend_from_slice(&290_000_000u64.to_le_bytes()); // $290.00
    init_data.push(0u8); // VERIFIER_MODE_GROTH16

    let bh = svm.latest_blockhash();
    svm.send_transaction(Transaction::new_signed_with_payer(
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(payer.pubkey(), true),
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
            ],
            data: init_data,
        }],
        Some(&payer.pubkey()),
        &[&payer],
        bh,
    ))
    .expect("init groth16 oracle");

    // 3. Prove a real TLS response witness with ark-groth16!
    let raw_price: u64 = 304_500_000; // $304.50 (+5%)
    let next_seq: u64 = 2;
    let webpki_root: [u8; 32] = Sha256::digest(b"webpki-roots-v0.26").into();
    let transcript = br#"[{"printingType":"Foil","marketPrice":304.50}]"#;

    let circuit = ZkTlsOracleCircuit::from_witness(
        &market_id,
        raw_price,
        next_seq,
        &webpki_root,
        transcript,
    )
    .expect("witness");
    let proof = Groth16::<Bn254>::prove(&pk, circuit, &mut rng).expect("groth16 prove");
    let proof_bytes = encode_proof_solana(&proof);

    clk.slot = 1010;
    svm.set_sysvar(&clk);

    // 4. Submit real ark-groth16 proof to compiled pl_oracle.so -> MUST PASS!
    let mut upd_data = Vec::with_capacity(265);
    upd_data.push(1u8);
    upd_data.extend_from_slice(&raw_price.to_le_bytes());
    upd_data.extend_from_slice(&proof_bytes);

    let bh2 = svm.latest_blockhash();
    svm.send_transaction(Transaction::new_signed_with_payer(
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(vk_addr, false),
            ],
            data: upd_data.clone(),
        }],
        Some(&payer.pubkey()),
        &[&payer],
        bh2,
    ))
    .expect("real ark-groth16 proof verified on-chain by pl_oracle.so!");

    let oa = svm.get_account(&oracle_pda).unwrap();
    let seq = u64::from_le_bytes(oa.data[112..120].try_into().unwrap());
    let ewma = u64::from_le_bytes(oa.data[120..128].try_into().unwrap());
    assert_eq!(seq, 2);
    assert_eq!(ewma, 297_250_000); // $290 -> $304.50 @ 50% alpha = $297.25

    // 5. Replaying the exact same proof for seq=3 MUST FAIL (ERR_INVALID_PROOF = 6003)!
    clk.slot = 1020;
    svm.set_sysvar(&clk);
    svm.expire_blockhash();
    let bh3 = svm.latest_blockhash();
    let err = svm
        .send_transaction(Transaction::new_signed_with_payer(
            &[Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(vk_addr, false),
                ],
                data: upd_data,
            }],
            Some(&payer.pubkey()),
            &[&payer],
            bh3,
        ))
        .unwrap_err()
        .err;
    assert_eq!(
        err,
        TransactionError::InstructionError(
            0,
            solana_instruction::error::InstructionError::Custom(6003)
        )
    );

    // 6. Real proof for seq=3: tampered price MUST FAIL (6003), honest price MUST PASS!
    let price3: u64 = 310_000_000;
    let circuit3 = ZkTlsOracleCircuit::from_witness(
        &market_id,
        price3,
        3,
        &webpki_root,
        br#"[{"printingType":"Foil","marketPrice":310.00}]"#,
    )
    .expect("witness3");
    let proof3 = Groth16::<Bn254>::prove(&pk, circuit3, &mut rng).expect("groth16 prove3");
    let proof3_bytes = encode_proof_solana(&proof3);

    let mut tampered = Vec::with_capacity(265);
    tampered.push(1u8);
    tampered.extend_from_slice(&(price3 + 1).to_le_bytes());
    tampered.extend_from_slice(&proof3_bytes);
    svm.expire_blockhash();
    let bh4 = svm.latest_blockhash();
    let err_tamper = svm
        .send_transaction(Transaction::new_signed_with_payer(
            &[Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(vk_addr, false),
                ],
                data: tampered,
            }],
            Some(&payer.pubkey()),
            &[&payer],
            bh4,
        ))
        .unwrap_err()
        .err;
    assert_eq!(
        err_tamper,
        TransactionError::InstructionError(
            0,
            solana_instruction::error::InstructionError::Custom(6003)
        )
    );

    let mut honest3 = Vec::with_capacity(265);
    honest3.push(1u8);
    honest3.extend_from_slice(&price3.to_le_bytes());
    honest3.extend_from_slice(&proof3_bytes);
    svm.expire_blockhash();
    let bh5 = svm.latest_blockhash();
    svm.send_transaction(Transaction::new_signed_with_payer(
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(vk_addr, false),
            ],
            data: honest3,
        }],
        Some(&payer.pubkey()),
        &[&payer],
        bh5,
    ))
    .expect("honest seq=3 proof verifies on-chain");

    let oa3 = svm.get_account(&oracle_pda).unwrap();
    assert_eq!(u64::from_le_bytes(oa3.data[112..120].try_into().unwrap()), 3);
}
