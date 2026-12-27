//! Pokeliquid v3 — Multi-Market Mainnet Oracle Cranker Daemon (`mainnet_cranker`).
//!
//! - Watches all markets in the JSON manifest (`markets-mainnet.json`).
//! - Fast-tracks any pool that has a pending commit (`PLCMIT01`) waiting for `target_seq > pool.last_seq`
//!   so user commits settle in ~15 seconds.
//! - Otherwise pushes a heartbeat + live TCGplayer price update before `stale_slots / 2` (~10 min)
//!   or when the live price moves >= 25 bps, keeping all feeds permanently Active at minimal SOL cost.
//! - Strictly respects <= 1 req/s sequentially on `mpapi.tcgplayer.com`.

use ed25519_dalek::SigningKey;
use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_commit, decode_oracle, decode_pool, ix_apply_tick, ix_ed25519_oracle_attestation,
    ix_set_compute_unit_price, ix_update_price_ed25519,
};
use serde::Deserialize;
use serde_json::Value;
use solana_address::Address;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize)]
struct MarketEntry {
    symbol: String,
    tcgplayer_id: u64,
    printing: String,
    oracle_pda: String,
    pool_pda: String,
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
        .set("user-agent", "pokeliquid-v3-cranker/0.1")
        .call()
        .map_err(|e| format!("tcgplayer http err: {e}"))?
        .into_json()
        .map_err(|e| format!("tcgplayer json err: {e}"))?;
    let arr = resp.as_array().ok_or("expected pricepoints array")?;
    for row in arr {
        if row["printingType"].as_str() == Some(printing) {
            if let Some(p) = row["marketPrice"].as_f64() {
                if p > 0.0 {
                    return Ok((p * 1_000_000.0).round() as u64);
                }
            }
        }
    }
    Err(format!("no price for {product_id} {printing}"))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .expect("--rpc or PL_USDC_RPC");
    let payer_path = arg_val(&args, "--payer").expect("--payer");
    let attestor_path = arg_val(&args, "--attestor").expect("--attestor");
    let oracle_prog =
        Address::from_str(&arg_val(&args, "--oracle-program").expect("--oracle-program"))
            .expect("oracle-program");
    let pools_prog = Address::from_str(&arg_val(&args, "--pools-program").expect("--pools-program"))
        .expect("pools-program");
    let manifest_path = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/markets-mainnet.json".to_string());
    let poll_secs: u64 = arg_val(&args, "--poll-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(20);
    let price_poll_secs: u64 = arg_val(&args, "--price-poll-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(300);
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file(&payer_path).expect("load payer");
    let att_kp = load_keypair_file(&attestor_path).expect("load attestor");
    let att_sk = SigningKey::from_bytes(&att_kp.to_bytes()[0..32].try_into().unwrap());

    let raw = std::fs::read_to_string(&manifest_path).expect("read manifest");
    let markets: Vec<MarketEntry> = serde_json::from_str(&raw).expect("parse manifest");
    println!(
        "[mainnet-cranker] loaded {} markets (poll={}s, price_poll={}s)",
        markets.len(),
        poll_secs,
        price_poll_secs
    );

    let mut last_price_sweep = Instant::now() - Duration::from_secs(price_poll_secs + 1);
    let mut last_http = Instant::now() - Duration::from_secs(2);

    loop {
        let do_price_sweep = once || last_price_sweep.elapsed() >= Duration::from_secs(price_poll_secs);
        let now_slot = match rpc.get_slot() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("[mainnet-cranker] get_slot err: {e}");
                if once {
                    std::process::exit(1);
                }
                thread::sleep(Duration::from_secs(poll_secs));
                continue;
            }
        };

        for m in &markets {
            let oracle_pk = Address::from_str(&m.oracle_pda).expect("oracle_pda");
            let pool_pk = Address::from_str(&m.pool_pda).expect("pool_pda");

            let Ok(Some(obytes)) = rpc.get_account_data(&oracle_pk) else {
                continue;
            };
            let Some(ov) = decode_oracle(&obytes) else {
                continue;
            };
            if ov.settled {
                continue;
            }
            let Ok(Some(pbytes)) = rpc.get_account_data(&pool_pk) else {
                continue;
            };
            let Some(pv) = decode_pool(&pbytes) else {
                continue;
            };

            let age = now_slot.saturating_sub(ov.last_obs_slot);
            if age < ov.min_obs_slots || age >= ov.twap_settle_slots {
                continue;
            }

            // Check if any pending commit needs a tick
            let has_pending_commit = rpc
                .get_pool_commits(&pools_prog, &pool_pk)
                .map(|cs| {
                    cs.iter().any(|(_, d)| {
                        decode_commit(d)
                            .map(|c| c.target_seq > pv.last_seq)
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);

            // Heartbeat before half of stale_slots elapses so feed never flips StaleReduceOnly
            let needs_heartbeat = age >= ov.stale_slots / 2;

            if !has_pending_commit && !needs_heartbeat && !do_price_sweep {
                continue;
            }

            // Enforce >= 1.2s spacing between TCGplayer HTTP fetches
            let elapsed_http = last_http.elapsed();
            if elapsed_http < Duration::from_millis(1200) {
                thread::sleep(Duration::from_millis(1200) - elapsed_http);
            }
            last_http = Instant::now();

            let raw_price = match fetch_tcgplayer_micro_usd(m.tcgplayer_id, &m.printing) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("[mainnet-cranker] {} fetch err: {e}", m.symbol);
                    continue;
                }
            };

            let diff = raw_price.abs_diff(ov.ewma);
            let moved_bps = if ov.ewma > 0 {
                (diff as u128 * 10_000 / ov.ewma as u128) as u64
            } else {
                10_000
            };

            if !once && !has_pending_commit && !needs_heartbeat && moved_bps < 25 {
                continue;
            }

            let next_seq = ov.seq + 1;
            let mut ixs = vec![
                ix_set_compute_unit_price(25_000),
                ix_ed25519_oracle_attestation(&att_sk, &ov.market_id, raw_price, next_seq),
                ix_update_price_ed25519(oracle_prog, oracle_pk, raw_price),
            ];
            if !pv.settled {
                ixs.push(ix_apply_tick(pools_prog, pool_pk, oracle_pk));
            }

            match rpc.send_and_confirm(&payer, &[&payer], &ixs) {
                Ok(sig) => println!(
                    "[mainnet-cranker] {} seq={next_seq} price=${:.2} (age={age}, pend={has_pending_commit}, hb={needs_heartbeat}) sig={sig}",
                    m.symbol,
                    raw_price as f64 / 1_000_000.0
                ),
                Err(e) => eprintln!("[mainnet-cranker] {} tx err: {e}", m.symbol),
            }
        }

        if do_price_sweep {
            last_price_sweep = Instant::now();
        }
        if once {
            break;
        }
        thread::sleep(Duration::from_secs(poll_secs));
    }
}
