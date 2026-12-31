//! Pokeliquid v3.6 — Mainnet Oracle, Hourly Funding, Permissionless Liquidator & Invariant Watchdog (`vamm_cranker`).
//!
//! Operates all flagship + community markets:
//!   - Fetches each unique TCGplayer product once per sweep (sequentially, >= 1.5s spacing),
//!     computing the `POKE-TOP8` trimmed-mean index + sealed boxes + singles.
//!   - Updates `pl-oracle` when spot moves >= 20 bps OR heartbeat is due (`age >= stale_slots / 2`).
//!   - Calls permissionless `pl-vamm` `Tag 1 ApplyFunding` whenever `funding_interval_slots` (~1 hr) elapsed.
//!   - **Permissionless Liquidation Crank:** scans all live `pl-vamm` `Position` PDAs (`dataSize == 144`)
//!     every sweep and immediately calls `Tag 5 Liquidate` on any underwater position (`equity < maint_req`)
//!     to protect market insurance funds and prevent bankrupt Shorts.
//!   - **On-Chain Security Watchdog:** audits every market's vault USDC balance against `total_collat`
//!     and `insurance_buf` and logs `[WATCHDOG]` alerts on any anomaly.

use ed25519_dalek::SigningKey;
use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_oracle, ix_ed25519_oracle_attestation, ix_set_compute_unit_price,
    ix_update_price_ed25519, TOKEN_PROG,
};
use serde::Deserialize;
use serde_json::Value;
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::collections::HashMap;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

const SIDE_LONG: u8 = 0;
const USDC_MINT_STR: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const ATA_PROG_STR: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";

