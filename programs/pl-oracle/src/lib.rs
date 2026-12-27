#![no_std]
#![allow(unexpected_cfgs)]

//! Pokeliquid v3 — `pl-oracle` (Zero-Admin Permissionless zkTLS Oracle, Pinocchio sBPFv3).
//!
//! Three instructions, zero admin keys, zero upgrade authority after `--final`:
//! - `Tag 0 InitOracle`: permissionless market-oracle initialization with immutable genesis spec.
//! - `Tag 1 UpdatePrice`: permissionless price tick verified via on-chain cryptographic proof
//!   (Mode 0: BN254 Groth16 via `sol_alt_bn128_group_op`; Mode 1: Ed25519 signature precompile
//!   via `Sysvar1nstructions1111111111111111111111111`) with immutable `min_obs_slots`, hard
//!   `±max_step_bps` clamp, and integer EWMA smoothing.
//! - `Tag 2 SettleTwap`: permissionless terminal settlement once `twap_settle_slots` elapses
//!   without an update, locking the exact cumulative TWAP forever.
//!
//! Pure arithmetic and transition functions sit in the `pure` section below and are extracted
//! verbatim by `formal/diff/build.rs` for differential testing against `formal/Pokeliquid/Oracle.lean`.

use pinocchio::{
    account_info::AccountInfo,
    cpi::slice_invoke_signed,
    entrypoint,
    instruction::{AccountMeta, Instruction, Seed, Signer},
    program_error::ProgramError,
    pubkey::{find_program_address, Pubkey},
    sysvars::{clock::Clock, rent::Rent, Sysvar},
    ProgramResult,
};

entrypoint!(process_instruction);

#[cfg(target_os = "solana")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    unsafe {
        pinocchio::syscalls::abort();
    }
}

// ---------------------------------------------------------------------------------------------------------
// Constants & Account Layout
// ---------------------------------------------------------------------------------------------------------

pub const ORACLE_DISC: [u8; 8] = *b"PLORCL01";
pub const ORACLE_SEED: &[u8] = b"pl_oracle";
pub const ORACLE_SIZE: usize = 184;

pub const BPS: u64 = 10_000;
pub const MIN_OBS_SLOTS_FLOOR: u64 = 5;

pub const VERIFIER_MODE_GROTH16: u8 = 0;
pub const VERIFIER_MODE_ED25519: u8 = 1;

pub const GROTH16_VK_SIZE: usize = 704; // alpha(64) + beta(128) + gamma(128) + delta(128) + 4*ic(256)
pub const GROTH16_PROOF_SIZE: usize = 256; // A(64) + B(128) + C(64)

const ALT_BN128_ADD: u64 = 0;
const ALT_BN128_MUL: u64 = 2;
const ALT_BN128_PAIRING: u64 = 3;

/// BN254 base field prime p = 0x30644e72e131a029b85045b68181585d97816a916871ca8d3c208c16d87cfd47
const BN254_FQ_MODULUS: [u8; 32] = [
    0x30, 0x64, 0x4e, 0x72, 0xe1, 0x31, 0xa0, 0x29, 0xb8, 0x50, 0x45, 0xb6, 0x81, 0x81, 0x58, 0x5d,
    0x97, 0x81, 0x6a, 0x91, 0x68, 0x71, 0xca, 0x8d, 0x3c, 0x20, 0x8c, 0x16, 0xd8, 0x7c, 0xfd, 0x47,
];

pub const FEED_ACTIVE: u8 = 0;
pub const FEED_STALE_REDUCE_ONLY: u8 = 1;
pub const FEED_SETTLED_TWAP: u8 = 2;

pub const SYSTEM_PROGRAM_ID: Pubkey = [0u8; 32];
/// Sysvar1nstructions1111111111111111111111111
pub const INSTRUCTIONS_SYSVAR_ID: Pubkey = [
    6, 167, 213, 23, 24, 123, 209, 102, 53, 218, 212, 4, 85, 253, 194, 192, 193, 36, 198, 143, 33,
    86, 117, 165, 219, 186, 203, 95, 8, 0, 0, 0,
];
/// Ed25519SigVerify111111111111111111111111111
pub const ED25519_PROGRAM_ID: Pubkey = [
    3, 125, 70, 214, 124, 147, 251, 190, 18, 249, 66, 143, 131, 141, 64, 255, 5, 112, 116, 73, 39,
    244, 138, 100, 252, 202, 112, 68, 128, 0, 0, 0,
];

