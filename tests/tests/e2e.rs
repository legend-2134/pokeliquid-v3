use ed25519_dalek::{Signer as EdSigner, SigningKey};
use litesvm::LiteSVM;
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
/// TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
const TOKEN_PROG: Address = Address::new_from_array([
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133, 237,
    95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
]);
/// Sysvar1nstructions1111111111111111111111111
const IX_SYSVAR: Address = Address::new_from_array([
    6, 167, 213, 23, 24, 123, 209, 102, 53, 218, 212, 4, 85, 253, 194, 192, 193, 36, 198, 143, 33,
    86, 117, 165, 219, 186, 203, 95, 8, 0, 0, 0,
]);
/// Ed25519SigVerify111111111111111111111111111
const ED25519_PROG: Address = Address::new_from_array([
    3, 125, 70, 214, 124, 147, 251, 190, 18, 249, 66, 143, 131, 141, 64, 255, 5, 112, 116, 73, 39,
    244, 138, 100, 252, 202, 112, 68, 128, 0, 0, 0,
]);

const ORACLE_PROG_ID: Address = Address::new_from_array([0xA1; 32]);
const POOLS_PROG_ID: Address = Address::new_from_array([0xB2; 32]);

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn setup_svm() -> LiteSVM {
    let mut svm = LiteSVM::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let oracle_bytes =
        std::fs::read(root.join("programs/pl-oracle/target/deploy/pl_oracle.so"))
            .expect("build pl-oracle first");
    let pools_bytes =
        std::fs::read(root.join("programs/pl-pools/target/deploy/pl_pools.so"))
            .expect("build pl-pools first");
    svm.add_program(ORACLE_PROG_ID, &oracle_bytes).unwrap();
    svm.add_program(POOLS_PROG_ID, &pools_bytes).unwrap();
    svm
}

fn create_spl_mint(svm: &mut LiteSVM, mint: Address, decimals: u8) {
    let mut data = vec![0u8; 82];
    data[0..4].copy_from_slice(&0u32.to_le_bytes()); // mint_authority = None
    data[44] = decimals;
    data[45] = 1; // is_initialized
    svm.set_account(
        mint,
        Account {
            lamports: 10_000_000,
            data,
            owner: TOKEN_PROG,
            executable: false,
            rent_epoch: 0,
        },
    )
    .unwrap();
}

fn create_spl_token_account(svm: &mut LiteSVM, acct: Address, mint: Address, owner: Address, amount: u64) {
    let mut data = vec![0u8; 165];
    data[0..32].copy_from_slice(mint.as_ref());
    data[32..64].copy_from_slice(owner.as_ref());
    data[64..72].copy_from_slice(&amount.to_le_bytes());
    data[108] = 1; // Initialized
    svm.set_account(
        acct,
        Account {
            lamports: 10_000_000,
            data,
            owner: TOKEN_PROG,
            executable: false,
            rent_epoch: 0,
        },
    )
    .unwrap();
}

fn spl_balance(svm: &LiteSVM, acct: &Address) -> u64 {
    let a = svm.get_account(acct).expect("token acct exists");
    r_u64(&a.data, 64)
}

fn set_slot(svm: &mut LiteSVM, slot: u64) {
    let mut c = svm.get_sysvar::<Clock>();
    c.slot = slot;
    svm.set_sysvar(&c);
}

fn send_ixs(svm: &mut LiteSVM, payer: &Keypair, signers: &[&Keypair], ixs: &[Instruction]) -> Result<(), TransactionError> {
    let bh = svm.latest_blockhash();
    let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), signers, bh);
    svm.send_transaction(tx).map(|_| ()).map_err(|e| e.err)
}

fn ed25519_ix(sk: &SigningKey, msg: &[u8]) -> Instruction {
    let pk = sk.verifying_key().to_bytes();
    let sig = sk.sign(msg).to_bytes();
    // Header: 16 bytes -> pk at 16 (32B), sig at 48 (64B), msg at 112
    let mut d = Vec::with_capacity(112 + msg.len());
    d.push(1u8); // num_signatures
    d.push(0u8); // padding
    d.extend_from_slice(&48u16.to_le_bytes());     // signature_offset
    d.extend_from_slice(&0xFFFFu16.to_le_bytes()); // signature_instruction_index
    d.extend_from_slice(&16u16.to_le_bytes());     // public_key_offset
    d.extend_from_slice(&0xFFFFu16.to_le_bytes()); // public_key_instruction_index
    d.extend_from_slice(&112u16.to_le_bytes());    // message_data_offset
    d.extend_from_slice(&(msg.len() as u16).to_le_bytes()); // message_data_size
    d.extend_from_slice(&0xFFFFu16.to_le_bytes()); // message_instruction_index
    d.extend_from_slice(&pk);
    d.extend_from_slice(&sig);
    d.extend_from_slice(msg);
    Instruction {
        program_id: ED25519_PROG,
        accounts: vec![],
        data: d,
    }
}