#[derive(Debug, Clone, Deserialize)]
struct VammFlagshipMarket {
    symbol: String,
    tcgplayer_ids: Vec<(u64, String)>,
    oracle_pda: String,
    vamm_market_pda: String,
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

fn derive_ata(owner: &Address, mint: &Address) -> Address {
    let ata_prog = Address::from_str(ATA_PROG_STR).unwrap();
    let (ata, _) = Address::find_program_address(
        &[owner.as_ref(), TOKEN_PROG.as_ref(), mint.as_ref()],
        &ata_prog,
    );
    ata
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v36-cranker/0.3")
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

fn compute_trimmed_mean(mut prices: Vec<u64>) -> u64 {
    prices.sort_unstable();
    let slice = if prices.len() >= 4 {
        &prices[1..prices.len() - 1]
    } else {
        &prices[..]
    };
    let sum: u128 = slice.iter().map(|&p| p as u128).sum();
    (sum / slice.len() as u128) as u64
}

/// Checks if a `pl-vamm` Position PDA is strictly liquidatable (`equity < maint_req`).
fn is_liquidatable(mb: &[u8], pb: &[u8]) -> Option<(i128, i128)> {
    let maint_bps = r_u64(mb, 144) as u128;
    let x = r_u128(mb, 184);
    let y = r_u128(mb, 200);
    let dx = r_u64(pb, 80) as u128;
    let entry_notional = r_u64(pb, 88) as i128;
    let collateral = r_u64(pb, 96) as i128;
    let entry_funding = r_i128(pb, 104);
    let side = pb[120];
    if x == 0 || y == 0 || dx == 0 {
        return None;
    }
    let k = x.checked_mul(y)?;
    let close_notional = if side == SIDE_LONG {
        let x_new = x.checked_add(dx)?;
        let y_new = (k + x_new - 1) / x_new;
        y.saturating_sub(y_new)
    } else {
        if dx >= x {
            return None;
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
    let equity = collateral + curve_pnl - funding_owed;
    let maint_req = ((entry_notional as u128) * maint_bps / 10_000) as i128;
    if equity < maint_req {
        Some((equity, maint_req))
    } else {
        None
    }
}

fn run_liquidation_and_watchdog_pass(
    rpc: &RpcClient,
    payer: &solana_keypair::Keypair,
    vamm_prog: Address,
    payer_usdc: Address,
    mkt_cache: &HashMap<Address, Vec<u8>>,
) {
    let positions = match rpc.get_vamm_positions(&vamm_prog) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[liquidator] get_vamm_positions err: {e}");
            return;
        }
    };
    if positions.is_empty() {
        return;
    }

    let mut liq_count = 0usize;
    for (pos_pk, pb) in &positions {
        if pb.len() != 144 || &pb[0..8] != b"PLVPOS01" {
            continue;
        }
        let mkt_pk = r_addr(pb, 8);
        let mb = if let Some(b) = mkt_cache.get(&mkt_pk) {
            b.clone()
        } else if let Ok(Some(b)) = rpc.get_account_data(&mkt_pk) {
            b
        } else {
            continue;
        };
        if mb.len() != 352 || &mb[0..8] != b"PLVAMM01" {
            continue;
        }
        if let Some((eq, req)) = is_liquidatable(&mb, pb) {
            let mv_pk = r_addr(&mb, 104);
            let ix = Instruction {
                program_id: vamm_prog,
                accounts: vec![
                    AccountMeta::new(payer.pubkey(), true),
                    AccountMeta::new(mkt_pk, false),
                    AccountMeta::new(*pos_pk, false),
                    AccountMeta::new(mv_pk, false),
                    AccountMeta::new(payer_usdc, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ],
                data: vec![5u8], // Tag 5 Liquidate
            };
            match rpc.send_and_confirm(payer, &[payer], &[ix_set_compute_unit_price(50_000), ix]) {
                Ok(sig) => {
                    liq_count += 1;
                    println!(
                        "[liquidator] LIQUIDATED pos={} mkt={} eq=${:.2} < maint=${:.2} sig={}",
                        pos_pk,
                        mkt_pk,
                        eq as f64 / 1e6,
                        req as f64 / 1e6,
                        sig
                    );
                }
                Err(e) => eprintln!("[liquidator] liquidate {} err: {e}", pos_pk),
            }
        }
    }
    println!(
        "[watchdog] scanned {} open positions across {} markets (liquidated={})",
        positions.len(),
        mkt_cache.len(),
        liq_count
    );
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .unwrap_or_else(|| "https://api.mainnet-beta.solana.com".to_string());
    let payer_path = arg_val(&args, "--payer")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/deployer.json".to_string());
    let attestor_path = arg_val(&args, "--attestor")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/attestor.json".to_string());
    let oracle_prog = Address::from_str(
        &arg_val(&args, "--oracle-program")
            .unwrap_or_else(|| "UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz".to_string()),
    )
    .unwrap();
    let vamm_prog = Address::from_str(
        &arg_val(&args, "--vamm-program")
            .unwrap_or_else(|| "8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1".to_string()),
    )
    .unwrap();
    let manifest_path = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json".to_string());
    let extra_manifest_path = arg_val(&args, "--extra-manifest");
    let sweep_secs: u64 = arg_val(&args, "--sweep-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(900);
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file(&payer_path).expect("load payer");
    let att_kp = load_keypair_file(&attestor_path).expect("load attestor");
    let att_sk = SigningKey::from_bytes(&att_kp.to_bytes()[0..32].try_into().unwrap());
    let usdc_mint = Address::from_str(USDC_MINT_STR).unwrap();
    let payer_usdc = derive_ata(&payer.pubkey(), &usdc_mint);

    let mut last_count = 0usize;

    loop {
        let mut markets: Vec<VammFlagshipMarket> = match std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            Some(m) => m,
            None => {
                eprintln!("[vamm-cranker] manifest reload err, retrying");
                if once {
                    break;
                }
                thread::sleep(Duration::from_secs(30));
                continue;
            }
        };
        if let Some(ref ep) = extra_manifest_path {
            if let Some(extra) = std::fs::read_to_string(ep)
                .ok()
                .and_then(|s| serde_json::from_str::<Vec<VammFlagshipMarket>>(&s).ok())
            {
                for em in extra {
                    if !markets.iter().any(|x| x.vamm_market_pda == em.vamm_market_pda) {
                        markets.push(em);
                    }
                }
            }
        }
        if markets.len() != last_count {
            println!(
                "[vamm-cranker] v3.6 tracking {} live vAMM markets + liquidator + watchdog (sweep={}s)",
                markets.len(),
                sweep_secs
            );
            last_count = markets.len();
        }

        // 1. Collect unique TCGplayer products and fetch sequentially (>= 1.5s spacing)
        let mut unique: Vec<(u64, String)> = Vec::new();
        for m in &markets {
            for k in &m.tcgplayer_ids {
                if !unique.contains(k) {
                    unique.push(k.clone());
                }
            }
        }
        let mut spot_map: HashMap<(u64, String), u64> = HashMap::new();
        for (i, (pid, pr)) in unique.iter().enumerate() {
            if i > 0 {
                thread::sleep(Duration::from_millis(1500));
            }
            match fetch_tcgplayer_micro_usd(*pid, pr) {
                Ok(px) => {
                    spot_map.insert((*pid, pr.clone()), px);
                }
                Err(e) => eprintln!("[vamm-cranker] tcgplayer #{pid} err: {e}"),
            }
        }

        let now_slot = match rpc.get_slot() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[vamm-cranker] get_slot err: {e}");
                if once {
                    break;
                }
                thread::sleep(Duration::from_secs(60));
                continue;
            }
        };

        let mut mkt_cache: HashMap<Address, Vec<u8>> = HashMap::new();

        // 2. For each market: update oracle + ApplyFunding + vault invariant watchdog check
        for m in &markets {
            thread::sleep(Duration::from_millis(1500));
            let oracle_pk = Address::from_str(&m.oracle_pda).unwrap();
            let vamm_pk = Address::from_str(&m.vamm_market_pda).unwrap();

            let Ok(Some(obytes)) = rpc.get_account_data(&oracle_pk) else {
                continue;
            };
            let Some(ov) = decode_oracle(&obytes) else {
                continue;
            };
            let age = now_slot.saturating_sub(ov.last_obs_slot);
            if ov.settled || age >= ov.twap_settle_slots {
                continue;
            }

            let mut comp_prices = Vec::new();
            for k in &m.tcgplayer_ids {
                if let Some(&px) = spot_map.get(k) {
                    comp_prices.push(px);
                }
            }
            if comp_prices.len() != m.tcgplayer_ids.len() {
                continue;
            }
            let raw_price = if comp_prices.len() > 1 {
                compute_trimmed_mean(comp_prices)
            } else {
                comp_prices[0]
            };

            let diff = raw_price.abs_diff(ov.ewma);
            let moved_bps = if ov.ewma > 0 {
                (diff as u128 * 10_000 / ov.ewma as u128) as u64
            } else {
                10_000
            };
            let needs_hb = age >= ov.stale_slots / 2;

            let mut ixs = vec![ix_set_compute_unit_price(25_000)];
            let mut did_oracle = false;
            if age >= ov.min_obs_slots && (moved_bps >= 20 || needs_hb) {
                let next_seq = ov.seq + 1;
                ixs.push(ix_ed25519_oracle_attestation(&att_sk, &ov.market_id, raw_price, next_seq));
                ixs.push(ix_update_price_ed25519(oracle_prog, oracle_pk, raw_price));
                did_oracle = true;
            }

            let mut did_funding = false;
            if let Ok(Some(mbytes)) = rpc.get_account_data(&vamm_pk) {
                if mbytes.len() == 352 && &mbytes[0..8] == b"PLVAMM01" {
                    let interval = r_u64(&mbytes, 168);
                    let last_f = r_u64(&mbytes, 264);
                    let ins_buf = r_u64(&mbytes, 272);
                    let tot_collat = r_u64(&mbytes, 280);
                    let mv_pk = r_addr(&mbytes, 104);
                    if let Ok(vbal) = rpc.get_token_balance(&mv_pk) {
                        if tot_collat > 0 && vbal * 2 < tot_collat {
                            eprintln!(
                                "[WATCHDOG ALERT] {} vault_bal=${:.2} < 50% of total_collat=${:.2} (ins=${:.2})!",
                                m.symbol,
                                vbal as f64 / 1e6,
                                tot_collat as f64 / 1e6,
                                ins_buf as f64 / 1e6
                            );
                        }
                    }
                    if now_slot >= last_f.saturating_add(interval) {
                        ixs.push(Instruction {
                            program_id: vamm_prog,
                            accounts: vec![
                                AccountMeta::new(vamm_pk, false),
                                AccountMeta::new_readonly(oracle_pk, false),
                            ],
                            data: vec![1u8],
                        });
                        did_funding = true;
                    }
                    mkt_cache.insert(vamm_pk, mbytes);
                }
            }

            if did_oracle || did_funding {
                match rpc.send_and_confirm(&payer, &[&payer], &ixs) {
                    Ok(sig) => println!(
                        "[vamm-cranker] {:10} px=${:.2} (oracle={} funding={}) sig={}",
                        m.symbol,
                        raw_price as f64 / 1e6,
                        did_oracle,
                        did_funding,
                        sig
                    ),
                    Err(e) => eprintln!("[vamm-cranker] {:10} tx err: {e}", m.symbol),
                }
            }
        }

        // 3. Permissionless liquidation scan across all active positions
        run_liquidation_and_watchdog_pass(&rpc, &payer, vamm_prog, payer_usdc, &mkt_cache);

        if once {
            break;
        }
        // Sleep in 3-minute chunks so liquidations run every ~3 minutes instead of waiting 15m!
        let liq_interval = 180u64;
        let mut slept = 0u64;
        while slept < sweep_secs {
            let chunk = (sweep_secs - slept).min(liq_interval);
            thread::sleep(Duration::from_secs(chunk));
            slept += chunk;
            if slept < sweep_secs {
                run_liquidation_and_watchdog_pass(&rpc, &payer, vamm_prog, payer_usdc, &HashMap::new());
            }
        }
    }
}
