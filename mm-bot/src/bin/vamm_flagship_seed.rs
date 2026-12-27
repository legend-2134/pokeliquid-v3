//! Pokeliquid v3.5 — Production 30-Day-Sunset Mainnet vAMM Flagship Seeder (`vamm_flagship_seed`).
//!
//! Launches 10 production zero-seed, zero-cap `pl-vamm` markets on Solana Mainnet backed by
//! fresh 30-day-sunset `pl-oracle` feeds (`stale_slots = 108_000` ~12h, `twap_settle_slots = 6_480_000` ~30d):
//!   1. POKE-TOP8   — Trimmed-Mean Modern Chase Index (5x, $250k depth, 2 bps/hr funding cap)
//!   2. ES-BOX      — Evolving Skies Booster Box (5x, $100k depth, 2 bps/hr cap)
//!   3. 151-BNDL    — Scarlet & Violet 151 Booster Bundle (5x, $100k depth, 2 bps/hr cap)
//!   4. PE-ETB      — Prismatic Evolutions ETB (5x, $100k depth, 2 bps/hr cap)
//!   5. ZARD-151    — Charizard ex #199 SV151 (3x, $50k depth, 2 bps/hr cap)
//!   6. MOONBREON   — Umbreon VMAX Alt Art #215 (3x, $50k depth, 2 bps/hr cap)
//!   7. GREN-CR     — Greninja ex SIR (3x, $50k depth, 2 bps/hr cap)
//!   8. ZARD-PFL    — Mega Charizard X ex SIR (3x, $50k depth, 2 bps/hr cap)
//!   9. GENG-AH     — Mega Gengar ex SIR (3x, $50k depth, 2 bps/hr cap)
//!  10. UMBR-PE     — Umbreon ex #161 Prismatic (3x, $50k depth, 2 bps/hr cap)

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    derive_oracle_pda, ix_init_oracle, ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VammFlagshipMarket {
    pub symbol: String,
    pub name: String,
    pub category: String, // "index" | "sealed" | "single"
    pub market_id_hex: String,
    pub tcgplayer_ids: Vec<(u64, String)>,
    pub oracle_pda: String,
    pub vamm_market_pda: String,
    pub vamm_vault_usdc: String,
    pub init_quote_depth_usdc: u64,
    pub max_leverage: u64,
    pub max_funding_bps_hr: u64,
}

fn fetch_tcgplayer_micro_usd(product_id: u64, printing: &str) -> Result<u64, String> {
    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let resp: Value = ureq::get(&url)
        .set("user-agent", "pokeliquid-v3-seeder/0.2")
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
    Err(format!("no price for {product_id} {printing}"))
}

