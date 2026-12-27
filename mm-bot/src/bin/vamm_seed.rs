//! Pokeliquid v3.5 — Mainnet vAMM Market Seeder (`vamm_seed`).
//!
//! Creates zero-seed, zero-OI-cap `pl-vamm` markets on Solana Mainnet bound directly to every live
//! `pl-oracle` PDA in `markets-mainnet.json`:
//!   - Virtual quote depth D = $50,000 (`50_000_000_000`)
//!   - Max leverage = 3x (`3`)
//!   - Maintenance margin = 10% (`1000` bps)
//!   - Taker fee = 0.15% (`15` bps, 100% into in-market insurance buffer, 0% protocol rake)
//!   - Hard-capped zero-sum funding = 2 bps/hr (`48 bps/day`, interval = `9000` slots ~1h)
//!   - Per-tx impact guard = 5% (`500` bps)

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG};
use serde::{Deserialize, Serialize};
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;

#[derive(Debug, Clone, Deserialize)]
struct MarketEntry {
    symbol: String,
    name: String,
    tcgplayer_id: u64,
    printing: String,
    oracle_pda: String,
}

#[derive(Debug, Clone, Serialize)]
struct VammManifestEntry {
    symbol: String,
    name: String,
    tcgplayer_id: u64,
    printing: String,
    oracle_pda: String,
    vamm_market_pda: String,
    vamm_vault_usdc: String,
    init_quote_depth_usdc: u64,
    max_leverage: u64,
    max_funding_bps_hr: u64,
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .expect("--rpc or PL_USDC_RPC");
    let payer_path = arg_val(&args, "--payer").expect("--payer");
    let oracle_prog = Address::from_str(&arg_val(&args, "--oracle-program").expect("--oracle-program"))
        .expect("oracle-program");
    let vamm_prog = Address::from_str(&arg_val(&args, "--vamm-program").expect("--vamm-program"))
        .expect("vamm-program");
    let usdc_mint = Address::from_str(
        &arg_val(&args, "--usdc-mint")
            .unwrap_or_else(|| "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_string()),
    )
    .expect("usdc-mint");
    let manifest_in = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/markets-mainnet.json".to_string());
    let out_path = arg_val(&args, "--out")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/vamm-mainnet.json".to_string());

    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file(&payer_path).expect("load payer");
    let markets: Vec<MarketEntry> =
        serde_json::from_str(&std::fs::read_to_string(&manifest_in).expect("read manifest"))
            .expect("parse manifest");

    let nonce = 0u8;
    let init_depth: u64 = 50_000_000_000; // $50,000 virtual depth ($0 USDC seed!)
    let max_lev: u64 = 3;
    let maint_bps: u64 = 1000;
    let taker_fee_bps: u64 = 15;
    let max_funding_bps: u64 = 2; // 2 bps/hr = 48 bps/day max
    let funding_interval: u64 = 9000; // ~1 hr
    let max_tx_impact_bps: u64 = 500; // 5%

    let mut out = Vec::new();
    for m in &markets {
        let oracle_pda = Address::from_str(&m.oracle_pda).expect("oracle_pda");
        let (mkt_pda, _) = Address::find_program_address(
            &[b"pl_vamm_mkt", oracle_pda.as_ref(), &[nonce]],
            &vamm_prog,
        );
        let (vault_usdc, _) =
            Address::find_program_address(&[b"pl_vamm_vault", mkt_pda.as_ref()], &vamm_prog);

        if rpc.get_account_data(&mkt_pda).expect("rpc mkt").is_none() {
            let mut d = vec![0u8];
            d.extend_from_slice(oracle_prog.as_ref());
            d.push(nonce);
            d.extend_from_slice(&init_depth.to_le_bytes());
            d.extend_from_slice(&max_lev.to_le_bytes());
            d.extend_from_slice(&maint_bps.to_le_bytes());
            d.extend_from_slice(&taker_fee_bps.to_le_bytes());
            d.extend_from_slice(&max_funding_bps.to_le_bytes());
            d.extend_from_slice(&funding_interval.to_le_bytes());
            d.extend_from_slice(&max_tx_impact_bps.to_le_bytes());

            let sig = rpc
                .send_and_confirm(
                    &payer,
                    &[&payer],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vamm_prog,
                            accounts: vec![
                                AccountMeta::new(payer.pubkey(), true),
                                AccountMeta::new_readonly(oracle_pda, false),
                                AccountMeta::new_readonly(usdc_mint, false),
                                AccountMeta::new(mkt_pda, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: d,
                        },
                    ],
                )
                .expect("CreateVammMarket failed");
            println!(
                "[vamm-seed] {:10} market={} vault={} sig={}",
                m.symbol, mkt_pda, vault_usdc, sig
            );
        } else {
            println!("[vamm-seed] {:10} already exists: {}", m.symbol, mkt_pda);
        }

        out.push(VammManifestEntry {
            symbol: m.symbol.clone(),
            name: m.name.clone(),
            tcgplayer_id: m.tcgplayer_id,
            printing: m.printing.clone(),
            oracle_pda: m.oracle_pda.clone(),
            vamm_market_pda: mkt_pda.to_string(),
            vamm_vault_usdc: vault_usdc.to_string(),
            init_quote_depth_usdc: init_depth / 1_000_000,
            max_leverage: max_lev,
            max_funding_bps_hr: max_funding_bps,
        });
    }

    std::fs::write(&out_path, serde_json::to_string_pretty(&out).unwrap()).expect("write manifest");
    println!("[vamm-seed] wrote {} markets to {}", out.len(), out_path);
}
