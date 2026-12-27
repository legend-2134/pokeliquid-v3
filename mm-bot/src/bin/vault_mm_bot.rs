//! Pokeliquid v3 — Multi-Market Open JIT Market-Maker Bot Daemon (`vault_mm_bot`).
//!
//! Operates the non-custodial `pl-mm-vault` across ALL markets in `markets-mainnet.json`:
//! 1. Initializes the vault (`--init-vault`) and all pool position ATAs idempotently if requested.
//! 2. Continuously polls all pools every `--poll-secs` (default 10s):
//!    - Claims any ready vault deposit commits (`Tag 5 JitClaimDeposit`) and ready withdraw commits
//!      (`Tag 7 JitClaimOrExit mode=0`).
//!    - Computes net pool imbalance (including pending retail commits on `target_seq > pool.last_seq`).
//!    - **Toxic-flow protection:** Before deploying new vault USDC into a pool, checks that live
//!      TCGplayer spot agrees with on-chain `oracle.ewma` within `--max-spot-drift-bps` (default 150 bps),
//!      preventing stale-oracle pick-offs against vault LPs!
//!    - Calls `Tag 4 JitCommitDeposit` on the lighter side (within on-chain per-pool & liquid-reserve caps)
//!      OR `Tag 6 JitCommitWithdraw` when retail unwinds and vault is over-allocated!

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_commit, decode_oracle, decode_pool, derive_commit_pda, ix_apply_tick,
    ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG,
};
use serde::Deserialize;
use serde_json::Value;
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SIDE_LONG: u8 = 0;
const SIDE_SHORT: u8 = 1;

#[derive(Debug, Clone, Deserialize)]
struct MarketEntry {
    symbol: String,
    tcgplayer_id: u64,
    printing: String,
    oracle_pda: String,
    pool_pda: String,
}

#[derive(Debug, Clone)]
struct ActiveSlot {
    pool: Address,
    pend_dep: u64,
    pend_wd_l: u64,
    pend_wd_s: u64,
}

#[derive(Debug, Clone)]
struct VaultView {
    pools_prog: Address,
    usdc_mint: Address,
    vault_usdc: Address,
    share_mint: Address,
    max_pool_bps: u64,
    min_liquid_bps: u64,
    total_shares: u64,
    active: Vec<ActiveSlot>,
}

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn r_addr(d: &[u8], o: usize) -> Address {
    Address::new_from_array(d[o..o + 32].try_into().unwrap())
}

fn decode_vault(d: &[u8]) -> Option<VaultView> {
    if d.len() != 896 || &d[0..8] != b"PLMMVT01" {
        return None;
    }
    let n = (d[219] as usize).min(12);
    let mut active = Vec::with_capacity(n);
    for i in 0..n {
        let off = 224 + i * 56;
        active.push(ActiveSlot {
            pool: r_addr(d, off),
            pend_dep: r_u64(d, off + 32),
            pend_wd_l: r_u64(d, off + 40),
            pend_wd_s: r_u64(d, off + 48),
        });
    }
    Some(VaultView {
        pools_prog: r_addr(d, 8),
        usdc_mint: r_addr(d, 40),
        vault_usdc: r_addr(d, 72),
        share_mint: r_addr(d, 104),
        max_pool_bps: r_u64(d, 176),
        min_liquid_bps: r_u64(d, 184),
        total_shares: r_u64(d, 200),
        active,
    })
}

fn derive_vault_pdas(
    vault_prog: &Address,
    pools_prog: &Address,
    usdc_mint: &Address,
    vid: u8,
) -> (Address, Address, Address, Address) {
    let (vault, _) = Address::find_program_address(
        &[b"pl_mm_vault", pools_prog.as_ref(), usdc_mint.as_ref(), &[vid]],
        vault_prog,
    );
    let (auth, _) = Address::find_program_address(&[b"pl_mm_auth", vault.as_ref()], vault_prog);
    let (vusdc, _) = Address::find_program_address(&[b"pl_mm_usdc", vault.as_ref()], vault_prog);
    let (smint, _) = Address::find_program_address(&[b"pl_mm_shares", vault.as_ref()], vault_prog);
    (vault, auth, vusdc, smint)
}

