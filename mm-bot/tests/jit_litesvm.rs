//! End-to-end LiteSVM simulation running the real `pokeliquid-mm-bot` crate (`wire` + `strategy`)
//! against the compiled `pl_oracle.so` and `pl_pools.so` sBPF v3 binaries.

use ed25519_dalek::{Signer as EdSigner, SigningKey};
use litesvm::LiteSVM;
use pokeliquid_mm_bot::strategy::{
    decide_jit_action, JitAction, MarketRiskConfig, PoolSnapshot, SIDE_LONG, SIDE_SHORT,
};
use pokeliquid_mm_bot::wire::{
    decode_commit, decode_pool, derive_commit_pda, derive_oracle_pda, derive_pool_addrs,
    ix_apply_tick, ix_claim_deposit, ix_claim_withdraw, ix_commit_deposit, ix_commit_withdraw,
    SYSTEM_PROG, TOKEN_PROG,
};
use solana_account::Account;
use solana_address::Address;
use solana_clock::Clock;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::Transaction;
use std::path::Path;

const ORACLE_PROG_ID: Address = Address::new_from_array([0xA1; 32]);
const POOLS_PROG_ID: Address = Address::new_from_array([0xB2; 32]);
const IX_SYSVAR: Address = Address::new_from_array([
    6, 167, 213, 23, 24, 123, 209, 102, 53, 218, 212, 4, 85, 253, 194, 192, 193, 36, 198, 143, 33,
    86, 117, 165, 219, 186, 203, 95, 8, 0, 0, 0,
]);
const ED25519_PROG: Address = Address::new_from_array([
    3, 125, 70, 214, 124, 147, 251, 190, 18, 249, 66, 143, 131, 141, 64, 255, 5, 112, 116, 73, 39,
    244, 138, 100, 252, 202, 112, 68, 128, 0, 0, 0,
]);

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn spl_bal(svm: &LiteSVM, a: &Address) -> u64 {
    r_u64(&svm.get_account(a).unwrap().data, 64)
}

fn set_slot(svm: &mut LiteSVM, slot: u64) {
    let mut c = svm.get_sysvar::<Clock>();
    c.slot = slot;
    svm.set_sysvar(&c);
}

fn send(svm: &mut LiteSVM, payer: &Keypair, ixs: &[Instruction]) {
    let bh = svm.latest_blockhash();
    let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), &[payer], bh);
    svm.send_transaction(tx).expect("tx failed");
}

