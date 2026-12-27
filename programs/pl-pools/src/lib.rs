#![no_std]
#![allow(unexpected_cfgs)]

//! Pokeliquid v3 — `pl-pools` (Zero-Admin, $0-Protocol-TVL, JIT-Balanced PvP Perpetual Pools,
//! Pinocchio sBPFv3).
//!
//! Eight instructions, zero admin keys, zero shared LP vault, SPL Token + System CPIs only:
//! - `Tag 0 CreatePool`: permissionless pool creation bound to an active `pl-oracle` PDA.
//! - `Tag 1 ApplyTick`: permissionless crank applying matched-side PvP transfer + skew funding.
//! - `Tag 2 CommitDeposit`: lock USDC into vault PDA for `target_seq = oracle.seq + 1`.
//! - `Tag 3 ClaimDeposit`: permissionless settlement at `pool.last_seq >= commit.target_seq`.
//! - `Tag 4 CancelStaleCommit`: permissionless 100% refund if feed stalls before `target_seq`.
//! - `Tag 5 CommitWithdraw`: escrow SPL shares for burn at `target_seq = oracle.seq + 1`.
//! - `Tag 6 ClaimWithdraw`: permissionless share burn + USDC payout at `pool.last_seq >= target_seq`.
//! - `Tag 7 TwapRedeem`: terminal 0%-fee redemption after oracle TWAP sunset.
//!
//! Pure arithmetic functions sit in the `pure` section below and are extracted verbatim by
//! `formal/diff/build.rs` for differential testing against `formal/Pokeliquid/Pool.lean`.

use pinocchio::{
    account_info::AccountInfo,
    cpi::{invoke, slice_invoke_signed},
    entrypoint,
    instruction::{AccountMeta, Instruction, Seed, Signer},
    program_error::ProgramError,
    pubkey::{create_program_address, find_program_address, Pubkey},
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
// Constants & Layouts
// ---------------------------------------------------------------------------------------------------------

pub const POOL_DISC: [u8; 8] = *b"PLPOOL01";
pub const COMMIT_DISC: [u8; 8] = *b"PLCMIT01";
pub const ORACLE_DISC: [u8; 8] = *b"PLORCL01";

pub const POOL_SEED: &[u8] = b"pl_pool";
pub const VAULT_SEED: &[u8] = b"pl_vault";
pub const LONG_MINT_SEED: &[u8] = b"pl_long_mint";
pub const SHORT_MINT_SEED: &[u8] = b"pl_short_mint";
pub const ESCROW_SEED: &[u8] = b"pl_escrow";
pub const COMMIT_SEED: &[u8] = b"pl_commit";

pub const POOL_SIZE: usize = 416;
pub const COMMIT_SIZE: usize = 104;
pub const ORACLE_SIZE: usize = 184;
pub const SPL_MINT_SIZE: usize = 82;
pub const SPL_TOKEN_ACC_SIZE: usize = 165;

pub const BPS: u64 = 10_000;
pub const MAX_LEVERAGE: u64 = 5;
pub const MAX_FEE_BPS: u64 = 200;
pub const MIN_FIRST_DEPOSIT_FLOOR: u64 = 1000;

pub const SIDE_LONG: u8 = 0;
pub const SIDE_SHORT: u8 = 1;

pub const FEED_ACTIVE: u8 = 0;
pub const FEED_STALE_REDUCE_ONLY: u8 = 1;
pub const FEED_SETTLED_TWAP: u8 = 2;

pub const SYSTEM_PROGRAM_ID: Pubkey = [0u8; 32];
/// TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
pub const TOKEN_PROGRAM_ID: Pubkey = [
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133,
    237, 95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
];

// Oracle account offsets (must match pl-oracle)
const O_DISC: usize = 0;
const O_MARKET_ID: usize = 8;
const O_STALE_SLOTS: usize = 96;
const O_TWAP_SETTLE_SLOTS: usize = 104;
const O_SEQ: usize = 112;
const O_EWMA: usize = 120;
const O_LAST_OBS_SLOT: usize = 128;
const O_SETTLED: usize = 168;

// Pool account offsets (416 bytes)
const P_DISC: usize = 0;
const P_ORACLE_PROG: usize = 8;
const P_ORACLE_ACCT: usize = 40;
const P_MARKET_ID: usize = 72;
const P_USDC_MINT: usize = 104;
const P_VAULT_USDC: usize = 136;
const P_LONG_MINT: usize = 168;
const P_SHORT_MINT: usize = 200;
const P_LONG_ESCROW: usize = 232;
const P_SHORT_ESCROW: usize = 264;
const P_LEVERAGE_X: usize = 296;
const P_MAX_TICK_MOVE_BPS: usize = 304;
const P_MAX_FUNDING_BPS: usize = 312;
const P_FUNDING_SLOPE: usize = 320;
const P_FEE_BPS: usize = 328;
const P_MIN_FIRST_DEPOSIT: usize = 336;
const P_LONG_BAL: usize = 344;
const P_LONG_SHARES: usize = 352;
const P_SHORT_BAL: usize = 360;
const P_SHORT_SHARES: usize = 368;
const P_LAST_SEQ: usize = 376;
const P_LAST_PRICE: usize = 384;
const P_LAST_SLOT: usize = 392;
const P_PENDING_DEPOSITS: usize = 400;
const P_SETTLED: usize = 408;
const P_BUMP: usize = 409;

// Commit account offsets (104 bytes)
const C_DISC: usize = 0;
const C_POOL: usize = 8;
const C_OWNER: usize = 40;
const C_COMMIT_ID: usize = 72;
const C_AMOUNT: usize = 80;
const C_TARGET_SEQ: usize = 88;
const C_SIDE: usize = 96;
const C_IS_DEPOSIT: usize = 97;
const C_BUMP: usize = 98;

// Error codes
pub const ERR_INVALID_CONFIG: u32 = 7001;
pub const ERR_BAD_ACCOUNT: u32 = 7002;
pub const ERR_ALREADY_SETTLED: u32 = 7003;
pub const ERR_NOT_SETTLED: u32 = 7004;
pub const ERR_STALE_SEQ: u32 = 7005;
pub const ERR_ORACLE_NOT_ACTIVE: u32 = 7006;
pub const ERR_ORACLE_IS_ACTIVE: u32 = 7007;
pub const ERR_ORACLE_SETTLED: u32 = 7008;
pub const ERR_ZERO_AMOUNT: u32 = 7009;
pub const ERR_MIN_DEPOSIT: u32 = 7010;
pub const ERR_ZERO_SHARES: u32 = 7011;
pub const ERR_INSUFFICIENT_SHARES: u32 = 7012;
pub const ERR_INSUFFICIENT_VAULT: u32 = 7013;
pub const ERR_TARGET_SEQ_NOT_REACHED: u32 = 7014;
pub const ERR_TARGET_SEQ_ALREADY_REACHED: u32 = 7015;
pub const ERR_WRONG_COMMIT_KIND: u32 = 7016;
pub const ERR_OVERFLOW: u32 = 7017;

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

pub fn mul_div_ceil_u64(a: u64, b: u64, d: u64) -> Result<u64, u32> {
    if d == 0 {
        return Err(ERR_OVERFLOW);
    }
    let prod = (a as u128) * (b as u128);
    let num = prod
        .checked_add((d as u128) - 1)
        .ok_or(ERR_OVERFLOW)?;
    let q = num / (d as u128);
    if q > (u64::MAX as u128) {
        return Err(ERR_OVERFLOW);
    }
    Ok(q as u64)
}

pub fn validate_pool_config(
    leverage_x: u64,
    max_tick_move_bps: u64,
    max_funding_bps: u64,
    mint_burn_fee_bps: u64,
    min_first_deposit: u64,
) -> Result<(), u32> {
    if leverage_x == 0 || leverage_x > MAX_LEVERAGE {
        return Err(ERR_INVALID_CONFIG);
    }
    if max_tick_move_bps == 0 || max_tick_move_bps >= BPS {
        return Err(ERR_INVALID_CONFIG);
    }
    if max_funding_bps >= BPS {
        return Err(ERR_INVALID_CONFIG);
    }
    if mint_burn_fee_bps > MAX_FEE_BPS {
        return Err(ERR_INVALID_CONFIG);
    }
    if min_first_deposit < MIN_FIRST_DEPOSIT_FLOOR {
        return Err(ERR_INVALID_CONFIG);
    }
    Ok(())
}

pub fn compute_tick_transfer(
    l: u64,
    s: u64,
    p0: u64,
    p1: u64,
    leverage_x: u64,
    max_tick_move_bps: u64,
) -> Result<(u64, u64), u32> {
    if p0 == 0 {
        return Ok((l, s));
    }
    let diff = if p1 >= p0 { p1 - p0 } else { p0 - p1 };
    let raw_bps = ((diff as u128) * (BPS as u128)) / (p0 as u128);
    let scaled_bps = raw_bps.saturating_mul(leverage_x as u128);
    let eff_bps = if scaled_bps < (max_tick_move_bps as u128) {
        scaled_bps as u64
    } else {
        max_tick_move_bps
    };
    let matched = if l < s { l } else { s };
    let transfer = mul_div_floor_u64(matched, eff_bps, BPS)?;
    if p1 >= p0 {
        let nl = l.checked_add(transfer).ok_or(ERR_OVERFLOW)?;
        Ok((nl, s - transfer))
    } else {
        let ns = s.checked_add(transfer).ok_or(ERR_OVERFLOW)?;
        Ok((l - transfer, ns))
    }
}

pub fn compute_skew_funding(
    l: u64,
    s: u64,
    dt: u64,
    funding_slope: u64,
    max_funding_bps: u64,
) -> Result<(u64, u64), u32> {
    if l == 0 || s == 0 || l == s {
        return Ok((l, s));
    }
    let total = (l as u128) + (s as u128);
    let diff = if l > s { l - s } else { s - l };
    let skew_bps = ((diff as u128) * (BPS as u128)) / total;
    let raw_rate = skew_bps
        .saturating_mul(dt as u128)
        .saturating_mul(funding_slope as u128)
        / (BPS as u128);
    let rate_bps = if raw_rate < (max_funding_bps as u128) {
        raw_rate as u64
    } else {
        max_funding_bps
    };
    if l > s {
        let f = mul_div_floor_u64(l, rate_bps, BPS)?;
        let ns = s.checked_add(f).ok_or(ERR_OVERFLOW)?;
        Ok((l - f, ns))
    } else {
        let f = mul_div_floor_u64(s, rate_bps, BPS)?;
        let nl = l.checked_add(f).ok_or(ERR_OVERFLOW)?;
        Ok((nl, s - f))
    }
}

pub fn calc_mint_shares(
    deposit_usdc: u64,
    pool_bal: u64,
    total_shares: u64,
    fee_bps: u64,
    min_first_deposit: u64,
) -> Result<(u64, u64), u32> {
    let fee = mul_div_ceil_u64(deposit_usdc, fee_bps, BPS)?;
    let net_deposit = deposit_usdc.saturating_sub(fee);
    if net_deposit == 0 {
        return Err(ERR_ZERO_SHARES);
    }
    if total_shares == 0 {
        if pool_bal != 0 || deposit_usdc < min_first_deposit {
            return Err(ERR_MIN_DEPOSIT);
        }
        return Ok((net_deposit, deposit_usdc));
    }
    if pool_bal == 0 {
        return Err(ERR_INVALID_CONFIG);
    }
    let minted = mul_div_floor_u64(net_deposit, total_shares, pool_bal)?;
    if minted == 0 {
        return Err(ERR_ZERO_SHARES);
    }
    let new_bal = pool_bal.checked_add(deposit_usdc).ok_or(ERR_OVERFLOW)?;
    Ok((minted, new_bal))
}

pub fn calc_burn_shares(
    burn_shares: u64,
    pool_bal: u64,
    total_shares: u64,
    fee_bps: u64,
) -> Result<(u64, u64), u32> {
    if burn_shares == 0 || total_shares == 0 || burn_shares > total_shares || pool_bal == 0 {
        return Err(ERR_INSUFFICIENT_SHARES);
    }
    if burn_shares == total_shares {
        return Ok((pool_bal, 0));
    }
    let gross = mul_div_floor_u64(burn_shares, pool_bal, total_shares)?;
    let fee = mul_div_ceil_u64(gross, fee_bps, BPS)?;
    let payout = gross.saturating_sub(fee);
    Ok((payout, pool_bal - payout))
}

pub fn oracle_effective_status(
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

// ---------------------------------------------------------------------------------------------------------
// Byte & CPI Helpers
// ---------------------------------------------------------------------------------------------------------

#[inline(always)]
fn r_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[inline(always)]
fn r_u64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
    ])
}

