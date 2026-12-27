//! Exact EIP-197 / Solana `sol_alt_bn128_group_op` serialization for BN254 Groth16 VKs and proofs.

use ark_bn254::{Bn254, Fq, G1Affine, G2Affine};
use ark_ff::{BigInteger, PrimeField};
use ark_groth16::{Proof, VerifyingKey};
use sha2::{Digest, Sha256};

pub const GROTH16_VK_SIZE: usize = 704;
pub const GROTH16_PROOF_SIZE: usize = 256;

pub fn fq_to_be32(x: Fq) -> [u8; 32] {
    let bytes = x.into_bigint().to_bytes_be();
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    out
}

pub fn g1_to_be64(p: G1Affine) -> [u8; 64] {
    let mut out = [0u8; 64];
    out[0..32].copy_from_slice(&fq_to_be32(p.x));
    out[32..64].copy_from_slice(&fq_to_be32(p.y));
    out
}

pub fn g2_to_be128(p: G2Affine) -> [u8; 128] {
    // EIP-197 / Solana alt_bn128 G2 encoding: (x.c1 || x.c0 || y.c1 || y.c0)
    let mut out = [0u8; 128];
    out[0..32].copy_from_slice(&fq_to_be32(p.x.c1));
    out[32..64].copy_from_slice(&fq_to_be32(p.x.c0));
    out[64..96].copy_from_slice(&fq_to_be32(p.y.c1));
    out[96..128].copy_from_slice(&fq_to_be32(p.y.c0));
    out
}

/// Encodes a 3-public-input `ark_groth16::VerifyingKey<Bn254>` into the exact 704-byte layout
/// verified by `pl-oracle` (`alpha || beta || gamma || delta || gamma_abc_g1[0..4]`).
pub fn encode_vk_solana(vk: &VerifyingKey<Bn254>) -> [u8; GROTH16_VK_SIZE] {
    assert_eq!(vk.gamma_abc_g1.len(), 4, "expected 3 public inputs (4 IC points)");
    let mut out = [0u8; GROTH16_VK_SIZE];
    out[0..64].copy_from_slice(&g1_to_be64(vk.alpha_g1));
    out[64..192].copy_from_slice(&g2_to_be128(vk.beta_g2));
    out[192..320].copy_from_slice(&g2_to_be128(vk.gamma_g2));
    out[320..448].copy_from_slice(&g2_to_be128(vk.delta_g2));
    out[448..512].copy_from_slice(&g1_to_be64(vk.gamma_abc_g1[0]));
    out[512..576].copy_from_slice(&g1_to_be64(vk.gamma_abc_g1[1]));
    out[576..640].copy_from_slice(&g1_to_be64(vk.gamma_abc_g1[2]));
    out[640..704].copy_from_slice(&g1_to_be64(vk.gamma_abc_g1[3]));
    out
}

pub fn vk_sha256(vk_bytes: &[u8; GROTH16_VK_SIZE]) -> [u8; 32] {
    Sha256::digest(vk_bytes).into()
}

/// Encodes an `ark_groth16::Proof<Bn254>` into the exact 256-byte layout (`A(64) || B(128) || C(64)`).
pub fn encode_proof_solana(proof: &Proof<Bn254>) -> [u8; GROTH16_PROOF_SIZE] {
    let mut out = [0u8; GROTH16_PROOF_SIZE];
    out[0..64].copy_from_slice(&g1_to_be64(proof.a));
    out[64..192].copy_from_slice(&g2_to_be128(proof.b));
    out[192..256].copy_from_slice(&g1_to_be64(proof.c));
    out
}
