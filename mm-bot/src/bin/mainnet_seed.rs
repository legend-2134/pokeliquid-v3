//! Pokeliquid v3 — Mainnet Market & Pool Seeder (`mainnet_seed`).
//!
//! Fetches live TCGplayer Foil market prices (<= 1 req/s sequentially) for the flagship Pokémon
//! TCG catalog, permissionlessly initializes each `MarketOracle` (Mode 1 Ed25519) and `Pool` (2x),
//! skips any already-initialized accounts idempotently, and writes the market manifest JSON.

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    derive_oracle_pda, derive_pool_addrs, ix_create_pool, ix_init_oracle, ix_set_compute_unit_price,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use solana_address::Address;
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketManifestEntry {
    pub symbol: String,
    pub name: String,
    pub tcgplayer_id: u64,
    pub printing: String,
    pub market_id_hex: String,
    pub oracle_pda: String,
    pub pool_pda: String,
    pub vault_usdc: String,
    pub long_mint: String,
    pub short_mint: String,
    pub leverage_x: u64,
}

const FLAGSHIP: &[(&str, &str, u64, &str)] = &[
    ("ZARD-151", "Charizard ex 199/165", 517045, "Foil"),
    ("MOONBREON", "Umbreon VMAX 215/203", 246723, "Foil"),
    ("GREN-CR", "Greninja 116/086", 693517, "Foil"),
    ("ZARD-PFL", "Charizard 125/094", 662184, "Foil"),
    ("GENG-AH", "Gengar 284/217", 676096, "Foil"),
    ("LATI-TU", "Latias & Latios GX 170", 183899, "Foil"),
    ("MEW-PF", "Mew ex 232/091", 534919, "Foil"),
    ("UMBR-PE", "Umbreon ex 161/131", 610516, "Foil"),
];

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v3-seed/0.1")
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

fn hex_encode(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        use std::fmt::Write;
        let _ = write!(&mut s, "{:02x}", x);
    }
    s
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
    let usdc_mint = Address::from_str(
        &arg_val(&args, "--usdc-mint")
            .unwrap_or_else(|| "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_string()),
    )
    .expect("usdc-mint");
    let manifest_out = arg_val(&args, "--out")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/markets-mainnet.json".to_string());
    let leverage_x: u64 = 2;

    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file(&payer_path).expect("load payer");
    let attestor = load_keypair_file(&attestor_path).expect("load attestor");
    let att_pk: [u8; 32] = attestor.pubkey().to_bytes();

    let mut manifest = Vec::new();

    for (idx, &(sym, name, pid, printing)) in FLAGSHIP.iter().enumerate() {
        let mid_str = format!("mpapi.tcgplayer.com:{pid}:{printing}");
        let market_id: [u8; 32] = Sha256::digest(mid_str.as_bytes()).into();
        let oracle_pda = derive_oracle_pda(&oracle_prog, &market_id);
        let pa = derive_pool_addrs(&pools_prog, &oracle_pda, leverage_x as u8);

        let oracle_exists = rpc.get_account_data(&oracle_pda).expect("rpc oracle").is_some();
        if !oracle_exists {
            if idx > 0 {
                thread::sleep(Duration::from_millis(1200));
            }
            let init_price = fetch_tcgplayer_micro_usd(pid, printing).expect("tcgplayer fetch");
            // Genesis oracle config:
            //   min_obs_slots = 5 (~2s), max_step_bps = 1000 (±10%), ewma_alpha_bps = 5000 (50%),
            //   stale_slots = 3000 (~20 min), twap_settle_slots = 432000 (~48h)
            let sig = rpc
                .send_and_confirm(
                    &payer,
                    &[&payer],
                    &[
                        ix_set_compute_unit_price(25_000),
                        ix_init_oracle(
                            oracle_prog,
                            payer.pubkey(),
                            oracle_pda,
                            market_id,
                            att_pk,
                            5,
                            1000,
                            5000,
                            3000,
                            432_000,
                            init_price,
                            1, // VERIFIER_MODE_ED25519
                        ),
                    ],
                )
                .expect("InitOracle failed");
            println!(
                "[seed] InitOracle {sym:10} price=${:.2} oracle={oracle_pda} sig={sig}",
                init_price as f64 / 1_000_000.0
            );
        } else {
            println!("[seed] Oracle already exists for {sym:10}: {oracle_pda}");
        }

        let pool_exists = rpc.get_account_data(&pa.pool).expect("rpc pool").is_some();
        if !pool_exists {
            // Genesis pool config: 2x lev, 10% max tick, 1% max funding/tick, slope 5, 0.20% fee, $1.00 min first deposit
            let sig = rpc
                .send_and_confirm(
                    &payer,
                    &[&payer],
                    &[
                        ix_set_compute_unit_price(25_000),
                        ix_create_pool(
                            pools_prog,
                            oracle_prog,
                            payer.pubkey(),
                            oracle_pda,
                            usdc_mint,
                            &pa,
                            leverage_x,
                            1000,
                            100,
                            5,
                            20,
                            1_000_000,
                        ),
                    ],
                )
                .expect("CreatePool failed");
            println!("[seed] CreatePool {sym:10} 2x pool={} sig={sig}", pa.pool);
        } else {
            println!("[seed] Pool already exists for {sym:10}: {}", pa.pool);
        }

        manifest.push(MarketManifestEntry {
            symbol: sym.to_string(),
            name: name.to_string(),
            tcgplayer_id: pid,
            printing: printing.to_string(),
            market_id_hex: hex_encode(&market_id),
            oracle_pda: oracle_pda.to_string(),
            pool_pda: pa.pool.to_string(),
            vault_usdc: pa.vault.to_string(),
            long_mint: pa.long_mint.to_string(),
            short_mint: pa.short_mint.to_string(),
            leverage_x,
        });
    }

    let json = serde_json::to_string_pretty(&manifest).expect("serialize manifest");
    std::fs::write(&manifest_out, json).expect("write manifest");
    println!("[seed] Wrote {} markets to {manifest_out}", manifest.len());
}
