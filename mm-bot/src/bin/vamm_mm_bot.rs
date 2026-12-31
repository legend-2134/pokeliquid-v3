//! Pokeliquid v3.6 — Hardened Open vAMM MM Vault Bot (`vamm_mm_bot`).
//!
//! Operates the hardened non-custodial `pl-mm-vault` v3.6 (`PLVMVT01`) strictly on approved
//! flagship markets in `vamm-flagship-mainnet.json` (never auto-MMs unreviewed community markets):
//!
//! Hardening rails (v3.6):
//! 1. **Live TCGplayer double-check before EVERY `ArbOpenPosition`:** fetches fresh TCGplayer
//!    `pricepoints` and requires BOTH `pl-oracle` EWMA AND fresh TCGplayer spot to agree on
//!    direction with skew >= `arb_threshold_bps` (default 100 bps, covering 0.30% round-trip fee).
//! 2. **Exact half-peg sizing (never blind `free_usdc / 5`):** computes exact `dy` to move vAMM
//!    mark halfway back to fair value, hard-capped at `<= 5%` of Vault NAV per market, strictly 1x
//!    unleveraged (`notional == collateral`), max 6 simultaneous active slots.
//! 3. **Oracle staleness guard:** skips any market whose oracle is older than `2500` slots (~16m).
//! 4. **Dead-slot auto-pruner:** if a tracked `pos_pda` was liquidated (`None` / empty), calls
//!    `Tag 4 ArbClosePosition` immediately to prune it.
//! 5. **Per-position `-4%` stop-loss:** closes any active position whose live close equity drops
//!    below 96% of entry collateral.
//! 6. **Hourly `-5%` Vault NAV emergency circuit breaker:** tracks rolling 1h high-water NAV; if
//!    NAV drops > 5% below high-water mark, unwinds ALL active positions and halts new opens.

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{decode_oracle, ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG};
use serde::Deserialize;
use serde_json::Value;
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

const SIDE_LONG: u8 = 0;
const SIDE_SHORT: u8 = 1;
const MAX_BOT_ACTIVE_SLOTS: usize = 6; // 10 base + 18 triple accounts = 28 <= legacy tx limit
const MAX_ORACLE_AGE_SLOTS: u64 = 2500; // ~16 min max oracle staleness for opening new arbs
const MAX_MKT_ALLOC_BPS: u128 = 500; // 5% of Vault NAV hard cap per arb position
const STOP_LOSS_BPS: u128 = 400; // -4% per-position stop-loss
const CIRCUIT_BREAKER_DRAWDOWN_BPS: u128 = 500; // -5% hourly NAV drop -> unwind all & halt

#[derive(Debug, Clone, Deserialize)]
struct VammFlagshipMarket {
    symbol: String,
    tcgplayer_ids: Vec<(u64, String)>,
    oracle_pda: String,
    vamm_market_pda: String,
    vamm_vault_usdc: String,
}

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn r_u128(d: &[u8], o: usize) -> u128 {
    u128::from_le_bytes(d[o..o + 16].try_into().unwrap())
}

fn r_i128(d: &[u8], o: usize) -> i128 {
    i128::from_le_bytes(d[o..o + 16].try_into().unwrap())
}