// Byte offsets in MarketOracle (184 bytes)
pub const OFF_DISC: usize = 0;                // [u8; 8]
pub const OFF_MARKET_ID: usize = 8;           // [u8; 32]
pub const OFF_VERIFIER_KEY: usize = 40;       // [u8; 32]
pub const OFF_MIN_OBS_SLOTS: usize = 72;      // u64
pub const OFF_MAX_STEP_BPS: usize = 80;       // u64
pub const OFF_EWMA_ALPHA_BPS: usize = 88;     // u64
pub const OFF_STALE_SLOTS: usize = 96;        // u64
pub const OFF_TWAP_SETTLE_SLOTS: usize = 104; // u64
pub const OFF_SEQ: usize = 112;               // u64
pub const OFF_EWMA: usize = 120;              // u64
pub const OFF_LAST_OBS_SLOT: usize = 128;     // u64
pub const OFF_TWAP_NUM: usize = 136;          // u128 (16 bytes)
pub const OFF_TWAP_DEN: usize = 152;          // u64
pub const OFF_SETTLED_PRICE: usize = 160;     // u64
pub const OFF_SETTLED: usize = 168;           // u8
pub const OFF_VERIFIER_MODE: usize = 169;     // u8
pub const OFF_BUMP: usize = 170;              // u8

// Error codes
pub const ERR_INVALID_SPEC: u32 = 6001;
pub const ERR_ALREADY_SETTLED: u32 = 6002;
pub const ERR_INVALID_PROOF: u32 = 6003;
pub const ERR_ZERO_PRICE: u32 = 6004;
pub const ERR_TOO_SOON: u32 = 6005;
pub const ERR_PAST_SUNSET: u32 = 6006;
pub const ERR_NOT_PAST_SUNSET: u32 = 6007;
pub const ERR_BAD_ACCOUNT: u32 = 6008;
pub const ERR_OVERFLOW: u32 = 6009;

// ---------------------------------------------------------------------------------------------------------
// Pure Mathematical Core (verbatim-extracted for Lean-vs-Rust differential testing)
// ---------------------------------------------------------------------------------------------------------

pub fn mul_div_floor_u64(a: u64, b: u64, d: u64) -> Result<u64, u32> {
    if d == 0 {
        return Err(ERR_OVERFLOW);
    }
    let prod = (a as u128) * (b as u128);
    let q = prod / (d as u128);
    if q > (u64::MAX as u128) {
        return Err(ERR_OVERFLOW);
    }
    Ok(q as u64)
}

pub fn validate_oracle_spec(
    min_obs_slots: u64,
    max_step_bps: u64,
    ewma_alpha_bps: u64,
    stale_slots: u64,
    twap_settle_slots: u64,
    init_price: u64,
) -> Result<(), u32> {
    if min_obs_slots < MIN_OBS_SLOTS_FLOOR {
        return Err(ERR_INVALID_SPEC);
    }
    if max_step_bps == 0 || max_step_bps >= BPS {
        return Err(ERR_INVALID_SPEC);
    }
    if ewma_alpha_bps == 0 || ewma_alpha_bps > BPS {
        return Err(ERR_INVALID_SPEC);
    }
    if stale_slots == 0 || stale_slots >= twap_settle_slots {
        return Err(ERR_INVALID_SPEC);
    }
    if init_price == 0 {
        return Err(ERR_ZERO_PRICE);
    }
    Ok(())
}

pub fn effective_status(
    settled: bool,
    last_obs_slot: u64,
    stale_slots: u64,
    twap_settle_slots: u64,
    now_slot: u64,
) -> u8 {
    if settled {
        return FEED_SETTLED_TWAP;
    }
    if now_slot >= last_obs_slot.saturating_add(twap_settle_slots) {
        return FEED_SETTLED_TWAP;
    }
    if now_slot >= last_obs_slot.saturating_add(stale_slots) {
        return FEED_STALE_REDUCE_ONLY;
    }
    FEED_ACTIVE
}