fn oracle_attestation_msg(market_id: &[u8; 32], raw_price: u64, next_seq: u64) -> [u8; 56] {
    let mut m = [0u8; 56];
    m[0..8].copy_from_slice(b"PLORCL01");
    m[8..40].copy_from_slice(market_id);
    m[40..48].copy_from_slice(&raw_price.to_le_bytes());
    m[48..56].copy_from_slice(&next_seq.to_le_bytes());
    m
}

fn ix_init_oracle(
    payer: Address,
    oracle_pda: Address,
    market_id: [u8; 32],
    verifier_key: [u8; 32],
    min_obs_slots: u64,
    max_step_bps: u64,
    ewma_alpha_bps: u64,
    stale_slots: u64,
    twap_settle_slots: u64,
    init_price: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(114);
    d.push(0u8);
    d.extend_from_slice(&market_id);
    d.extend_from_slice(&verifier_key);
    d.extend_from_slice(&min_obs_slots.to_le_bytes());
    d.extend_from_slice(&max_step_bps.to_le_bytes());
    d.extend_from_slice(&ewma_alpha_bps.to_le_bytes());
    d.extend_from_slice(&stale_slots.to_le_bytes());
    d.extend_from_slice(&twap_settle_slots.to_le_bytes());
    d.extend_from_slice(&init_price.to_le_bytes());
    d.push(1u8); // Ed25519 verifier mode
    Instruction {
        program_id: ORACLE_PROG_ID,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new(oracle_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
        ],
        data: d,
    }
}

fn ix_update_price(oracle_pda: Address, raw_price: u64) -> Instruction {
    let mut d = Vec::with_capacity(9);
    d.push(1u8);
    d.extend_from_slice(&raw_price.to_le_bytes());
    Instruction {
        program_id: ORACLE_PROG_ID,
        accounts: vec![
            AccountMeta::new(oracle_pda, false),
            AccountMeta::new_readonly(IX_SYSVAR, false),
        ],
        data: d,
    }
}

fn ix_settle_twap(oracle_pda: Address) -> Instruction {
    Instruction {
        program_id: ORACLE_PROG_ID,
        accounts: vec![AccountMeta::new(oracle_pda, false)],
        data: vec![2u8],
    }
}

struct PoolAddrs {
    pool: Address,
    vault: Address,
    long_mint: Address,
    short_mint: Address,
    long_escrow: Address,
    short_escrow: Address,
}

fn derive_pool_addrs(oracle_pda: &Address, leverage_x: u8) -> PoolAddrs {
    let (pool, _) = Address::find_program_address(
        &[b"pl_pool", oracle_pda.as_ref(), &[leverage_x]],
        &POOLS_PROG_ID,
    );
    let (vault, _) = Address::find_program_address(&[b"pl_vault", pool.as_ref()], &POOLS_PROG_ID);
    let (long_mint, _) =
        Address::find_program_address(&[b"pl_long_mint", pool.as_ref()], &POOLS_PROG_ID);
    let (short_mint, _) =
        Address::find_program_address(&[b"pl_short_mint", pool.as_ref()], &POOLS_PROG_ID);
    let (long_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool.as_ref(), &[0u8]], &POOLS_PROG_ID);
    let (short_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool.as_ref(), &[1u8]], &POOLS_PROG_ID);
    PoolAddrs {
        pool,
        vault,
        long_mint,
        short_mint,
        long_escrow,
        short_escrow,
    }
}

fn derive_commit_pda(pool: &Address, owner: &Address, commit_id: u64) -> Address {
    Address::find_program_address(
        &[b"pl_commit", pool.as_ref(), owner.as_ref(), &commit_id.to_le_bytes()],
        &POOLS_PROG_ID,
    )
    .0
}