#[inline(always)]
fn r_pk(b: &[u8], o: usize) -> Pubkey {
    let mut k = [0u8; 32];
    k.copy_from_slice(&b[o..o + 32]);
    k
}

#[inline(always)]
fn w_u64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

fn create_pda_account(
    payer: &AccountInfo,
    new_acc: &AccountInfo,
    owner_prog: &Pubkey,
    space: usize,
    lamports: u64,
    seeds: &[Seed],
) -> ProgramResult {
    let mut create_data = [0u8; 52];
    create_data[0..4].copy_from_slice(&0u32.to_le_bytes());
    create_data[4..12].copy_from_slice(&lamports.to_le_bytes());
    create_data[12..20].copy_from_slice(&(space as u64).to_le_bytes());
    create_data[20..52].copy_from_slice(owner_prog);
    let metas = [
        AccountMeta::writable_signer(payer.key()),
        AccountMeta::writable_signer(new_acc.key()),
    ];
    let ix = Instruction {
        program_id: &SYSTEM_PROGRAM_ID,
        accounts: &metas,
        data: &create_data,
    };
    let signer = Signer::from(seeds);
    slice_invoke_signed(&ix, &[payer, new_acc], &[signer])
}

fn spl_init_mint2(
    mint_acc: &AccountInfo,
    authority: &Pubkey,
    decimals: u8,
) -> ProgramResult {
    let mut d = [0u8; 67];
    d[0] = 20; // InitializeMint2
    d[1] = decimals;
    d[2..34].copy_from_slice(authority);
    d[34] = 0; // no freeze authority
    let metas = [AccountMeta::writable(mint_acc.key())];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    invoke(&ix, &[mint_acc])
}

