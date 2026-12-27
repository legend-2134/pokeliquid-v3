//! Pokeliquid v3 — Live Unprivileged JIT Market-Making Bot (`pokeliquid-mm-bot`).
//!
//! Usage:
//!   pokeliquid-mm-bot --rpc <URL> --keypair <PATH> --pools-program <PK> --pool <PK> \
//!     --usdc-ata <PK> --long-ata <PK> --short-ata <PK> [--max-exposure 500000000] [--once]

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::strategy::{
    decide_jit_action, JitAction, MarketRiskConfig, PoolSnapshot, SIDE_LONG,
};
use pokeliquid_mm_bot::wire::{
    decode_commit, decode_oracle, decode_pool, derive_commit_pda, ix_apply_tick, ix_claim_deposit,
    ix_claim_withdraw, ix_commit_deposit, ix_commit_withdraw,
};
use solana_address::Address;
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn run_cycle(
    rpc: &RpcClient,
    mm: &solana_keypair::Keypair,
    pools_prog: Address,
    pool_pk: Address,
    mm_usdc: Address,
    mm_long: Address,
    mm_short: Address,
    cfg: &MarketRiskConfig,
) -> Result<(), String> {
    let pool_bytes = rpc
        .get_account_data(&pool_pk)?
        .ok_or_else(|| format!("pool {pool_pk} not found"))?;
    let mut pv = decode_pool(&pool_bytes).ok_or("invalid pool account")?;

    let oracle_bytes = rpc
        .get_account_data(&pv.oracle_account)?
        .ok_or_else(|| format!("oracle {} not found", pv.oracle_account))?;
    let ov = decode_oracle(&oracle_bytes).ok_or("invalid oracle account")?;

    // 1. Permissionlessly crank ApplyTick if oracle advanced ahead of pool
    if !pv.settled && ov.seq > pv.last_seq {
        let sig = rpc.send_and_confirm(
            mm,
            &[mm],
            &[ix_apply_tick(pools_prog, pool_pk, pv.oracle_account)],
        )?;
        println!("[mm-bot] cranked ApplyTick seq={} sig={sig}", ov.seq);
        let refreshed = rpc.get_account_data(&pool_pk)?.ok_or("pool missing")?;
        pv = decode_pool(&refreshed).ok_or("invalid pool")?;
    }

    // 2. Scan all live PLCMIT01 commits for this pool via getProgramAccounts
    let raw_commits = rpc.get_pool_commits(&pools_prog, &pool_pk)?;
    let mut pending_long_dep = 0u64;
    let mut pending_short_dep = 0u64;
    let mut pending_long_wd = 0u64;
    let mut pending_short_wd = 0u64;

    for (cpk, cdata) in &raw_commits {
        let Some(cv) = decode_commit(cdata) else {
            continue;
        };
        // Claim our own ready commits permissionlessly
        if cv.target_seq <= pv.last_seq && cv.owner == mm.pubkey() {
            if cv.is_deposit && !pv.settled {
                let (mint, ata) = if cv.side == SIDE_LONG {
                    (pv.long_mint, mm_long)
                } else {
                    (pv.short_mint, mm_short)
                };
                let sig = rpc.send_and_confirm(
                    mm,
                    &[mm],
                    &[ix_claim_deposit(pools_prog, pool_pk, *cpk, mm.pubkey(), mint, ata)],
                )?;
                println!("[mm-bot] claimed own deposit commit={cpk} sig={sig}");
                let refreshed = rpc.get_account_data(&pool_pk)?.ok_or("pool missing")?;
                pv = decode_pool(&refreshed).ok_or("invalid pool")?;
            } else if !cv.is_deposit {
                let (mint, escrow) = if cv.side == SIDE_LONG {
                    (pv.long_mint, pv.long_escrow)
                } else {
                    (pv.short_mint, pv.short_escrow)
                };
                let sig = rpc.send_and_confirm(
                    mm,
                    &[mm],
                    &[ix_claim_withdraw(
                        pools_prog,
                        pool_pk,
                        *cpk,
                        mm.pubkey(),
                        mint,
                        escrow,
                        pv.vault_usdc,
                        mm_usdc,
                    )],
                )?;
                println!("[mm-bot] claimed own withdraw commit={cpk} sig={sig}");
                let refreshed = rpc.get_account_data(&pool_pk)?.ok_or("pool missing")?;
                pv = decode_pool(&refreshed).ok_or("invalid pool")?;
            }
            continue;
        }

        // Accumulate pending commits targeting upcoming ticks (> last_seq)
        if cv.target_seq > pv.last_seq {
            if cv.is_deposit {
                if cv.side == SIDE_LONG {
                    pending_long_dep = pending_long_dep.saturating_add(cv.amount);
                } else {
                    pending_short_dep = pending_short_dep.saturating_add(cv.amount);
                }
            } else if cv.side == SIDE_LONG {
                pending_long_wd = pending_long_wd.saturating_add(cv.amount);
            } else {
                pending_short_wd = pending_short_wd.saturating_add(cv.amount);
            }
        }
    }

    // 3. Decide JIT matching action
    let snap = PoolSnapshot {
        long_balance: pv.long_balance,
        long_shares: pv.long_shares,
        short_balance: pv.short_balance,
        short_shares: pv.short_shares,
        pending_long_dep,
        pending_short_dep,
        pending_long_wd_shares: pending_long_wd,
        pending_short_wd_shares: pending_short_wd,
        mm_long_shares: rpc.get_token_balance(&mm_long)?,
        mm_short_shares: rpc.get_token_balance(&mm_short)?,
        mm_free_usdc: rpc.get_token_balance(&mm_usdc)?,
        settled: pv.settled,
    };

    let action = decide_jit_action(cfg, &snap);
    let cid = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as u64;

    match action {
        JitAction::None => {
            println!(
                "[mm-bot] balanced L={} S={} pendL={} pendS={} -> no action",
                pv.long_balance, pv.short_balance, pending_long_dep, pending_short_dep
            );
        }
        JitAction::CommitDeposit { side, amount_usdc } => {
            let commit_pda = derive_commit_pda(&pools_prog, &pool_pk, &mm.pubkey(), cid);
            let sig = rpc.send_and_confirm(
                mm,
                &[mm],
                &[ix_commit_deposit(
                    pools_prog,
                    mm.pubkey(),
                    pool_pk,
                    pv.oracle_account,
                    mm_usdc,
                    pv.vault_usdc,
                    commit_pda,
                    side,
                    cid,
                    amount_usdc,
                )],
            )?;
            println!(
                "[mm-bot] JIT CommitDeposit side={side} amount={amount_usdc} commit={commit_pda} sig={sig}"
            );
        }
        JitAction::CommitWithdraw { side, shares } => {
            let commit_pda = derive_commit_pda(&pools_prog, &pool_pk, &mm.pubkey(), cid);
            let (share_ata, escrow) = if side == SIDE_LONG {
                (mm_long, pv.long_escrow)
            } else {
                (mm_short, pv.short_escrow)
            };
            let sig = rpc.send_and_confirm(
                mm,
                &[mm],
                &[ix_commit_withdraw(
                    pools_prog,
                    mm.pubkey(),
                    pool_pk,
                    pv.oracle_account,
                    share_ata,
                    escrow,
                    commit_pda,
                    side,
                    cid,
                    shares,
                )],
            )?;
            println!(
                "[mm-bot] JIT CommitWithdraw side={side} shares={shares} commit={commit_pda} sig={sig}"
            );
        }
    }

    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || has_flag(&args, "--help") {
        eprintln!(
            "Usage: pokeliquid-mm-bot --rpc <URL> --keypair <PATH> --pools-program <PK> \
             --pool <PK> --usdc-ata <PK> --long-ata <PK> --short-ata <PK> \
             [--max-exposure 500000000] [--min-imbalance 1000000] [--interval-ms 2000] [--once]"
        );
        return;
    }

    let rpc_url = arg_val(&args, "--rpc").expect("--rpc required");
    let kp_path = arg_val(&args, "--keypair").expect("--keypair required");
    let pools_prog = Address::from_str(&arg_val(&args, "--pools-program").expect("--pools-program"))
        .expect("bad pools-program");
    let pool_pk = Address::from_str(&arg_val(&args, "--pool").expect("--pool")).expect("bad pool");
    let mm_usdc =
        Address::from_str(&arg_val(&args, "--usdc-ata").expect("--usdc-ata")).expect("bad usdc-ata");
    let mm_long =
        Address::from_str(&arg_val(&args, "--long-ata").expect("--long-ata")).expect("bad long-ata");
    let mm_short = Address::from_str(&arg_val(&args, "--short-ata").expect("--short-ata"))
        .expect("bad short-ata");
    let max_exposure: u64 = arg_val(&args, "--max-exposure")
        .map(|s| s.parse().unwrap())
        .unwrap_or(500_000_000);
    let min_imbalance: u64 = arg_val(&args, "--min-imbalance")
        .map(|s| s.parse().unwrap())
        .unwrap_or(1_000_000);
    let interval_ms: u64 = arg_val(&args, "--interval-ms")
        .map(|s| s.parse().unwrap())
        .unwrap_or(2000);
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let mm = load_keypair_file(&kp_path).expect("load keypair");
    let cfg = MarketRiskConfig {
        max_exposure_usdc: max_exposure,
        min_imbalance_usdc: min_imbalance,
        min_first_deposit: 1000,
    };

    loop {
        if let Err(e) = run_cycle(&rpc, &mm, pools_prog, pool_pk, mm_usdc, mm_long, mm_short, &cfg)
        {
            eprintln!("[mm-bot] cycle error: {e}");
            if once {
                std::process::exit(1);
            }
        }
        if once {
            break;
        }
        thread::sleep(Duration::from_millis(interval_ms));
    }
}