/// Trimmed mean across components (drops highest & lowest when >= 4 components).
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

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn main() {
    let rpc_url = env::var("PL_USDC_RPC")
        .unwrap_or_else(|_| "https://api.mainnet-beta.solana.com".to_string());
    let rpc = RpcClient::new(rpc_url);
    let payer = load_keypair_file("/home/qwen/.config/pokeliquid-v3/deployer.json").expect("deployer");
    let attestor = load_keypair_file("/home/qwen/.config/pokeliquid-v3/attestor.json").expect("attestor");
    let att_pk: [u8; 32] = attestor.pubkey().to_bytes();

    let oracle_prog = Address::from_str("UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz").unwrap();
    let vamm_prog = Address::from_str("2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K").unwrap();
    let usdc_mint = Address::from_str("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v").unwrap();

    // 8 flagship modern singles for POKE-TOP8 trimmed index
    let top8_components: Vec<(u64, String)> = vec![
        (517045, "Foil".into()), // ZARD-151
        (246723, "Foil".into()), // MOONBREON
        (693517, "Foil".into()), // GREN-CR
        (662184, "Foil".into()), // ZARD-PFL
        (676096, "Foil".into()), // GENG-AH
        (183899, "Foil".into()), // LATI-TU
        (534919, "Foil".into()), // MEW-PF
        (610516, "Foil".into()), // UMBR-PE
    ];

    let extra_singles: Vec<(&str, &str, u64)> = vec![
        ("LATI-TU", "Latias & Latios GX #170 (Team Up)", 183899),
        ("MEW-PF", "Mew ex #232 (Paldean Fates)", 534919),
        ("PIKA-SS", "Pikachu ex #238 (Surging Sparks)", 590027),
        ("GIRA-LO", "Giratina V #186 (Lost Origin)", 284137),
        ("LUGIA-ST", "Lugia V Alt Art (Silver Tempest)", 451834),
        ("KARP-PE", "Magikarp #203 (Paldea Evolved)", 497606),
        ("BLST-151", "Blastoise ex #200 (SV151)", 517046),
        ("VENU-151", "Venusaur ex #198 (SV151)", 517044),
        ("ZAPD-151", "Zapdos ex #202 (SV151)", 517048),
        ("SQRT-151", "Squirtle #170 (SV151)", 502549),
        ("CHRM-151", "Charmander #168 (SV151)", 502556),
        ("PIKA-151", "Pikachu #173 (SV151)", 513721),
        ("DRAG-AH", "Mega Dragonite ex #290 (Ascended Heroes)", 676102),
        ("MEWT-CZ", "Mewtwo VSTAR GG44 (Crown Zenith)", 477057),
        ("GIRA-CZ", "Giratina VSTAR GG69 (Crown Zenith)", 478100),
    ];

    // Fetch live TCGplayer spot sequentially (>= 1.2s spacing)
    let mut price_cache = std::collections::HashMap::<(u64, String), u64>::new();
    let mut all_products: Vec<(u64, String)> = [
        top8_components.clone(),
        vec![
            (242436, "Normal".into()), // ES-BOX
            (502000, "Normal".into()), // 151-BNDL
            (593355, "Normal".into()), // PE-ETB
        ],
    ]
    .concat();
    for &(_, _, pid) in &extra_singles {
        let key = (pid, "Foil".to_string());
        if !all_products.contains(&key) {
            all_products.push(key);
        }
    }

    for (i, (pid, pr)) in all_products.iter().enumerate() {
        if i > 0 {
            thread::sleep(Duration::from_millis(1200));
        }
        let px = fetch_tcgplayer_micro_usd(*pid, pr)
            .or_else(|_| fetch_tcgplayer_micro_usd(*pid, "Normal"))
            .expect("tcgplayer fetch");
        println!("[spot] #{pid} ({pr}) = ${:.2}", px as f64 / 1e6);
        price_cache.insert((*pid, pr.clone()), px);
    }

    let top8_prices: Vec<u64> = top8_components.iter().map(|k| price_cache[k]).collect();
    let top8_index_px = compute_trimmed_mean(top8_prices);
    println!("[index] POKE-TOP8 trimmed mean = ${:.2}", top8_index_px as f64 / 1e6);

    // Market definitions (v35 = fresh 30-day-sunset oracle PDAs!)
    // (symbol, name, category, mid_tag, components, init_px, depth_usdc, max_lev)
    let mut defs: Vec<(String, String, String, String, Vec<(u64, String)>, u64, u64, u64)> = vec![
        ("POKE-TOP8".into(), "Modern Grails Trimmed-8 Index".into(), "index".into(), "pokeliquid:v35:index:POKE-TOP8".into(), top8_components, top8_index_px, 250_000, 5),
        ("ES-BOX".into(), "Evolving Skies Booster Box".into(), "sealed".into(), "pokeliquid:v35:tcg:242436:Normal".into(), vec![(242436, "Normal".into())], price_cache[&(242436, "Normal".into())], 100_000, 5),
        ("151-BNDL".into(), "SV151 Booster Bundle".into(), "sealed".into(), "pokeliquid:v35:tcg:502000:Normal".into(), vec![(502000, "Normal".into())], price_cache[&(502000, "Normal".into())], 100_000, 5),
        ("PE-ETB".into(), "Prismatic Evolutions ETB".into(), "sealed".into(), "pokeliquid:v35:tcg:593355:Normal".into(), vec![(593355, "Normal".into())], price_cache[&(593355, "Normal".into())], 100_000, 5),
        ("ZARD-151".into(), "Charizard ex #199 (SV151)".into(), "single".into(), "pokeliquid:v35:tcg:517045:Foil".into(), vec![(517045, "Foil".into())], price_cache[&(517045, "Foil".into())], 50_000, 3),
        ("MOONBREON".into(), "Umbreon VMAX Alt Art #215".into(), "single".into(), "pokeliquid:v35:tcg:246723:Foil".into(), vec![(246723, "Foil".into())], price_cache[&(246723, "Foil".into())], 50_000, 3),
        ("GREN-CR".into(), "Greninja ex SIR".into(), "single".into(), "pokeliquid:v35:tcg:693517:Foil".into(), vec![(693517, "Foil".into())], price_cache[&(693517, "Foil".into())], 50_000, 3),
        ("ZARD-PFL".into(), "Mega Charizard X ex SIR".into(), "single".into(), "pokeliquid:v35:tcg:662184:Foil".into(), vec![(662184, "Foil".into())], price_cache[&(662184, "Foil".into())], 50_000, 3),
        ("GENG-AH".into(), "Mega Gengar ex SIR".into(), "single".into(), "pokeliquid:v35:tcg:676096:Foil".into(), vec![(676096, "Foil".into())], price_cache[&(676096, "Foil".into())], 50_000, 3),
        ("UMBR-PE".into(), "Umbreon ex #161 (Prismatic)".into(), "single".into(), "pokeliquid:v35:tcg:610516:Foil".into(), vec![(610516, "Foil".into())], price_cache[&(610516, "Foil".into())], 50_000, 3),
    ];
    for (sym, name, pid) in extra_singles {
        let px = price_cache[&(pid, "Foil".to_string())];
        defs.push((
            sym.into(),
            name.into(),
            "single".into(),
            format!("pokeliquid:v35:tcg:{pid}:Foil"),
            vec![(pid, "Foil".into())],
            px,
            50_000,
            3,
        ));
    }

    let mut manifest = Vec::new();
    for (sym, name, cat, tag, comps, init_px, depth_usdc, max_lev) in defs {
        let mid: [u8; 32] = Sha256::digest(tag.as_bytes()).into();
        let oracle_pda = derive_oracle_pda(&oracle_prog, &mid);
        let nonce = 0u8;
        let (mkt_pda, _) = Address::find_program_address(
            &[b"pl_vamm_mkt", oracle_pda.as_ref(), &[nonce]],
            &vamm_prog,
        );
        let (vault_usdc, _) =
            Address::find_program_address(&[b"pl_vamm_vault", mkt_pda.as_ref()], &vamm_prog);

        // 1. InitOracle (30-day sunset: stale_slots = 108_000 ~12h, twap_settle_slots = 6_480_000 ~30d!)
        if rpc.get_account_data(&oracle_pda).expect("rpc oracle").is_none() {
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
                            mid,
                            att_pk,
                            5,         // min_obs_slots
                            1000,      // max_step_bps 10%
                            5000,      // ewma_alpha_bps 50%
                            108_000,   // stale_slots (~12h)
                            6_480_000, // twap_settle_slots (~30 days!)
                            init_px,
                            1,         // Mode 1 Ed25519
                        ),
                    ],
                )
                .expect("InitOracle failed");
            println!("[oracle] {:10} ${:.2} pda={} sig={}", sym, init_px as f64 / 1e6, oracle_pda, sig);
            thread::sleep(Duration::from_millis(2500));
        } else {
            println!("[oracle] {:10} exists: {}", sym, oracle_pda);
        }

        // 2. CreateVammMarket ($0 USDC seed!)
        if rpc.get_account_data(&mkt_pda).expect("rpc vamm").is_none() {
            let mut d = vec![0u8];
            d.extend_from_slice(oracle_prog.as_ref());
            d.push(nonce);
            d.extend_from_slice(&(depth_usdc * 1_000_000).to_le_bytes());
            d.extend_from_slice(&max_lev.to_le_bytes());
            d.extend_from_slice(&1000u64.to_le_bytes()); // 10% maint
            d.extend_from_slice(&15u64.to_le_bytes());   // 0.15% taker fee -> insurance
            d.extend_from_slice(&2u64.to_le_bytes());    // 2 bps/hr max funding cap
            d.extend_from_slice(&9000u64.to_le_bytes()); // ~1 hr funding interval
            d.extend_from_slice(&500u64.to_le_bytes());  // 5% per-tx impact guard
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
                "[vamm]   {:10} {}x ${}k depth mkt={} sig={}",
                sym, max_lev, depth_usdc / 1000, mkt_pda, sig
            );
            thread::sleep(Duration::from_millis(2000));
        } else {
            println!("[vamm]   {:10} exists: {}", sym, mkt_pda);
        }

        manifest.push(VammFlagshipMarket {
            symbol: sym.to_string(),
            name: name.to_string(),
            category: cat.to_string(),
            market_id_hex: hex_encode(&mid),
            tcgplayer_ids: comps,
            oracle_pda: oracle_pda.to_string(),
            vamm_market_pda: mkt_pda.to_string(),
            vamm_vault_usdc: vault_usdc.to_string(),
            init_quote_depth_usdc: depth_usdc,
            max_leverage: max_lev,
            max_funding_bps_hr: 2,
        });
    }

    let out = "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json";
    std::fs::write(out, serde_json::to_string_pretty(&manifest).unwrap()).expect("write manifest");
    println!("=== SEEDED {} PRODUCTION 30-DAY vAMM MARKETS -> {} ===", manifest.len(), out);
}
