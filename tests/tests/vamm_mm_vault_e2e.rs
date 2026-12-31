//! Full 3-program LiteSVM integration & adversarial security test suite:
//! `pl_oracle.so` + `pl_vamm.so` (v3.6) + `pl_mm_vault.so` (v3.6)
//!
//! Proves end-to-end on real compiled sBPF v3 bytecode:
//! 1. Normal lifecycle: open deposits, `max_market_bps` cap (`8007`), strict 1x leverage cap (`8007`),
//!    dead `Tag 5` rejection (`8011`), closed-loop `ArbOpenPosition`, mid-flight non-dilutive deposit
//!    using `(mkt, pos, oracle)` triples, permissionless timeout unwind, 0-dust full exit.
//! 2. **Adversarial Exploit Test #1 (Flash-Loan Live-Mark NAV Sandwich):**
//!    Attacker dumps vAMM mark, deposits into Vault #0, bounces mark back, and withdraws —
//!    proves attacker loses strictly more than $0 AND existing LPs strictly gain!
//! 3. **Adversarial Exploit Test #2 (Liquidated-Position Permanent Vault Brick):**
//!    Attacker squeezes and liquidates Vault #0's active `pl-vamm` position (deleting its PDA) —
//!    proves `Deposit`, `Withdraw`, and immediate permissionless dead-slot pruning all succeed with 0 dust!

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

struct Env {
    svm: LiteSVM,
    bot: Keypair,
    usdc_mint: Address,
    oracle_pda: Address,
    mkt_pda: Address,
    mkt_vault: Address,
    vault_pda: Address,
    vault_auth: Address,
    vault_usdc: Address,
    share_mint: Address,
}

