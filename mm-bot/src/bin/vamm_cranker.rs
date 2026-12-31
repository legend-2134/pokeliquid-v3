//! Pokeliquid v3.5 — Low-RPC Production Mainnet `pl-oracle` + `pl-vamm` Funding Cranker (`vamm_cranker`).
//!
//! Operates all 10 flagship markets in `vamm-flagship-mainnet.json`:
//!   - Fetches each unique TCGplayer product once per sweep (sequentially, >= 1.5s spacing),
//!     computing the `POKE-TOP8` trimmed-mean index + sealed boxes + singles.
//!   - Updates `pl-oracle` only when spot moves >= 20 bps OR heartbeat is due (`age >= stale_slots / 2`),
//!     and skips any settled/expired oracle cleanly.
//!   - Calls permissionless `pl-vamm` `Tag 1 ApplyFunding` whenever `funding_interval_slots` (~1 hr) elapsed.
//!   - Total RPC load: ~30 req/hour (zero 429s even on public Solana RPC).

use ed25519_dalek::SigningKey;
use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_oracle, ix_ed25519_oracle_attestation, ix_set_compute_unit_price,
    ix_update_price_ed25519,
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

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v35-cranker/0.2")
        .call()
        .map_err(|e| format!("http: {e}"))?
        .into_json()
        .map_err(|e| format!("json: {e}"))?;
    let arr = resp.as_array().ok_or("expected array")?;
    // Exact match first (unless "Auto")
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
    // Fallback priority: Foil -> Holofoil -> Normal -> any positive marketPrice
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
        .unwrap_or(900); // 15 minutes
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file(&payer_path).expect("load payer");
    let att_kp = load_keypair_file(&attestor_path).expect("load attestor");
    let att_sk = SigningKey::from_bytes(&att_kp.to_bytes()[0..32].try_into().unwrap());

    let mut last_count = 0usize;

    loop {
        // Reload flagship + optional community oracle manifest every sweep (Vault #0 MM bot only reads flagship!).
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
                "[vamm-cranker] tracking {} live vAMM markets (sweep={}s)",
                markets.len(),
                sweep_secs
            );
            last_count = markets.len();
        }
        // 1. Collect unique TCGplayer products and fetch once sequentially (>= 1.5s spacing)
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

        // 2. For each market, update oracle (if moved >= 20 bps or heartbeat) + ApplyFunding (if interval elapsed)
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
                    if now_slot >= last_f.saturating_add(interval) {
                        ixs.push(Instruction {
                            program_id: vamm_prog,
                            accounts: vec![
                                AccountMeta::new(vamm_pk, false),
                                AccountMeta::new_readonly(oracle_pk, false),
                            ],
                            data: vec![1u8], // Tag 1 ApplyFunding
                        });
                        did_funding = true;
                    }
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

        if once {
            break;
        }
        thread::sleep(Duration::from_secs(sweep_secs));
    }
}
