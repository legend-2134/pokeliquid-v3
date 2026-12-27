//! CLI for generating a BN254 Groth16 VK + real zkTLS proof from a live TCGplayer HTTPS fetch.

use ark_bn254::Bn254;
use ark_groth16::Groth16;
use ark_snark::SNARK;
use ark_std::rand::{rngs::StdRng, SeedableRng};
use pokeliquid_zktls_prover::circuit::ZkTlsOracleCircuit;
use pokeliquid_zktls_prover::encode::{encode_proof_solana, encode_vk_solana, vk_sha256};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::env;

fn main() {
    let args: Vec<String> = env::args().collect();
    let product_id: u64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(517045); // Charizard ex 151
    let printing = args.get(2).map(|s| s.as_str()).unwrap_or("Foil");
    let next_seq: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);

    let url = format!("https://mpapi.tcgplayer.com/v2/product/{product_id}/pricepoints");
    let raw_body = ureq::get(&url)
        .set("user-agent", "pokeliquid-v3-zktls/0.1")
        .call()
        .expect("https fetch failed")
        .into_string()
        .expect("read body");

    let arr: Value = serde_json::from_str(&raw_body).expect("json parse");
    let mut raw_price = 0u64;
    for row in arr.as_array().expect("array") {
        if row["printingType"].as_str() == Some(printing) {
            if let Some(p) = row["marketPrice"].as_f64() {
                raw_price = (p * 1_000_000.0).round() as u64;
                break;
            }
        }
    }
    assert!(raw_price > 0, "no marketPrice found for {product_id}/{printing}");

    let market_id: [u8; 32] =
        Sha256::digest(format!("mpapi.tcgplayer.com:{product_id}:{printing}").as_bytes()).into();
    let webpki_root: [u8; 32] = Sha256::digest(b"webpki-roots-v0.26").into();

    let mut rng = StdRng::seed_from_u64(0x504F4B45_56330001);
    let (pk, vk) =
        Groth16::<Bn254>::circuit_specific_setup(ZkTlsOracleCircuit::empty(), &mut rng)
            .expect("setup");
    let circuit = ZkTlsOracleCircuit::from_witness(
        &market_id,
        raw_price,
        next_seq,
        &webpki_root,
        raw_body.as_bytes(),
    )
    .expect("witness");
    let proof = Groth16::<Bn254>::prove(&pk, circuit, &mut rng).expect("prove");

    let vk_bytes = encode_vk_solana(&vk);
    let proof_bytes = encode_proof_solana(&proof);
    println!("product={product_id} printing={printing} raw_price={raw_price} (${:.2})", raw_price as f64 / 1e6);
    println!("market_id={}", hex::encode(market_id));
    println!("vk_sha256={}", hex::encode(vk_sha256(&vk_bytes)));
    println!("proof_hex={} ({} bytes)", hex::encode(proof_bytes), proof_bytes.len());
}