fn ix_create_pool(
    payer: Address,
    oracle_pda: Address,
    usdc_mint: Address,
    pa: &PoolAddrs,
    leverage_x: u64,
    max_tick_move_bps: u64,
    max_funding_bps: u64,
    funding_slope: u64,
    fee_bps: u64,
    min_first_deposit: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(81);
    d.push(0u8);
    d.extend_from_slice(ORACLE_PROG_ID.as_ref());
    d.extend_from_slice(&leverage_x.to_le_bytes());
    d.extend_from_slice(&max_tick_move_bps.to_le_bytes());
    d.extend_from_slice(&max_funding_bps.to_le_bytes());
    d.extend_from_slice(&funding_slope.to_le_bytes());
    d.extend_from_slice(&fee_bps.to_le_bytes());
    d.extend_from_slice(&min_first_deposit.to_le_bytes());
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new_readonly(usdc_mint, false),
            AccountMeta::new(pa.pool, false),
            AccountMeta::new(pa.vault, false),
            AccountMeta::new(pa.long_mint, false),
            AccountMeta::new(pa.short_mint, false),
            AccountMeta::new(pa.long_escrow, false),
            AccountMeta::new(pa.short_escrow, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

fn ix_apply_tick(pool: Address, oracle_pda: Address) -> Instruction {
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
        ],
        data: vec![1u8],
    }
}

