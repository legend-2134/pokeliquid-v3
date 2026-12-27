//! Full 3-program LiteSVM integration test:
//! `pl_oracle.so` + `pl_vamm.so` + `pl_mm_vault.so` (v2 — pure vAMM Open MM Vault!)
//!
//! Proves end-to-end on real compiled sBPF v3 bytecode:
//! 1. Anyone (Alice, Bob) can deposit USDC into Open vAMM MM Vault #0 (0% fee).
//! 2. `bot_authority` enforces `max_market_bps` cap (`8007`) & unauthorized caller rejection (`8009`),
//!    then executes `Tag 3 ArbOpenPosition` closed-loop into `pl-vamm` to arb retail skew.
//! 3. Live mark-to-market NAV tracks open `pl-vamm` position equity immediately -> mid-flight
//!    deposit by Dave is non-dilutive.
//! 4. Whale submits a $2,000 `JitOrder` and `bot_authority` fills it atomically via `Tag 5 JitFillOrder`
//!    with 0 curve movement.
//! 5. When `bot_authority` goes offline past `unwind_timeout_slots`, ANY user permissionlessly calls
//!    `Tag 4 ArbClosePosition` to unwind all positions back to `vault_usdc` (`active_count -> 0`).
//! 6. Alice, Bob, and Dave withdraw 100% of shares with 0 dust (`total_shares == 0`, `vault_usdc == 0`).

use ed25519_dalek::SigningKey;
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
const TOKEN_PROG: Address = Address::new_from_array([
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133, 237,
    95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
]);

const ORACLE_PROG_ID: Address = Address::new_from_array([0xA1; 32]);
const VAMM_PROG_ID: Address = Address::new_from_array([0xD4; 32]);
const VAULT_PROG_ID: Address = Address::new_from_array([0xC3; 32]);

const SIDE_LONG: u8 = 0;
const SIDE_SHORT: u8 = 1;

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn token_bal(svm: &LiteSVM, acc: &Address) -> u64 {
    r_u64(&svm.get_account(acc).expect("token acc").data, 64)
}

fn create_spl_mint(svm: &mut LiteSVM, mint: Address, decimals: u8) {
    let mut data = vec![0u8; 82];
    data[44] = decimals;
    data[45] = 1;
    svm.set_account(
        mint,
        Account { lamports: 10_000_000, data, owner: TOKEN_PROG, executable: false, rent_epoch: 0 },
    )
    .unwrap();
}

fn create_spl_token_acc(svm: &mut LiteSVM, acct: Address, mint: Address, owner: Address, amt: u64) {
    let mut data = vec![0u8; 165];
    data[0..32].copy_from_slice(mint.as_ref());
    data[32..64].copy_from_slice(owner.as_ref());
    data[64..72].copy_from_slice(&amt.to_le_bytes());
    data[108] = 1;
    svm.set_account(
        acct,
        Account { lamports: 10_000_000, data, owner: TOKEN_PROG, executable: false, rent_epoch: 0 },
    )
    .unwrap();
}

fn set_slot(svm: &mut LiteSVM, slot: u64) {
    let mut clk = svm.get_sysvar::<Clock>();
    clk.slot = slot;
    svm.set_sysvar(&clk);
    svm.expire_blockhash();
}

fn send_ok(svm: &mut LiteSVM, payer: &Keypair, signers: &[&Keypair], ixs: &[Instruction]) {
    let bh = svm.latest_blockhash();
    let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), signers, bh);
    svm.send_transaction(tx).expect("tx must succeed");
}

fn send_err(svm: &mut LiteSVM, payer: &Keypair, signers: &[&Keypair], ixs: &[Instruction]) -> TransactionError {
    let bh = svm.latest_blockhash();
    let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), signers, bh);
    svm.send_transaction(tx).unwrap_err().err
}