pub fn clamp_step(prev: u64, raw: u64, max_step_bps: u64) -> Result<u64, u32> {
    let max_delta = mul_div_floor_u64(prev, max_step_bps, BPS)?;
    if raw >= prev {
        let hi = prev.checked_add(max_delta).ok_or(ERR_OVERFLOW)?;
        Ok(if raw < hi { raw } else { hi })
    } else {
        let lo = prev.saturating_sub(max_delta);
        Ok(if raw > lo { raw } else { lo })
    }
}

pub fn step_ewma(prev: u64, clamped: u64, alpha_bps: u64) -> Result<u64, u32> {
    if clamped >= prev {
        let diff = clamped - prev;
        let step = mul_div_floor_u64(diff, alpha_bps, BPS)?;
        prev.checked_add(step).ok_or(ERR_OVERFLOW)
    } else {
        let diff = prev - clamped;
        let step = mul_div_floor_u64(diff, alpha_bps, BPS)?;
        Ok(prev - step)
    }
}

pub fn oracle_update_step(
    settled: bool,
    ewma: u64,
    seq: u64,
    last_obs_slot: u64,
    twap_num: u128,
    twap_den: u64,
    min_obs_slots: u64,
    max_step_bps: u64,
    ewma_alpha_bps: u64,
    twap_settle_slots: u64,
    now_slot: u64,
    raw_price: u64,
) -> Result<(u64, u64, u128, u64), u32> {
    if settled {
        return Err(ERR_ALREADY_SETTLED);
    }
    if raw_price == 0 {
        return Err(ERR_ZERO_PRICE);
    }
    let min_slot = last_obs_slot.checked_add(min_obs_slots).ok_or(ERR_OVERFLOW)?;
    if now_slot < min_slot {
        return Err(ERR_TOO_SOON);
    }
    let sunset_slot = last_obs_slot.checked_add(twap_settle_slots).ok_or(ERR_OVERFLOW)?;
    if now_slot >= sunset_slot {
        return Err(ERR_PAST_SUNSET);
    }
    let clamped = clamp_step(ewma, raw_price, max_step_bps)?;
    let next_ewma = step_ewma(ewma, clamped, ewma_alpha_bps)?;
    let dt = now_slot - last_obs_slot;
    let add_num = (ewma as u128)
        .checked_mul(dt as u128)
        .ok_or(ERR_OVERFLOW)?;
    let next_twap_num = twap_num.checked_add(add_num).ok_or(ERR_OVERFLOW)?;
    let next_twap_den = twap_den.checked_add(dt).ok_or(ERR_OVERFLOW)?;
    let next_seq = seq.checked_add(1).ok_or(ERR_OVERFLOW)?;
    Ok((next_seq, next_ewma, next_twap_num, next_twap_den))
}

pub fn oracle_settle_twap_step(
    settled: bool,
    seq: u64,
    last_obs_slot: u64,
    twap_num: u128,
    twap_den: u64,
    twap_settle_slots: u64,
    now_slot: u64,
) -> Result<(u64, u64), u32> {
    if settled {
        return Err(ERR_ALREADY_SETTLED);
    }
    let sunset_slot = last_obs_slot.checked_add(twap_settle_slots).ok_or(ERR_OVERFLOW)?;
    if now_slot < sunset_slot {
        return Err(ERR_NOT_PAST_SUNSET);
    }
    if twap_den == 0 {
        return Err(ERR_OVERFLOW);
    }
    let twap_u128 = twap_num / (twap_den as u128);
    if twap_u128 == 0 || twap_u128 > (u64::MAX as u128) {
        return Err(ERR_OVERFLOW);
    }
    let next_seq = seq.checked_add(1).ok_or(ERR_OVERFLOW)?;
    Ok((next_seq, twap_u128 as u64))
}

// ---------------------------------------------------------------------------------------------------------
// Byte Helpers & Ed25519 Precompile Introspection
// ---------------------------------------------------------------------------------------------------------

#[inline(always)]
fn r_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

#[inline(always)]
fn r_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
    ])
}

#[inline(always)]
fn r_u128(b: &[u8], o: usize) -> u128 {
    u128::from_le_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
        b[o + 8], b[o + 9], b[o + 10], b[o + 11], b[o + 12], b[o + 13], b[o + 14], b[o + 15],
    ])
}