fn ed25519_ix(sk: &SigningKey, market_id: &[u8; 32], raw_price: u64, next_seq: u64) -> Instruction {
    let mut msg = [0u8; 56];
    msg[0..8].copy_from_slice(b"PLORCL01");
    msg[8..40].copy_from_slice(market_id);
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

fn init_mint(svm: &mut LiteSVM, mint: Address) {
    let mut data = vec![0u8; 82];
    data[44] = 6;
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

fn init_ata(svm: &mut LiteSVM, acct: Address, mint: Address, owner: Address, amount: u64) {
    let mut data = vec![0u8; 165];
    data[0..32].copy_from_slice(mint.as_ref());
    data[32..64].copy_from_slice(owner.as_ref());
    data[64..72].copy_from_slice(&amount.to_le_bytes());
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

#[test]
fn test_mm_bot_autonomous_jit_entry_and_clean_exit() {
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
    set_slot(&mut svm, 100);

    let trader = Keypair::new();
    let mm = Keypair::new();
    let cranker = Keypair::new();
    svm.airdrop(&trader.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&mm.pubkey(), 10_000_000_000).unwrap();
    svm.airdrop(&cranker.pubkey(), 10_000_000_000).unwrap();

    let attestor = SigningKey::from_bytes(&[42u8; 32]);
    let market_id = [0x99u8; 32];
    let oracle_pda = derive_oracle_pda(&ORACLE_PROG_ID, &market_id);

    // InitOracle + CreatePool ($0 protocol TVL, $0 idle MM TVL)
    let mut odata = Vec::with_capacity(114);
    odata.push(0u8);
    odata.extend_from_slice(&market_id);
    odata.extend_from_slice(&attestor.verifying_key().to_bytes());
    odata.extend_from_slice(&5u64.to_le_bytes());
    odata.extend_from_slice(&1000u64.to_le_bytes());
    odata.extend_from_slice(&5000u64.to_le_bytes());
    odata.extend_from_slice(&50u64.to_le_bytes());
    odata.extend_from_slice(&100u64.to_le_bytes());
    odata.extend_from_slice(&200_000_000u64.to_le_bytes());
    odata.push(1u8);
    send(
        &mut svm,
        &trader,
        &[Instruction {
            program_id: ORACLE_PROG_ID,
            accounts: vec![
                AccountMeta::new(trader.pubkey(), true),
                AccountMeta::new(oracle_pda, false),
                AccountMeta::new_readonly(SYSTEM_PROG, false),
            ],
            data: odata,
        }],
    );

    let usdc_mint = Address::new_unique();
    init_mint(&mut svm, usdc_mint);
    let pa = derive_pool_addrs(&POOLS_PROG_ID, &oracle_pda, 3);
    let mut pdata = Vec::with_capacity(81);
    pdata.push(0u8);
    pdata.extend_from_slice(ORACLE_PROG_ID.as_ref());
    pdata.extend_from_slice(&3u64.to_le_bytes());
    pdata.extend_from_slice(&5000u64.to_le_bytes());
    pdata.extend_from_slice(&500u64.to_le_bytes());
    pdata.extend_from_slice(&100u64.to_le_bytes());
    pdata.extend_from_slice(&20u64.to_le_bytes());
    pdata.extend_from_slice(&1000u64.to_le_bytes());
    send(
        &mut svm,
        &trader,
        &[Instruction {
            program_id: POOLS_PROG_ID,
            accounts: vec![
                AccountMeta::new(trader.pubkey(), true),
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
            data: pdata,
        }],
    );

    let trader_usdc = Address::new_unique();
    let mm_usdc = Address::new_unique();
    let trader_long = Address::new_unique();
    let mm_long = Address::new_unique();
    let mm_short = Address::new_unique();
    init_ata(&mut svm, trader_usdc, usdc_mint, trader.pubkey(), 500_000_000);
    init_ata(&mut svm, mm_usdc, usdc_mint, mm.pubkey(), 1_000_000_000);
    init_ata(&mut svm, trader_long, pa.long_mint, trader.pubkey(), 0);
    init_ata(&mut svm, mm_long, pa.long_mint, mm.pubkey(), 0);
    init_ata(&mut svm, mm_short, pa.short_mint, mm.pubkey(), 0);

    // 1. Trader commits $150 Long on an empty pool
    let c_trader_in = derive_commit_pda(&POOLS_PROG_ID, &pa.pool, &trader.pubkey(), 1);
    send(
        &mut svm,
        &trader,
        &[ix_commit_deposit(
            POOLS_PROG_ID,
            trader.pubkey(),
            pa.pool,
            oracle_pda,
            trader_usdc,
            pa.vault,
            c_trader_in,
            SIDE_LONG,
            1,
            150_000_000,
        )],
    );

    // 2. MM bot reads on-chain Pool + pending Commit PDA and decides JIT action!
    let pv = decode_pool(&svm.get_account(&pa.pool).unwrap().data).unwrap();
    let cv = decode_commit(&svm.get_account(&c_trader_in).unwrap().data).unwrap();
    assert_eq!(cv.side, SIDE_LONG);
    assert!(cv.is_deposit);

    let cfg = MarketRiskConfig {
        max_exposure_usdc: 500_000_000,
        min_imbalance_usdc: 1_000_000,
        min_first_deposit: 1000,
    };
    let snap = PoolSnapshot {
        long_balance: pv.long_balance,
        long_shares: pv.long_shares,
        short_balance: pv.short_balance,
        short_shares: pv.short_shares,
        pending_long_dep: cv.amount,
        pending_short_dep: 0,
        pending_long_wd_shares: 0,
        pending_short_wd_shares: 0,
        mm_long_shares: spl_bal(&svm, &mm_long),
        mm_short_shares: spl_bal(&svm, &mm_short),
        mm_free_usdc: spl_bal(&svm, &mm_usdc),
        settled: pv.settled,
    };
    let action = decide_jit_action(&cfg, &snap);
    assert_eq!(
        action,
        JitAction::CommitDeposit {
            side: SIDE_SHORT,
            amount_usdc: 150_000_000
        }
    );

    // MM bot submits its JIT matching commit on the SAME target_seq=2!
    let c_mm_in = derive_commit_pda(&POOLS_PROG_ID, &pa.pool, &mm.pubkey(), 1);
    if let JitAction::CommitDeposit { side, amount_usdc } = action {
        send(
            &mut svm,
            &mm,
            &[ix_commit_deposit(
                POOLS_PROG_ID,
                mm.pubkey(),
                pa.pool,
                oracle_pda,
                mm_usdc,
                pa.vault,
                c_mm_in,
                side,
                1,
                amount_usdc,
            )],
        );
    }

    // 3. Oracle tick 2 -> both settle balanced (L = $150, S = $150)!
    set_slot(&mut svm, 110);
    let mut upd2 = vec![1u8];
    upd2.extend_from_slice(&200_000_000u64.to_le_bytes());
    send(
        &mut svm,
        &cranker,
        &[
            ed25519_ix(&attestor, &market_id, 200_000_000, 2),
            Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(IX_SYSVAR, false),
                ],
                data: upd2,
            },
            ix_apply_tick(POOLS_PROG_ID, pa.pool, oracle_pda),
            ix_claim_deposit(
                POOLS_PROG_ID,
                pa.pool,
                c_trader_in,
                trader.pubkey(),
                pa.long_mint,
                trader_long,
            ),
            ix_claim_deposit(
                POOLS_PROG_ID,
                pa.pool,
                c_mm_in,
                mm.pubkey(),
                pa.short_mint,
                mm_short,
            ),
        ],
    );
    let pv2 = decode_pool(&svm.get_account(&pa.pool).unwrap().data).unwrap();
    assert_eq!((pv2.long_balance, pv2.short_balance), (150_000_000, 150_000_000));

    // 4. Trader queues full exit -> MM bot scans pending withdrawal and queues matching JIT exit!
    let c_trader_out = derive_commit_pda(&POOLS_PROG_ID, &pa.pool, &trader.pubkey(), 2);
    let t_shares = spl_bal(&svm, &trader_long);
    send(
        &mut svm,
        &trader,
        &[ix_commit_withdraw(
            POOLS_PROG_ID,
            trader.pubkey(),
            pa.pool,
            oracle_pda,
            trader_long,
            pa.long_escrow,
            c_trader_out,
            SIDE_LONG,
            2,
            t_shares,
        )],
    );

    let cv_out = decode_commit(&svm.get_account(&c_trader_out).unwrap().data).unwrap();
    let snap_out = PoolSnapshot {
        long_balance: pv2.long_balance,
        long_shares: pv2.long_shares,
        short_balance: pv2.short_balance,
        short_shares: pv2.short_shares,
        pending_long_dep: 0,
        pending_short_dep: 0,
        pending_long_wd_shares: cv_out.amount,
        pending_short_wd_shares: 0,
        mm_long_shares: spl_bal(&svm, &mm_long),
        mm_short_shares: spl_bal(&svm, &mm_short),
        mm_free_usdc: spl_bal(&svm, &mm_usdc),
        settled: pv2.settled,
    };
    let exit_action = decide_jit_action(&cfg, &snap_out);
    assert_eq!(
        exit_action,
        JitAction::CommitWithdraw {
            side: SIDE_SHORT,
            shares: spl_bal(&svm, &mm_short)
        }
    );

    let c_mm_out = derive_commit_pda(&POOLS_PROG_ID, &pa.pool, &mm.pubkey(), 2);
    if let JitAction::CommitWithdraw { side, shares } = exit_action {
        send(
            &mut svm,
            &mm,
            &[ix_commit_withdraw(
                POOLS_PROG_ID,
                mm.pubkey(),
                pa.pool,
                oracle_pda,
                mm_short,
                pa.short_escrow,
                c_mm_out,
                side,
                2,
                shares,
            )],
        );
    }

    // 5. Tick 3 lands -> both exit cleanly, pool returns to $0 TVL and $0 idle MM capital!
    set_slot(&mut svm, 120);
    let mut upd3 = vec![1u8];
    upd3.extend_from_slice(&200_000_000u64.to_le_bytes());
    send(
        &mut svm,
        &cranker,
        &[
            ed25519_ix(&attestor, &market_id, 200_000_000, 3),
            Instruction {
                program_id: ORACLE_PROG_ID,
                accounts: vec![
                    AccountMeta::new(oracle_pda, false),
                    AccountMeta::new_readonly(IX_SYSVAR, false),
                ],
                data: upd3,
            },
            ix_apply_tick(POOLS_PROG_ID, pa.pool, oracle_pda),
            ix_claim_withdraw(
                POOLS_PROG_ID,
                pa.pool,
                c_trader_out,
                trader.pubkey(),
                pa.long_mint,
                pa.long_escrow,
                pa.vault,
                trader_usdc,
            ),
            ix_claim_withdraw(
                POOLS_PROG_ID,
                pa.pool,
                c_mm_out,
                mm.pubkey(),
                pa.short_mint,
                pa.short_escrow,
                pa.vault,
                mm_usdc,
            ),
        ],
    );

    let pv3 = decode_pool(&svm.get_account(&pa.pool).unwrap().data).unwrap();
    assert_eq!((pv3.long_balance, pv3.short_balance), (0, 0));
    assert_eq!(spl_bal(&svm, &pa.vault), 0);
    assert_eq!(spl_bal(&svm, &trader_usdc), 500_000_000);
    assert_eq!(spl_bal(&svm, &mm_usdc), 1_000_000_000);
}