fn derive_pos_atas(vault_prog: &Address, vault: &Address, pool: &Address) -> (Address, Address) {
    let (l, _) = Address::find_program_address(
        &[b"pl_mm_pos", vault.as_ref(), pool.as_ref(), &[SIDE_LONG]],
        vault_prog,
    );
    let (s, _) = Address::find_program_address(
        &[b"pl_mm_pos", vault.as_ref(), pool.as_ref(), &[SIDE_SHORT]],
        vault_prog,
    );
    (l, s)
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v3-mmbot/0.1")
        .call()
        .map_err(|e| format!("http: {e}"))?
        .into_json()
        .map_err(|e| format!("json: {e}"))?;
    let arr = resp.as_array().ok_or("expected array")?;
    for row in arr {
        if row["printingType"].as_str() == Some(printing) {
            if let Some(p) = row["marketPrice"].as_f64() {
                if p > 0.0 {
                    return Ok((p * 1_000_000.0).round() as u64);
                }
            }
        }
    }
    Err(format!("no price for {product_id}"))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .expect("--rpc or PL_USDC_RPC");
    let bot_path = arg_val(&args, "--bot").expect("--bot");
    let vault_prog =
        Address::from_str(&arg_val(&args, "--vault-program").expect("--vault-program"))
            .expect("vault-program");
    let pools_prog = Address::from_str(&arg_val(&args, "--pools-program").expect("--pools-program"))
        .expect("pools-program");
    let usdc_mint = Address::from_str(
        &arg_val(&args, "--usdc-mint")
            .unwrap_or_else(|| "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_string()),
    )
    .expect("usdc-mint");
    let vid: u8 = arg_val(&args, "--vault-id")
        .map(|s| s.parse().unwrap())
        .unwrap_or(0);
    let manifest_path = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/markets-mainnet.json".to_string());
    let poll_secs: u64 = arg_val(&args, "--poll-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(12);
    let max_drift_bps: u64 = arg_val(&args, "--max-spot-drift-bps")
        .map(|s| s.parse().unwrap())
        .unwrap_or(150);
    let min_trade_usdc: u64 = arg_val(&args, "--min-trade-usdc")
        .map(|s| s.parse().unwrap())
        .unwrap_or(1_000_000);
    let init_mode = has_flag(&args, "--init");
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let bot = load_keypair_file(&bot_path).expect("load bot");
    let markets: Vec<MarketEntry> =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("read manifest"))
            .expect("parse manifest");

    let (vault_pda, vault_auth, vault_usdc, share_mint) =
        derive_vault_pdas(&vault_prog, &pools_prog, &usdc_mint, vid);

    if init_mode {
        if rpc.get_account_data(&vault_pda).expect("rpc vault").is_none() {
            // InitVault: $1 min first, 25% max per card, 20% instant-withdraw reserve, 4500-slot (~30m) unwind timeout
            let mut d = vec![0u8];
            d.extend_from_slice(pools_prog.as_ref());
            d.extend_from_slice(bot.pubkey().as_ref());
            d.push(vid);
            d.extend_from_slice(&1_000_000u64.to_le_bytes());
            d.extend_from_slice(&2500u64.to_le_bytes());
            d.extend_from_slice(&2000u64.to_le_bytes());
            d.extend_from_slice(&4500u64.to_le_bytes());
            let sig = rpc
                .send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(bot.pubkey(), true),
                                AccountMeta::new_readonly(usdc_mint, false),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new_readonly(vault_auth, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new(share_mint, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: d,
                        },
                    ],
                )
                .expect("InitVault failed");
            println!(
                "[vault-mm-bot] InitVault vault={vault_pda} auth={vault_auth} usdc={vault_usdc} shares={share_mint} sig={sig}"
            );
        } else {
            println!("[vault-mm-bot] Vault already exists: {vault_pda}");
        }

        for m in &markets {
            let pool_pk = Address::from_str(&m.pool_pda).unwrap();
            let (lpos, spos) = derive_pos_atas(&vault_prog, &vault_pda, &pool_pk);
            if rpc.get_account_data(&lpos).expect("lpos").is_some()
                && rpc.get_account_data(&spos).expect("spos").is_some()
            {
                println!("[vault-mm-bot] Pos ATAs already exist for {}", m.symbol);
                continue;
            }
            let pbytes = rpc.get_account_data(&pool_pk).expect("pool").expect("missing pool");
            let pv = decode_pool(&pbytes).expect("decode pool");
            let sig = rpc
                .send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(bot.pubkey(), true),
                                AccountMeta::new_readonly(vault_pda, false),
                                AccountMeta::new_readonly(vault_auth, false),
                                AccountMeta::new_readonly(pool_pk, false),
                                AccountMeta::new_readonly(pv.long_mint, false),
                                AccountMeta::new_readonly(pv.short_mint, false),
                                AccountMeta::new(lpos, false),
                                AccountMeta::new(spos, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: vec![3u8],
                        },
                    ],
                )
                .expect("InitPosAccounts failed");
            println!("[vault-mm-bot] InitPosAccounts {} lpos={lpos} spos={spos} sig={sig}", m.symbol);
        }
        if once {
            return;
        }
    }

    println!(
        "[vault-mm-bot] watching {} markets for vault={vault_pda} (poll={}s)",
        markets.len(),
        poll_secs
    );
    let mut last_http = Instant::now() - Duration::from_secs(2);

    loop {
        if let Err(e) = run_sweep(
            &rpc,
            &bot,
            vault_prog,
            pools_prog,
            vault_pda,
            vault_auth,
            &markets,
            max_drift_bps,
            min_trade_usdc,
            &mut last_http,
        ) {
            eprintln!("[vault-mm-bot] sweep err: {e}");
        }
        if once {
            break;
        }
        thread::sleep(Duration::from_secs(poll_secs));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_sweep(
    rpc: &RpcClient,
    bot: &solana_keypair::Keypair,
    vault_prog: Address,
    pools_prog: Address,
    vault_pda: Address,
    vault_auth: Address,
    markets: &[MarketEntry],
    max_drift_bps: u64,
    min_trade_usdc: u64,
    last_http: &mut Instant,
) -> Result<(), String> {
    let vbytes = rpc
        .get_account_data(&vault_pda)?
        .ok_or_else(|| "vault not initialized".to_string())?;
    let vv = decode_vault(&vbytes).ok_or("bad vault data")?;
    let free_usdc = rpc.get_token_balance(&vv.vault_usdc)?;
    if vv.total_shares == 0 && vv.active.is_empty() {
        return Ok(());
    }

    // Build trailing accounts & compute live NAV + per-pool equity
    let mut trailing_metas = Vec::with_capacity(vv.active.len() * 3);
    let mut nav = free_usdc;
    let mut pool_eq_map: Vec<(Address, u64)> = Vec::with_capacity(vv.active.len());

    for slot in &vv.active {
        let (lpos, spos) = derive_pos_atas(&vault_prog, &vault_pda, &slot.pool);
        trailing_metas.push(AccountMeta::new_readonly(slot.pool, false));
        trailing_metas.push(AccountMeta::new_readonly(lpos, false));
        trailing_metas.push(AccountMeta::new_readonly(spos, false));

        if let Some(pb) = rpc.get_account_data(&slot.pool)? {
            if let Some(pv) = decode_pool(&pb) {
                let lh = rpc.get_token_balance(&lpos)?;
                let sh = rpc.get_token_balance(&spos)?;
                let leq = if pv.long_shares > 0 {
                    ((lh + slot.pend_wd_l) as u128 * pv.long_balance as u128 / pv.long_shares as u128)
                        as u64
                } else {
                    0
                };
                let seq = if pv.short_shares > 0 {
                    ((sh + slot.pend_wd_s) as u128 * pv.short_balance as u128
                        / pv.short_shares as u128) as u64
                } else {
                    0
                };
                let peq = slot.pend_dep + leq + seq;
                nav = nav.saturating_add(peq);
                pool_eq_map.push((slot.pool, peq));
            }
        }
    }

    for m in markets {
        let pool_pk = Address::from_str(&m.pool_pda).unwrap();
        let oracle_pk = Address::from_str(&m.oracle_pda).unwrap();
        let Some(pbytes) = rpc.get_account_data(&pool_pk)? else {
            continue;
        };
        let Some(mut pv) = decode_pool(&pbytes) else {
            continue;
        };
        let Some(obytes) = rpc.get_account_data(&oracle_pk)? else {
            continue;
        };
        let Some(ov) = decode_oracle(&obytes) else {
            continue;
        };
        let (lpos, spos) = derive_pos_atas(&vault_prog, &vault_pda, &pool_pk);

        // 1. Crank ApplyTick if oracle is ahead
        if !pv.settled && ov.seq > pv.last_seq {
            if let Ok(sig) = rpc.send_and_confirm(
                bot,
                &[bot],
                &[
                    ix_set_compute_unit_price(25_000),
                    ix_apply_tick(pools_prog, pool_pk, oracle_pk),
                ],
            ) {
                println!("[vault-mm-bot] {} ApplyTick sig={sig}", m.symbol);
                if let Some(refreshed) = rpc.get_account_data(&pool_pk)? {
                    if let Some(pv2) = decode_pool(&refreshed) {
                        pv = pv2;
                    }
                }
            }
        }

        // 2. Scan pool commits: claim ready vault commits, tally upcoming retail + vault commits
        let commits = rpc.get_pool_commits(&pools_prog, &pool_pk)?;
        let mut pend_l_dep = 0u64;
        let mut pend_s_dep = 0u64;
        let mut pend_l_wd = 0u64;
        let mut pend_s_wd = 0u64;
        let mut vault_has_pending = false;

        for (cpk, cdata) in &commits {
            let Some(cv) = decode_commit(cdata) else {
                continue;
            };
            if cv.owner == vault_auth && cv.target_seq <= pv.last_seq {
                if cv.is_deposit && !pv.settled {
                    let (mint, pos) = if cv.side == SIDE_LONG {
                        (pv.long_mint, lpos)
                    } else {
                        (pv.short_mint, spos)
                    };
                    let sig = rpc.send_and_confirm(
                        bot,
                        &[bot],
                        &[
                            ix_set_compute_unit_price(25_000),
                            Instruction {
                                program_id: vault_prog,
                                accounts: vec![
                                    AccountMeta::new(vault_pda, false),
                                    AccountMeta::new(vault_auth, false),
                                    AccountMeta::new(pool_pk, false),
                                    AccountMeta::new(*cpk, false),
                                    AccountMeta::new(mint, false),
                                    AccountMeta::new(pos, false),
                                    AccountMeta::new_readonly(pools_prog, false),
                                    AccountMeta::new_readonly(TOKEN_PROG, false),
                                ],
                                data: vec![5u8],
                            },
                        ],
                    )?;
                    println!("[vault-mm-bot] {} JitClaimDeposit sig={sig}", m.symbol);
                } else if !cv.is_deposit {
                    let (mint, escrow) = if cv.side == SIDE_LONG {
                        (pv.long_mint, pv.long_escrow)
                    } else {
                        (pv.short_mint, pv.short_escrow)
                    };
                    let sig = rpc.send_and_confirm(
                        bot,
                        &[bot],
                        &[
                            ix_set_compute_unit_price(25_000),
                            Instruction {
                                program_id: vault_prog,
                                accounts: vec![
                                    AccountMeta::new(vault_pda, false),
                                    AccountMeta::new(vault_auth, false),
                                    AccountMeta::new(pool_pk, false),
                                    AccountMeta::new(*cpk, false),
                                    AccountMeta::new(mint, false),
                                    AccountMeta::new(escrow, false),
                                    AccountMeta::new(pv.vault_usdc, false),
                                    AccountMeta::new(vv.vault_usdc, false),
                                    AccountMeta::new_readonly(lpos, false),
                                    AccountMeta::new_readonly(spos, false),
                                    AccountMeta::new_readonly(pools_prog, false),
                                    AccountMeta::new_readonly(TOKEN_PROG, false),
                                ],
                                data: vec![7u8, 0u8],
                            },
                        ],
                    )?;
                    println!("[vault-mm-bot] {} JitClaimWithdraw sig={sig}", m.symbol);
                }
                return Ok(()); // re-read fresh vault state next cycle
            }
            if cv.target_seq > pv.last_seq {
                if cv.owner == vault_auth {
                    vault_has_pending = true;
                }
                if cv.is_deposit {
                    if cv.side == SIDE_LONG {
                        pend_l_dep += cv.amount;
                    } else {
                        pend_s_dep += cv.amount;
                    }
                } else if cv.side == SIDE_LONG {
                    pend_l_wd += cv.amount;
                } else {
                    pend_s_wd += cv.amount;
                }
            }
        }

        if pv.settled || vault_has_pending {
            continue;
        }

        let wd_l_usdc = if pv.long_shares > 0 {
            (pend_l_wd as u128 * pv.long_balance as u128 / pv.long_shares as u128) as u64
        } else {
            0
        };
        let wd_s_usdc = if pv.short_shares > 0 {
            (pend_s_wd as u128 * pv.short_balance as u128 / pv.short_shares as u128) as u64
        } else {
            0
        };
        let proj_l = pv.long_balance.saturating_sub(wd_l_usdc).saturating_add(pend_l_dep);
        let proj_s = pv.short_balance.saturating_sub(wd_s_usdc).saturating_add(pend_s_dep);

        let v_long_sh = rpc.get_token_balance(&lpos)?;
        let v_short_sh = rpc.get_token_balance(&spos)?;

        let cid = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;

        // 3a. If we hold shares on the HEAVIER side -> unwind excess back to vault_usdc
        if proj_l > proj_s + min_trade_usdc && v_long_sh > 0 && pv.long_balance > 0 {
            let excess_usdc = proj_l - proj_s;
            let sh_to_wd = ((excess_usdc as u128 * pv.long_shares as u128 / pv.long_balance as u128)
                as u64)
                .min(v_long_sh);
            if sh_to_wd > 0 {
                let c_pda = derive_commit_pda(&pools_prog, &pool_pk, &vault_auth, cid);
                let mut d = vec![6u8, SIDE_LONG];
                d.extend_from_slice(&cid.to_le_bytes());
                d.extend_from_slice(&sh_to_wd.to_le_bytes());
                let sig = rpc.send_and_confirm(
                    bot,
                    &[bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(bot.pubkey(), true),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new(vault_auth, false),
                                AccountMeta::new_readonly(pool_pk, false),
                                AccountMeta::new_readonly(oracle_pk, false),
                                AccountMeta::new(lpos, false),
                                AccountMeta::new(pv.long_escrow, false),
                                AccountMeta::new(c_pda, false),
                                AccountMeta::new_readonly(pools_prog, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: d,
                        },
                    ],
                )?;
                println!("[vault-mm-bot] {} JitCommitWithdraw LONG shares={sh_to_wd} sig={sig}", m.symbol);
                return Ok(());
            }
        } else if proj_s > proj_l + min_trade_usdc && v_short_sh > 0 && pv.short_balance > 0 {
            let excess_usdc = proj_s - proj_l;
            let sh_to_wd =
                ((excess_usdc as u128 * pv.short_shares as u128 / pv.short_balance as u128) as u64)
                    .min(v_short_sh);
            if sh_to_wd > 0 {
                let c_pda = derive_commit_pda(&pools_prog, &pool_pk, &vault_auth, cid);
                let mut d = vec![6u8, SIDE_SHORT];
                d.extend_from_slice(&cid.to_le_bytes());
                d.extend_from_slice(&sh_to_wd.to_le_bytes());
                let sig = rpc.send_and_confirm(
                    bot,
                    &[bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(bot.pubkey(), true),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new(vault_auth, false),
                                AccountMeta::new_readonly(pool_pk, false),
                                AccountMeta::new_readonly(oracle_pk, false),
                                AccountMeta::new(spos, false),
                                AccountMeta::new(pv.short_escrow, false),
                                AccountMeta::new(c_pda, false),
                                AccountMeta::new_readonly(pools_prog, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: d,
                        },
                    ],
                )?;
                println!("[vault-mm-bot] {} JitCommitWithdraw SHORT shares={sh_to_wd} sig={sig}", m.symbol);
                return Ok(());
            }
        }

        // 3b. Otherwise, if a pool has an imbalance >= min_trade_usdc, match the LIGHTER side!
        let (light_side, imbalance) = if proj_l > proj_s + min_trade_usdc {
            (SIDE_SHORT, proj_l - proj_s)
        } else if proj_s > proj_l + min_trade_usdc {
            (SIDE_LONG, proj_s - proj_l)
        } else {
            continue;
        };

        // Compute max deployable under vault's on-chain per-pool & liquid-reserve caps
        let cur_pool_eq = pool_eq_map
            .iter()
            .find(|(p, _)| *p == pool_pk)
            .map(|(_, e)| *e)
            .unwrap_or(0);
        let max_pool_eq = (nav as u128 * vv.max_pool_bps as u128 / 10_000) as u64;
        let min_liq_req = (nav as u128 * vv.min_liquid_bps as u128 / 10_000) as u64;
        let avail_pool = max_pool_eq.saturating_sub(cur_pool_eq);
        let avail_free = free_usdc.saturating_sub(min_liq_req);
        let deploy_amt = imbalance.min(avail_pool).min(avail_free);
        if deploy_amt < min_trade_usdc {
            continue;
        }

        // Toxic-flow guard: verify live TCGplayer spot is within max_drift_bps of on-chain EWMA
        let elapsed = last_http.elapsed();
        if elapsed < Duration::from_millis(1200) {
            thread::sleep(Duration::from_millis(1200) - elapsed);
        }
        *last_http = Instant::now();
        let spot = match fetch_tcgplayer_micro_usd(m.tcgplayer_id, &m.printing) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("[vault-mm-bot] {} skip JIT (spot fetch err: {e})", m.symbol);
                continue;
            }
        };
        let drift_bps = if ov.ewma > 0 {
            (spot.abs_diff(ov.ewma) as u128 * 10_000 / ov.ewma as u128) as u64
        } else {
            10_000
        };
        if drift_bps > max_drift_bps {
            println!(
                "[vault-mm-bot] {} SKIP toxic flow: spot=${:.2} vs ewma=${:.2} ({drift_bps} bps > {max_drift_bps})",
                m.symbol,
                spot as f64 / 1e6,
                ov.ewma as f64 / 1e6
            );
            continue;
        }

        let c_pda = derive_commit_pda(&pools_prog, &pool_pk, &vault_auth, cid);
        let mut d = vec![4u8, light_side];
        d.extend_from_slice(&cid.to_le_bytes());
        d.extend_from_slice(&deploy_amt.to_le_bytes());
        let mut accounts = vec![
            AccountMeta::new(bot.pubkey(), true),
            AccountMeta::new(vault_pda, false),
            AccountMeta::new(vault_auth, false),
            AccountMeta::new(vv.vault_usdc, false),
            AccountMeta::new(pool_pk, false),
            AccountMeta::new_readonly(oracle_pk, false),
            AccountMeta::new(pv.vault_usdc, false),
            AccountMeta::new(c_pda, false),
            AccountMeta::new_readonly(pools_prog, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ];
        accounts.extend(trailing_metas.clone());

        let sig = rpc.send_and_confirm(
            bot,
            &[bot],
            &[
                ix_set_compute_unit_price(25_000),
                Instruction {
                    program_id: vault_prog,
                    accounts,
                    data: d,
                },
            ],
        )?;
        println!(
            "[vault-mm-bot] {} JIT matched side={light_side} amount=${:.2} sig={sig}",
            m.symbol,
            deploy_amt as f64 / 1e6
        );
        return Ok(());
    }

    Ok(())
}
