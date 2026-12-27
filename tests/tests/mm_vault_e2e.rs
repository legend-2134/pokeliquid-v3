//! Full 3-program LiteSVM integration test:
//! `pl_oracle.so` + `pl_pools.so` + `pl_mm_vault.so`
//!
//! Proves end-to-end:
//! 1. Anyone can deposit USDC into `pl-mm-vault` and receive SPL `mm_shares`.
//! 2. `bot_authority` enforces exposure caps & liquid reserves, and deploys USDC closed-loop into
//!    `pl-pools` to JIT-match a retail trader's Long deposit.
//! 3. Live mark-to-market NAV tracks `pl-pools` PnL across ticks so mid-flight deposits by a new LP
//!    (Dave) are 100% non-dilutive.
//! 4. When `bot_authority` goes offline past `unwind_timeout_slots`, ANY user can permissionlessly
//!    unwind vault shares back to `vault_usdc`.
//! 5. All LPs (Alice, Bob, Dave) exit with exact pro-rata PnL and 0 dust trapped (`shares == 0`,
//!    `vault_usdc == 0`).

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
const TOKEN_PROG: Address = Address::new_from_array([
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133, 237,
    95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
]);
const IX_SYSVAR: Address = Address::new_from_array([
    6, 167, 213, 23, 24, 123, 209, 102, 53, 218, 212, 4, 85, 253, 194, 192, 193, 36, 198, 143, 33,
    86, 117, 165, 219, 186, 203, 95, 8, 0, 0, 0,
]);
const ED25519_PROG: Address = Address::new_from_array([
    3, 125, 70, 214, 124, 147, 251, 190, 18, 249, 66, 143, 131, 141, 64, 255, 5, 112, 116, 73, 39,
    244, 138, 100, 252, 202, 112, 68, 128, 0, 0, 0,
]);

const ORACLE_PROG_ID: Address = Address::new_from_array([0xA1; 32]);
const POOLS_PROG_ID: Address = Address::new_from_array([0xB2; 32]);
const VAULT_PROG_ID: Address = Address::new_from_array([0xC3; 32]);

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn token_bal(svm: &LiteSVM, acc: &Address) -> u64 {
    let a = svm.get_account(acc).expect("token acc");
    r_u64(&a.data, 64)
}