fn ix_commit_deposit(
    owner: Address,
    pool: Address,
    oracle_pda: Address,
    owner_usdc: Address,
    vault_usdc: Address,
    commit_pda: Address,
    side: u8,
    commit_id: u64,
    amount: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(18);
    d.push(2u8);
    d.push(side);
    d.extend_from_slice(&commit_id.to_le_bytes());
    d.extend_from_slice(&amount.to_le_bytes());
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(owner, true),
            AccountMeta::new(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

fn ix_claim_deposit(
    pool: Address,
    commit_pda: Address,
    owner: Address,
    side_mint: Address,
    owner_share_ata: Address,
) -> Instruction {
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new(owner, false),
            AccountMeta::new(side_mint, false),
            AccountMeta::new(owner_share_ata, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![3u8],
    }
}

fn ix_cancel_stale(
    pool: Address,
    oracle_pda: Address,
    commit_pda: Address,
    owner: Address,
    src_vault: Address,
    owner_dest: Address,
) -> Instruction {
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new(owner, false),
            AccountMeta::new(src_vault, false),
            AccountMeta::new(owner_dest, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![4u8],
    }
}

fn ix_commit_withdraw(
    owner: Address,
    pool: Address,
    oracle_pda: Address,
    owner_share_ata: Address,
    side_escrow: Address,
    commit_pda: Address,
    side: u8,
    commit_id: u64,
    shares: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(18);
    d.push(5u8);
    d.push(side);
    d.extend_from_slice(&commit_id.to_le_bytes());
    d.extend_from_slice(&shares.to_le_bytes());
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(owner, true),
            AccountMeta::new_readonly(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(owner_share_ata, false),
            AccountMeta::new(side_escrow, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

fn ix_claim_withdraw(
    pool: Address,
    commit_pda: Address,
    owner: Address,
    side_mint: Address,
    side_escrow: Address,
    vault_usdc: Address,
    owner_usdc: Address,
) -> Instruction {
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new(owner, false),
            AccountMeta::new(side_mint, false),
            AccountMeta::new(side_escrow, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![6u8],
    }
}

fn ix_twap_redeem(
    owner: Address,
    pool: Address,
    side_mint: Address,
    owner_share_ata: Address,
    vault_usdc: Address,
    owner_usdc: Address,
    side: u8,
    shares: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(10);
    d.push(7u8);
    d.push(side);
    d.extend_from_slice(&shares.to_le_bytes());
    Instruction {
        program_id: POOLS_PROG_ID,
        accounts: vec![
            AccountMeta::new_readonly(owner, true),
            AccountMeta::new(pool, false),
            AccountMeta::new(side_mint, false),
            AccountMeta::new(owner_share_ata, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

fn read_pool_balances(svm: &LiteSVM, pool: &Address) -> (u64, u64, u64, u64, u64, u64) {
    let a = svm.get_account(pool).expect("pool exists");
    (
        r_u64(&a.data, 344), // long_balance
        r_u64(&a.data, 352), // long_shares
        r_u64(&a.data, 360), // short_balance
        r_u64(&a.data, 368), // short_shares
        r_u64(&a.data, 376), // last_seq
        r_u64(&a.data, 400), // pending_deposits
    )
}

#[test]
fn test_full_jit_pvp_lifecycle_and_frontrun_rejection() {
    let mut svm = setup_svm();
    set_slot(&mut svm, 100);

    let trader = Keypair::new();
    let mm_bot = Keypair::new();
    let cranker = Keypair::new();
    svm.airdrop(&trader.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&mm_bot.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&cranker.pubkey(), 10_000_000_000).unwrap();

    let attestor = SigningKey::from_bytes(&[7u8; 32]);
    let market_id = [0x11u8; 32];
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);

    // 1. Permissionless InitOracle ($300.00 = 300_000_000)
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_init_oracle(
            trader.pubkey(),
            oracle_pda,
            market_id,
            attestor.verifying_key().to_bytes(),
            5,
            1000, // 10% max step
            3000, // 30% EWMA alpha
            50,
            100,
            300_000_000,
        )],
    )
    .expect("init oracle");

    // 2. Permissionless CreatePool (3x, $0 protocol TVL)
    let usdc_mint = Address::new_unique();
    create_spl_mint(&mut svm, usdc_mint, 6);
    let pa = derive_pool_addrs(&oracle_pda, 3);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_create_pool(
            trader.pubkey(),
            oracle_pda,
            usdc_mint,
            &pa,
            3,
            5000,
            500,
            100,
            20, // 0.20% in-pool fee
            1000,
        )],
    )
    .expect("create pool");
    assert_eq!(spl_balance(&svm, &pa.vault), 0);

    let trader_usdc = Address::new_unique();
    let mm_usdc = Address::new_unique();
    let trader_long = Address::new_unique();
    let mm_short = Address::new_unique();
    create_spl_token_account(&mut svm, trader_usdc, usdc_mint, trader.pubkey(), 500_000_000);
    create_spl_token_account(&mut svm, mm_usdc, usdc_mint, mm_bot.pubkey(), 500_000_000);
    create_spl_token_account(&mut svm, trader_long, pa.long_mint, trader.pubkey(), 0);
    create_spl_token_account(&mut svm, mm_short, pa.short_mint, mm_bot.pubkey(), 0);

    // 3. Trader commits $100 Long & separate MM bot JIT-commits $100 Short on the SAME target_seq=2
    let c_trader = derive_commit_pda(&pa.pool, &trader.pubkey(), 1);
    let c_mm = derive_commit_pda(&pa.pool, &mm_bot.pubkey(), 1);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_commit_deposit(
            trader.pubkey(),
            pa.pool,
            oracle_pda,
            trader_usdc,
            pa.vault,
            c_trader,
            0,
            1,
            100_000_000,
        )],
    )
    .expect("trader commit");
    send_ixs(
        &mut svm,
        &mm_bot,
        &[&mm_bot],
        &[ix_commit_deposit(
            mm_bot.pubkey(),
            pa.pool,
            oracle_pda,
            mm_usdc,
            pa.vault,
            c_mm,
            1,
            1,
            100_000_000,
        )],
    )
    .expect("mm JIT commit");

    // 4. Front-run immunity: ClaimDeposit MUST fail before oracle seq=2 lands!
    let err = send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[ix_claim_deposit(
            pa.pool,
            c_trader,
            trader.pubkey(),
            pa.long_mint,
            trader_long,
        )],
    )
    .unwrap_err();
    assert_eq!(
        err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(7014))
    );

    // 5. Oracle tick seq=2 ($300 flat) + permissionless ApplyTick + permissionless ClaimDeposit
    set_slot(&mut svm, 110);
    let msg2 = oracle_attestation_msg(&market_id, 300_000_000, 2);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[
            ed25519_ix(&attestor, &msg2),
            ix_update_price(oracle_pda, 300_000_000),
            ix_apply_tick(pa.pool, oracle_pda),
            ix_claim_deposit(pa.pool, c_trader, trader.pubkey(), pa.long_mint, trader_long),
            ix_claim_deposit(pa.pool, c_mm, mm_bot.pubkey(), pa.short_mint, mm_short),
        ],
    )
    .expect("tick 2 + JIT claims");

    let (l, sl, s, ss, seq, pend) = read_pool_balances(&svm, &pa.pool);
    assert_eq!((l, s, seq, pend), (100_000_000, 100_000_000, 2, 0));
    assert_eq!(sl, 99_800_000); // 0.20% fee retained in pool
    assert_eq!(ss, 99_800_000);
    assert_eq!(spl_balance(&svm, &trader_long), 99_800_000);
    assert_eq!(spl_balance(&svm, &mm_short), 99_800_000);
    assert_eq!(spl_balance(&svm, &pa.vault), l + s + pend);
    // Commit PDAs closed cleanly
    assert!(svm.get_account(&c_trader).map_or(true, |a| a.lamports == 0));

    // 6. Oracle tick seq=3: +10% pump (raw $330 -> EWMA 30% = $309.00, +3% move -> 3x = +9% transfer)
    set_slot(&mut svm, 120);
    let msg3 = oracle_attestation_msg(&market_id, 330_000_000, 3);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[
            ed25519_ix(&attestor, &msg3),
            ix_update_price(oracle_pda, 330_000_000),
            ix_apply_tick(pa.pool, oracle_pda),
        ],
    )
    .expect("tick 3 pump");

    let (l3, _, s3, _, seq3, _) = read_pool_balances(&svm, &pa.pool);
    assert_eq!(seq3, 3);
    assert_eq!(l3 + s3, 200_000_000); // Exact T1 conservation!
    // Transfer: +9% -> (109M, 91M); then post-transfer skew funding (900 bps * 10 * 100 / 10k = 90 bps):
    // 109M * 90 / 10000 = 981_000 flows Long -> Short -> (108_019_000, 91_981_000)
    assert_eq!(l3, 108_019_000);
    assert_eq!(s3, 91_981_000);

    // 7. Trader commits full Long withdrawal -> front-run claim blocked -> tick 4 settles -> exact full exit
    let c_wd = derive_commit_pda(&pa.pool, &trader.pubkey(), 2);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_commit_withdraw(
            trader.pubkey(),
            pa.pool,
            oracle_pda,
            trader_long,
            pa.long_escrow,
            c_wd,
            0,
            2,
            99_800_000,
        )],
    )
    .expect("commit withdraw");
    assert_eq!(spl_balance(&svm, &trader_long), 0);
    assert_eq!(spl_balance(&svm, &pa.long_escrow), 99_800_000);

    // Pre-tick claim fails
    assert!(send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[ix_claim_withdraw(
            pa.pool,
            c_wd,
            trader.pubkey(),
            pa.long_mint,
            pa.long_escrow,
            pa.vault,
            trader_usdc,
        )],
    )
    .is_err());

    // Tick 4 flat ($309.00) -> skew funding flows Long -> Short (L=109M > S=91M) -> trader exits cleanly
    set_slot(&mut svm, 130);
    let msg4 = oracle_attestation_msg(&market_id, 309_000_000, 4);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[
            ed25519_ix(&attestor, &msg4),
            ix_update_price(oracle_pda, 309_000_000),
            ix_apply_tick(pa.pool, oracle_pda),
            ix_claim_withdraw(
                pa.pool,
                c_wd,
                trader.pubkey(),
                pa.long_mint,
                pa.long_escrow,
                pa.vault,
                trader_usdc,
            ),
        ],
    )
    .expect("tick 4 + claim withdraw");

    let (l4, sl4, s4, ss4, _, _) = read_pool_balances(&svm, &pa.pool);
    assert_eq!((l4, sl4), (0, 0)); // Full exit = 0 trapped dust!
    assert!(s4 > 91_000_000);      // MM bot earned skew funding on the imbalanced tick!
    assert_eq!(ss4, 99_800_000);
    assert_eq!(spl_balance(&svm, &pa.vault), s4);
    assert_eq!(spl_balance(&svm, &pa.long_escrow), 0);
    assert_eq!(spl_balance(&svm, &trader_usdc) + s4, 600_000_000); // Zero micro-USDC lost!
}