#[inline(always)]
fn w_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline(always)]
fn w_u128(b: &mut [u8], o: usize, v: u128) {
    b[o..o + 16].copy_from_slice(&v.to_le_bytes());
}

#[repr(C)]
struct SolBytes {
    addr: *const u8,
    len: u64,
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let slice = SolBytes {
        addr: data.as_ptr(),
        len: data.len() as u64,
    };
    #[cfg(target_os = "solana")]
    unsafe {
        pinocchio::syscalls::sol_sha256(
            (&slice as *const SolBytes) as *const u8,
            1,
            out.as_mut_ptr(),
        );
    }
    #[cfg(not(target_os = "solana"))]
    {
        let _ = slice;
    }
    out
}

fn be_lt(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut i = 0;
    while i < 32 {
        if a[i] < b[i] {
            return true;
        }
        if a[i] > b[i] {
            return false;
        }
        i += 1;
    }
    false
}

/// Negates an uncompressed BN254 G1 point `(x, y)` in big-endian: `(x, p - y)`.
fn negate_g1_be(pt: &[u8]) -> Result<[u8; 64], ProgramError> {
    if pt.len() != 64 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    x.copy_from_slice(&pt[0..32]);
    y.copy_from_slice(&pt[32..64]);
    if !be_lt(&x, &BN254_FQ_MODULUS) || !be_lt(&y, &BN254_FQ_MODULUS) {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    // Reject point at infinity (y == 0)
    let mut y_nonzero = false;
    let mut j = 0;
    while j < 32 {
        if y[j] != 0 {
            y_nonzero = true;
            break;
        }
        j += 1;
    }
    if !y_nonzero {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    let mut neg_y = [0u8; 32];
    let mut borrow: u16 = 0;
    let mut i = 32;
    while i > 0 {
        i -= 1;
        let p_b = BN254_FQ_MODULUS[i] as u16;
        let y_b = (y[i] as u16) + borrow;
        if p_b >= y_b {
            neg_y[i] = (p_b - y_b) as u8;
            borrow = 0;
        } else {
            neg_y[i] = (256 + p_b - y_b) as u8;
            borrow = 1;
        }
    }
    let mut out = [0u8; 64];
    out[0..32].copy_from_slice(&x);
    out[32..64].copy_from_slice(&neg_y);
    Ok(out)
}

#[inline(never)]
fn bn254_mul(pt: &[u8], scalar: &[u8; 32], out: &mut [u8; 64]) -> ProgramResult {
    let mut input = [0u8; 96];
    input[0..64].copy_from_slice(pt);
    input[64..96].copy_from_slice(scalar);
    #[cfg(target_os = "solana")]
    let rc = unsafe {
        pinocchio::syscalls::sol_alt_bn128_group_op(
            ALT_BN128_MUL,
            input.as_ptr(),
            96,
            out.as_mut_ptr(),
        )
    };
    #[cfg(not(target_os = "solana"))]
    let rc: u64 = 1;
    if rc != 0 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    Ok(())
}

#[inline(never)]
fn bn254_add_inplace(acc: &mut [u8; 64], rhs: &[u8; 64]) -> ProgramResult {
    let mut input = [0u8; 128];
    input[0..64].copy_from_slice(acc);
    input[64..128].copy_from_slice(rhs);
    #[cfg(target_os = "solana")]
    let rc = unsafe {
        pinocchio::syscalls::sol_alt_bn128_group_op(
            ALT_BN128_ADD,
            input.as_ptr(),
            128,
            acc.as_mut_ptr(),
        )
    };
    #[cfg(not(target_os = "solana"))]
    let rc: u64 = 1;
    if rc != 0 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    Ok(())
}

/// Verifies a standard BN254 Groth16 proof `(A, B, C)` (256 bytes) against a 704-byte VK account
/// whose SHA-256 hash matches `oracle.verifier_key`, with 3 canonical public inputs:
/// `pub[0] = [0u8] || market_id[0..31]`, `pub[1] = raw_price (u64 BE)`, `pub[2] = expected_seq (u64 BE)`.
#[inline(never)]
fn verify_groth16_bn254(
    vk_acc: &AccountInfo,
    expected_vk_hash: &[u8; 32],
    proof: &[u8],
    market_id: &[u8; 32],
    raw_price: u64,
    expected_seq: u64,
) -> ProgramResult {
    if proof.len() != GROTH16_PROOF_SIZE || vk_acc.data_len() != GROTH16_VK_SIZE {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    let vk = vk_acc.try_borrow_data()?;
    if &sha256_bytes(&vk) != expected_vk_hash {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }

    let mut acc = [0u8; 64];
    acc.copy_from_slice(&vk[448..512]);
    let mut tmp = [0u8; 64];
    let mut scalar = [0u8; 32];

    // pub[0] = [0u8] || market_id[0..31]
    scalar[1..32].copy_from_slice(&market_id[0..31]);
    bn254_mul(&vk[512..576], &scalar, &mut tmp)?;
    bn254_add_inplace(&mut acc, &tmp)?;

    // pub[1] = raw_price (u64 BE)
    scalar.fill(0);
    scalar[24..32].copy_from_slice(&raw_price.to_be_bytes());
    bn254_mul(&vk[576..640], &scalar, &mut tmp)?;
    bn254_add_inplace(&mut acc, &tmp)?;

    // pub[2] = expected_seq (u64 BE)
    scalar[24..32].copy_from_slice(&expected_seq.to_be_bytes());
    bn254_mul(&vk[640..704], &scalar, &mut tmp)?;
    bn254_add_inplace(&mut acc, &tmp)?;

    let neg_a = negate_g1_be(&proof[0..64])?;

    // Pairing check: e(-A, B) * e(alpha, beta) * e(vk_x, gamma) * e(C, delta) == 1
    let mut pairs = [0u8; 768];
    pairs[0..64].copy_from_slice(&neg_a);
    pairs[64..192].copy_from_slice(&proof[64..192]);
    pairs[192..256].copy_from_slice(&vk[0..64]);
    pairs[256..384].copy_from_slice(&vk[64..192]);
    pairs[384..448].copy_from_slice(&acc);
    pairs[448..576].copy_from_slice(&vk[192..320]);
    pairs[576..640].copy_from_slice(&proof[192..256]);
    pairs[640..768].copy_from_slice(&vk[320..448]);

    let mut res = [0u8; 32];
    #[cfg(target_os = "solana")]
    let rc = unsafe {
        pinocchio::syscalls::sol_alt_bn128_group_op(
            ALT_BN128_PAIRING,
            pairs.as_ptr(),
            768,
            res.as_mut_ptr(),
        )
    };
    #[cfg(not(target_os = "solana"))]
    let rc: u64 = 1;
    if rc != 0 || res[31] != 1 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    let mut k = 0;
    while k < 31 {
        if res[k] != 0 {
            return Err(ProgramError::Custom(ERR_INVALID_PROOF));
        }
        k += 1;
    }
    Ok(())
}

/// Verifies that the transaction contains a valid Solana Ed25519SigVerify precompile instruction
/// signed by `expected_pubkey` over the exact 56-byte canonical attestation message:
/// `b"PLORCL01" (8) || market_id (32) || raw_price_le (8) || expected_seq_le (8)`.
#[inline(never)]
fn verify_ed25519_sysvar_attestation(
    ix_sysvar: &AccountInfo,
    expected_pubkey: &[u8; 32],
    market_id: &[u8; 32],
    raw_price: u64,
    expected_seq: u64,
) -> ProgramResult {
    if ix_sysvar.key() != &INSTRUCTIONS_SYSVAR_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let data = ix_sysvar.try_borrow_data()?;
    if data.len() < 2 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }
    let num_ix = r_u16(&data, 0) as usize;
    if data.len() < 2 + num_ix * 2 {
        return Err(ProgramError::Custom(ERR_INVALID_PROOF));
    }

    let mut expected_msg = [0u8; 56];
    expected_msg[0..8].copy_from_slice(&ORACLE_DISC);
    expected_msg[8..40].copy_from_slice(market_id);
    expected_msg[40..48].copy_from_slice(&raw_price.to_le_bytes());
    expected_msg[48..56].copy_from_slice(&expected_seq.to_le_bytes());

    for i in 0..num_ix {
        let off = r_u16(&data, 2 + i * 2) as usize;
        if off + 2 > data.len() {
            continue;
        }
        let num_accts = r_u16(&data, off) as usize;
        // Each account meta in sysvar is 33 bytes (1 flags + 32 pubkey)
        let prog_off = match off.checked_add(2).and_then(|x| x.checked_add(num_accts * 33)) {
            Some(v) => v,
            None => continue,
        };
        if prog_off + 34 > data.len() {
            continue;
        }
        if &data[prog_off..prog_off + 32] != &ED25519_PROGRAM_ID {
            continue;
        }
        let ix_len = r_u16(&data, prog_off + 32) as usize;
        let ix_start = prog_off + 34;
        if ix_start + ix_len > data.len() || ix_len < 16 {
            continue;
        }
        let ed = &data[ix_start..ix_start + ix_len];
        // Ed25519 instruction header: [num_sigs: u8, pad: u8, sig_off: u16, sig_ix: u16,
        //   pk_off: u16, pk_ix: u16, msg_off: u16, msg_len: u16, msg_ix: u16]
        if ed[0] != 1 {
            continue;
        }
        let sig_ix = r_u16(ed, 4);
        let pk_off = r_u16(ed, 6) as usize;
        let pk_ix = r_u16(ed, 8);
        let msg_off = r_u16(ed, 10) as usize;
        let msg_len = r_u16(ed, 12) as usize;
        let msg_ix = r_u16(ed, 14);
        // Require self-contained offsets (0xFFFF = same instruction) to prevent cross-ix spoofing.
        if sig_ix != 0xFFFF || pk_ix != 0xFFFF || msg_ix != 0xFFFF {
            continue;
        }
        if msg_len != 56 || pk_off + 32 > ed.len() || msg_off + 56 > ed.len() {
            continue;
        }
        if &ed[pk_off..pk_off + 32] == expected_pubkey && &ed[msg_off..msg_off + 56] == &expected_msg
        {
            return Ok(());
        }
    }

    Err(ProgramError::Custom(ERR_INVALID_PROOF))
}

// ---------------------------------------------------------------------------------------------------------
// Entrypoint & Instruction Handlers
// ---------------------------------------------------------------------------------------------------------

pub fn process_instruction(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    data: &[u8],
) -> ProgramResult {
    let (&tag, rest) = data
        .split_first()
        .ok_or(ProgramError::InvalidInstructionData)?;
    match tag {
        0 => ix_init_oracle(program_id, accounts, rest),
        1 => ix_update_price(program_id, accounts, rest),
        2 => ix_settle_twap(program_id, accounts),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

/// Tag 0: InitOracle
/// Accounts:
///   0. `[signer, writable]` payer
///   1. `[writable]`         oracle_pda (`["pl_oracle", market_id]`)
///   2. `[]`                 system_program
/// Data (113 bytes):
///   [0..32]   market_id
///   [32..64]  verifier_key
///   [64..72]  min_obs_slots (u64)
///   [72..80]  max_step_bps (u64)
///   [80..88]  ewma_alpha_bps (u64)
///   [88..96]  stale_slots (u64)
///   [96..104] twap_settle_slots (u64)
///   [104..112] init_price (u64)
///   [112]     verifier_mode (u8; currently 1 = Ed25519 attestation)
#[inline(never)]
fn ix_init_oracle(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 3 || data.len() != 113 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let payer = &accounts[0];
    let oracle_acc = &accounts[1];
    let sys_prog = &accounts[2];

    if !payer.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    if sys_prog.key() != &SYSTEM_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let mut market_id = [0u8; 32];
    market_id.copy_from_slice(&data[0..32]);
    let mut verifier_key = [0u8; 32];
    verifier_key.copy_from_slice(&data[32..64]);
    let min_obs_slots = r_u64(data, 64);
    let max_step_bps = r_u64(data, 72);
    let ewma_alpha_bps = r_u64(data, 80);
    let stale_slots = r_u64(data, 88);
    let twap_settle_slots = r_u64(data, 96);
    let init_price = r_u64(data, 104);
    let verifier_mode = data[112];

    if verifier_mode != VERIFIER_MODE_GROTH16 && verifier_mode != VERIFIER_MODE_ED25519 {
        return Err(ProgramError::Custom(ERR_INVALID_SPEC));
    }

    validate_oracle_spec(
        min_obs_slots,
        max_step_bps,
        ewma_alpha_bps,
        stale_slots,
        twap_settle_slots,
        init_price,
    )
    .map_err(ProgramError::Custom)?;

    let (expected_pda, bump) = find_program_address(&[ORACLE_SEED, &market_id], program_id);
    if oracle_acc.key() != &expected_pda {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if oracle_acc.data_len() != 0 {
        return Err(ProgramError::AccountAlreadyInitialized);
    }

    let rent = Rent::get()?;
    let lamports = rent.minimum_balance(ORACLE_SIZE);
    let mut create_data = [0u8; 52];
    // SystemInstruction::CreateAccount = 0u32 LE
    create_data[0..4].copy_from_slice(&0u32.to_le_bytes());
    create_data[4..12].copy_from_slice(&lamports.to_le_bytes());
    create_data[12..20].copy_from_slice(&(ORACLE_SIZE as u64).to_le_bytes());
    create_data[20..52].copy_from_slice(program_id);

    let metas = [
        AccountMeta::writable_signer(payer.key()),
        AccountMeta::writable_signer(oracle_acc.key()),
    ];
    let ix = Instruction {
        program_id: &SYSTEM_PROGRAM_ID,
        accounts: &metas,
        data: &create_data,
    };
    let bump_slice = [bump];
    let seeds = [
        Seed::from(ORACLE_SEED),
        Seed::from(market_id.as_slice()),
        Seed::from(bump_slice.as_slice()),
    ];
    let signer = Signer::from(&seeds);
    slice_invoke_signed(&ix, &[payer, oracle_acc], &[signer])?;

    let clock = Clock::get()?;
    let mut buf = oracle_acc.try_borrow_mut_data()?;
    buf[OFF_DISC..OFF_DISC + 8].copy_from_slice(&ORACLE_DISC);
    buf[OFF_MARKET_ID..OFF_MARKET_ID + 32].copy_from_slice(&market_id);
    buf[OFF_VERIFIER_KEY..OFF_VERIFIER_KEY + 32].copy_from_slice(&verifier_key);
    w_u64(&mut buf, OFF_MIN_OBS_SLOTS, min_obs_slots);
    w_u64(&mut buf, OFF_MAX_STEP_BPS, max_step_bps);
    w_u64(&mut buf, OFF_EWMA_ALPHA_BPS, ewma_alpha_bps);
    w_u64(&mut buf, OFF_STALE_SLOTS, stale_slots);
    w_u64(&mut buf, OFF_TWAP_SETTLE_SLOTS, twap_settle_slots);
    w_u64(&mut buf, OFF_SEQ, 1);
    w_u64(&mut buf, OFF_EWMA, init_price);
    w_u64(&mut buf, OFF_LAST_OBS_SLOT, clock.slot);
    w_u128(&mut buf, OFF_TWAP_NUM, init_price as u128);
    w_u64(&mut buf, OFF_TWAP_DEN, 1);
    w_u64(&mut buf, OFF_SETTLED_PRICE, 0);
    buf[OFF_SETTLED] = 0;
    buf[OFF_VERIFIER_MODE] = verifier_mode;
    buf[OFF_BUMP] = bump;

    Ok(())
}

/// Tag 1: UpdatePrice (permissionless, zero signer required)
/// Accounts:
///   0. `[writable]` oracle_pda
///   1. `[]`         vk_acc (mode 0 = Groth16) OR instructions_sysvar (mode 1 = Ed25519)
/// Data:
///   mode 0 (264 bytes): [0..8] raw_price (u64), [8..264] Groth16 proof (A:64 || B:128 || C:64)
///   mode 1 (8 bytes):   [0..8] raw_price (u64)
#[inline(never)]
fn ix_update_price(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 2 || data.len() < 8 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let oracle_acc = &accounts[0];
    let proof_acc = &accounts[1];
    if !oracle_acc.is_owned_by(program_id) || oracle_acc.data_len() != ORACLE_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let raw_price = r_u64(data, 0);
    let clock = Clock::get()?;

    let mut buf = oracle_acc.try_borrow_mut_data()?;
    if &buf[OFF_DISC..OFF_DISC + 8] != &ORACLE_DISC {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let mut market_id = [0u8; 32];
    market_id.copy_from_slice(&buf[OFF_MARKET_ID..OFF_MARKET_ID + 32]);
    let mut verifier_key = [0u8; 32];
    verifier_key.copy_from_slice(&buf[OFF_VERIFIER_KEY..OFF_VERIFIER_KEY + 32]);
    let seq = r_u64(&buf, OFF_SEQ);
    let verifier_mode = buf[OFF_VERIFIER_MODE];

    match verifier_mode {
        VERIFIER_MODE_GROTH16 => {
            if data.len() != 8 + GROTH16_PROOF_SIZE {
                return Err(ProgramError::InvalidInstructionData);
            }
            verify_groth16_bn254(
                proof_acc,
                &verifier_key,
                &data[8..8 + GROTH16_PROOF_SIZE],
                &market_id,
                raw_price,
                seq + 1,
            )?;
        }
        VERIFIER_MODE_ED25519 => {
            if data.len() != 8 {
                return Err(ProgramError::InvalidInstructionData);
            }
            verify_ed25519_sysvar_attestation(
                proof_acc,
                &verifier_key,
                &market_id,
                raw_price,
                seq + 1,
            )?;
        }
        _ => return Err(ProgramError::Custom(ERR_INVALID_PROOF)),
    }

    let settled = buf[OFF_SETTLED] != 0;
    let ewma = r_u64(&buf, OFF_EWMA);
    let last_obs_slot = r_u64(&buf, OFF_LAST_OBS_SLOT);
    let twap_num = r_u128(&buf, OFF_TWAP_NUM);
    let twap_den = r_u64(&buf, OFF_TWAP_DEN);
    let min_obs_slots = r_u64(&buf, OFF_MIN_OBS_SLOTS);
    let max_step_bps = r_u64(&buf, OFF_MAX_STEP_BPS);
    let ewma_alpha_bps = r_u64(&buf, OFF_EWMA_ALPHA_BPS);
    let twap_settle_slots = r_u64(&buf, OFF_TWAP_SETTLE_SLOTS);

    let (next_seq, next_ewma, next_twap_num, next_twap_den) = oracle_update_step(
        settled,
        ewma,
        seq,
        last_obs_slot,
        twap_num,
        twap_den,
        min_obs_slots,
        max_step_bps,
        ewma_alpha_bps,
        twap_settle_slots,
        clock.slot,
        raw_price,
    )
    .map_err(ProgramError::Custom)?;

    w_u64(&mut buf, OFF_SEQ, next_seq);
    w_u64(&mut buf, OFF_EWMA, next_ewma);
    w_u64(&mut buf, OFF_LAST_OBS_SLOT, clock.slot);
    w_u128(&mut buf, OFF_TWAP_NUM, next_twap_num);
    w_u64(&mut buf, OFF_TWAP_DEN, next_twap_den);

    Ok(())
}

/// Tag 2: SettleTwap (permissionless, zero signer required)
/// Accounts:
///   0. `[writable]` oracle_pda
#[inline(never)]
fn ix_settle_twap(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.is_empty() {
        return Err(ProgramError::InvalidInstructionData);
    }
    let oracle_acc = &accounts[0];
    if !oracle_acc.is_owned_by(program_id) || oracle_acc.data_len() != ORACLE_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let clock = Clock::get()?;
    let mut buf = oracle_acc.try_borrow_mut_data()?;
    if &buf[OFF_DISC..OFF_DISC + 8] != &ORACLE_DISC {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let settled = buf[OFF_SETTLED] != 0;
    let seq = r_u64(&buf, OFF_SEQ);
    let last_obs_slot = r_u64(&buf, OFF_LAST_OBS_SLOT);
    let twap_num = r_u128(&buf, OFF_TWAP_NUM);
    let twap_den = r_u64(&buf, OFF_TWAP_DEN);
    let twap_settle_slots = r_u64(&buf, OFF_TWAP_SETTLE_SLOTS);

    let (next_seq, twap_price) = oracle_settle_twap_step(
        settled,
        seq,
        last_obs_slot,
        twap_num,
        twap_den,
        twap_settle_slots,
        clock.slot,
    )
    .map_err(ProgramError::Custom)?;

    w_u64(&mut buf, OFF_SEQ, next_seq);
    w_u64(&mut buf, OFF_EWMA, twap_price);
    w_u64(&mut buf, OFF_LAST_OBS_SLOT, clock.slot);
    w_u64(&mut buf, OFF_SETTLED_PRICE, twap_price);
    buf[OFF_SETTLED] = 1;

    Ok(())
}
