//! Pokeliquid v3 — Permissionless Price Cranker (`pokeliquid-cranker`).
//!
//! Fetches a live TCGplayer `mpapi` market price (respecting <= 1 req/s) OR accepts `--price-micro`
//! for deterministic testing, attaches the cryptographic attestation, and submits `UpdatePrice`
//! (plus optional `ApplyTick` on a bound pool).

use ed25519_dalek::SigningKey;
use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_oracle, ix_apply_tick, ix_ed25519_oracle_attestation, ix_update_price_ed25519,
};
use serde_json::Value;
use solana_address::Address;
use std::env;
use std::str::FromStr;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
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
    Err(format!(
        "no positive marketPrice for product {product_id} printing {printing}"
    ))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        eprintln!(
            "Usage: pokeliquid-cranker --rpc <URL> --payer <KEYPAIR> --attestor <KEYPAIR> \
             --oracle-program <PK> --oracle <PK> (--price-micro <U64> | --tcg-product <ID> [--printing Normal|Foil]) \
             [--pools-program <PK> --pool <PK>]"
        );
        std::process::exit(1);
    }

    let rpc = RpcClient::new(arg_val(&args, "--rpc").expect("--rpc"));
    let payer = load_keypair_file(&arg_val(&args, "--payer").expect("--payer")).expect("payer");
    let att_kp =
        load_keypair_file(&arg_val(&args, "--attestor").expect("--attestor")).expect("attestor");
    let att_sk = SigningKey::from_bytes(&att_kp.to_bytes()[0..32].try_into().unwrap());

    let oracle_prog = Address::from_str(&arg_val(&args, "--oracle-program").expect("--oracle-program"))
        .expect("bad oracle-program");
    let oracle_pk =
        Address::from_str(&arg_val(&args, "--oracle").expect("--oracle")).expect("bad oracle");

    let raw_price: u64 = if let Some(pm) = arg_val(&args, "--price-micro") {
        pm.parse().expect("bad --price-micro")
    } else {
        let pid: u64 = arg_val(&args, "--tcg-product")
            .expect("need --price-micro or --tcg-product")
            .parse()
            .expect("bad --tcg-product");
        let printing = arg_val(&args, "--printing").unwrap_or_else(|| "Normal".to_string());
        fetch_tcgplayer_micro_usd(pid, &printing).expect("tcgplayer fetch failed")
    };

    let obytes = rpc
        .get_account_data(&oracle_pk)
        .expect("rpc oracle")
        .expect("oracle account missing");
    let ov = decode_oracle(&obytes).expect("invalid oracle");
    let next_seq = ov.seq + 1;

    let mut ixs = vec![
        ix_ed25519_oracle_attestation(&att_sk, &ov.market_id, raw_price, next_seq),
        ix_update_price_ed25519(oracle_prog, oracle_pk, raw_price),
    ];

    if let (Some(pp), Some(pk)) = (arg_val(&args, "--pools-program"), arg_val(&args, "--pool")) {
        let pools_prog = Address::from_str(&pp).expect("bad pools-program");
        let pool_pk = Address::from_str(&pk).expect("bad pool");
        ixs.push(ix_apply_tick(pools_prog, pool_pk, oracle_pk));
    }

    let sig = rpc
        .send_and_confirm(&payer, &[&payer], &ixs)
        .expect("cranker tx failed");
    println!(
        "[cranker] pushed seq={next_seq} raw_price={raw_price} (=${:.2}) sig={sig}",
        raw_price as f64 / 1_000_000.0
    );
}