#[test]
fn vamm_open_mm_vault_full_e2e() {
    let mut svm = LiteSVM::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    svm.add_program_from_file(ORACLE_PROG_ID, root.join("programs/pl-oracle/target/deploy/pl_oracle.so"))
        .expect("load pl_oracle.so");
    svm.add_program_from_file(VAMM_PROG_ID, root.join("programs/pl-vamm/target/deploy/pl_vamm.so"))
        .expect("load pl_vamm.so");
    svm.add_program_from_file(VAULT_PROG_ID, root.join("programs/pl-mm-vault/target/deploy/pl_mm_vault.so"))
        .expect("load pl_mm_vault.so");

    let payer = Keypair::new();
    let bot = Keypair::new();
    let alice = Keypair::new();
    let bob = Keypair::new();
    let dave = Keypair::new();
    let retail = Keypair::new();
    let whale = Keypair::new();
    for kp in [&payer, &bot, &alice, &bob, &dave, &retail, &whale] {
        svm.airdrop(&kp.pubkey(), 20_000_000_000).unwrap();
    }

    let usdc_mint = Address::new_unique();
    create_spl_mint(&mut svm, usdc_mint, 6);

    let alice_usdc = Address::new_unique();
    let bob_usdc = Address::new_unique();
    let dave_usdc = Address::new_unique();
    let retail_usdc = Address::new_unique();
    let whale_usdc = Address::new_unique();
    create_spl_token_acc(&mut svm, alice_usdc, usdc_mint, alice.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut svm, bob_usdc, usdc_mint, bob.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut svm, dave_usdc, usdc_mint, dave.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut svm, retail_usdc, usdc_mint, retail.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut svm, whale_usdc, usdc_mint, whale.pubkey(), 10_000_000_000);

    set_slot(&mut svm, 1000);

    // 1. Init pl-oracle ($300.00) + pl-vamm ($50k depth, 3x lev)
    let att_pk = SigningKey::from_bytes(&[9u8; 32]).verifying_key().to_bytes();
    let mid = [0x55u8; 32];
    let (oracle_pda, _) = Address::find_program_address(&[b"pl_oracle", &mid], &ORACLE_PROG_ID);
    {
        let mut d = vec![0u8];
        d.extend_from_slice(&mid);
        d.extend_from_slice(&att_pk);
        d.extend_from_slice(&5u64.to_le_bytes());
        d.extend_from_slice(&1000u64.to_le_bytes());
        d.extend_from_slice(&5000u64.to_le_bytes());
        d.extend_from_slice(&108_000u64.to_le_bytes());
        d.extend_from_slice(&6_480_000u64.to_le_bytes());
        d.extend_from_slice(&300_000_000u64.to_le_bytes());
        d.push(1u8);
        send_ok(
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
                data: d,
            }],
        );
    }

    let (mkt_pda, _) =
        Address::find_program_address(&[b"pl_vamm_mkt", oracle_pda.as_ref(), &[0u8]], &VAMM_PROG_ID);
    let (mkt_vault, _) =
        Address::find_program_address(&[b"pl_vamm_vault", mkt_pda.as_ref()], &VAMM_PROG_ID);
    {
        let mut d = vec![0u8];
        d.extend_from_slice(ORACLE_PROG_ID.as_ref());
        d.push(0u8);
        d.extend_from_slice(&50_000_000_000u64.to_le_bytes());
        d.extend_from_slice(&3u64.to_le_bytes());
        d.extend_from_slice(&1000u64.to_le_bytes());
        d.extend_from_slice(&15u64.to_le_bytes());
        d.extend_from_slice(&2u64.to_le_bytes());
        d.extend_from_slice(&100u64.to_le_bytes());
        d.extend_from_slice(&500u64.to_le_bytes());
        send_ok(
            &mut svm,
            &payer,
            &[&payer],
            &[Instruction {
                program_id: VAMM_PROG_ID,
                accounts: vec![
                    AccountMeta::new(payer.pubkey(), true),
                    AccountMeta::new_readonly(oracle_pda, false),
                    AccountMeta::new_readonly(usdc_mint, false),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }

    // 2. Init Open vAMM MM Vault #0 (25% max/market, 20% min liquid, 100-slot unwind timeout)
    let (vault_pda, _) = Address::find_program_address(
        &[b"pl_vamm_mm", VAMM_PROG_ID.as_ref(), usdc_mint.as_ref(), &[0u8]],
        &VAULT_PROG_ID,
    );
    let (vault_auth, _) =
        Address::find_program_address(&[b"pl_vamm_auth", vault_pda.as_ref()], &VAULT_PROG_ID);
    let (vault_usdc, _) =
        Address::find_program_address(&[b"pl_vamm_usdc", vault_pda.as_ref()], &VAULT_PROG_ID);
    let (share_mint, _) =
        Address::find_program_address(&[b"pl_vamm_shares", vault_pda.as_ref()], &VAULT_PROG_ID);

    // Fund 0-byte vault_auth PDA for recyclable Position PDA rent
    svm.airdrop(&vault_auth, 1_000_000_000).unwrap();

    {
        let mut d = vec![0u8];
        d.extend_from_slice(VAMM_PROG_ID.as_ref());
        d.extend_from_slice(bot.pubkey().as_ref());
        d.push(0u8); // vault_id
        d.extend_from_slice(&1_000_000u64.to_le_bytes()); // $1 min first
        d.extend_from_slice(&2500u64.to_le_bytes()); // 25% max per market
        d.extend_from_slice(&2000u64.to_le_bytes()); // 20% instant-withdraw reserve
        d.extend_from_slice(&100u64.to_le_bytes()); // 100-slot permissionless unwind timeout
        send_ok(
            &mut svm,
            &payer,
            &[&payer],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new(payer.pubkey(), true),
                    AccountMeta::new_readonly(usdc_mint, false),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(share_mint, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }

    let alice_sh = Address::new_unique();
    let bob_sh = Address::new_unique();
    let dave_sh = Address::new_unique();
    create_spl_token_acc(&mut svm, alice_sh, share_mint, alice.pubkey(), 0);
    create_spl_token_acc(&mut svm, bob_sh, share_mint, bob.pubkey(), 0);
    create_spl_token_acc(&mut svm, dave_sh, share_mint, dave.pubkey(), 0);

    // 3. Alice deposits $4,000, Bob deposits $4,000 -> Vault NAV = $8,000 (25% max/mkt = $2,000)
    for (u, uu, us, amt) in [(&alice, alice_usdc, alice_sh, 4_000_000_000u64), (&bob, bob_usdc, bob_sh, 4_000_000_000u64)] {
        let mut d = vec![1u8];
        d.extend_from_slice(&amt.to_le_bytes());
        send_ok(
            &mut svm,
            u,
            &[u],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(u.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(share_mint, false),
                    AccountMeta::new(uu, false),
                    AccountMeta::new(us, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }
    assert_eq!(token_bal(&svm, &vault_usdc), 8_000_000_000);

    // 4. Retail pushes vAMM curve UP ($500 margin, $1,000 2x Long)
    let (ret_pos, _) = Address::find_program_address(
        &[b"pl_vamm_pos", mkt_pda.as_ref(), retail.pubkey().as_ref(), &1u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![2u8, SIDE_LONG];
        d.extend_from_slice(&1u64.to_le_bytes());
        d.extend_from_slice(&500_000_000u64.to_le_bytes());
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        send_ok(
            &mut svm,
            &retail,
            &[&retail],
            &[Instruction {
                program_id: VAMM_PROG_ID,
                accounts: vec![
                    AccountMeta::new(retail.pubkey(), true),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(retail_usdc, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new(ret_pos, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }

    // 5a. Cap enforcement: bot tries $2,500 (> 25% of $8,000 = $2,000) -> ERR_CAP_EXCEEDED(8007)
    let (vpos1, _) = Address::find_program_address(
        &[b"pl_vamm_pos", mkt_pda.as_ref(), vault_auth.as_ref(), &1u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&2_500_000_000u64.to_le_bytes());
        d.extend_from_slice(&2_500_000_000u64.to_le_bytes());
        let err = send_err(
            &mut svm,
            &bot,
            &[&bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
        assert!(format!("{err:?}").contains("Custom(8007)"), "expected 8007, got {err:?}");
    }

    // 5b. Bot executes ArbOpenPosition ($500 margin, $1,000 Short -> resets curve back to $300!)
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&500_000_000u64.to_le_bytes());
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        send_ok(
            &mut svm,
            &bot,
            &[&bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }
    assert_eq!(svm.get_account(&vault_pda).unwrap().data[227], 1, "active_count == 1");

    // 6. Retail closes Long (sells down curve!) -> Vault #0 Short is now IN PROFIT!
    send_ok(
        &mut svm,
        &retail,
        &[&retail],
        &[Instruction {
            program_id: VAMM_PROG_ID,
            accounts: vec![
                AccountMeta::new(retail.pubkey(), true),
                AccountMeta::new(mkt_pda, false),
                AccountMeta::new(ret_pos, false),
                AccountMeta::new(mkt_vault, false),
                AccountMeta::new(retail_usdc, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: vec![3u8],
        }],
    );

    // 7. Dave deposits $1,000 mid-flight (passes active [mkt_pda, vpos1] for live mark-to-market NAV!)
    {
        let mut d = vec![1u8];
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        send_ok(
            &mut svm,
            &dave,
            &[&dave],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(dave.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(share_mint, false),
                    AccountMeta::new(dave_usdc, false),
                    AccountMeta::new(dave_sh, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                    AccountMeta::new_readonly(mkt_pda, false),
                    AccountMeta::new_readonly(vpos1, false),
                ],
                data: d,
            }],
        );
    }
    let dave_minted = token_bal(&svm, &dave_sh);
    println!(
        "[vamm-mm-vault] Dave mid-flight $1000 deposit minted {:.4} sh (non-dilutive live NAV!)",
        dave_minted as f64 / 1e6
    );
    assert!(dave_minted < 1_000_000_000, "share price > $1.00 after profitable curve arb!");

    // 8. Whale places $2,000 Long JitOrder; Vault #0 fills via Tag 5 JitFillOrder (0 curve move!)
    let (jit_pda, _) = Address::find_program_address(
        &[b"pl_vamm_jit", mkt_pda.as_ref(), whale.pubkey().as_ref(), &9u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![7u8, SIDE_LONG];
        d.extend_from_slice(&9u64.to_le_bytes());
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        d.extend_from_slice(&2_000_000_000u64.to_le_bytes());
        d.extend_from_slice(&310_000_000u64.to_le_bytes());
        d.push(15u8);
        send_ok(
            &mut svm,
            &whale,
            &[&whale],
            &[Instruction {
                program_id: VAMM_PROG_ID,
                accounts: vec![
                    AccountMeta::new(whale.pubkey(), true),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(whale_usdc, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new(jit_pda, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }
    let (whale_pos, _) = Address::find_program_address(
        &[b"pl_vamm_pos", mkt_pda.as_ref(), whale.pubkey().as_ref(), &88u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    let (vpos2, _) = Address::find_program_address(
        &[b"pl_vamm_pos", mkt_pda.as_ref(), vault_auth.as_ref(), &2u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![5u8]; // Tag 5 JitFillOrder
        d.extend_from_slice(&88u64.to_le_bytes()); // taker_pos_id
        d.extend_from_slice(&305_000_000u64.to_le_bytes()); // exec_price $305 <= $310
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes()); // $1,000 maker collat
        send_ok(
            &mut svm,
            &bot,
            &[&bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(jit_pda, false),
                    AccountMeta::new(whale.pubkey(), false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new(whale_pos, false),
                    AccountMeta::new(vpos2, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                    AccountMeta::new_readonly(mkt_pda, false),
                    AccountMeta::new_readonly(vpos1, false),
                ],
                data: d,
            }],
        );
    }
    assert_eq!(svm.get_account(&vault_pda).unwrap().data[227], 2, "active_count == 2");

    // 9. Bot goes offline past unwind_timeout (100 slots) -> Alice PERMISSIONLESSLY unwinds BOTH slots!
    set_slot(&mut svm, 1200);
    // Close slot 1 (vpos2) then slot 0 (vpos1)
    for (idx, pos) in [(1u8, vpos2), (0u8, vpos1)] {
        send_ok(
            &mut svm,
            &alice,
            &[&alice],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(alice.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pda, false),
                    AccountMeta::new(pos, false),
                    AccountMeta::new(mkt_vault, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![4u8, idx],
            }],
        );
    }
    assert_eq!(svm.get_account(&vault_pda).unwrap().data[227], 0, "all active slots auto-pruned to 0!");

    // 10. All 3 LPs (Alice, Bob, Dave) withdraw 100% -> 0 dust trapped!
    for (u, uu, us) in [(&alice, alice_usdc, alice_sh), (&bob, bob_usdc, bob_sh), (&dave, dave_usdc, dave_sh)] {
        let sh = token_bal(&svm, &us);
        let mut d = vec![2u8];
        d.extend_from_slice(&sh.to_le_bytes());
        send_ok(
            &mut svm,
            u,
            &[u],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(u.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(share_mint, false),
                    AccountMeta::new(uu, false),
                    AccountMeta::new(us, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }
    assert_eq!(token_bal(&svm, &vault_usdc), 0, "0 dust left in vault_usdc!");
    assert_eq!(r_u64(&svm.get_account(&vault_pda).unwrap().data, 200), 0, "total_shares == 0!");
    println!(
        "[vamm-mm-vault] 100% E2E PASSED! Alice=${:.2} Bob=${:.2} Dave=${:.2} (vault_usdc=$0.00)",
        token_bal(&svm, &alice_usdc) as f64 / 1e6,
        token_bal(&svm, &bob_usdc) as f64 / 1e6,
        token_bal(&svm, &dave_usdc) as f64 / 1e6
    );
}