#[test]
fn test_oracle_adversarial_proof_slot_and_flash_spike() {
    let mut svm = setup_svm();
    set_slot(&mut svm, 100);

    let payer = Keypair::new();
    svm.airdrop(&payer.pubkey(), 10_000_000_000).unwrap();

    let real_attestor = SigningKey::from_bytes(&[9u8; 32]);
    let fake_attestor = SigningKey::from_bytes(&[8u8; 32]);
    let market_id = [0x22u8; 32];
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);

    send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[ix_init_oracle(
            payer.pubkey(),
            oracle_pda,
            market_id,
            real_attestor.verifying_key().to_bytes(),
            5,
            1000, // 10% clamp
            5000, // 50% alpha -> max move per tick = 5%
            50,
            100,
            100_000_000,
        )],
    )
    .unwrap();

    // 1. Forged signer rejected (ERR_INVALID_PROOF = 6003)
    set_slot(&mut svm, 110);
    let bad_msg = oracle_attestation_msg(&market_id, 105_000_000, 2);
    let err = send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[ed25519_ix(&fake_attestor, &bad_msg), ix_update_price(oracle_pda, 105_000_000)],
    )
    .unwrap_err();
    assert_eq!(
        err,
        TransactionError::InstructionError(1, solana_instruction::error::InstructionError::Custom(6003))
    );

    // 2. Too-soon slot (+4 < 5) rejected (ERR_TOO_SOON = 6005)
    set_slot(&mut svm, 104);
    let ok_msg = oracle_attestation_msg(&market_id, 105_000_000, 2);
    let err = send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[ed25519_ix(&real_attestor, &ok_msg), ix_update_price(oracle_pda, 105_000_000)],
    )
    .unwrap_err();
    assert_eq!(
        err,
        TransactionError::InstructionError(1, solana_instruction::error::InstructionError::Custom(6005))
    );

    // 3. Extreme flash spike ($1,000,000 -> clamped to +10% = $110 -> alpha 50% = $105)
    set_slot(&mut svm, 105);
    let spike_msg = oracle_attestation_msg(&market_id, 1_000_000_000_000, 2);
    send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[
            ed25519_ix(&real_attestor, &spike_msg),
            ix_update_price(oracle_pda, 1_000_000_000_000),
        ],
    )
    .expect("clamped flash spike");
    let oa = svm.get_account(&oracle_pda).unwrap();
    assert_eq!(r_u64(&oa.data, 120), 105_000_000); // Strict bounded step!
}