fn setup_env(depth_usdc: u64) -> Env {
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
    svm.airdrop(&payer.pubkey(), 20_000_000_000).unwrap();
    svm.airdrop(&bot.pubkey(), 20_000_000_000).unwrap();

    let usdc_mint = Address::new_unique();
    create_spl_mint(&mut svm, usdc_mint, 6);
    set_slot(&mut svm, 1000);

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
        d.extend_from_slice(&depth_usdc.to_le_bytes());
        d.extend_from_slice(&3u64.to_le_bytes());
        d.extend_from_slice(&1000u64.to_le_bytes());
        d.extend_from_slice(&15u64.to_le_bytes());
        d.extend_from_slice(&2u64.to_le_bytes());
        d.extend_from_slice(&100u64.to_le_bytes());
        d.extend_from_slice(&2000u64.to_le_bytes()); // 20% max impact for testing extreme moves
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

    svm.airdrop(&vault_auth, 1_000_000_000).unwrap();

    {
        let mut d = vec![0u8];
        d.extend_from_slice(VAMM_PROG_ID.as_ref());
        d.extend_from_slice(bot.pubkey().as_ref());
        d.push(0u8);
        d.extend_from_slice(&1_000_000u64.to_le_bytes());
        d.extend_from_slice(&2500u64.to_le_bytes()); // 25% max/market
        d.extend_from_slice(&2000u64.to_le_bytes()); // 20% min liquid
        d.extend_from_slice(&100u64.to_le_bytes());  // 100-slot unwind timeout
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

    Env {
        svm,
        bot,
        usdc_mint,
        oracle_pda,
        mkt_pda,
        mkt_vault,
        vault_pda,
        vault_auth,
        vault_usdc,
        share_mint,
    }
}

fn ix_vault_deposit(env: &Env, user: Address, user_usdc: Address, user_sh: Address, amt: u64, active: &[(Address, Address, Address)]) -> Instruction {
    let mut d = vec![1u8];
    d.extend_from_slice(&amt.to_le_bytes());
    let mut accts = vec![
        AccountMeta::new_readonly(user, true),
        AccountMeta::new(env.vault_pda, false),
        AccountMeta::new_readonly(env.vault_auth, false),
        AccountMeta::new(env.vault_usdc, false),
        AccountMeta::new(env.share_mint, false),
        AccountMeta::new(user_usdc, false),
        AccountMeta::new(user_sh, false),
        AccountMeta::new_readonly(TOKEN_PROG, false),
    ];
    for (m, p, o) in active {
        accts.push(AccountMeta::new_readonly(*m, false));
        accts.push(AccountMeta::new_readonly(*p, false));
        accts.push(AccountMeta::new_readonly(*o, false));
    }
    Instruction { program_id: VAULT_PROG_ID, accounts: accts, data: d }
}

fn ix_vault_withdraw(env: &Env, user: Address, user_usdc: Address, user_sh: Address, shares: u64, active: &[(Address, Address, Address)]) -> Instruction {
    let mut d = vec![2u8];
    d.extend_from_slice(&shares.to_le_bytes());
    let mut accts = vec![
        AccountMeta::new_readonly(user, true),
        AccountMeta::new(env.vault_pda, false),
        AccountMeta::new_readonly(env.vault_auth, false),
        AccountMeta::new(env.vault_usdc, false),
        AccountMeta::new(env.share_mint, false),
        AccountMeta::new(user_usdc, false),
        AccountMeta::new(user_sh, false),
        AccountMeta::new_readonly(TOKEN_PROG, false),
    ];
    for (m, p, o) in active {
        accts.push(AccountMeta::new_readonly(*m, false));
        accts.push(AccountMeta::new_readonly(*p, false));
        accts.push(AccountMeta::new_readonly(*o, false));
    }
    Instruction { program_id: VAULT_PROG_ID, accounts: accts, data: d }
}

fn ix_vamm_open(env: &Env, owner: Address, owner_usdc: Address, side: u8, pos_id: u64, collat: u64, notional: u64) -> (Address, Instruction) {
    let (pos, _) = Address::find_program_address(
        &[b"pl_vamm_pos", env.mkt_pda.as_ref(), owner.as_ref(), &pos_id.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    let mut d = vec![2u8, side];
    d.extend_from_slice(&pos_id.to_le_bytes());
    d.extend_from_slice(&collat.to_le_bytes());
    d.extend_from_slice(&notional.to_le_bytes());
    (
        pos,
        Instruction {
            program_id: VAMM_PROG_ID,
            accounts: vec![
                AccountMeta::new(owner, true),
                AccountMeta::new(env.mkt_pda, false),
                AccountMeta::new(owner_usdc, false),
                AccountMeta::new(env.mkt_vault, false),
                AccountMeta::new(pos, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: d,
        },
    )
}

fn ix_vamm_close(env: &Env, owner: Address, owner_usdc: Address, pos: Address) -> Instruction {
    Instruction {
        program_id: VAMM_PROG_ID,
        accounts: vec![
            AccountMeta::new(owner, true),
            AccountMeta::new(env.mkt_pda, false),
            AccountMeta::new(pos, false),
            AccountMeta::new(env.mkt_vault, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![3u8],
    }
}

#[test]
fn vamm_open_mm_vault_full_e2e() {
    let mut env = setup_env(50_000_000_000);
    let alice = Keypair::new();
    let bob = Keypair::new();
    let dave = Keypair::new();
    let retail = Keypair::new();
    for kp in [&alice, &bob, &dave, &retail] {
        env.svm.airdrop(&kp.pubkey(), 20_000_000_000).unwrap();
    }
    let alice_usdc = Address::new_unique();
    let bob_usdc = Address::new_unique();
    let dave_usdc = Address::new_unique();
    let retail_usdc = Address::new_unique();
    create_spl_token_acc(&mut env.svm, alice_usdc, env.usdc_mint, alice.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, bob_usdc, env.usdc_mint, bob.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, dave_usdc, env.usdc_mint, dave.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, retail_usdc, env.usdc_mint, retail.pubkey(), 10_000_000_000);

    let alice_sh = Address::new_unique();
    let bob_sh = Address::new_unique();
    let dave_sh = Address::new_unique();
    create_spl_token_acc(&mut env.svm, alice_sh, env.share_mint, alice.pubkey(), 0);
    create_spl_token_acc(&mut env.svm, bob_sh, env.share_mint, bob.pubkey(), 0);
    create_spl_token_acc(&mut env.svm, dave_sh, env.share_mint, dave.pubkey(), 0);

    // 1. Alice + Bob deposit $4,000 each -> NAV = $8,000
    for (u, uu, us, amt) in [(&alice, alice_usdc, alice_sh, 4_000_000_000u64), (&bob, bob_usdc, bob_sh, 4_000_000_000u64)] {
        let ix = ix_vault_deposit(&env, u.pubkey(), uu, us, amt, &[]);
        send_ok(&mut env.svm, u, &[u], &[ix]);
    }
    assert_eq!(token_bal(&env.svm, &env.vault_usdc), 8_000_000_000);

    // 2. Dead Tag 5 JitFillOrder must reject with ERR_UNKNOWN_TAG(8011)
    {
        let err = send_err(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![AccountMeta::new_readonly(env.bot.pubkey(), true)],
                data: vec![5u8, 0u8],
            }],
        );
        assert!(format!("{err:?}").contains("Custom(8011)"), "expected 8011, got {err:?}");
    }

    // 3. Retail pushes vAMM curve UP ($1,000 2x Long)
    let (ret_pos, open_ix) = ix_vamm_open(&env, retail.pubkey(), retail_usdc, SIDE_LONG, 1, 500_000_000, 1_000_000_000);
    send_ok(&mut env.svm, &retail, &[&retail], &[open_ix]);

    // 4a. Strict 1x leverage enforcement: 2x ($500 collat, $1,000 notional) -> ERR_CAP_EXCEEDED(8007)
    let (vpos1, _) = Address::find_program_address(
        &[b"pl_vamm_pos", env.mkt_pda.as_ref(), env.vault_auth.as_ref(), &1u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&500_000_000u64.to_le_bytes());
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        let err = send_err(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(env.bot.pubkey(), true),
                    AccountMeta::new(env.vault_pda, false),
                    AccountMeta::new(env.vault_auth, false),
                    AccountMeta::new(env.vault_usdc, false),
                    AccountMeta::new(env.mkt_pda, false),
                    AccountMeta::new(env.mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
        assert!(format!("{err:?}").contains("Custom(8007)"), "expected 8007 on >1x, got {err:?}");
    }

    // 4b. Per-market cap enforcement: $2,500 (>25% of $8,000) -> ERR_CAP_EXCEEDED(8007)
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&2_500_000_000u64.to_le_bytes());
        d.extend_from_slice(&2_500_000_000u64.to_le_bytes());
        let err = send_err(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(env.bot.pubkey(), true),
                    AccountMeta::new(env.vault_pda, false),
                    AccountMeta::new(env.vault_auth, false),
                    AccountMeta::new(env.vault_usdc, false),
                    AccountMeta::new(env.mkt_pda, false),
                    AccountMeta::new(env.mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
        assert!(format!("{err:?}").contains("Custom(8007)"), "expected 8007 on cap, got {err:?}");
    }

    // 4c. Bot opens strict 1x Short ($1,000 collat, $1,000 notional) -> resets curve back to $300!
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        d.extend_from_slice(&1_000_000_000u64.to_le_bytes());
        send_ok(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(env.bot.pubkey(), true),
                    AccountMeta::new(env.vault_pda, false),
                    AccountMeta::new(env.vault_auth, false),
                    AccountMeta::new(env.vault_usdc, false),
                    AccountMeta::new(env.mkt_pda, false),
                    AccountMeta::new(env.mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }
    assert_eq!(env.svm.get_account(&env.vault_pda).unwrap().data[227], 1);

    // 5. Retail closes Long -> Vault Short is in profit -> Dave deposits $1,000 with (mkt, pos, oracle) triple!
    let close_ix = ix_vamm_close(&env, retail.pubkey(), retail_usdc, ret_pos);
    send_ok(&mut env.svm, &retail, &[&retail], &[close_ix]);

    let dave_dep = ix_vault_deposit(&env, dave.pubkey(), dave_usdc, dave_sh, 1_000_000_000, &[(env.mkt_pda, vpos1, env.oracle_pda)]);
    send_ok(&mut env.svm, &dave, &[&dave], &[dave_dep]);
    let dave_minted = token_bal(&env.svm, &dave_sh);
    assert!(dave_minted < 1_000_000_000, "share price > $1.00 after profitable curve arb!");

    // 6. Permissionless timeout unwind by Alice
    set_slot(&mut env.svm, 1200);
    send_ok(
        &mut env.svm,
        &alice,
        &[&alice],
        &[Instruction {
            program_id: VAULT_PROG_ID,
            accounts: vec![
                AccountMeta::new_readonly(alice.pubkey(), true),
                AccountMeta::new(env.vault_pda, false),
                AccountMeta::new(env.vault_auth, false),
                AccountMeta::new(env.vault_usdc, false),
                AccountMeta::new(env.mkt_pda, false),
                AccountMeta::new(vpos1, false),
                AccountMeta::new(env.mkt_vault, false),
                AccountMeta::new_readonly(VAMM_PROG_ID, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: vec![4u8, 0u8],
        }],
    );
    assert_eq!(env.svm.get_account(&env.vault_pda).unwrap().data[227], 0);

    // 7. All 3 LPs withdraw 100% when flat -> 0% fee, 0 dust!
    for (u, uu, us) in [(&alice, alice_usdc, alice_sh), (&bob, bob_usdc, bob_sh), (&dave, dave_usdc, dave_sh)] {
        let sh = token_bal(&env.svm, &us);
        let ix = ix_vault_withdraw(&env, u.pubkey(), uu, us, sh, &[]);
        send_ok(&mut env.svm, u, &[u], &[ix]);
    }
    assert_eq!(token_bal(&env.svm, &env.vault_usdc), 0);
    assert_eq!(r_u64(&env.svm.get_account(&env.vault_pda).unwrap().data, 200), 0);
}

#[test]
fn exploit_flash_loan_nav_sandwich_loses_money() {
    let mut env = setup_env(50_000_000_000);
    let alice = Keypair::new();
    let attacker = Keypair::new();
    env.svm.airdrop(&alice.pubkey(), 20_000_000_000).unwrap();
    env.svm.airdrop(&attacker.pubkey(), 20_000_000_000).unwrap();

    let alice_usdc = Address::new_unique();
    let alice_sh = Address::new_unique();
    let att_usdc = Address::new_unique();
    let att_sh = Address::new_unique();
    create_spl_token_acc(&mut env.svm, alice_usdc, env.usdc_mint, alice.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, alice_sh, env.share_mint, alice.pubkey(), 0);
    let att_start: u64 = 100_000_000_000; // $100,000 flash-loan capital
    create_spl_token_acc(&mut env.svm, att_usdc, env.usdc_mint, attacker.pubkey(), att_start);
    create_spl_token_acc(&mut env.svm, att_sh, env.share_mint, attacker.pubkey(), 0);

    // Honest LP Alice deposits $10,000
    let ix = ix_vault_deposit(&env, alice.pubkey(), alice_usdc, alice_sh, 10_000_000_000, &[]);
    send_ok(&mut env.svm, &alice, &[&alice], &[ix]);

    // Bot opens $2,000 1x Long on pl-vamm (20% of vault NAV)
    let (vpos1, _) = Address::find_program_address(
        &[b"pl_vamm_pos", env.mkt_pda.as_ref(), env.vault_auth.as_ref(), &1u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![3u8, SIDE_LONG];
        d.extend_from_slice(&2_000_000_000u64.to_le_bytes());
        d.extend_from_slice(&2_000_000_000u64.to_le_bytes());
        send_ok(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(env.bot.pubkey(), true),
                    AccountMeta::new(env.vault_pda, false),
                    AccountMeta::new(env.vault_auth, false),
                    AccountMeta::new(env.vault_usdc, false),
                    AccountMeta::new(env.mkt_pda, false),
                    AccountMeta::new(env.mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }

    let active = [(env.mkt_pda, vpos1, env.oracle_pda)];

    // ATTACK VECTOR A (Dump -> Deposit -> Bounce -> Withdraw):
    // 1. Attacker opens $4,000 Short to dump vAMM mark ~15% below oracle
    let (att_short, open_short) = ix_vamm_open(&env, attacker.pubkey(), att_usdc, SIDE_SHORT, 1, 2_000_000_000, 4_000_000_000);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[open_short]);
    // 2. Attacker deposits $10,000 into Vault #0 trying to buy discounted shares
    let dep_ix = ix_vault_deposit(&env, attacker.pubkey(), att_usdc, att_sh, 10_000_000_000, &active);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[dep_ix]);
    let att_minted = token_bal(&env.svm, &att_sh);
    // 3. Attacker closes Short (vAMM mark bounces back UP!)
    let close_short = ix_vamm_close(&env, attacker.pubkey(), att_usdc, att_short);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[close_short]);
    // 4. Attacker immediately withdraws all shares
    let wd_ix = ix_vault_withdraw(&env, attacker.pubkey(), att_usdc, att_sh, att_minted, &active);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[wd_ix]);

    let att_after_a = token_bal(&env.svm, &att_usdc);
    println!(
        "[EXPLOIT A: Dump->Deposit->Bounce->Withdraw] attacker start=${:.2} after=${:.2} net={:+.2}",
        att_start as f64 / 1e6,
        att_after_a as f64 / 1e6,
        (att_after_a as i64 - att_start as i64) as f64 / 1e6
    );
    assert!(att_after_a < att_start, "Dump->Deposit sandwich MUST lose money!");

    // ATTACK VECTOR B (Deposit -> Pump -> Withdraw -> Dump):
    env.svm.expire_blockhash();
    let att_before_b = att_after_a;
    let dep_ix2 = ix_vault_deposit(&env, attacker.pubkey(), att_usdc, att_sh, 10_000_000_000, &active);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[dep_ix2]);
    let att_minted2 = token_bal(&env.svm, &att_sh);
    let (att_long, open_long) = ix_vamm_open(&env, attacker.pubkey(), att_usdc, SIDE_LONG, 2, 2_000_000_000, 4_000_000_000);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[open_long]);
    let wd_ix2 = ix_vault_withdraw(&env, attacker.pubkey(), att_usdc, att_sh, att_minted2, &active);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[wd_ix2]);
    let close_long = ix_vamm_close(&env, attacker.pubkey(), att_usdc, att_long);
    send_ok(&mut env.svm, &attacker, &[&attacker], &[close_long]);

    let att_after_b = token_bal(&env.svm, &att_usdc);
    println!(
        "[EXPLOIT B: Deposit->Pump->Withdraw->Dump] attacker before=${:.2} after=${:.2} net={:+.2}",
        att_before_b as f64 / 1e6,
        att_after_b as f64 / 1e6,
        (att_after_b as i64 - att_before_b as i64) as f64 / 1e6
    );
    assert!(att_after_b < att_before_b, "Deposit->Pump sandwich MUST lose money!");

    // Verify honest LP Alice STRICTLY PROFITED from the attacker's failed sandwiches!
    send_ok(
        &mut env.svm,
        &env.bot,
        &[&env.bot],
        &[Instruction {
            program_id: VAULT_PROG_ID,
            accounts: vec![
                AccountMeta::new_readonly(env.bot.pubkey(), true),
                AccountMeta::new(env.vault_pda, false),
                AccountMeta::new(env.vault_auth, false),
                AccountMeta::new(env.vault_usdc, false),
                AccountMeta::new(env.mkt_pda, false),
                AccountMeta::new(vpos1, false),
                AccountMeta::new(env.mkt_vault, false),
                AccountMeta::new_readonly(VAMM_PROG_ID, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: vec![4u8, 0u8],
        }],
    );
    let alice_wd = ix_vault_withdraw(&env, alice.pubkey(), alice_usdc, alice_sh, token_bal(&env.svm, &alice_sh), &[]);
    send_ok(&mut env.svm, &alice, &[&alice], &[alice_wd]);
    let alice_final = token_bal(&env.svm, &alice_usdc);
    println!("[HONEST LP] Alice started $10,000.00 -> exited ${:.2} (earned attacker's exit fees!)", alice_final as f64 / 1e6);
    assert!(alice_final > 10_000_000_000, "Honest LP must strictly profit from blocked sandwiches!");
}

#[test]
fn exploit_liquidated_position_cannot_brick_vault() {
    // Thin $5,000 depth market so a whale can pump it +100% and liquidate Vault's Short!
    let mut env = setup_env(5_000_000_000);
    let alice = Keypair::new();
    let bob = Keypair::new();
    let whale = Keypair::new();
    for kp in [&alice, &bob, &whale] {
        env.svm.airdrop(&kp.pubkey(), 20_000_000_000).unwrap();
    }

    let alice_usdc = Address::new_unique();
    let alice_sh = Address::new_unique();
    let bob_usdc = Address::new_unique();
    let bob_sh = Address::new_unique();
    let whale_usdc = Address::new_unique();
    create_spl_token_acc(&mut env.svm, alice_usdc, env.usdc_mint, alice.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, alice_sh, env.share_mint, alice.pubkey(), 0);
    create_spl_token_acc(&mut env.svm, bob_usdc, env.usdc_mint, bob.pubkey(), 10_000_000_000);
    create_spl_token_acc(&mut env.svm, bob_sh, env.share_mint, bob.pubkey(), 0);
    create_spl_token_acc(&mut env.svm, whale_usdc, env.usdc_mint, whale.pubkey(), 50_000_000_000);

    // 1. Alice deposits $10,000
    let ix = ix_vault_deposit(&env, alice.pubkey(), alice_usdc, alice_sh, 10_000_000_000, &[]);
    send_ok(&mut env.svm, &alice, &[&alice], &[ix]);

    // 2. Bot opens $500 1x Short on thin market
    let (vpos1, _) = Address::find_program_address(
        &[b"pl_vamm_pos", env.mkt_pda.as_ref(), env.vault_auth.as_ref(), &1u64.to_le_bytes()],
        &VAMM_PROG_ID,
    );
    {
        let mut d = vec![3u8, SIDE_SHORT];
        d.extend_from_slice(&500_000_000u64.to_le_bytes());
        d.extend_from_slice(&500_000_000u64.to_le_bytes());
        send_ok(
            &mut env.svm,
            &env.bot,
            &[&env.bot],
            &[Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new_readonly(env.bot.pubkey(), true),
                    AccountMeta::new(env.vault_pda, false),
                    AccountMeta::new(env.vault_auth, false),
                    AccountMeta::new(env.vault_usdc, false),
                    AccountMeta::new(env.mkt_pda, false),
                    AccountMeta::new(env.mkt_vault, false),
                    AccountMeta::new(vpos1, false),
                    AccountMeta::new_readonly(VAMM_PROG_ID, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: d,
            }],
        );
    }

    // 3. Whale squeezes the thin market up >100% across multiple Longs and LIQUIDATES Vault's Short!
    for i in 1u64..=8 {
        let (_, open_ix) = ix_vamm_open(&env, whale.pubkey(), whale_usdc, SIDE_LONG, i, 400_000_000, 400_000_000);
        send_ok(&mut env.svm, &whale, &[&whale], &[open_ix]);
    }
    send_ok(
        &mut env.svm,
        &whale,
        &[&whale],
        &[Instruction {
            program_id: VAMM_PROG_ID,
            accounts: vec![
                AccountMeta::new(whale.pubkey(), true),
                AccountMeta::new(env.mkt_pda, false),
                AccountMeta::new(vpos1, false),
                AccountMeta::new(env.mkt_vault, false),
                AccountMeta::new(whale_usdc, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: vec![5u8], // Tag 5 Liquidate!
        }],
    );

    // Confirm vpos1 is completely closed/deleted on-chain!
    let pos_acc = env.svm.get_account(&vpos1);
    assert!(pos_acc.is_none() || pos_acc.unwrap().data.is_empty(), "vpos1 must be deleted after liquidation!");

    // 4. CRITICAL PROOF: Vault is NOT BRICKED! Bob can Deposit, Alice can Withdraw, and Alice can IMMEDIATELY prune!
    let active = [(env.mkt_pda, vpos1, env.oracle_pda)];
    let bob_dep = ix_vault_deposit(&env, bob.pubkey(), bob_usdc, bob_sh, 1_000_000_000, &active);
    send_ok(&mut env.svm, &bob, &[&bob], &[bob_dep]);

    // Alice withdraws half her shares while dead slot is still present (0% exit fee since live_active == 0!)
    let half = token_bal(&env.svm, &alice_sh) / 2;
    let alice_wd1 = ix_vault_withdraw(&env, alice.pubkey(), alice_usdc, alice_sh, half, &active);
    send_ok(&mut env.svm, &alice, &[&alice], &[alice_wd1]);

    // Alice permissionlessly prunes dead slot IMMEDIATELY (same slot 1000, NO timeout wait!)
    send_ok(
        &mut env.svm,
        &alice,
        &[&alice],
        &[Instruction {
            program_id: VAULT_PROG_ID,
            accounts: vec![
                AccountMeta::new_readonly(alice.pubkey(), true),
                AccountMeta::new(env.vault_pda, false),
                AccountMeta::new(env.vault_auth, false),
                AccountMeta::new(env.vault_usdc, false),
                AccountMeta::new(env.mkt_pda, false),
                AccountMeta::new(vpos1, false),
                AccountMeta::new(env.mkt_vault, false),
                AccountMeta::new_readonly(VAMM_PROG_ID, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: vec![4u8, 0u8],
        }],
    );
    assert_eq!(env.svm.get_account(&env.vault_pda).unwrap().data[227], 0, "dead slot cleanly pruned!");

    // Both Alice and Bob withdraw 100% -> 0 dust left!
    for (u, uu, us) in [(&alice, alice_usdc, alice_sh), (&bob, bob_usdc, bob_sh)] {
        let sh = token_bal(&env.svm, &us);
        let ix = ix_vault_withdraw(&env, u.pubkey(), uu, us, sh, &[]);
        send_ok(&mut env.svm, u, &[u], &[ix]);
    }
    assert_eq!(token_bal(&env.svm, &env.vault_usdc), 0, "0 dust left after liquidation recovery!");
    println!("[EXPLOIT C: Liquidated-Position Brick] BLOCKED! Vault remained 100% live, pruned slot & exited with 0 dust!");
}