fn r_addr(d: &[u8], o: usize) -> Address {
    Address::new_from_array(d[o..o + 32].try_into().unwrap())
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn derive_vault_pdas(
    vault_prog: &Address,
    vamm_prog: &Address,
    usdc_mint: &Address,
    vid: u8,
) -> (Address, Address, Address, Address) {
    let (vault, _) = Address::find_program_address(
        &[b"pl_vamm_mm", vamm_prog.as_ref(), usdc_mint.as_ref(), &[vid]],
        vault_prog,
    );
    let (auth, _) = Address::find_program_address(&[b"pl_vamm_auth", vault.as_ref()], vault_prog);
    let (vusdc, _) = Address::find_program_address(&[b"pl_vamm_usdc", vault.as_ref()], vault_prog);
    let (smint, _) = Address::find_program_address(&[b"pl_vamm_shares", vault.as_ref()], vault_prog);
    (vault, auth, vusdc, smint)
}

fn ix_system_transfer(from: Address, to: Address, lamports: u64) -> Instruction {
    let mut d = Vec::with_capacity(12);
    d.extend_from_slice(&2u32.to_le_bytes());
    d.extend_from_slice(&lamports.to_le_bytes());
    Instruction {
        program_id: SYSTEM_PROG,
        accounts: vec![AccountMeta::new(from, true), AccountMeta::new(to, false)],
        data: d,
    }
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v36-mmbot/0.3")
        .call()
        .map_err(|e| format!("http: {e}"))?
        .into_json()
        .map_err(|e| format!("json: {e}"))?;
    let arr = resp.as_array().ok_or("expected array")?;
    if printing != "Auto" {
        for row in arr {
            if row["printingType"].as_str() == Some(printing) {
                if let Some(p) = row["marketPrice"].as_f64() {
                    if p > 0.0 {
                        return Ok((p * 1_000_000.0).round() as u64);
                    }
                }
            }
        }
    }
    for pref in ["Foil", "Holofoil", "Normal", "1st Edition Holofoil", "Unlimited Holofoil"] {
        for row in arr {
            if row["printingType"].as_str() == Some(pref) {
                if let Some(p) = row["marketPrice"].as_f64() {
                    if p > 0.0 {
                        return Ok((p * 1_000_000.0).round() as u64);
                    }
                }
            }
        }
    }
    for row in arr {
        if let Some(p) = row["marketPrice"].as_f64() {
            if p > 0.0 {
                return Ok((p * 1_000_000.0).round() as u64);
            }
        }
    }
    Err(format!("no price for {product_id} {printing}"))
}

fn fetch_live_fair_price(ids: &[(u64, String)]) -> Result<u64, String> {
    if ids.is_empty() {
        return Err("empty tcgplayer_ids".into());
    }
    let mut prices = Vec::with_capacity(ids.len());
    for (i, (pid, pr)) in ids.iter().enumerate() {
        if i > 0 {
            thread::sleep(Duration::from_millis(1100));
        }
        prices.push(fetch_tcgplayer_micro_usd(*pid, pr)?);
    }
    prices.sort_unstable();
    let slice = if prices.len() >= 4 {
        &prices[1..prices.len() - 1]
    } else {
        &prices[..]
    };
    let sum: u128 = slice.iter().map(|&p| p as u128).sum();
    Ok((sum / slice.len() as u128) as u64)
}

/// Exact close-on-curve equity of a `pl-vamm` Position (matches on-chain `mark_position_equity`).
fn calc_mark_equity(mb: &[u8], pb: &[u8]) -> u64 {
    let x = r_u128(mb, 184);
    let y = r_u128(mb, 200);
    let fee_bps = r_u64(mb, 152) as u128;
    let dx = r_u64(pb, 80) as u128;
    let entry_notional = r_u64(pb, 88) as i128;
    let collateral = r_u64(pb, 96) as i128;
    let entry_funding = r_i128(pb, 104);
    let side = pb[120];
    if x == 0 || y == 0 || dx == 0 {
        return 0;
    }
    let k = x * y;
    let close_notional = if side == SIDE_LONG {
        let x_new = x + dx;
        let y_new = (k + x_new - 1) / x_new;
        y.saturating_sub(y_new)
    } else {
        if dx >= x {
            return 0;
        }
        let x_new = x - dx;
        let y_new = (k + x_new - 1) / x_new;
        y_new.saturating_sub(y)
    };
    let curve_pnl = if side == SIDE_LONG {
        close_notional as i128 - entry_notional
    } else {
        entry_notional - close_notional as i128
    };
    let cum_now = if side == SIDE_LONG {
        r_i128(mb, 232)
    } else {
        r_i128(mb, 248)
    };
    let funding_owed = ((cum_now - entry_funding) * (dx as i128)) / 1_000_000_000_000i128;
    let fee = ((close_notional * fee_bps + 9999) / 10_000) as i128;
    let eq = collateral + curve_pnl - funding_owed - fee;
    if eq > 0 { eq as u64 } else { 0 }
}

/// Computes exact quote size `dy` (micro-USDC) to push vAMM mark halfway back from `mark` to `fair`.
/// On `x * y = k`, `P = y/x`, so moving from `P` to `P_mid` shifts `y` by `|y * (sqrt(P_mid / P) - 1)|`.
fn compute_half_peg_quote(y: u128, mark: u128, fair: u128) -> u64 {
    if mark == 0 || fair == 0 || y == 0 {
        return 0;
    }
    let p_mid = (mark as f64 + fair as f64) * 0.5;
    let ratio = (p_mid / mark as f64).sqrt();
    let dy = (y as f64 * (ratio - 1.0).abs()).floor();
    if !dy.is_finite() || dy <= 0.0 {
        0
    } else {
        dy as u64
    }
}

fn close_slot(
    rpc: &RpcClient,
    bot: &solana_keypair::Keypair,
    vault_prog: Address,
    vamm_prog: Address,
    vault_pda: Address,
    vault_auth: Address,
    vault_usdc: Address,
    mkt_pk: Address,
    pos_pk: Address,
    mv_pk: Address,
    idx: usize,
) -> Result<String, String> {
    rpc.send_and_confirm(
        bot,
        &[bot],
        &[
            ix_set_compute_unit_price(25_000),
            Instruction {
                program_id: vault_prog,
                accounts: vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pk, false),
                    AccountMeta::new(pos_pk, false),
                    AccountMeta::new(mv_pk, false),
                    AccountMeta::new_readonly(vamm_prog, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![4u8, idx as u8],
            },
        ],
    )
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .unwrap_or_else(|| "https://api.mainnet-beta.solana.com".to_string());
    let bot_path = arg_val(&args, "--bot")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/deployer.json".to_string());
    let vault_prog = Address::from_str(
        &arg_val(&args, "--vault-program")
            .expect("--vault-program is required"),
    )
    .unwrap();
    let vamm_prog = Address::from_str(
        &arg_val(&args, "--vamm-program")
            .unwrap_or_else(|| "8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1".to_string()),
    )
    .unwrap();
    let usdc_mint = Address::from_str(
        &arg_val(&args, "--usdc-mint")
            .unwrap_or_else(|| "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_string()),
    )
    .unwrap();
    let manifest_path = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json".to_string());
    let poll_secs: u64 = arg_val(&args, "--poll-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(45);
    let arb_threshold_bps: u64 = arg_val(&args, "--arb-bps")
        .map(|s| s.parse().unwrap())
        .unwrap_or(100); // 1.00% minimum skew (strictly covers 0.30% round-trip fee + real edge)
    let init_mode = has_flag(&args, "--init");
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let bot = load_keypair_file(&bot_path).expect("load bot");
    let (vault_pda, vault_auth, vault_usdc, share_mint) =
        derive_vault_pdas(&vault_prog, &vamm_prog, &usdc_mint, 0);

    if init_mode {
        if rpc.get_account_data(&vault_pda).expect("rpc vault").is_none() {
            let mut d = vec![0u8];
            d.extend_from_slice(vamm_prog.as_ref());
            d.extend_from_slice(bot.pubkey().as_ref());
            d.push(0u8); // vault_id = 0
            d.extend_from_slice(&1_000_000u64.to_le_bytes()); // $1 min first
            d.extend_from_slice(&2500u64.to_le_bytes()); // 25% on-chain max/market
            d.extend_from_slice(&2000u64.to_le_bytes()); // 20% instant reserve
            d.extend_from_slice(&4500u64.to_le_bytes()); // ~30m permissionless unwind timeout
            let sig = rpc
                .send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        ix_system_transfer(bot.pubkey(), vault_auth, 15_000_000),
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
                .expect("InitVault v3.6 failed");
            println!(
                "[vamm-mm-bot] InitVault v3.6 vault={} auth={} usdc={} shares={} sig={}",
                vault_pda, vault_auth, vault_usdc, share_mint, sig
            );
        } else {
            println!("[vamm-mm-bot] Vault v3.6 already exists: {}", vault_pda);
        }
        if once {
            return;
        }
    }

    let mut last_count = 0usize;
    let mut high_water_nav: u64 = 0;
    let mut high_water_ts = Instant::now();
    let mut circuit_tripped = false;

    loop {
        let markets: Vec<VammFlagshipMarket> = match std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            Some(m) => m,
            None => {
                thread::sleep(Duration::from_secs(poll_secs));
                continue;
            }
        };
        if markets.len() != last_count {
            println!(
                "[vamm-mm-bot] v3.6 hardened watching {} flagship markets for vault={} (poll={}s, arb={}bps, max_alloc=5%, sl=-4%, cb=-5%/1h)",
                markets.len(),
                vault_pda,
                poll_secs,
                arb_threshold_bps
            );
            last_count = markets.len();
        }

        let Ok(Some(vb)) = rpc.get_account_data(&vault_pda) else {
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        };
        if vb.len() != 1008 || &vb[0..8] != b"PLVMVT01" {
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        }
        let Ok(now_slot) = rpc.get_slot() else {
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        };
        let free_usdc = rpc
            .get_account_data(&vault_usdc)
            .ok()
            .flatten()
            .map(|d| if d.len() >= 72 { r_u64(&d, 64) } else { 0 })
            .unwrap_or(0);
        let active_n = (vb[227] as usize).min(12);
        let next_pos_id = r_u64(&vb, 216);

        // Collect active (market, pos, oracle) triples & compute live Vault NAV
        let mut active_triples: Vec<(Address, Address, Address)> = Vec::with_capacity(active_n);
        let mut live_nav: u64 = free_usdc;
        let mut closed_or_pruned = false;

        for i in 0..active_n {
            let off = 240 + i * 64;
            let mkt_pk = r_addr(&vb, off);
            let pos_pk = r_addr(&vb, off + 32);
            let m_opt = markets
                .iter()
                .find(|x| Address::from_str(&x.vamm_market_pda).ok() == Some(mkt_pk));
            let Ok(Some(mb)) = rpc.get_account_data(&mkt_pk) else {
                continue;
            };
            if mb.len() != 352 {
                continue;
            }
            let oracle_pk = r_addr(&mb, 40);
            let mv_pk = r_addr(&mb, 104);
            active_triples.push((mkt_pk, pos_pk, oracle_pk));

            let pos_res = rpc.get_account_data(&pos_pk);
            match pos_res {
                Ok(None) => {
                    // Liquidated/deleted PDA -> prune dead slot immediately!
                    eprintln!("[vamm-mm-bot] ALERT: slot={} pos={} liquidated/deleted -> pruning immediately!", i, pos_pk);
                    if let Ok(sig) = close_slot(&rpc, &bot, vault_prog, vamm_prog, vault_pda, vault_auth, vault_usdc, mkt_pk, pos_pk, mv_pk, i) {
                        println!("[vamm-mm-bot] pruned dead slot={} sig={}", i, sig);
                        closed_or_pruned = true;
                        break;
                    }
                }
                Ok(Some(pb)) if pb.len() == 144 => {
                    let eq = calc_mark_equity(&mb, &pb);
                    live_nav = live_nav.saturating_add(eq);
                    let entry_collat = r_u64(&pb, 96);
                    let side = pb[120];
                    let mark = (r_u128(&mb, 200) * 1_000_000) / r_u128(&mb, 184);

                    let oracle_ewma = rpc
                        .get_account_data(&oracle_pk)
                        .ok()
                        .flatten()
                        .and_then(|ob| decode_oracle(&ob))
                        .map(|ov| ov.ewma as u128)
                        .unwrap_or(0);

                    let reverted = oracle_ewma > 0
                        && ((side == SIDE_SHORT && mark <= oracle_ewma)
                            || (side == SIDE_LONG && mark >= oracle_ewma));
                    let stop_loss_hit = entry_collat > 0
                        && (eq as u128) * 10_000 < (entry_collat as u128) * (10_000 - STOP_LOSS_BPS);

                    if reverted || stop_loss_hit || circuit_tripped {
                        let reason = if circuit_tripped {
                            "CIRCUIT_BREAKER"
                        } else if stop_loss_hit {
                            "STOP_LOSS(-4%)"
                        } else {
                            "REVERT_PROFIT"
                        };
                        let sym = m_opt.map(|m| m.symbol.as_str()).unwrap_or("UNKNOWN");
                        match close_slot(&rpc, &bot, vault_prog, vamm_prog, vault_pda, vault_auth, vault_usdc, mkt_pk, pos_pk, mv_pk, i) {
                            Ok(sig) => {
                                println!(
                                    "[vamm-mm-bot] {} ArbClose slot={} reason={} eq=${:.2}/collat=${:.2} sig={}",
                                    sym,
                                    i,
                                    reason,
                                    eq as f64 / 1e6,
                                    entry_collat as f64 / 1e6,
                                    sig
                                );
                                closed_or_pruned = true;
                                break;
                            }
                            Err(e) => eprintln!("[vamm-mm-bot] {} close err: {e}", sym),
                        }
                    }
                }
                _ => {}
            }
        }

        if closed_or_pruned {
            if once {
                break;
            }
            thread::sleep(Duration::from_secs(5));
            continue;
        }

        // Update 1-hour rolling high-water NAV & check -5% emergency circuit breaker
        if high_water_ts.elapsed() >= Duration::from_secs(3600) || high_water_nav == 0 {
            high_water_nav = live_nav;
            high_water_ts = Instant::now();
        } else if live_nav > high_water_nav {
            high_water_nav = live_nav;
        } else if high_water_nav >= 50_000_000 // engage CB above $50 TVL so tiny $5 seed LP noise doesn't false-trip
            && (live_nav as u128) * 10_000 < (high_water_nav as u128) * (10_000 - CIRCUIT_BREAKER_DRAWDOWN_BPS)
        {
            if !circuit_tripped {
                eprintln!(
                    "[vamm-mm-bot] EMERGENCY CIRCUIT BREAKER TRIPPED! NAV=${:.2} < 95% of 1h HWM=${:.2}. Unwinding all positions & halting opens!",
                    live_nav as f64 / 1e6,
                    high_water_nav as f64 / 1e6
                );
                circuit_tripped = true;
            }
        }

        if circuit_tripped {
            if once {
                break;
            }
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        }

        // 2. Scan flagship markets for >= arb_threshold_bps skew WITH live TCGplayer confirmation
        if free_usdc >= 10_000_000
            && active_n < MAX_BOT_ACTIVE_SLOTS
            && active_triples.len() == active_n
        {
            let max_collat_nav = ((live_nav as u128) * MAX_MKT_ALLOC_BPS / 10_000) as u64;
            for m in &markets {
                thread::sleep(Duration::from_millis(800));
                let mkt_pk = Address::from_str(&m.vamm_market_pda).unwrap();
                if active_triples.iter().any(|(mp, _, _)| mp == &mkt_pk) {
                    continue;
                }
                let oracle_pk = Address::from_str(&m.oracle_pda).unwrap();
                let (Ok(Some(mb)), Ok(Some(ob))) = (
                    rpc.get_account_data(&mkt_pk),
                    rpc.get_account_data(&oracle_pk),
                ) else {
                    continue;
                };
                if mb.len() != 352 {
                    continue;
                }
                let Some(ov) = decode_oracle(&ob) else { continue; };
                if ov.settled || ov.ewma == 0 {
                    continue;
                }
                // Guard 1: Oracle must be fresh (< 2500 slots ~16 min)
                let oracle_age = now_slot.saturating_sub(ov.last_obs_slot);
                if oracle_age > MAX_ORACLE_AGE_SLOTS {
                    continue;
                }

                let x = r_u128(&mb, 184);
                let y = r_u128(&mb, 200);
                if x == 0 || y == 0 {
                    continue;
                }
                let mark = (y * 1_000_000) / x;
                let oracle = ov.ewma as u128;
                let diff = mark.abs_diff(oracle);
                let skew_bps = (diff * 10_000 / oracle) as u64;
                if skew_bps < arb_threshold_bps {
                    continue;
                }

                // Guard 2: LIVE TCGplayer double-check BEFORE opening to kill stale-oracle front-running!
                let live_tcg = match fetch_live_fair_price(&m.tcgplayer_ids) {
                    Ok(px) if px > 0 => px as u128,
                    Ok(_) => continue,
                    Err(e) => {
                        eprintln!("[vamm-mm-bot] {} live tcgplayer check failed ({e}), skipping arb", m.symbol);
                        continue;
                    }
                };
                let side_oracle = if mark > oracle { SIDE_SHORT } else { SIDE_LONG };
                let side_tcg = if mark > live_tcg { SIDE_SHORT } else { SIDE_LONG };
                let tcg_skew_bps = (mark.abs_diff(live_tcg) * 10_000 / live_tcg) as u64;
                if side_oracle != side_tcg || tcg_skew_bps < arb_threshold_bps {
                    println!(
                        "[vamm-mm-bot] {} SKIP stale-oracle trap! mark=${:.2} oracle=${:.2} ({}bps) live_tcg=${:.2} ({}bps)",
                        m.symbol,
                        mark as f64 / 1e6,
                        oracle as f64 / 1e6,
                        skew_bps,
                        live_tcg as f64 / 1e6,
                        tcg_skew_bps
                    );
                    continue;
                }

                // Conservative fair value closer to mark so we never overshoot either oracle or live TCGplayer
                let fair_conservative = if side_oracle == SIDE_SHORT {
                    oracle.max(live_tcg)
                } else {
                    oracle.min(live_tcg)
                };
                let half_peg_dy = compute_half_peg_quote(y, mark, fair_conservative);
                let max_free_keep = free_usdc.saturating_sub((live_nav / 5).max(2_000_000));
                let collat = half_peg_dy.min(max_collat_nav).min(max_free_keep);
                if collat < 1_000_000 {
                    continue;
                }
                let notional = collat; // Strict 1x unleveraged arb!

                let (new_pos, _) = Address::find_program_address(
                    &[b"pl_vamm_pos", mkt_pk.as_ref(), vault_auth.as_ref(), &next_pos_id.to_le_bytes()],
                    &vamm_prog,
                );
                let mv_pk = Address::from_str(&m.vamm_vault_usdc).unwrap();

                let mut d = vec![3u8, side_oracle];
                d.extend_from_slice(&collat.to_le_bytes());
                d.extend_from_slice(&notional.to_le_bytes());

                let mut accts = vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pk, false),
                    AccountMeta::new(mv_pk, false),
                    AccountMeta::new(new_pos, false),
                    AccountMeta::new_readonly(vamm_prog, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ];
                for (am, ap, ao) in &active_triples {
                    accts.push(AccountMeta::new_readonly(*am, false));
                    accts.push(AccountMeta::new_readonly(*ap, false));
                    accts.push(AccountMeta::new_readonly(*ao, false));
                }

                match rpc.send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction { program_id: vault_prog, accounts: accts, data: d },
                    ],
                ) {
                    Ok(sig) => {
                        println!(
                            "[vamm-mm-bot] {} ArbOpen side={} oracle_skew={}bps tcg_skew={}bps collat=${:.2} (half-peg=${:.2}) sig={}",
                            m.symbol,
                            side_oracle,
                            skew_bps,
                            tcg_skew_bps,
                            collat as f64 / 1e6,
                            half_peg_dy as f64 / 1e6,
                            sig
                        );
                        break;
                    }
                    Err(e) => eprintln!("[vamm-mm-bot] {} arb open err: {e}", m.symbol),
                }
            }
        }

        if once {
            break;
        }
        thread::sleep(Duration::from_secs(poll_secs));
    }
}