#[test]
fn test_empty_side_donation_immune_and_feed_death_twap_sunset() {
    let mut svm = setup_svm();
    set_slot(&mut svm, 200);

    let trader = Keypair::new();
    let mm = Keypair::new();
    let cranker = Keypair::new();
    svm.airdrop(&trader.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&mm.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&cranker.pubkey(), 10_000_000_000).unwrap();

    let attestor = SigningKey::from_bytes(&[3u8; 32]);
    let market_id = [0x33u8; 32];
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);
    let usdc_mint = Address::new_unique();
    create_spl_mint(&mut svm, usdc_mint, 6);

    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_init_oracle(
            trader.pubkey(),
            oracle_pda,
            market_id,
            attestor.verifying_key().to_bytes(),
            5,
            1000,
            10000,
            50,
            100,
            100_000_000,
        )],
    )
    .unwrap();

    let pa = derive_pool_addrs(&oracle_pda, 5);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_create_pool(
            trader.pubkey(),
            oracle_pda,
            usdc_mint,
            &pa,
            5,
            5000,
            500,
            100,
            20,
            1000,
        )],
    )
    .unwrap();

    let trader_usdc = Address::new_unique();
    let mm_usdc = Address::new_unique();
    let trader_long = Address::new_unique();
    create_spl_token_account(&mut svm, trader_usdc, usdc_mint, trader.pubkey(), 200_000_000);
    create_spl_token_account(&mut svm, mm_usdc, usdc_mint, mm.pubkey(), 200_000_000);
    create_spl_token_account(&mut svm, trader_long, pa.long_mint, trader.pubkey(), 0);

    // Trader enters Long ONLY (Short side empty)
    let c1 = derive_commit_pda(&pa.pool, &trader.pubkey(), 1);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_commit_deposit(
            trader.pubkey(),
            pa.pool,
            oracle_pda,
            trader_usdc,
            pa.vault,
            c1,
            0,
            1,
            100_000_000,
        )],
    )
    .unwrap();

    set_slot(&mut svm, 210);
    let m2 = oracle_attestation_msg(&market_id, 100_000_000, 2);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[
            ed25519_ix(&attestor, &m2),
            ix_update_price(oracle_pda, 100_000_000),
            ix_apply_tick(pa.pool, oracle_pda),
            ix_claim_deposit(pa.pool, c1, trader.pubkey(), pa.long_mint, trader_long),
        ],
    )
    .unwrap();

    // Another tick while Short is still empty -> Short MUST remain 0 (no empty-side donation!)
    set_slot(&mut svm, 220);
    let m3 = oracle_attestation_msg(&market_id, 105_000_000, 3);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[
            ed25519_ix(&attestor, &m3),
            ix_update_price(oracle_pda, 105_000_000),
            ix_apply_tick(pa.pool, oracle_pda),
        ],
    )
    .unwrap();
    let (l, _, s, ss, _, _) = read_pool_balances(&svm, &pa.pool);
    assert_eq!((l, s, ss), (100_000_000, 0, 0));

    // MM commits a deposit for seq=4, then oracle dies permanently!
    let c_mm = derive_commit_pda(&pa.pool, &mm.pubkey(), 1);
    send_ixs(
        &mut svm,
        &mm,
        &[&mm],
        &[ix_commit_deposit(
            mm.pubkey(),
            pa.pool,
            oracle_pda,
            mm_usdc,
            pa.vault,
            c_mm,
            1,
            1,
            50_000_000,
        )],
    )
    .unwrap();

    // Advance past stale_slots (220 + 50 = 270): new deposits blocked, stale commit refunded 100%!
    set_slot(&mut svm, 275);
    let c_blocked = derive_commit_pda(&pa.pool, &mm.pubkey(), 2);
    assert!(send_ixs(
        &mut svm,
        &mm,
        &[&mm],
        &[ix_commit_deposit(
            mm.pubkey(),
            pa.pool,
            oracle_pda,
            mm_usdc,
            pa.vault,
            c_blocked,
            1,
            2,
            10_000_000,
        )],
    )
    .is_err());

    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[ix_cancel_stale(pa.pool, oracle_pda, c_mm, mm.pubkey(), pa.vault, mm_usdc)],
    )
    .expect("stale cancel 100% refund");
    assert_eq!(spl_balance(&svm, &mm_usdc), 200_000_000);

    // Advance past twap_settle_slots (220 + 100 = 320): permissionless TWAP sunset + 0%-fee exit!
    set_slot(&mut svm, 325);
    send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[ix_settle_twap(oracle_pda), ix_apply_tick(pa.pool, oracle_pda)],
    )
    .expect("twap sunset");

    // Further oracle updates permanently rejected (ERR_ALREADY_SETTLED = 6002)
    let m5 = oracle_attestation_msg(&market_id, 105_000_000, 5);
    assert!(send_ixs(
        &mut svm,
        &cranker,
        &[&cranker],
        &[ed25519_ix(&attestor, &m5), ix_update_price(oracle_pda, 105_000_000)],
    )
    .is_err());

    // Trader redeems all shares via TwapRedeem (0% exit fee -> full $100 back, 0 dust trapped!)
    let sh = spl_balance(&svm, &trader_long);
    send_ixs(
        &mut svm,
        &trader,
        &[&trader],
        &[ix_twap_redeem(
            trader.pubkey(),
            pa.pool,
            pa.long_mint,
            trader_long,
            pa.vault,
            trader_usdc,
            0,
            sh,
        )],
    )
    .expect("twap redeem");

    assert_eq!(spl_balance(&svm, &trader_usdc), 200_000_000);
    assert_eq!(spl_balance(&svm, &pa.vault), 0);
}