fn spl_init_account3(
    token_acc: &AccountInfo,
    mint_acc: &AccountInfo,
    owner: &Pubkey,
) -> ProgramResult {
    let mut d = [0u8; 33];
    d[0] = 18; // InitializeAccount3
    d[1..33].copy_from_slice(owner);
    let metas = [
        AccountMeta::writable(token_acc.key()),
        AccountMeta::readonly(mint_acc.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    invoke(&ix, &[token_acc, mint_acc])
}

fn spl_transfer_user(
    src: &AccountInfo,
    dst: &AccountInfo,
    authority: &AccountInfo,
    amount: u64,
) -> ProgramResult {
    let mut d = [0u8; 9];
    d[0] = 3; // Transfer
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(authority.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    invoke(&ix, &[src, dst, authority])
}

fn spl_transfer_pda(
    src: &AccountInfo,
    dst: &AccountInfo,
    pool_acc: &AccountInfo,
    amount: u64,
    pool_seeds: &[Seed],
) -> ProgramResult {
    let mut d = [0u8; 9];
    d[0] = 3; // Transfer
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(pool_acc.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    let signer = Signer::from(pool_seeds);
    slice_invoke_signed(&ix, &[src, dst, pool_acc], &[signer])
}

fn spl_mint_to_pda(
    mint_acc: &AccountInfo,
    dst: &AccountInfo,
    pool_acc: &AccountInfo,
    amount: u64,
    pool_seeds: &[Seed],
) -> ProgramResult {
    let mut d = [0u8; 9];
    d[0] = 7; // MintTo
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(mint_acc.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(pool_acc.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    let signer = Signer::from(pool_seeds);
    slice_invoke_signed(&ix, &[mint_acc, dst, pool_acc], &[signer])
}

fn spl_burn_pda(
    src: &AccountInfo,
    mint_acc: &AccountInfo,
    pool_acc: &AccountInfo,
    amount: u64,
    pool_seeds: &[Seed],
) -> ProgramResult {
    let mut d = [0u8; 9];
    d[0] = 8; // Burn
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(mint_acc.key()),
        AccountMeta::readonly_signer(pool_acc.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    let signer = Signer::from(pool_seeds);
    slice_invoke_signed(&ix, &[src, mint_acc, pool_acc], &[signer])
}

fn spl_burn_user(
    src: &AccountInfo,
    mint_acc: &AccountInfo,
    owner: &AccountInfo,
    amount: u64,
) -> ProgramResult {
    let mut d = [0u8; 9];
    d[0] = 8; // Burn
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(mint_acc.key()),
        AccountMeta::readonly_signer(owner.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &d,
    };
    invoke(&ix, &[src, mint_acc, owner])
}

fn check_user_token_acc(
    acc: &AccountInfo,
    expected_mint: &Pubkey,
    expected_owner: &Pubkey,
) -> Result<u64, ProgramError> {
    if !acc.is_owned_by(&TOKEN_PROGRAM_ID) || acc.data_len() != SPL_TOKEN_ACC_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let d = acc.try_borrow_data()?;
    if d[108] != 1 || &d[0..32] != expected_mint || &d[32..64] != expected_owner {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    Ok(r_u64(&d, 64))
}

fn check_vault_token_acc(
    acc: &AccountInfo,
    expected_key: &Pubkey,
    expected_mint: &Pubkey,
    expected_owner: &Pubkey,
) -> Result<u64, ProgramError> {
    if acc.key() != expected_key
        || !acc.is_owned_by(&TOKEN_PROGRAM_ID)
        || acc.data_len() != SPL_TOKEN_ACC_SIZE
    {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let d = acc.try_borrow_data()?;
    if d[108] != 1
        || &d[0..32] != expected_mint
        || &d[32..64] != expected_owner
        || r_u32(&d, 72) != 0
        || r_u32(&d, 129) != 0
    {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    Ok(r_u64(&d, 64))
}

struct OracleSnap {
    market_id: [u8; 32],
    stale_slots: u64,
    twap_settle_slots: u64,
    seq: u64,
    ewma: u64,
    last_obs_slot: u64,
    settled: bool,
}

fn read_oracle(
    oracle_acc: &AccountInfo,
    expected_prog: &Pubkey,
    expected_key: Option<&Pubkey>,
) -> Result<OracleSnap, ProgramError> {
    if let Some(k) = expected_key {
        if oracle_acc.key() != k {
            return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
        }
    }
    if !oracle_acc.is_owned_by(expected_prog) || oracle_acc.data_len() != ORACLE_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let d = oracle_acc.try_borrow_data()?;
    if &d[O_DISC..O_DISC + 8] != &ORACLE_DISC {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let mut market_id = [0u8; 32];
    market_id.copy_from_slice(&d[O_MARKET_ID..O_MARKET_ID + 32]);
    Ok(OracleSnap {
        market_id,
        stale_slots: r_u64(&d, O_STALE_SLOTS),
        twap_settle_slots: r_u64(&d, O_TWAP_SETTLE_SLOTS),
        seq: r_u64(&d, O_SEQ),
        ewma: r_u64(&d, O_EWMA),
        last_obs_slot: r_u64(&d, O_LAST_OBS_SLOT),
        settled: d[O_SETTLED] != 0,
    })
}

fn close_commit_pda(commit_acc: &AccountInfo, owner_acc: &AccountInfo) -> ProgramResult {
    {
        let mut d = commit_acc.try_borrow_mut_data()?;
        d.fill(0);
    }
    let lamports = commit_acc.lamports();
    unsafe {
        *owner_acc.borrow_mut_lamports_unchecked() = owner_acc
            .lamports()
            .checked_add(lamports)
            .ok_or(ProgramError::Custom(ERR_OVERFLOW))?;
        *commit_acc.borrow_mut_lamports_unchecked() = 0;
    }
    commit_acc.realloc(0, false)?;
    unsafe {
        commit_acc.assign(&SYSTEM_PROGRAM_ID);
    }
    Ok(())
}

fn verify_pool_pda(program_id: &Pubkey, pool_acc: &AccountInfo, buf: &[u8]) -> Result<(Pubkey, u8, u8), ProgramError> {
    if !pool_acc.is_owned_by(program_id) || buf.len() != POOL_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if &buf[P_DISC..P_DISC + 8] != &POOL_DISC {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let oracle_acct = r_pk(buf, P_ORACLE_ACCT);
    let lev_byte = r_u64(buf, P_LEVERAGE_X) as u8;
    let bump = buf[P_BUMP];
    let expected = create_program_address(&[POOL_SEED, &oracle_acct, &[lev_byte], &[bump]], program_id)?;
    if pool_acc.key() != &expected {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    Ok((oracle_acct, lev_byte, bump))
}

// ---------------------------------------------------------------------------------------------------------
// Entrypoint & Dispatch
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
        0 => ix_create_pool(program_id, accounts, rest),
        1 => ix_apply_tick(program_id, accounts),
        2 => ix_commit_deposit(program_id, accounts, rest),
        3 => ix_claim_deposit(program_id, accounts),
        4 => ix_cancel_stale_commit(program_id, accounts),
        5 => ix_commit_withdraw(program_id, accounts, rest),
        6 => ix_claim_withdraw(program_id, accounts),
        7 => ix_twap_redeem(program_id, accounts, rest),
        _ => Err(ProgramError::InvalidInstructionData),
    }
}

/// Tag 0: CreatePool (permissionless)
/// Accounts:
///   0. `[signer, writable]` payer
///   1. `[]`                 oracle_acc
///   2. `[]`                 usdc_mint
///   3. `[writable]`         pool_pda (`["pl_pool", oracle, &[lev]]`)
///   4. `[writable]`         vault_usdc (`["pl_vault", pool]`)
///   5. `[writable]`         long_mint (`["pl_long_mint", pool]`)
///   6. `[writable]`         short_mint (`["pl_short_mint", pool]`)
///   7. `[writable]`         long_escrow (`["pl_escrow", pool, &[0]]`)
///   8. `[writable]`         short_escrow (`["pl_escrow", pool, &[1]]`)
///   9. `[]`                 system_program
///  10. `[]`                 token_program
/// Data (80 bytes):
///   [0..32]  oracle_program
///   [32..40] leverage_x (u64)
///   [40..48] max_tick_move_bps (u64)
///   [48..56] max_funding_bps (u64)
///   [56..64] funding_slope_bps_per_slot (u64)
///   [64..72] mint_burn_fee_bps (u64)
///   [72..80] min_first_deposit (u64)
fn ix_create_pool(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 11 || data.len() != 80 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let payer = &accounts[0];
    let oracle_acc = &accounts[1];
    let usdc_mint = &accounts[2];
    let pool_acc = &accounts[3];
    let vault_usdc = &accounts[4];
    let long_mint = &accounts[5];
    let short_mint = &accounts[6];
    let long_escrow = &accounts[7];
    let short_escrow = &accounts[8];
    let sys_prog = &accounts[9];
    let tok_prog = &accounts[10];

    if !payer.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    if sys_prog.key() != &SYSTEM_PROGRAM_ID || tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if !usdc_mint.is_owned_by(&TOKEN_PROGRAM_ID) || usdc_mint.data_len() != SPL_MINT_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let oracle_program = r_pk(data, 0);
    let leverage_x = r_u64(data, 32);
    let max_tick_move_bps = r_u64(data, 40);
    let max_funding_bps = r_u64(data, 48);
    let funding_slope = r_u64(data, 56);
    let fee_bps = r_u64(data, 64);
    let min_first_deposit = r_u64(data, 72);

    validate_pool_config(
        leverage_x,
        max_tick_move_bps,
        max_funding_bps,
        fee_bps,
        min_first_deposit,
    )
    .map_err(ProgramError::Custom)?;

    let osnap = read_oracle(oracle_acc, &oracle_program, None)?;
    if osnap.settled || osnap.ewma == 0 {
        return Err(ProgramError::Custom(ERR_ORACLE_SETTLED));
    }

    let lev_byte = [leverage_x as u8];
    let (pool_key, pool_bump) =
        find_program_address(&[POOL_SEED, oracle_acc.key(), &lev_byte], program_id);
    if pool_acc.key() != &pool_key || pool_acc.data_len() != 0 {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (vault_key, vault_bump) = find_program_address(&[VAULT_SEED, &pool_key], program_id);
    let (lmint_key, lmint_bump) = find_program_address(&[LONG_MINT_SEED, &pool_key], program_id);
    let (smint_key, smint_bump) = find_program_address(&[SHORT_MINT_SEED, &pool_key], program_id);
    let (lesc_key, lesc_bump) =
        find_program_address(&[ESCROW_SEED, &pool_key, &[SIDE_LONG]], program_id);
    let (sesc_key, sesc_bump) =
        find_program_address(&[ESCROW_SEED, &pool_key, &[SIDE_SHORT]], program_id);

    if vault_usdc.key() != &vault_key
        || long_mint.key() != &lmint_key
        || short_mint.key() != &smint_key
        || long_escrow.key() != &lesc_key
        || short_escrow.key() != &sesc_key
    {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let rent = Rent::get()?;
    let pool_bump_s = [pool_bump];
    create_pda_account(
        payer,
        pool_acc,
        program_id,
        POOL_SIZE,
        rent.minimum_balance(POOL_SIZE),
        &[
            Seed::from(POOL_SEED),
            Seed::from(oracle_acc.key().as_ref()),
            Seed::from(lev_byte.as_slice()),
            Seed::from(pool_bump_s.as_slice()),
        ],
    )?;

    let mint_lamports = rent.minimum_balance(SPL_MINT_SIZE);
    let tok_lamports = rent.minimum_balance(SPL_TOKEN_ACC_SIZE);

    let lmint_b = [lmint_bump];
    create_pda_account(
        payer,
        long_mint,
        &TOKEN_PROGRAM_ID,
        SPL_MINT_SIZE,
        mint_lamports,
        &[Seed::from(LONG_MINT_SEED), Seed::from(pool_key.as_ref()), Seed::from(lmint_b.as_slice())],
    )?;
    spl_init_mint2(long_mint, &pool_key, 6)?;

    let smint_b = [smint_bump];
    create_pda_account(
        payer,
        short_mint,
        &TOKEN_PROGRAM_ID,
        SPL_MINT_SIZE,
        mint_lamports,
        &[Seed::from(SHORT_MINT_SEED), Seed::from(pool_key.as_ref()), Seed::from(smint_b.as_slice())],
    )?;
    spl_init_mint2(short_mint, &pool_key, 6)?;

    let vault_b = [vault_bump];
    create_pda_account(
        payer,
        vault_usdc,
        &TOKEN_PROGRAM_ID,
        SPL_TOKEN_ACC_SIZE,
        tok_lamports,
        &[Seed::from(VAULT_SEED), Seed::from(pool_key.as_ref()), Seed::from(vault_b.as_slice())],
    )?;
    spl_init_account3(vault_usdc, usdc_mint, &pool_key)?;

    let side_l = [SIDE_LONG];
    let lesc_b = [lesc_bump];
    create_pda_account(
        payer,
        long_escrow,
        &TOKEN_PROGRAM_ID,
        SPL_TOKEN_ACC_SIZE,
        tok_lamports,
        &[
            Seed::from(ESCROW_SEED),
            Seed::from(pool_key.as_ref()),
            Seed::from(side_l.as_slice()),
            Seed::from(lesc_b.as_slice()),
        ],
    )?;
    spl_init_account3(long_escrow, long_mint, &pool_key)?;

    let side_s = [SIDE_SHORT];
    let sesc_b = [sesc_bump];
    create_pda_account(
        payer,
        short_escrow,
        &TOKEN_PROGRAM_ID,
        SPL_TOKEN_ACC_SIZE,
        tok_lamports,
        &[
            Seed::from(ESCROW_SEED),
            Seed::from(pool_key.as_ref()),
            Seed::from(side_s.as_slice()),
            Seed::from(sesc_b.as_slice()),
        ],
    )?;
    spl_init_account3(short_escrow, short_mint, &pool_key)?;

    let mut buf = pool_acc.try_borrow_mut_data()?;
    buf[P_DISC..P_DISC + 8].copy_from_slice(&POOL_DISC);
    buf[P_ORACLE_PROG..P_ORACLE_PROG + 32].copy_from_slice(&oracle_program);
    buf[P_ORACLE_ACCT..P_ORACLE_ACCT + 32].copy_from_slice(oracle_acc.key());
    buf[P_MARKET_ID..P_MARKET_ID + 32].copy_from_slice(&osnap.market_id);
    buf[P_USDC_MINT..P_USDC_MINT + 32].copy_from_slice(usdc_mint.key());
    buf[P_VAULT_USDC..P_VAULT_USDC + 32].copy_from_slice(&vault_key);
    buf[P_LONG_MINT..P_LONG_MINT + 32].copy_from_slice(&lmint_key);
    buf[P_SHORT_MINT..P_SHORT_MINT + 32].copy_from_slice(&smint_key);
    buf[P_LONG_ESCROW..P_LONG_ESCROW + 32].copy_from_slice(&lesc_key);
    buf[P_SHORT_ESCROW..P_SHORT_ESCROW + 32].copy_from_slice(&sesc_key);
    w_u64(&mut buf, P_LEVERAGE_X, leverage_x);
    w_u64(&mut buf, P_MAX_TICK_MOVE_BPS, max_tick_move_bps);
    w_u64(&mut buf, P_MAX_FUNDING_BPS, max_funding_bps);
    w_u64(&mut buf, P_FUNDING_SLOPE, funding_slope);
    w_u64(&mut buf, P_FEE_BPS, fee_bps);
    w_u64(&mut buf, P_MIN_FIRST_DEPOSIT, min_first_deposit);
    w_u64(&mut buf, P_LONG_BAL, 0);
    w_u64(&mut buf, P_LONG_SHARES, 0);
    w_u64(&mut buf, P_SHORT_BAL, 0);
    w_u64(&mut buf, P_SHORT_SHARES, 0);
    w_u64(&mut buf, P_LAST_SEQ, osnap.seq);
    w_u64(&mut buf, P_LAST_PRICE, osnap.ewma);
    w_u64(&mut buf, P_LAST_SLOT, osnap.last_obs_slot);
    w_u64(&mut buf, P_PENDING_DEPOSITS, 0);
    buf[P_SETTLED] = 0;
    buf[P_BUMP] = pool_bump;

    Ok(())
}

/// Tag 1: ApplyTick (permissionless, zero signer required)
/// Accounts:
///   0. `[writable]` pool_pda
///   1. `[]`         oracle_acc
fn ix_apply_tick(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 2 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let pool_acc = &accounts[0];
    let oracle_acc = &accounts[1];
    let mut buf = pool_acc.try_borrow_mut_data()?;
    let (oracle_key, _, _) = verify_pool_pda(program_id, pool_acc, &buf)?;
    if buf[P_SETTLED] != 0 {
        return Err(ProgramError::Custom(ERR_ALREADY_SETTLED));
    }
    let oracle_prog = r_pk(&buf, P_ORACLE_PROG);
    let osnap = read_oracle(oracle_acc, &oracle_prog, Some(&oracle_key))?;
    if osnap.market_id != buf[P_MARKET_ID..P_MARKET_ID + 32] {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let last_seq = r_u64(&buf, P_LAST_SEQ);
    if osnap.seq <= last_seq {
        return Err(ProgramError::Custom(ERR_STALE_SEQ));
    }
    if osnap.ewma == 0 {
        return Err(ProgramError::Custom(ERR_ZERO_AMOUNT));
    }

    let l0 = r_u64(&buf, P_LONG_BAL);
    let s0 = r_u64(&buf, P_SHORT_BAL);
    let p0 = r_u64(&buf, P_LAST_PRICE);
    let lev = r_u64(&buf, P_LEVERAGE_X);
    let max_t = r_u64(&buf, P_MAX_TICK_MOVE_BPS);
    let max_f = r_u64(&buf, P_MAX_FUNDING_BPS);
    let slope = r_u64(&buf, P_FUNDING_SLOPE);
    let last_slot = r_u64(&buf, P_LAST_SLOT);

    let (l1, s1) = compute_tick_transfer(l0, s0, p0, osnap.ewma, lev, max_t)
        .map_err(ProgramError::Custom)?;
    let dt = osnap.last_obs_slot.saturating_sub(last_slot);
    let (l2, s2) =
        compute_skew_funding(l1, s1, dt, slope, max_f).map_err(ProgramError::Custom)?;

    w_u64(&mut buf, P_LONG_BAL, l2);
    w_u64(&mut buf, P_SHORT_BAL, s2);
    w_u64(&mut buf, P_LAST_SEQ, osnap.seq);
    w_u64(&mut buf, P_LAST_PRICE, osnap.ewma);
    w_u64(&mut buf, P_LAST_SLOT, osnap.last_obs_slot);
    buf[P_SETTLED] = if osnap.settled { 1 } else { 0 };

    Ok(())
}

/// Tag 2: CommitDeposit
/// Accounts:
///   0. `[signer, writable]` owner (also pays Commit PDA rent, returned on claim/cancel)
///   1. `[writable]`         pool_pda
///   2. `[]`                 oracle_acc
///   3. `[writable]`         owner_usdc
///   4. `[writable]`         vault_usdc
///   5. `[writable]`         commit_pda (`["pl_commit", pool, owner, commit_id_le]`)
///   6. `[]`                 system_program
///   7. `[]`                 token_program
/// Data (17 bytes):
///   [0]     side (0 = Long, 1 = Short)
///   [1..9]  commit_id (u64)
///   [9..17] amount (u64)
fn ix_commit_deposit(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 8 || data.len() != 17 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let owner = &accounts[0];
    let pool_acc = &accounts[1];
    let oracle_acc = &accounts[2];
    let owner_usdc = &accounts[3];
    let vault_usdc = &accounts[4];
    let commit_acc = &accounts[5];
    let sys_prog = &accounts[6];
    let tok_prog = &accounts[7];

    if !owner.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    if sys_prog.key() != &SYSTEM_PROGRAM_ID || tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let side = data[0];
    if side != SIDE_LONG && side != SIDE_SHORT {
        return Err(ProgramError::InvalidInstructionData);
    }
    let commit_id = r_u64(data, 1);
    let amount = r_u64(data, 9);
    if amount == 0 {
        return Err(ProgramError::Custom(ERR_ZERO_AMOUNT));
    }

    let (oracle_prog, oracle_key, market_id, usdc_mint, vault_key, settled) = {
        let buf = pool_acc.try_borrow_data()?;
        let (ok, _, _) = verify_pool_pda(program_id, pool_acc, &buf)?;
        let mut mid = [0u8; 32];
        mid.copy_from_slice(&buf[P_MARKET_ID..P_MARKET_ID + 32]);
        (
            r_pk(&buf, P_ORACLE_PROG),
            ok,
            mid,
            r_pk(&buf, P_USDC_MINT),
            r_pk(&buf, P_VAULT_USDC),
            buf[P_SETTLED] != 0,
        )
    };
    if settled {
        return Err(ProgramError::Custom(ERR_ALREADY_SETTLED));
    }
    let osnap = read_oracle(oracle_acc, &oracle_prog, Some(&oracle_key))?;
    if osnap.market_id != market_id {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let clock = Clock::get()?;
    if oracle_effective_status(
        osnap.settled,
        osnap.last_obs_slot,
        osnap.stale_slots,
        osnap.twap_settle_slots,
        clock.slot,
    ) != FEED_ACTIVE
    {
        return Err(ProgramError::Custom(ERR_ORACLE_NOT_ACTIVE));
    }

    check_user_token_acc(owner_usdc, &usdc_mint, owner.key())?;
    check_vault_token_acc(vault_usdc, &vault_key, &usdc_mint, pool_acc.key())?;

    let cid_bytes = commit_id.to_le_bytes();
    let (commit_key, cbump) = find_program_address(
        &[COMMIT_SEED, pool_acc.key(), owner.key(), &cid_bytes],
        program_id,
    );
    if commit_acc.key() != &commit_key || commit_acc.data_len() != 0 {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    spl_transfer_user(owner_usdc, vault_usdc, owner, amount)?;

    let rent = Rent::get()?;
    let cbump_s = [cbump];
    create_pda_account(
        owner,
        commit_acc,
        program_id,
        COMMIT_SIZE,
        rent.minimum_balance(COMMIT_SIZE),
        &[
            Seed::from(COMMIT_SEED),
            Seed::from(pool_acc.key().as_ref()),
            Seed::from(owner.key().as_ref()),
            Seed::from(cid_bytes.as_slice()),
            Seed::from(cbump_s.as_slice()),
        ],
    )?;

    let target_seq = osnap.seq.checked_add(1).ok_or(ProgramError::Custom(ERR_OVERFLOW))?;
    {
        let mut cbuf = commit_acc.try_borrow_mut_data()?;
        cbuf[C_DISC..C_DISC + 8].copy_from_slice(&COMMIT_DISC);
        cbuf[C_POOL..C_POOL + 32].copy_from_slice(pool_acc.key());
        cbuf[C_OWNER..C_OWNER + 32].copy_from_slice(owner.key());
        w_u64(&mut cbuf, C_COMMIT_ID, commit_id);
        w_u64(&mut cbuf, C_AMOUNT, amount);
        w_u64(&mut cbuf, C_TARGET_SEQ, target_seq);
        cbuf[C_SIDE] = side;
        cbuf[C_IS_DEPOSIT] = 1;
        cbuf[C_BUMP] = cbump;
    }
    {
        let mut pbuf = pool_acc.try_borrow_mut_data()?;
        let pending = r_u64(&pbuf, P_PENDING_DEPOSITS);
        let next_pending = pending.checked_add(amount).ok_or(ProgramError::Custom(ERR_OVERFLOW))?;
        w_u64(&mut pbuf, P_PENDING_DEPOSITS, next_pending);
    }

    Ok(())
}

/// Tag 3: ClaimDeposit (permissionless, zero signer required)
/// Accounts:
///   0. `[writable]` pool_pda
///   1. `[writable]` commit_pda
///   2. `[writable]` owner_acc (receives Commit PDA rent refund)
///   3. `[writable]` side_mint (long_mint or short_mint)
///   4. `[writable]` owner_share_ata
///   5. `[]`         token_program
fn ix_claim_deposit(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 6 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let pool_acc = &accounts[0];
    let commit_acc = &accounts[1];
    let owner_acc = &accounts[2];
    let side_mint = &accounts[3];
    let owner_share_ata = &accounts[4];
    let tok_prog = &accounts[5];

    if tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if !commit_acc.is_owned_by(program_id) || commit_acc.data_len() != COMMIT_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (commit_owner, amount, target_seq, side) = {
        let cb = commit_acc.try_borrow_data()?;
        if &cb[C_DISC..C_DISC + 8] != &COMMIT_DISC || &cb[C_POOL..C_POOL + 32] != pool_acc.key() {
            return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
        }
        if cb[C_IS_DEPOSIT] != 1 {
            return Err(ProgramError::Custom(ERR_WRONG_COMMIT_KIND));
        }
        (
            r_pk(&cb, C_OWNER),
            r_u64(&cb, C_AMOUNT),
            r_u64(&cb, C_TARGET_SEQ),
            cb[C_SIDE],
        )
    };
    if owner_acc.key() != &commit_owner {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (oracle_key, lev_byte, pool_bump, expected_mint, minted, new_bal, new_shares, new_pending) = {
        let pb = pool_acc.try_borrow_data()?;
        let (ok, lb, bmp) = verify_pool_pda(program_id, pool_acc, &pb)?;
        if pb[P_SETTLED] != 0 {
            return Err(ProgramError::Custom(ERR_ALREADY_SETTLED));
        }
        if r_u64(&pb, P_LAST_SEQ) < target_seq {
            return Err(ProgramError::Custom(ERR_TARGET_SEQ_NOT_REACHED));
        }
        let pending = r_u64(&pb, P_PENDING_DEPOSITS);
        if pending < amount {
            return Err(ProgramError::Custom(ERR_INSUFFICIENT_VAULT));
        }
        let (bal_off, sh_off, mint_off) = if side == SIDE_LONG {
            (P_LONG_BAL, P_LONG_SHARES, P_LONG_MINT)
        } else {
            (P_SHORT_BAL, P_SHORT_SHARES, P_SHORT_MINT)
        };
        let bal = r_u64(&pb, bal_off);
        let sh = r_u64(&pb, sh_off);
        let fee_bps = r_u64(&pb, P_FEE_BPS);
        let min_first = r_u64(&pb, P_MIN_FIRST_DEPOSIT);
        let (minted, new_bal) = calc_mint_shares(amount, bal, sh, fee_bps, min_first)
            .map_err(ProgramError::Custom)?;
        let new_sh = sh.checked_add(minted).ok_or(ProgramError::Custom(ERR_OVERFLOW))?;
        (ok, lb, bmp, r_pk(&pb, mint_off), minted, new_bal, new_sh, pending - amount)
    };

    if side_mint.key() != &expected_mint {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    check_user_token_acc(owner_share_ata, &expected_mint, &commit_owner)?;

    let lev_s = [lev_byte];
    let bump_s = [pool_bump];
    let pool_seeds = [
        Seed::from(POOL_SEED),
        Seed::from(oracle_key.as_ref()),
        Seed::from(lev_s.as_slice()),
        Seed::from(bump_s.as_slice()),
    ];
    spl_mint_to_pda(side_mint, owner_share_ata, pool_acc, minted, &pool_seeds)?;

    {
        let mut pb = pool_acc.try_borrow_mut_data()?;
        if side == SIDE_LONG {
            w_u64(&mut pb, P_LONG_BAL, new_bal);
            w_u64(&mut pb, P_LONG_SHARES, new_shares);
        } else {
            w_u64(&mut pb, P_SHORT_BAL, new_bal);
            w_u64(&mut pb, P_SHORT_SHARES, new_shares);
        }
        w_u64(&mut pb, P_PENDING_DEPOSITS, new_pending);
    }

    close_commit_pda(commit_acc, owner_acc)
}

/// Tag 4: CancelStaleCommit (permissionless escape hatch for both deposit & withdraw commits)
/// Accounts:
///   0. `[writable]` pool_pda
///   1. `[]`         oracle_acc
///   2. `[writable]` commit_pda
///   3. `[writable]` owner_acc (receives Commit PDA rent refund)
///   4. `[writable]` source_vault (vault_usdc for deposit; side_escrow for withdraw)
///   5. `[writable]` owner_dest_ata (owner_usdc for deposit; owner_share_ata for withdraw)
///   6. `[]`         token_program
fn ix_cancel_stale_commit(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 7 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let pool_acc = &accounts[0];
    let oracle_acc = &accounts[1];
    let commit_acc = &accounts[2];
    let owner_acc = &accounts[3];
    let src_vault = &accounts[4];
    let owner_dest = &accounts[5];
    let tok_prog = &accounts[6];

    if tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if !commit_acc.is_owned_by(program_id) || commit_acc.data_len() != COMMIT_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (commit_owner, amount, target_seq, side, is_deposit) = {
        let cb = commit_acc.try_borrow_data()?;
        if &cb[C_DISC..C_DISC + 8] != &COMMIT_DISC || &cb[C_POOL..C_POOL + 32] != pool_acc.key() {
            return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
        }
        (
            r_pk(&cb, C_OWNER),
            r_u64(&cb, C_AMOUNT),
            r_u64(&cb, C_TARGET_SEQ),
            cb[C_SIDE],
            cb[C_IS_DEPOSIT] != 0,
        )
    };
    if owner_acc.key() != &commit_owner {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (oracle_prog, oracle_key, lev_byte, pool_bump, market_id, expected_src, expected_mint, pending) = {
        let pb = pool_acc.try_borrow_data()?;
        let (ok, lb, bmp) = verify_pool_pda(program_id, pool_acc, &pb)?;
        if r_u64(&pb, P_LAST_SEQ) >= target_seq {
            return Err(ProgramError::Custom(ERR_TARGET_SEQ_ALREADY_REACHED));
        }
        let mut mid = [0u8; 32];
        mid.copy_from_slice(&pb[P_MARKET_ID..P_MARKET_ID + 32]);
        let (src, mint) = if is_deposit {
            (r_pk(&pb, P_VAULT_USDC), r_pk(&pb, P_USDC_MINT))
        } else if side == SIDE_LONG {
            (r_pk(&pb, P_LONG_ESCROW), r_pk(&pb, P_LONG_MINT))
        } else {
            (r_pk(&pb, P_SHORT_ESCROW), r_pk(&pb, P_SHORT_MINT))
        };
        (
            r_pk(&pb, P_ORACLE_PROG),
            ok,
            lb,
            bmp,
            mid,
            src,
            mint,
            r_u64(&pb, P_PENDING_DEPOSITS),
        )
    };

    let osnap = read_oracle(oracle_acc, &oracle_prog, Some(&oracle_key))?;
    if osnap.market_id != market_id {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let clock = Clock::get()?;
    if oracle_effective_status(
        osnap.settled,
        osnap.last_obs_slot,
        osnap.stale_slots,
        osnap.twap_settle_slots,
        clock.slot,
    ) == FEED_ACTIVE
    {
        return Err(ProgramError::Custom(ERR_ORACLE_IS_ACTIVE));
    }

    let vault_bal = check_vault_token_acc(src_vault, &expected_src, &expected_mint, pool_acc.key())?;
    check_user_token_acc(owner_dest, &expected_mint, &commit_owner)?;
    if vault_bal < amount || (is_deposit && pending < amount) {
        return Err(ProgramError::Custom(ERR_INSUFFICIENT_VAULT));
    }

    let lev_s = [lev_byte];
    let bump_s = [pool_bump];
    let pool_seeds = [
        Seed::from(POOL_SEED),
        Seed::from(oracle_key.as_ref()),
        Seed::from(lev_s.as_slice()),
        Seed::from(bump_s.as_slice()),
    ];
    spl_transfer_pda(src_vault, owner_dest, pool_acc, amount, &pool_seeds)?;

    if is_deposit {
        let mut pb = pool_acc.try_borrow_mut_data()?;
        w_u64(&mut pb, P_PENDING_DEPOSITS, pending - amount);
    }

    close_commit_pda(commit_acc, owner_acc)
}

/// Tag 5: CommitWithdraw
/// Accounts:
///   0. `[signer, writable]` owner
///   1. `[]`                 pool_pda
///   2. `[]`                 oracle_acc
///   3. `[writable]`         owner_share_ata
///   4. `[writable]`         side_escrow
///   5. `[writable]`         commit_pda
///   6. `[]`                 system_program
///   7. `[]`                 token_program
/// Data (17 bytes):
///   [0]     side (0 = Long, 1 = Short)
///   [1..9]  commit_id (u64)
///   [9..17] shares (u64)
fn ix_commit_withdraw(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 8 || data.len() != 17 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let owner = &accounts[0];
    let pool_acc = &accounts[1];
    let oracle_acc = &accounts[2];
    let owner_share_ata = &accounts[3];
    let side_escrow = &accounts[4];
    let commit_acc = &accounts[5];
    let sys_prog = &accounts[6];
    let tok_prog = &accounts[7];

    if !owner.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    if sys_prog.key() != &SYSTEM_PROGRAM_ID || tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let side = data[0];
    if side != SIDE_LONG && side != SIDE_SHORT {
        return Err(ProgramError::InvalidInstructionData);
    }
    let commit_id = r_u64(data, 1);
    let shares = r_u64(data, 9);
    if shares == 0 {
        return Err(ProgramError::Custom(ERR_ZERO_SHARES));
    }

    let (oracle_prog, oracle_key, market_id, side_mint, escrow_key, settled) = {
        let pb = pool_acc.try_borrow_data()?;
        let (ok, _, _) = verify_pool_pda(program_id, pool_acc, &pb)?;
        let mut mid = [0u8; 32];
        mid.copy_from_slice(&pb[P_MARKET_ID..P_MARKET_ID + 32]);
        let (sm, ek) = if side == SIDE_LONG {
            (r_pk(&pb, P_LONG_MINT), r_pk(&pb, P_LONG_ESCROW))
        } else {
            (r_pk(&pb, P_SHORT_MINT), r_pk(&pb, P_SHORT_ESCROW))
        };
        (r_pk(&pb, P_ORACLE_PROG), ok, mid, sm, ek, pb[P_SETTLED] != 0)
    };
    if settled {
        return Err(ProgramError::Custom(ERR_ALREADY_SETTLED));
    }

    let osnap = read_oracle(oracle_acc, &oracle_prog, Some(&oracle_key))?;
    if osnap.market_id != market_id {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let clock = Clock::get()?;
    if oracle_effective_status(
        osnap.settled,
        osnap.last_obs_slot,
        osnap.stale_slots,
        osnap.twap_settle_slots,
        clock.slot,
    ) == FEED_SETTLED_TWAP
    {
        return Err(ProgramError::Custom(ERR_ORACLE_SETTLED));
    }

    check_user_token_acc(owner_share_ata, &side_mint, owner.key())?;
    check_vault_token_acc(side_escrow, &escrow_key, &side_mint, pool_acc.key())?;

    let cid_bytes = commit_id.to_le_bytes();
    let (commit_key, cbump) = find_program_address(
        &[COMMIT_SEED, pool_acc.key(), owner.key(), &cid_bytes],
        program_id,
    );
    if commit_acc.key() != &commit_key || commit_acc.data_len() != 0 {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    spl_transfer_user(owner_share_ata, side_escrow, owner, shares)?;

    let rent = Rent::get()?;
    let cbump_s = [cbump];
    create_pda_account(
        owner,
        commit_acc,
        program_id,
        COMMIT_SIZE,
        rent.minimum_balance(COMMIT_SIZE),
        &[
            Seed::from(COMMIT_SEED),
            Seed::from(pool_acc.key().as_ref()),
            Seed::from(owner.key().as_ref()),
            Seed::from(cid_bytes.as_slice()),
            Seed::from(cbump_s.as_slice()),
        ],
    )?;

    let target_seq = osnap.seq.checked_add(1).ok_or(ProgramError::Custom(ERR_OVERFLOW))?;
    let mut cbuf = commit_acc.try_borrow_mut_data()?;
    cbuf[C_DISC..C_DISC + 8].copy_from_slice(&COMMIT_DISC);
    cbuf[C_POOL..C_POOL + 32].copy_from_slice(pool_acc.key());
    cbuf[C_OWNER..C_OWNER + 32].copy_from_slice(owner.key());
    w_u64(&mut cbuf, C_COMMIT_ID, commit_id);
    w_u64(&mut cbuf, C_AMOUNT, shares);
    w_u64(&mut cbuf, C_TARGET_SEQ, target_seq);
    cbuf[C_SIDE] = side;
    cbuf[C_IS_DEPOSIT] = 0;
    cbuf[C_BUMP] = cbump;

    Ok(())
}

/// Tag 6: ClaimWithdraw (permissionless, zero signer required)
/// Accounts:
///   0. `[writable]` pool_pda
///   1. `[writable]` commit_pda
///   2. `[writable]` owner_acc (receives Commit PDA rent refund)
///   3. `[writable]` side_mint
///   4. `[writable]` side_escrow
///   5. `[writable]` vault_usdc
///   6. `[writable]` owner_usdc
///   7. `[]`         token_program
fn ix_claim_withdraw(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 8 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let pool_acc = &accounts[0];
    let commit_acc = &accounts[1];
    let owner_acc = &accounts[2];
    let side_mint = &accounts[3];
    let side_escrow = &accounts[4];
    let vault_usdc = &accounts[5];
    let owner_usdc = &accounts[6];
    let tok_prog = &accounts[7];

    if tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    if !commit_acc.is_owned_by(program_id) || commit_acc.data_len() != COMMIT_SIZE {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (commit_owner, burn_shares, target_seq, side) = {
        let cb = commit_acc.try_borrow_data()?;
        if &cb[C_DISC..C_DISC + 8] != &COMMIT_DISC || &cb[C_POOL..C_POOL + 32] != pool_acc.key() {
            return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
        }
        if cb[C_IS_DEPOSIT] != 0 {
            return Err(ProgramError::Custom(ERR_WRONG_COMMIT_KIND));
        }
        (
            r_pk(&cb, C_OWNER),
            r_u64(&cb, C_AMOUNT),
            r_u64(&cb, C_TARGET_SEQ),
            cb[C_SIDE],
        )
    };
    if owner_acc.key() != &commit_owner {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let (
        oracle_key,
        lev_byte,
        pool_bump,
        usdc_mint,
        vault_key,
        expected_mint,
        expected_escrow,
        payout,
        new_bal,
        new_shares,
    ) = {
        let pb = pool_acc.try_borrow_data()?;
        let (ok, lb, bmp) = verify_pool_pda(program_id, pool_acc, &pb)?;
        if r_u64(&pb, P_LAST_SEQ) < target_seq {
            return Err(ProgramError::Custom(ERR_TARGET_SEQ_NOT_REACHED));
        }
        let (bal_off, sh_off, mint_off, esc_off) = if side == SIDE_LONG {
            (P_LONG_BAL, P_LONG_SHARES, P_LONG_MINT, P_LONG_ESCROW)
        } else {
            (P_SHORT_BAL, P_SHORT_SHARES, P_SHORT_MINT, P_SHORT_ESCROW)
        };
        let bal = r_u64(&pb, bal_off);
        let sh = r_u64(&pb, sh_off);
        let fee_bps = r_u64(&pb, P_FEE_BPS);
        let (payout, new_bal) =
            calc_burn_shares(burn_shares, bal, sh, fee_bps).map_err(ProgramError::Custom)?;
        (
            ok,
            lb,
            bmp,
            r_pk(&pb, P_USDC_MINT),
            r_pk(&pb, P_VAULT_USDC),
            r_pk(&pb, mint_off),
            r_pk(&pb, esc_off),
            payout,
            new_bal,
            sh - burn_shares,
        )
    };

    if side_mint.key() != &expected_mint {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    let escrow_bal = check_vault_token_acc(side_escrow, &expected_escrow, &expected_mint, pool_acc.key())?;
    let vault_bal = check_vault_token_acc(vault_usdc, &vault_key, &usdc_mint, pool_acc.key())?;
    check_user_token_acc(owner_usdc, &usdc_mint, &commit_owner)?;
    if escrow_bal < burn_shares || vault_bal < payout {
        return Err(ProgramError::Custom(ERR_INSUFFICIENT_VAULT));
    }

    let lev_s = [lev_byte];
    let bump_s = [pool_bump];
    let pool_seeds = [
        Seed::from(POOL_SEED),
        Seed::from(oracle_key.as_ref()),
        Seed::from(lev_s.as_slice()),
        Seed::from(bump_s.as_slice()),
    ];
    spl_burn_pda(side_escrow, side_mint, pool_acc, burn_shares, &pool_seeds)?;
    if payout > 0 {
        spl_transfer_pda(vault_usdc, owner_usdc, pool_acc, payout, &pool_seeds)?;
    }

    {
        let mut pb = pool_acc.try_borrow_mut_data()?;
        if side == SIDE_LONG {
            w_u64(&mut pb, P_LONG_BAL, new_bal);
            w_u64(&mut pb, P_LONG_SHARES, new_shares);
        } else {
            w_u64(&mut pb, P_SHORT_BAL, new_bal);
            w_u64(&mut pb, P_SHORT_SHARES, new_shares);
        }
    }

    close_commit_pda(commit_acc, owner_acc)
}

/// Tag 7: TwapRedeem (0%-fee terminal redemption once pool has applied final TWAP tick)
/// Accounts:
///   0. `[signer]`   owner
///   1. `[writable]` pool_pda
///   2. `[writable]` side_mint
///   3. `[writable]` owner_share_ata
///   4. `[writable]` vault_usdc
///   5. `[writable]` owner_usdc
///   6. `[]`         token_program
/// Data (9 bytes):
///   [0]    side (0 = Long, 1 = Short)
///   [1..9] shares (u64)
fn ix_twap_redeem(program_id: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    if accounts.len() < 7 || data.len() != 9 {
        return Err(ProgramError::InvalidInstructionData);
    }
    let owner = &accounts[0];
    let pool_acc = &accounts[1];
    let side_mint = &accounts[2];
    let owner_share_ata = &accounts[3];
    let vault_usdc = &accounts[4];
    let owner_usdc = &accounts[5];
    let tok_prog = &accounts[6];

    if !owner.is_signer() {
        return Err(ProgramError::MissingRequiredSignature);
    }
    if tok_prog.key() != &TOKEN_PROGRAM_ID {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }

    let side = data[0];
    if side != SIDE_LONG && side != SIDE_SHORT {
        return Err(ProgramError::InvalidInstructionData);
    }
    let shares = r_u64(data, 1);

    let (
        oracle_key,
        lev_byte,
        pool_bump,
        usdc_mint,
        vault_key,
        expected_mint,
        payout,
        new_bal,
        new_shares,
    ) = {
        let pb = pool_acc.try_borrow_data()?;
        let (ok, lb, bmp) = verify_pool_pda(program_id, pool_acc, &pb)?;
        if pb[P_SETTLED] == 0 {
            return Err(ProgramError::Custom(ERR_NOT_SETTLED));
        }
        let (bal_off, sh_off, mint_off) = if side == SIDE_LONG {
            (P_LONG_BAL, P_LONG_SHARES, P_LONG_MINT)
        } else {
            (P_SHORT_BAL, P_SHORT_SHARES, P_SHORT_MINT)
        };
        let bal = r_u64(&pb, bal_off);
        let sh = r_u64(&pb, sh_off);
        let (payout, new_bal) =
            calc_burn_shares(shares, bal, sh, 0).map_err(ProgramError::Custom)?;
        (
            ok,
            lb,
            bmp,
            r_pk(&pb, P_USDC_MINT),
            r_pk(&pb, P_VAULT_USDC),
            r_pk(&pb, mint_off),
            payout,
            new_bal,
            sh - shares,
        )
    };

    if side_mint.key() != &expected_mint {
        return Err(ProgramError::Custom(ERR_BAD_ACCOUNT));
    }
    check_user_token_acc(owner_share_ata, &expected_mint, owner.key())?;
    let vault_bal = check_vault_token_acc(vault_usdc, &vault_key, &usdc_mint, pool_acc.key())?;
    check_user_token_acc(owner_usdc, &usdc_mint, owner.key())?;
    if vault_bal < payout {
        return Err(ProgramError::Custom(ERR_INSUFFICIENT_VAULT));
    }

    spl_burn_user(owner_share_ata, side_mint, owner, shares)?;

    let lev_s = [lev_byte];
    let bump_s = [pool_bump];
    let pool_seeds = [
        Seed::from(POOL_SEED),
        Seed::from(oracle_key.as_ref()),
        Seed::from(lev_s.as_slice()),
        Seed::from(bump_s.as_slice()),
    ];
    if payout > 0 {
        spl_transfer_pda(vault_usdc, owner_usdc, pool_acc, payout, &pool_seeds)?;
    }

    let mut pb = pool_acc.try_borrow_mut_data()?;
    if side == SIDE_LONG {
        w_u64(&mut pb, P_LONG_BAL, new_bal);
        w_u64(&mut pb, P_LONG_SHARES, new_shares);
    } else {
        w_u64(&mut pb, P_SHORT_BAL, new_bal);
        w_u64(&mut pb, P_SHORT_SHARES, new_shares);
    }

    Ok(())
}