fn create_spl_mint(svm: &mut LiteSVM, mint: Address, decimals: u8) {
    let mut data = vec![0u8; 82];
    data[44] = decimals;
    data[45] = 1;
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

fn create_spl_token_acc(svm: &mut LiteSVM, acct: Address, mint: Address, owner: Address, amt: u64) {
    let mut data = vec![0u8; 165];
    data[0..32].copy_from_slice(mint.as_ref());
    data[32..64].copy_from_slice(owner.as_ref());
    data[64..72].copy_from_slice(&amt.to_le_bytes());
    data[108] = 1;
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

fn ix_ed25519_attest(sk: &SigningKey, mid: &[u8; 32], raw_price: u64, next_seq: u64) -> Instruction {
    let mut msg = [0u8; 56];
    msg[0..8].copy_from_slice(b"PLORCL01");
    msg[8..40].copy_from_slice(mid);
    msg[40..48].copy_from_slice(&raw_price.to_le_bytes());
    msg[48..56].copy_from_slice(&next_seq.to_le_bytes());
    let pk = sk.verifying_key().to_bytes();
    let sig = sk.sign(&msg).to_bytes();
    let mut d = Vec::with_capacity(112 + 56);
    d.push(1u8);
    d.push(0u8);
    d.extend_from_slice(&48u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&16u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&112u16.to_le_bytes());
    d.extend_from_slice(&56u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&pk);
    d.extend_from_slice(&sig);
    d.extend_from_slice(&msg);
    Instruction {
        program_id: ED25519_PROG,
        accounts: vec![],
        data: d,
    }
}

#[test]
fn test_open_mm_vault_full_jit_lifecycle_and_permissionless_unwind() {
    let mut svm = LiteSVM::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    svm.add_program(
        ORACLE_PROG_ID,
        &std::fs::read(root.join("programs/pl-oracle/target/deploy/pl_oracle.so")).unwrap(),
    )
    .unwrap();
    svm.add_program(
        POOLS_PROG_ID,
        &std::fs::read(root.join("programs/pl-pools/target/deploy/pl_pools.so")).unwrap(),
    )
    .unwrap();
    svm.add_program(
        VAULT_PROG_ID,
        &std::fs::read(root.join("programs/pl-mm-vault/target/deploy/pl_mm_vault.so")).unwrap(),
    )
    .unwrap();
    set_slot(&mut svm, 1000);

    let admin_payer = Keypair::new();
    let bot = Keypair::new();
    let alice = Keypair::new();
    let bob = Keypair::new();
    let charlie = Keypair::new();
    let dave = Keypair::new();
    for kp in [&admin_payer, &bot, &alice, &bob, &charlie, &dave] {
        svm.airdrop(&kp.pubkey(), 10_000_000_000).unwrap();
    }

    let usdc_mint = Address::new_unique();
    create_spl_mint(&mut svm, usdc_mint, 6);

    // 1. Setup Oracle + 2x Pool on Charizard ($300.00)
    let att_sk = SigningKey::from_bytes(&[77u8; 32]);
    let market_id = [0x15u8; 32];
    let (oracle_pda, _) =
        Address::find_program_address(&[b"pl_oracle", &market_id], &ORACLE_PROG_ID);

    let mut init_o = vec![0u8];
    init_o.extend_from_slice(&market_id);
    init_o.extend_from_slice(&att_sk.verifying_key().to_bytes());
    init_o.extend_from_slice(&5u64.to_le_bytes()); // min_obs_slots
    init_o.extend_from_slice(&2000u64.to_le_bytes()); // max_step_bps 20%
    init_o.extend_from_slice(&10_000u64.to_le_bytes()); // ewma_alpha 100% for crisp math
    init_o.extend_from_slice(&500u64.to_le_bytes());
    init_o.extend_from_slice(&5000u64.to_le_bytes());
    init_o.extend_from_slice(&300_000_000u64.to_le_bytes()); // $300
    init_o.push(1u8); // Ed25519
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(admin_payer.pubkey(), true),
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
            ],
            data: init_o,
        }],
    );

    let (pool_pda, _) =
        Address::find_program_address(&[b"pl_pool", oracle_pda.as_ref(), &[2u8]], &POOLS_PROG_ID);
    let (pool_vault, _) =
        Address::find_program_address(&[b"pl_vault", pool_pda.as_ref()], &POOLS_PROG_ID);
    let (long_mint, _) =
        Address::find_program_address(&[b"pl_long_mint", pool_pda.as_ref()], &POOLS_PROG_ID);
    let (short_mint, _) =
        Address::find_program_address(&[b"pl_short_mint", pool_pda.as_ref()], &POOLS_PROG_ID);
    let (long_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool_pda.as_ref(), &[0u8]], &POOLS_PROG_ID);
    let (short_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool_pda.as_ref(), &[1u8]], &POOLS_PROG_ID);

    let mut init_p = vec![0u8];
    init_p.extend_from_slice(ORACLE_PROG_ID.as_ref());
    init_p.extend_from_slice(&2u64.to_le_bytes()); // 2x
    init_p.extend_from_slice(&2000u64.to_le_bytes()); // 20% max move
    init_p.extend_from_slice(&0u64.to_le_bytes()); // 0 funding for crisp PnL math
    init_p.extend_from_slice(&0u64.to_le_bytes());
    init_p.extend_from_slice(&0u64.to_le_bytes()); // 0% fee for crisp math
    init_p.extend_from_slice(&1_000_000u64.to_le_bytes());
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[Instruction {
            program_id: POOLS_PROG_ID,
            accounts: vec![
                AccountMeta::new(admin_payer.pubkey(), true),
                AccountMeta::new_readonly(oracle_pda, false),
                AccountMeta::new_readonly(usdc_mint, false),
                AccountMeta::new(pool_pda, false),
                AccountMeta::new(pool_vault, false),
                AccountMeta::new(long_mint, false),
                AccountMeta::new(short_mint, false),
                AccountMeta::new(long_escrow, false),
                AccountMeta::new(short_escrow, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: init_p,
        }],
    );

    // 2. Init Open JIT MM Vault (max_pool = 30%, min_liquid = 20%, unwind_timeout = 100 slots)
    let vid = 0u8;
    let (vault_pda, _) = Address::find_program_address(
        &[b"pl_mm_vault", POOLS_PROG_ID.as_ref(), usdc_mint.as_ref(), &[vid]],
        &VAULT_PROG_ID,
    );
    let (vault_auth, _) =
        Address::find_program_address(&[b"pl_mm_auth", vault_pda.as_ref()], &VAULT_PROG_ID);
    let (vault_usdc, _) =
        Address::find_program_address(&[b"pl_mm_usdc", vault_pda.as_ref()], &VAULT_PROG_ID);
    let (share_mint, _) =
        Address::find_program_address(&[b"pl_mm_shares", vault_pda.as_ref()], &VAULT_PROG_ID);
    let (v_long_pos, _) = Address::find_program_address(
        &[b"pl_mm_pos", vault_pda.as_ref(), pool_pda.as_ref(), &[0u8]],
        &VAULT_PROG_ID,
    );
    let (v_short_pos, _) = Address::find_program_address(
        &[b"pl_mm_pos", vault_pda.as_ref(), pool_pda.as_ref(), &[1u8]],
        &VAULT_PROG_ID,
    );

    let mut init_v = vec![0u8];
    init_v.extend_from_slice(POOLS_PROG_ID.as_ref());
    init_v.extend_from_slice(bot.pubkey().as_ref());
    init_v.push(vid);
    init_v.extend_from_slice(&1_000_000u64.to_le_bytes()); // min_first $1
    init_v.extend_from_slice(&3000u64.to_le_bytes()); // max_pool 30%
    init_v.extend_from_slice(&2000u64.to_le_bytes()); // min_liquid 20%
    init_v.extend_from_slice(&100u64.to_le_bytes()); // unwind_timeout 100 slots
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[
            Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new(admin_payer.pubkey(), true),
                    AccountMeta::new_readonly(usdc_mint, false),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(share_mint, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: init_v,
            },
            Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new(admin_payer.pubkey(), true),
                    AccountMeta::new_readonly(vault_pda, false),
                    AccountMeta::new_readonly(vault_auth, false),
                    AccountMeta::new_readonly(pool_pda, false),
                    AccountMeta::new_readonly(long_mint, false),
                    AccountMeta::new_readonly(short_mint, false),
                    AccountMeta::new(v_long_pos, false),
                    AccountMeta::new(v_short_pos, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![3u8], // InitPosAccounts
            },
        ],
    );

    // 3. Alice ($500) & Bob ($500) permissionlessly deposit into MM Vault -> $1,000 NAV
    let alice_usdc = Address::new_unique();
    let alice_sh = Address::new_unique();
    let bob_usdc = Address::new_unique();
    let bob_sh = Address::new_unique();
    let dave_usdc = Address::new_unique();
    let dave_sh = Address::new_unique();
    let charlie_usdc = Address::new_unique();
    let charlie_long = Address::new_unique();
    create_spl_token_acc(&mut svm, alice_usdc, usdc_mint, alice.pubkey(), 500_000_000);
    create_spl_token_acc(&mut svm, alice_sh, share_mint, alice.pubkey(), 0);
    create_spl_token_acc(&mut svm, bob_usdc, usdc_mint, bob.pubkey(), 500_000_000);
    create_spl_token_acc(&mut svm, bob_sh, share_mint, bob.pubkey(), 0);
    create_spl_token_acc(&mut svm, dave_usdc, usdc_mint, dave.pubkey(), 260_000_000);
    create_spl_token_acc(&mut svm, dave_sh, share_mint, dave.pubkey(), 0);
    create_spl_token_acc(&mut svm, charlie_usdc, usdc_mint, charlie.pubkey(), 200_000_000);
    create_spl_token_acc(&mut svm, charlie_long, long_mint, charlie.pubkey(), 0);

    let dep_ix = |user: Address, u_usdc: Address, u_sh: Address, amt: u64, active_pool: bool| {
        let mut d = vec![1u8];
        d.extend_from_slice(&amt.to_le_bytes());
        let mut accounts = vec![
            AccountMeta::new_readonly(user, true),
            AccountMeta::new(vault_pda, false),
            AccountMeta::new_readonly(vault_auth, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(share_mint, false),
            AccountMeta::new(u_usdc, false),
            AccountMeta::new(u_sh, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ];
        if active_pool {
            accounts.push(AccountMeta::new_readonly(pool_pda, false));
            accounts.push(AccountMeta::new_readonly(v_long_pos, false));
            accounts.push(AccountMeta::new_readonly(v_short_pos, false));
        }
        Instruction {
            program_id: VAULT_PROG_ID,
            accounts,
            data: d,
        }
    };

    send_ok(&mut svm, &alice, &[&alice], &[dep_ix(alice.pubkey(), alice_usdc, alice_sh, 500_000_000, false)]);
    send_ok(&mut svm, &bob, &[&bob], &[dep_ix(bob.pubkey(), bob_usdc, bob_sh, 500_000_000, false)]);
    assert_eq!(token_bal(&svm, &vault_usdc), 1_000_000_000);
    assert_eq!(token_bal(&svm, &alice_sh), 500_000_000);
    assert_eq!(token_bal(&svm, &bob_sh), 500_000_000);

    // 4. Retail Charlie commits $200 Long on pl-pools
    let c_cid = 1u64;
    let (c_commit, _) = Address::find_program_address(
        &[b"pl_commit", pool_pda.as_ref(), charlie.pubkey().as_ref(), &c_cid.to_le_bytes()],
        &POOLS_PROG_ID,
    );
    let mut c_dep = vec![2u8, 0u8];
    c_dep.extend_from_slice(&c_cid.to_le_bytes());
    c_dep.extend_from_slice(&200_000_000u64.to_le_bytes());
    send_ok(
        &mut svm,
        &charlie,
        &[&charlie],
        &[Instruction {
            program_id: POOLS_PROG_ID,
            accounts: vec![
                AccountMeta::new(charlie.pubkey(), true),
                AccountMeta::new(pool_pda, false),
                AccountMeta::new_readonly(oracle_pda, false),
                AccountMeta::new(charlie_usdc, false),
                AccountMeta::new(pool_vault, false),
                AccountMeta::new(c_commit, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: c_dep,
        }],
    );

    // 5a. Cap guard: trying to deploy $350 (> 30% of $1,000 NAV) MUST FAIL with ERR_CAP_EXCEEDED (8007)
    let v_cid = 10u64;
    let (v_commit, _) = Address::find_program_address(
        &[b"pl_commit", pool_pda.as_ref(), vault_auth.as_ref(), &v_cid.to_le_bytes()],
        &POOLS_PROG_ID,
    );
    let jit_dep_ix = |caller: Address, amt: u64, cid: u64, c_pda: Address| {
        let mut d = vec![4u8, 1u8]; // side = SHORT
        d.extend_from_slice(&cid.to_le_bytes());
        d.extend_from_slice(&amt.to_le_bytes());
        Instruction {
            program_id: VAULT_PROG_ID,
            accounts: vec![
                AccountMeta::new(caller, true),
                AccountMeta::new(vault_pda, false),
                AccountMeta::new(vault_auth, false),
                AccountMeta::new(vault_usdc, false),
                AccountMeta::new(pool_pda, false),
                AccountMeta::new_readonly(oracle_pda, false),
                AccountMeta::new(pool_vault, false),
                AccountMeta::new(c_pda, false),
                AccountMeta::new_readonly(POOLS_PROG_ID, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: d,
        }
    };
    let cap_err = send_err(&mut svm, &bot, &[&bot], &[jit_dep_ix(bot.pubkey(), 350_000_000, v_cid, v_commit)]);
    assert_eq!(
        cap_err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(8007))
    );

    // 5b. Auth guard: random user cannot call JitCommitDeposit (ERR_UNAUTHORIZED_BOT = 8009)
    let auth_err = send_err(&mut svm, &alice, &[&alice], &[jit_dep_ix(alice.pubkey(), 200_000_000, v_cid, v_commit)]);
    assert_eq!(
        auth_err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(8009))
    );

    // 5c. Bot deploys $200 Short into pl-pools via closed-loop CPI!
    send_ok(&mut svm, &bot, &[&bot], &[jit_dep_ix(bot.pubkey(), 200_000_000, v_cid, v_commit)]);
    assert_eq!(token_bal(&svm, &vault_usdc), 800_000_000);

    // 6. Tick 2 @ $300.00 -> claim both Charlie's Long & MM Vault's Short (permissionless!)
    set_slot(&mut svm, 1010);
    let mut upd2 = vec![1u8];
    upd2.extend_from_slice(&300_000_000u64.to_le_bytes());
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[
            ix_ed25519_attest(&att_sk, &market_id, 300_000_000, 2),
            Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(IX_SYSVAR, false),
                ],
                data: upd2,
            },
            Instruction {
                program_id: POOLS_PROG_ID,
                accounts: vec![
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new_readonly(oracle_pda, false),
                ],
                data: vec![1u8], // ApplyTick
            },
            Instruction {
                program_id: POOLS_PROG_ID,
                accounts: vec![
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new(c_commit, false),
                    AccountMeta::new(charlie.pubkey(), false),
                    AccountMeta::new(long_mint, false),
                    AccountMeta::new(charlie_long, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![3u8], // ClaimDeposit Charlie
            },
            Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new(v_commit, false),
                    AccountMeta::new(short_mint, false),
                    AccountMeta::new(v_short_pos, false),
                    AccountMeta::new_readonly(POOLS_PROG_ID, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![5u8], // JitClaimDeposit (permissionless!)
            },
        ],
    );
    assert_eq!(token_bal(&svm, &v_short_pos), 200_000_000);

    // 7. Tick 3: Charizard drops -10% ($300 -> $270). At 2x lev, Short gains +20% (+$40 -> $240)!
    //    So MM Vault live NAV = $800 free + $240 Short equity = $1,040!
    set_slot(&mut svm, 1020);
    let mut upd3 = vec![1u8];
    upd3.extend_from_slice(&270_000_000u64.to_le_bytes());
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[
            ix_ed25519_attest(&att_sk, &market_id, 270_000_000, 3),
            Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(IX_SYSVAR, false),
                ],
                data: upd3,
            },
            Instruction {
                program_id: POOLS_PROG_ID,
                accounts: vec![
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new_readonly(oracle_pda, false),
                ],
                data: vec![1u8],
            },
        ],
    );

    // 8. Dave deposits $260 WHILE Short is open -> live NAV = $1,040, total_shares = 1,000M
    //    minted = 260 * 1000 / 1040 = 250M shares! Zero dilution to Alice/Bob!
    send_ok(&mut svm, &dave, &[&dave], &[dep_ix(dave.pubkey(), dave_usdc, dave_sh, 260_000_000, true)]);
    assert_eq!(token_bal(&svm, &dave_sh), 250_000_000);

    // 9. Permissionless unwind test! Before timeout (slot 1050 < 1000+100), Alice cannot unwind (8009).
    let wd_cid = 20u64;
    let (v_wd_commit, _) = Address::find_program_address(
        &[b"pl_commit", pool_pda.as_ref(), vault_auth.as_ref(), &wd_cid.to_le_bytes()],
        &POOLS_PROG_ID,
    );
    let mut jit_wd = vec![6u8, 1u8]; // side = SHORT
    jit_wd.extend_from_slice(&wd_cid.to_le_bytes());
    jit_wd.extend_from_slice(&200_000_000u64.to_le_bytes());
    let unwind_ix = Instruction {
        program_id: VAULT_PROG_ID,
        accounts: vec![
            AccountMeta::new(alice.pubkey(), true),
            AccountMeta::new(vault_pda, false),
            AccountMeta::new(vault_auth, false),
            AccountMeta::new_readonly(pool_pda, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(v_short_pos, false),
            AccountMeta::new(short_escrow, false),
            AccountMeta::new(v_wd_commit, false),
            AccountMeta::new_readonly(POOLS_PROG_ID, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: jit_wd,
    };
    set_slot(&mut svm, 1050);
    let early_err = send_err(&mut svm, &alice, &[&alice], &[unwind_ix.clone()]);
    assert_eq!(
        early_err,
        TransactionError::InstructionError(0, solana_instruction::error::InstructionError::Custom(8009))
    );

    // After timeout (slot 1105 >= 1000+100), Alice permissionlessly unwinds the vault's Short!
    set_slot(&mut svm, 1105);
    send_ok(&mut svm, &alice, &[&alice], &[unwind_ix]);

    // 10. Tick 4 @ $270.00 -> permissionlessly claim vault's withdraw -> $240 returns to vault_usdc!
    //     Active pool slot auto-prunes back to active_count == 0!
    set_slot(&mut svm, 1115);
    let mut upd4 = vec![1u8];
    upd4.extend_from_slice(&270_000_000u64.to_le_bytes());
    send_ok(
        &mut svm,
        &admin_payer,
        &[&admin_payer],
        &[
            ix_ed25519_attest(&att_sk, &market_id, 270_000_000, 4),
            Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(IX_SYSVAR, false),
                ],
                data: upd4,
            },
            Instruction {
                program_id: POOLS_PROG_ID,
                accounts: vec![
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new_readonly(oracle_pda, false),
                ],
                data: vec![1u8],
            },
            Instruction {
                program_id: VAULT_PROG_ID,
                accounts: vec![
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(pool_pda, false),
                    AccountMeta::new(v_wd_commit, false),
                    AccountMeta::new(short_mint, false),
                    AccountMeta::new(short_escrow, false),
                    AccountMeta::new(pool_vault, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new_readonly(v_long_pos, false),
                    AccountMeta::new_readonly(v_short_pos, false),
                    AccountMeta::new_readonly(POOLS_PROG_ID, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![7u8, 0u8], // JitClaimOrExit mode=0 ClaimWithdraw
            },
        ],
    );
    assert_eq!(token_bal(&svm, &vault_usdc), 1_300_000_000); // $800 + $260 + $240 = $1,300!
    let va = svm.get_account(&vault_pda).unwrap();
    assert_eq!(va.data[219], 0); // active_count auto-pruned to 0!

    // 11. All LPs withdraw 100%: Alice = $520 (+$20 profit), Bob = $520 (+$20), Dave = $260 ($0)
    let wd_ix = |user: Address, u_usdc: Address, u_sh: Address, sh: u64| {
        let mut d = vec![2u8];
        d.extend_from_slice(&sh.to_le_bytes());
        Instruction {
            program_id: VAULT_PROG_ID,
            accounts: vec![
                AccountMeta::new_readonly(user, true),
                AccountMeta::new(vault_pda, false),
                AccountMeta::new_readonly(vault_auth, false),
                AccountMeta::new(vault_usdc, false),
                AccountMeta::new(share_mint, false),
                AccountMeta::new(u_usdc, false),
                AccountMeta::new(u_sh, false),
                AccountMeta::new_readonly(TOKEN_PROG, false),
            ],
            data: d,
        }
    };
    send_ok(&mut svm, &alice, &[&alice], &[wd_ix(alice.pubkey(), alice_usdc, alice_sh, 500_000_000)]);
    send_ok(&mut svm, &bob, &[&bob], &[wd_ix(bob.pubkey(), bob_usdc, bob_sh, 500_000_000)]);
    send_ok(&mut svm, &dave, &[&dave], &[wd_ix(dave.pubkey(), dave_usdc, dave_sh, 250_000_000)]);

    assert_eq!(token_bal(&svm, &alice_usdc), 520_000_000);
    assert_eq!(token_bal(&svm, &bob_usdc), 520_000_000);
    assert_eq!(token_bal(&svm, &dave_usdc), 260_000_000);
    assert_eq!(token_bal(&svm, &vault_usdc), 0); // ZERO DUST!
    let va_end = svm.get_account(&vault_pda).unwrap();
    assert_eq!(r_u64(&va_end.data, 200), 0); // total_shares == 0!
}