fn fq_to_be32(x: ark_bn254::Fq) -> [u8; 32] {
    use ark_ff::{BigInteger, PrimeField};
    let bytes = x.into_bigint().to_bytes_be();
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    out
}

fn g1_to_be64(p: ark_bn254::G1Affine) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0..32].copy_from_slice(&fq_to_be32(p.x));
    out[32..64].copy_from_slice(&fq_to_be32(p.y));
    out
}

fn g2_to_be128(p: ark_bn254::G2Affine) -> [u8; 128] {
    // EIP-197 / Solana alt_bn128 G2 encoding: (x.c1 || x.c0 || y.c1 || y.c0)
    let mut out = [0u8; 128];
    out[0..32].copy_from_slice(&fq_to_be32(p.x.c1));
    out[32..64].copy_from_slice(&fq_to_be32(p.x.c0));
    out[64..96].copy_from_slice(&fq_to_be32(p.y.c1));
    out[96..128].copy_from_slice(&fq_to_be32(p.y.c0));
    out
}

#[test]
fn test_groth16_bn254_zktls_oracle_verification() {
    use ark_bn254::{Fr, G1Projective, G2Projective};
    use ark_ec::{CurveGroup, PrimeGroup};
    use ark_ff::{Field, PrimeField};
    use sha2::{Digest, Sha256};

    let mut svm = setup_svm();
    set_slot(&mut svm, 500);

    let payer = Keypair::new();
    svm.airdrop(&payer.pubkey(), 10_000_000_000).unwrap();

    // Trapdoor setup for a real BN254 Groth16 circuit with 3 public inputs
    let alpha = Fr::from(11u64);
    let beta = Fr::from(17u64);
    let gamma = Fr::from(23u64);
    let delta = Fr::from(29u64);
    let ic0_s = Fr::from(31u64);
    let ic1_s = Fr::from(37u64);
    let ic2_s = Fr::from(41u64);
    let ic3_s = Fr::from(43u64);

    let g1 = G1Projective::generator();
    let g2 = G2Projective::generator();

    let mut vk_bytes = Vec::with_capacity(704);
    vk_bytes.extend_from_slice(&g1_to_be64((g1 * alpha).into_affine()));
    vk_bytes.extend_from_slice(&g2_to_be128((g2 * beta).into_affine()));
    vk_bytes.extend_from_slice(&g2_to_be128((g2 * gamma).into_affine()));
    vk_bytes.extend_from_slice(&g2_to_be128((g2 * delta).into_affine()));
    vk_bytes.extend_from_slice(&g1_to_be64((g1 * ic0_s).into_affine()));
    vk_bytes.extend_from_slice(&g1_to_be64((g1 * ic1_s).into_affine()));
    vk_bytes.extend_from_slice(&g1_to_be64((g1 * ic2_s).into_affine()));
    vk_bytes.extend_from_slice(&g1_to_be64((g1 * ic3_s).into_affine()));
    assert_eq!(vk_bytes.len(), 704);

    let vk_hash: [u8; 32] = Sha256::digest(&vk_bytes).into();
    let vk_addr = Address::new_unique();
    svm.set_account(
        vk_addr,
        Account {
            lamports: 10_000_000,
            data: vk_bytes.clone(),
            owner: SYSTEM_PROG,
            executable: false,
            rent_epoch: 0,
        },
    )
    .unwrap();

    let market_id = [0x55u8; 32];
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);

    // InitOracle in Groth16 mode (verifier_mode = 0) pinning sha256(vk_bytes)
    let mut init_data = Vec::with_capacity(114);
    init_data.push(0u8);
    init_data.extend_from_slice(&market_id);
    init_data.extend_from_slice(&vk_hash);
    init_data.extend_from_slice(&5u64.to_le_bytes());          // min_obs_slots
    init_data.extend_from_slice(&1000u64.to_le_bytes());       // max_step_bps
    init_data.extend_from_slice(&5000u64.to_le_bytes());       // ewma_alpha_bps
    init_data.extend_from_slice(&50u64.to_le_bytes());         // stale_slots
    init_data.extend_from_slice(&100u64.to_le_bytes());        // twap_settle_slots
    init_data.extend_from_slice(&300_000_000u64.to_le_bytes()); // init_price = $300
    init_data.push(0u8);                                       // VERIFIER_MODE_GROTH16
    send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(payer.pubkey(), true),
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
            ],
            data: init_data,
        }],
    )
    .expect("init groth16 oracle");

    // Generate a valid BN254 Groth16 proof for (market_id, raw_price = $315.00, next_seq = 2)
    let raw_price: u64 = 315_000_000;
    let next_seq: u64 = 2;
    let mut pub0_be = [0u8; 32];
    pub0_be[1..32].copy_from_slice(&market_id[0..31]);
    let pub0_fr = Fr::from_be_bytes_mod_order(&pub0_be);
    let pub1_fr = Fr::from(raw_price);
    let pub2_fr = Fr::from(next_seq);

    let vkx_s = ic0_s + ic1_s * pub0_fr + ic2_s * pub1_fr + ic3_s * pub2_fr;
    let a_s = Fr::from(1234567u64);
    let b_s = Fr::from(7654321u64);
    // Satisfies a*b = alpha*beta + vkx*gamma + c*delta  ==>  e(-A,B)*e(alpha,beta)*e(vkx,gamma)*e(C,delta) = 1
    let c_s = (a_s * b_s - alpha * beta - vkx_s * gamma) * delta.inverse().unwrap();

    let mut proof = Vec::with_capacity(256);
    proof.extend_from_slice(&g1_to_be64((g1 * a_s).into_affine()));
    proof.extend_from_slice(&g2_to_be128((g2 * b_s).into_affine()));
    proof.extend_from_slice(&g1_to_be64((g1 * c_s).into_affine()));

    set_slot(&mut svm, 510);

    // 1. Tampered raw_price MUST fail ERR_INVALID_PROOF (6003)
    let mut bad_price_data = Vec::with_capacity(265);
    bad_price_data.push(1u8);
    bad_price_data.extend_from_slice(&(raw_price + 1).to_le_bytes());
    bad_price_data.extend_from_slice(&proof);
    let err = send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(vk_addr, false),
            ],
            data: bad_price_data,
        }],
    )
    .unwrap_err();
    assert_eq!(
        err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(6003))
    );

    // 2. Corrupted proof C point MUST fail ERR_INVALID_PROOF (6003)
    let mut bad_proof = proof.clone();
    bad_proof[255] ^= 1;
    let mut bad_proof_data = Vec::with_capacity(265);
    bad_proof_data.push(1u8);
    bad_proof_data.extend_from_slice(&raw_price.to_le_bytes());
    bad_proof_data.extend_from_slice(&bad_proof);
    let err = send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(vk_addr, false),
            ],
            data: bad_proof_data,
        }],
    )
    .unwrap_err();
    assert_eq!(
        err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(6003))
    );

    // 3. Real valid BN254 Groth16 proof PASSES native alt_bn128 pairing check and updates EWMA!
    let mut ok_data = Vec::with_capacity(265);
    ok_data.push(1u8);
    ok_data.extend_from_slice(&raw_price.to_le_bytes());
    ok_data.extend_from_slice(&proof);
    send_ixs(
        &mut svm,
        &payer,
        &[&payer],
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(vk_addr, false),
            ],
            data: ok_data,
        }],
    )
    .expect("valid BN254 Groth16 proof verified on-chain via alt_bn128");

    let oa = svm.get_account(&oracle_pda).unwrap();
    assert_eq!(r_u64(&oa.data, 112), 2);           // seq == 2
    assert_eq!(r_u64(&oa.data, 120), 307_500_000); // $300 -> $315 @ 50% alpha = $307.50
}
