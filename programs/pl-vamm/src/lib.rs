#![no_std]
#![allow(unexpected_cfgs)]

//! Pokeliquid v3.5 — `pl-vamm` (Zero-Seed, Zero-OI-Cap, Wash-Trade-Proof vAMM Perpetuals,
//! Pinocchio sBPFv3).
//!
//! Nine instructions (`Tag 0..8`), zero admin keys, $0 required protocol seed, SPL Token + System
//! CPIs only:
//! - `Tag 0 CreateVammMarket`: permissionless market creation bound to a live `pl-oracle` PDA.
//! - `Tag 1 ApplyFunding`: permissionless strictly zero-sum, hard-capped oracle funding crank.
//! - `Tag 2 OpenPosition`: instant isolated-margin Long/Short fill on the virtual curve (`x*y >= k`).
//! - `Tag 3 ClosePosition`: instant curve close settling curve PnL + funding with bounded solvency.
//! - `Tag 4 AddMargin`: top up isolated margin on an open position.
//! - `Tag 5 Liquidate`: permissionless maintenance-margin liquidation with liquidator bounty.
//! - `Tag 6 ReanchorDepth`: permissionless curve depth scaling when `long_oi == short_oi`.
//! - `Tag 7 PlaceJitOrder`: escrow margin for a 2-second zero-slippage JIT maker auction.
//! - `Tag 8 FillOrCancelJitOrder`: permissionless maker/Vault #0 fill (`mode=0`) or refund (`mode=1`).
//!
//! Pure arithmetic functions match `formal/Pokeliquid/Vamm.lean` verbatim.

use pinocchio::{
    account_info::AccountInfo,
    cpi::{invoke, slice_invoke_signed},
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
// Constants & Account Layouts
// ---------------------------------------------------------------------------------------------------------

pub const MARKET_DISC: [u8; 8] = *b"PLVAMM01";
pub const POS_DISC: [u8; 8] = *b"PLVPOS01";
pub const JIT_DISC: [u8; 8] = *b"PLVJIT01";
pub const ORACLE_DISC: [u8; 8] = *b"PLORCL01";

pub const MARKET_SEED: &[u8] = b"pl_vamm_mkt";
pub const VAULT_SEED: &[u8] = b"pl_vamm_vault";
pub const POS_SEED: &[u8] = b"pl_vamm_pos";
pub const JIT_SEED: &[u8] = b"pl_vamm_jit";

pub const MARKET_SIZE: usize = 352;
pub const POS_SIZE: usize = 144;
pub const JIT_SIZE: usize = 128;
pub const ORACLE_SIZE: usize = 184;
pub const SPL_TOKEN_ACC_SIZE: usize = 165;

pub const BPS: u128 = 10_000;
pub const PRICE_SCALE: u128 = 1_000_000;
pub const FUNDING_SCALE: u128 = 1_000_000_000_000;

pub const MAX_LEVERAGE_CAP: u64 = 10;
pub const MAX_TAKER_FEE_BPS: u64 = 200;
pub const MAX_FUNDING_BPS_CAP: u64 = 10;
pub const MIN_QUOTE_DEPTH: u64 = 1_000_000_000; // $1,000 min virtual depth
pub const MIN_COLLATERAL: u64 = 1_000_000; // $1.00 min margin

pub const SIDE_LONG: u8 = 0;
pub const SIDE_SHORT: u8 = 1;

pub const SYSTEM_PROGRAM_ID: Pubkey = [0u8; 32];
/// TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
pub const TOKEN_PROGRAM_ID: Pubkey = [
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133,
    237, 95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
];

// Oracle offsets (matches pl-oracle)
const O_DISC: usize = 0;
const O_EWMA: usize = 120;
const O_SETTLED_PRICE: usize = 160;
const O_SETTLED: usize = 168;

// VammMarket offsets (352 bytes)
const M_DISC: usize = 0;
const M_ORACLE_PROG: usize = 8;
const M_ORACLE_ACCT: usize = 40;
const M_USDC_MINT: usize = 72;
const M_VAULT_USDC: usize = 104;
const M_MAX_LEV: usize = 136;
const M_MAINT_BPS: usize = 144;
const M_TAKER_FEE_BPS: usize = 152;
const M_MAX_FUNDING_BPS: usize = 160;
const M_FUNDING_INTERVAL: usize = 168;
const M_MAX_TX_IMPACT_BPS: usize = 176;
const M_BASE_X: usize = 184;
const M_QUOTE_Y: usize = 200;
const M_LONG_OI: usize = 216;
const M_SHORT_OI: usize = 224;
const M_CUM_FUND_LONG: usize = 232;
const M_CUM_FUND_SHORT: usize = 248;
const M_LAST_FUND_SLOT: usize = 264;
const M_INSURANCE_BUF: usize = 272;
const M_TOTAL_COLLAT: usize = 280;
const M_NONCE: usize = 296;
const M_BUMP: usize = 297;
const M_VAULT_BUMP: usize = 298;

// Position offsets (144 bytes)
const P_DISC: usize = 0;
const P_MARKET: usize = 8;
const P_OWNER: usize = 40;
const P_POS_ID: usize = 72;
const P_BASE_SIZE: usize = 80;
const P_ENTRY_NOTIONAL: usize = 88;
const P_COLLATERAL: usize = 96;
const P_ENTRY_FUNDING: usize = 104;
const P_SIDE: usize = 120;
const P_BUMP: usize = 121;

// JitOrder offsets (128 bytes)
const J_DISC: usize = 0;
const J_MARKET: usize = 8;
const J_OWNER: usize = 40;
const J_ORDER_ID: usize = 72;
const J_COLLATERAL: usize = 80;
const J_NOTIONAL: usize = 88;
const J_LIMIT_PRICE: usize = 96;
const J_EXPIRY_SLOT: usize = 104;
const J_SIDE: usize = 112;
const J_BUMP: usize = 113;

// Error codes (9001..9015)
pub const ERR_INVALID_CONFIG: u32 = 9001;
pub const ERR_BAD_ACCOUNT: u32 = 9002;
pub const ERR_INVALID_ORACLE: u32 = 9003;
pub const ERR_ZERO_AMOUNT: u32 = 9004;
pub const ERR_LEVERAGE_EXCEEDED: u32 = 9005;
pub const ERR_IMPACT_EXCEEDED: u32 = 9006;
pub const ERR_CURVE_MATH: u32 = 9007;
pub const ERR_FUNDING_TOO_EARLY: u32 = 9008;
pub const ERR_NOT_LIQUIDATABLE: u32 = 9009;
pub const ERR_NET_OI_NONZERO: u32 = 9010;
pub const ERR_JIT_EXPIRED: u32 = 9011;
pub const ERR_LIMIT_PRICE: u32 = 9012;
pub const ERR_OVERFLOW: u32 = 9013;
pub const ERR_UNKNOWN_TAG: u32 = 9014;

// ---------------------------------------------------------------------------------------------------------
// Pure Mathematical Core (verbatim-matched to formal/Pokeliquid/Vamm.lean)
// ---------------------------------------------------------------------------------------------------------

#[inline(always)]
pub fn nat_diff_u128(a: u128, b: u128) -> u128 {
    if a >= b { a - b } else { b - a }
}

#[inline(always)]
pub fn div_ceil_u128(n: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    Some(n.checked_add(d - 1)? / d)
}

#[inline(always)]
pub fn mul_div_floor_u128(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    Some(a.checked_mul(b)? / d)
}

#[inline(always)]
pub fn mul_div_ceil_u128(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    let prod = a.checked_mul(b)?;
    div_ceil_u128(prod, d)
}

#[inline(always)]
pub fn mark_price_u128(x: u128, y: u128) -> Option<u128> {
    mul_div_floor_u128(y, PRICE_SCALE, x)
}

/// Open Long for `dy` notional quote on `(x, y)` → `(x', y', dx_out)` (`x' * y' >= x * y`).
pub fn open_long_quote(x: u128, y: u128, dy: u128) -> Option<(u128, u128, u128)> {
    if x == 0 || y == 0 || dy == 0 {
        return None;
    }
    let y_new = y.checked_add(dy)?;
    let k = x.checked_mul(y)?;
    let x_new = div_ceil_u128(k, y_new)?;
    if x_new == 0 || x_new >= x {
        return None;
    }
    Some((x_new, y_new, x - x_new))
}

/// Open Short for `dy` notional quote on `(x, y)` → `(x', y', dx_owed)` (`x' * y' >= x * y`).
pub fn open_short_quote(x: u128, y: u128, dy: u128) -> Option<(u128, u128, u128)> {
    if x == 0 || y == 0 || dy == 0 || dy >= y {
        return None;
    }
    let y_new = y - dy;
    let k = x.checked_mul(y)?;
    let x_new = div_ceil_u128(k, y_new)?;
    if x_new <= x {
        return None;
    }
    Some((x_new, y_new, x_new - x))
}

/// Close Long of `dx` base on `(x, y)` → `(x', y', dy_out)` (`x' * y' >= x * y`).
pub fn close_long_base(x: u128, y: u128, dx: u128) -> Option<(u128, u128, u128)> {
    if x == 0 || y == 0 || dx == 0 {
        return None;
    }
    let x_new = x.checked_add(dx)?;
    let k = x.checked_mul(y)?;
    let y_new = div_ceil_u128(k, x_new)?;
    if y_new == 0 || y_new >= y {
        return None;
    }
    Some((x_new, y_new, y - y_new))
}

/// Close Short of `dx` base on `(x, y)` → `(x', y', dy_cost)` (`x' * y' >= x * y`).
pub fn close_short_base(x: u128, y: u128, dx: u128) -> Option<(u128, u128, u128)> {
    if x == 0 || y == 0 || dx == 0 || dx >= x {
        return None;
    }
    let x_new = x - dx;
    let k = x.checked_mul(y)?;
    let y_new = div_ceil_u128(k, x_new)?;
    if y_new <= y {
        return None;
    }
    Some((x_new, y_new, y_new - y))
}

/// Strictly zero-sum, hard-capped oracle funding (`total_received <= total_paid`).
/// Returns `(longs_pay, pay_rate, recv_rate)`.
pub fn compute_funding(
    mark: u128,
    oracle: u128,
    long_oi: u128,
    short_oi: u128,
    max_funding_bps: u128,
) -> Option<(bool, u128, u128)> {
    if oracle == 0 || long_oi == 0 || short_oi == 0 || max_funding_bps == 0 {
        return Some((mark >= oracle, 0, 0));
    }
    let raw_prem = mul_div_floor_u128(nat_diff_u128(mark, oracle), BPS, oracle)?;
    let prem = if raw_prem < max_funding_bps { raw_prem } else { max_funding_bps };
    if prem == 0 {
        return Some((mark >= oracle, 0, 0));
    }
    let m = if long_oi < short_oi { long_oi } else { short_oi };
    let total = mul_div_floor_u128(prem.checked_mul(oracle)?, m, BPS * PRICE_SCALE)?;
    if mark >= oracle {
        let p_rate = mul_div_ceil_u128(total, FUNDING_SCALE, long_oi)?;
        let r_rate = mul_div_floor_u128(total, FUNDING_SCALE, short_oi)?;
        Some((true, p_rate, r_rate))
    } else {
        let p_rate = mul_div_ceil_u128(total, FUNDING_SCALE, short_oi)?;
        let r_rate = mul_div_floor_u128(total, FUNDING_SCALE, long_oi)?;
        Some((false, p_rate, r_rate))
    }
}

/// Bounded payout preserving vault USDC solvency (`paid <= vault_usdc`).
#[inline(always)]
pub fn settle_payout(vault_usdc: u64, raw_payout: u64) -> u64 {
    if raw_payout < vault_usdc { raw_payout } else { vault_usdc }
}

// ---------------------------------------------------------------------------------------------------------
// Byte Helpers & CPI Wrappers
// ---------------------------------------------------------------------------------------------------------

#[inline(always)]
fn err(code: u32) -> ProgramError {
    ProgramError::Custom(code)
}

#[inline(always)]
fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3], d[o + 4], d[o + 5], d[o + 6], d[o + 7]])
}

#[inline(always)]
fn w_u64(d: &mut [u8], o: usize, v: u64) {
    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

#[inline(always)]
fn r_u128(d: &[u8], o: usize) -> u128 {
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[o..o + 16]);
    u128::from_le_bytes(b)
}

#[inline(always)]
fn w_u128(d: &mut [u8], o: usize, v: u128) {
    d[o..o + 16].copy_from_slice(&v.to_le_bytes());
}

#[inline(always)]
fn r_i128(d: &[u8], o: usize) -> i128 {
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[o..o + 16]);
    i128::from_le_bytes(b)
}

#[inline(always)]
fn w_i128(d: &mut [u8], o: usize, v: i128) {
    d[o..o + 16].copy_from_slice(&v.to_le_bytes());
}

#[inline(always)]
fn r_pk(d: &[u8], o: usize) -> Pubkey {
    let mut k = [0u8; 32];
    k.copy_from_slice(&d[o..o + 32]);
    k
}

#[inline(always)]
fn spl_token_amount(acc: &AccountInfo) -> Result<u64, ProgramError> {
    if !acc.is_owned_by(&TOKEN_PROGRAM_ID) || acc.data_len() < SPL_TOKEN_ACC_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let d = acc.try_borrow_data()?;
    Ok(r_u64(&d, 64))
}

#[inline(never)]
fn cpi_create_pda<'a>(
    payer: &'a AccountInfo,
    new_acct: &'a AccountInfo,
    owner_prog: &Pubkey,
    space: usize,
    seeds: &[Seed<'a>],
) -> ProgramResult {
    let lamports = Rent::get()?.minimum_balance(space);
    let mut data = [0u8; 52];
    data[0..4].copy_from_slice(&0u32.to_le_bytes());
    data[4..12].copy_from_slice(&lamports.to_le_bytes());
    data[12..20].copy_from_slice(&(space as u64).to_le_bytes());
    data[20..52].copy_from_slice(owner_prog);
    let metas = [
        AccountMeta::writable_signer(payer.key()),
        AccountMeta::writable_signer(new_acct.key()),
    ];
    let ix = Instruction {
        program_id: &SYSTEM_PROGRAM_ID,
        accounts: &metas,
        data: &data,
    };
    let signers = [Signer::from(seeds)];
    slice_invoke_signed(&ix, &[payer, new_acct], &signers)
}

#[inline(never)]
fn cpi_init_token_account<'a>(
    token_acct: &'a AccountInfo,
    mint: &'a AccountInfo,
    authority: &Pubkey,
) -> ProgramResult {
    let mut data = [0u8; 33];
    data[0] = 18; // InitializeAccount3
    data[1..33].copy_from_slice(authority);
    let metas = [
        AccountMeta::writable(token_acct.key()),
        AccountMeta::readonly(mint.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &data,
    };
    invoke(&ix, &[token_acct, mint])
}

#[inline(never)]
fn cpi_spl_transfer_user<'a>(
    src: &'a AccountInfo,
    dst: &'a AccountInfo,
    auth: &'a AccountInfo,
    amount: u64,
) -> ProgramResult {
    let mut data = [0u8; 9];
    data[0] = 3; // SPL Token Transfer
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(auth.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &data,
    };
    invoke(&ix, &[src, dst, auth])
}

#[inline(never)]
fn cpi_spl_transfer_pda<'a>(
    src: &'a AccountInfo,
    dst: &'a AccountInfo,
    auth: &'a AccountInfo,
    amount: u64,
    seeds: &[Seed<'a>],
) -> ProgramResult {
    if amount == 0 {
        return Ok(());
    }
    let mut data = [0u8; 9];
    data[0] = 3; // SPL Token Transfer
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(auth.key()),
    ];
    let ix = Instruction {
        program_id: &TOKEN_PROGRAM_ID,
        accounts: &metas,
        data: &data,
    };
    let signers = [Signer::from(seeds)];
    slice_invoke_signed(&ix, &[src, dst, auth], &signers)
}

fn close_pda(pda: &AccountInfo, dest: &AccountInfo) -> ProgramResult {
    let lamports = pda.lamports();
    {
        let mut d = pda.try_borrow_mut_data()?;
        for b in d.iter_mut() {
            *b = 0;
        }
    }
    unsafe {
        *pda.borrow_mut_lamports_unchecked() = 0;
        *dest.borrow_mut_lamports_unchecked() = dest
            .lamports()
            .checked_add(lamports)
            .ok_or(err(ERR_OVERFLOW))?;
    }
    Ok(())
}

fn read_oracle_price(oracle: &AccountInfo, oracle_prog: &Pubkey) -> Result<u64, ProgramError> {
    if !oracle.is_owned_by(oracle_prog) || oracle.data_len() != ORACLE_SIZE {
        return Err(err(ERR_INVALID_ORACLE));
    }
    let d = oracle.try_borrow_data()?;
    if d[O_DISC..O_DISC + 8] != ORACLE_DISC {
        return Err(err(ERR_INVALID_ORACLE));
    }
    let settled = d[O_SETTLED] != 0;
    let price = if settled { r_u64(&d, O_SETTLED_PRICE) } else { r_u64(&d, O_EWMA) };
    if price == 0 {
        return Err(err(ERR_INVALID_ORACLE));
    }
    Ok(price)
}

fn verify_market_acct(program_id: &Pubkey, mkt: &AccountInfo) -> ProgramResult {
    if !mkt.is_owned_by(program_id) || mkt.data_len() != MARKET_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let d = mkt.try_borrow_data()?;
    if d[M_DISC..M_DISC + 8] != MARKET_DISC {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Entrypoint Dispatch
// ---------------------------------------------------------------------------------------------------------

pub fn process_instruction(
    program_id: &Pubkey,
    accounts: &[AccountInfo],
    data: &[u8],
) -> ProgramResult {
    if data.is_empty() {
        return Err(err(ERR_UNKNOWN_TAG));
    }
    match data[0] {
        0 => ix_create_market(program_id, accounts, &data[1..]),
        1 => ix_apply_funding(program_id, accounts),
        2 => ix_open_position(program_id, accounts, &data[1..]),
        3 => ix_close_position(program_id, accounts),
        4 => ix_add_margin(program_id, accounts, &data[1..]),
        5 => ix_liquidate(program_id, accounts),
        6 => ix_reanchor_depth(program_id, accounts, &data[1..]),
        7 => ix_place_jit_order(program_id, accounts, &data[1..]),
        8 => ix_fill_or_cancel_jit(program_id, accounts, &data[1..]),
        _ => Err(err(ERR_UNKNOWN_TAG)),
    }
}

// ---------------------------------------------------------------------------------------------------------
// Tag 0: CreateVammMarket ($0 protocol seed)
// Data[1..]: oracle_prog(32) + nonce(1) + init_quote_depth_y(8) + max_lev(8) + maint_bps(8)
//            + taker_fee_bps(8) + max_funding_bps(8) + funding_interval_slots(8) + max_tx_impact_bps(8) = 89 B
// Accounts: [payer(s,w), oracle, usdc_mint, market_pda(w), vault_usdc_pda(w), system, token]
// ---------------------------------------------------------------------------------------------------------

fn ix_create_market(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 89 || accounts.len() < 7 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let payer = &accounts[0];
    let oracle = &accounts[1];
    let usdc_mint = &accounts[2];
    let market = &accounts[3];
    let vault_usdc = &accounts[4];
    if !payer.is_signer() || market.data_len() != 0 || vault_usdc.data_len() != 0 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let oracle_prog = r_pk(args, 0);
    let nonce = args[32];
    let init_y = r_u64(args, 33);
    let max_lev = r_u64(args, 41);
    let maint_bps = r_u64(args, 49);
    let taker_fee_bps = r_u64(args, 57);
    let max_funding_bps = r_u64(args, 65);
    let funding_interval = r_u64(args, 73);
    let max_tx_impact_bps = r_u64(args, 81);

    if init_y < MIN_QUOTE_DEPTH
        || max_lev == 0
        || max_lev > MAX_LEVERAGE_CAP
        || maint_bps < 500
        || maint_bps > 5000
        || taker_fee_bps > MAX_TAKER_FEE_BPS
        || max_funding_bps == 0
        || max_funding_bps > MAX_FUNDING_BPS_CAP
        || funding_interval < 10
        || max_tx_impact_bps < 50
        || max_tx_impact_bps > 2000
    {
        return Err(err(ERR_INVALID_CONFIG));
    }

    let init_price = read_oracle_price(oracle, &oracle_prog)?;
    let init_x = mul_div_floor_u128(init_y as u128, PRICE_SCALE, init_price as u128)
        .ok_or(err(ERR_OVERFLOW))?;
    if init_x == 0 {
        return Err(err(ERR_INVALID_CONFIG));
    }

    let nonce_b = [nonce];
    let (exp_mkt, mkt_bump) =
        find_program_address(&[MARKET_SEED, oracle.key(), &nonce_b], program_id);
    if &exp_mkt != market.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let (exp_vault, vault_bump) = find_program_address(&[VAULT_SEED, market.key()], program_id);
    if &exp_vault != vault_usdc.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let mb = [mkt_bump];
    let mkt_seeds = [
        Seed::from(MARKET_SEED),
        Seed::from(oracle.key().as_ref()),
        Seed::from(&nonce_b[..]),
        Seed::from(&mb[..]),
    ];
    cpi_create_pda(payer, market, program_id, MARKET_SIZE, &mkt_seeds)?;

    let vb = [vault_bump];
    let vault_seeds = [
        Seed::from(VAULT_SEED),
        Seed::from(market.key().as_ref()),
        Seed::from(&vb[..]),
    ];
    cpi_create_pda(payer, vault_usdc, &TOKEN_PROGRAM_ID, SPL_TOKEN_ACC_SIZE, &vault_seeds)?;
    cpi_init_token_account(vault_usdc, usdc_mint, market.key())?;

    let now_slot = Clock::get()?.slot;
    let mut d = market.try_borrow_mut_data()?;
    d[M_DISC..M_DISC + 8].copy_from_slice(&MARKET_DISC);
    d[M_ORACLE_PROG..M_ORACLE_PROG + 32].copy_from_slice(&oracle_prog);
    d[M_ORACLE_ACCT..M_ORACLE_ACCT + 32].copy_from_slice(oracle.key());
    d[M_USDC_MINT..M_USDC_MINT + 32].copy_from_slice(usdc_mint.key());
    d[M_VAULT_USDC..M_VAULT_USDC + 32].copy_from_slice(vault_usdc.key());
    w_u64(&mut d, M_MAX_LEV, max_lev);
    w_u64(&mut d, M_MAINT_BPS, maint_bps);
    w_u64(&mut d, M_TAKER_FEE_BPS, taker_fee_bps);
    w_u64(&mut d, M_MAX_FUNDING_BPS, max_funding_bps);
    w_u64(&mut d, M_FUNDING_INTERVAL, funding_interval);
    w_u64(&mut d, M_MAX_TX_IMPACT_BPS, max_tx_impact_bps);
    w_u128(&mut d, M_BASE_X, init_x);
    w_u128(&mut d, M_QUOTE_Y, init_y as u128);
    w_u64(&mut d, M_LONG_OI, 0);
    w_u64(&mut d, M_SHORT_OI, 0);
    w_i128(&mut d, M_CUM_FUND_LONG, 0);
    w_i128(&mut d, M_CUM_FUND_SHORT, 0);
    w_u64(&mut d, M_LAST_FUND_SLOT, now_slot);
    w_u64(&mut d, M_INSURANCE_BUF, 0);
    w_u64(&mut d, M_TOTAL_COLLAT, 0);
    d[M_NONCE] = nonce;
    d[M_BUMP] = mkt_bump;
    d[M_VAULT_BUMP] = vault_bump;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 1: ApplyFunding (permissionless, strictly zero-sum & capped)
// Accounts: [market(w), oracle]
// ---------------------------------------------------------------------------------------------------------

fn ix_apply_funding(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 2 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let market = &accounts[0];
    let oracle = &accounts[1];
    verify_market_acct(program_id, market)?;

    let mut d = market.try_borrow_mut_data()?;
    let oracle_prog = r_pk(&d, M_ORACLE_PROG);
    let oracle_acct = r_pk(&d, M_ORACLE_ACCT);
    if oracle.key() != &oracle_acct {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let now_slot = Clock::get()?.slot;
    let last_slot = r_u64(&d, M_LAST_FUND_SLOT);
    let interval = r_u64(&d, M_FUNDING_INTERVAL);
    if now_slot < last_slot.saturating_add(interval) {
        return Err(err(ERR_FUNDING_TOO_EARLY));
    }

    let oracle_price = read_oracle_price(oracle, &oracle_prog)? as u128;
    let x = r_u128(&d, M_BASE_X);
    let y = r_u128(&d, M_QUOTE_Y);
    let mark = mark_price_u128(x, y).ok_or(err(ERR_CURVE_MATH))?;
    let long_oi = r_u64(&d, M_LONG_OI) as u128;
    let short_oi = r_u64(&d, M_SHORT_OI) as u128;
    let max_fund_bps = r_u64(&d, M_MAX_FUNDING_BPS) as u128;

    let (longs_pay, pay_rate, recv_rate) =
        compute_funding(mark, oracle_price, long_oi, short_oi, max_fund_bps)
            .ok_or(err(ERR_OVERFLOW))?;

    let mut cf_l = r_i128(&d, M_CUM_FUND_LONG);
    let mut cf_s = r_i128(&d, M_CUM_FUND_SHORT);
    if pay_rate > 0 || recv_rate > 0 {
        if longs_pay {
            cf_l = cf_l.checked_add(pay_rate as i128).ok_or(err(ERR_OVERFLOW))?;
            cf_s = cf_s.checked_sub(recv_rate as i128).ok_or(err(ERR_OVERFLOW))?;
        } else {
            cf_s = cf_s.checked_add(pay_rate as i128).ok_or(err(ERR_OVERFLOW))?;
            cf_l = cf_l.checked_sub(recv_rate as i128).ok_or(err(ERR_OVERFLOW))?;
        }
    }
    w_i128(&mut d, M_CUM_FUND_LONG, cf_l);
    w_i128(&mut d, M_CUM_FUND_SHORT, cf_s);
    w_u64(&mut d, M_LAST_FUND_SLOT, now_slot);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 2: OpenPosition (instant vAMM curve fill)
// Data[1..]: side(1) + pos_id(8) + collateral(8) + notional(8) = 25 B
// Accounts: [owner(s,w), market(w), owner_usdc(w), vault_usdc(w), pos_pda(w), system, token]
// ---------------------------------------------------------------------------------------------------------

fn ix_open_position(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 25 || accounts.len() < 7 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let owner = &accounts[0];
    let market = &accounts[1];
    let owner_usdc = &accounts[2];
    let vault_usdc = &accounts[3];
    let pos_pda = &accounts[4];
    if !owner.is_signer() || pos_pda.data_len() != 0 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;

    let side = args[0];
    if side > SIDE_SHORT {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let pos_id = r_u64(args, 1);
    let collateral = r_u64(args, 9);
    let notional = r_u64(args, 17);
    if collateral < MIN_COLLATERAL || notional < collateral {
        return Err(err(ERR_ZERO_AMOUNT));
    }

    let pos_id_b = pos_id.to_le_bytes();
    let (exp_pos, pos_bump) =
        find_program_address(&[POS_SEED, market.key(), owner.key(), &pos_id_b], program_id);
    if &exp_pos != pos_pda.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let (x_new, y_new, dx, fee, net_collat, entry_funding) = {
        let d = market.try_borrow_data()?;
        if &r_pk(&d, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let max_lev = r_u64(&d, M_MAX_LEV);
        let fee_bps = r_u64(&d, M_TAKER_FEE_BPS) as u128;
        let max_impact_bps = r_u64(&d, M_MAX_TX_IMPACT_BPS) as u128;

        let fee = mul_div_ceil_u128(notional as u128, fee_bps, BPS)
            .ok_or(err(ERR_OVERFLOW))? as u64;
        if collateral <= fee {
            return Err(err(ERR_LEVERAGE_EXCEEDED));
        }
        let net_collat = collateral - fee;
        if (notional as u128) > (net_collat as u128) * (max_lev as u128) {
            return Err(err(ERR_LEVERAGE_EXCEEDED));
        }

        let x = r_u128(&d, M_BASE_X);
        let y = r_u128(&d, M_QUOTE_Y);
        let mark_old = mark_price_u128(x, y).ok_or(err(ERR_CURVE_MATH))?;
        let (x_new, y_new, dx_u128) = if side == SIDE_LONG {
            open_long_quote(x, y, notional as u128).ok_or(err(ERR_CURVE_MATH))?
        } else {
            open_short_quote(x, y, notional as u128).ok_or(err(ERR_CURVE_MATH))?
        };
        let mark_new = mark_price_u128(x_new, y_new).ok_or(err(ERR_CURVE_MATH))?;
        if nat_diff_u128(mark_new, mark_old)
            .checked_mul(BPS)
            .ok_or(err(ERR_OVERFLOW))?
            > mark_old.checked_mul(max_impact_bps).ok_or(err(ERR_OVERFLOW))?
        {
            return Err(err(ERR_IMPACT_EXCEEDED));
        }
        let dx: u64 = dx_u128.try_into().map_err(|_| err(ERR_OVERFLOW))?;
        let entry_funding = if side == SIDE_LONG {
            r_i128(&d, M_CUM_FUND_LONG)
        } else {
            r_i128(&d, M_CUM_FUND_SHORT)
        };
        (x_new, y_new, dx, fee, net_collat, entry_funding)
    };

    cpi_spl_transfer_user(owner_usdc, vault_usdc, owner, collateral)?;

    let pb = [pos_bump];
    let pos_seeds = [
        Seed::from(POS_SEED),
        Seed::from(market.key().as_ref()),
        Seed::from(owner.key().as_ref()),
        Seed::from(&pos_id_b[..]),
        Seed::from(&pb[..]),
    ];
    cpi_create_pda(owner, pos_pda, program_id, POS_SIZE, &pos_seeds)?;

    {
        let mut md = market.try_borrow_mut_data()?;
        w_u128(&mut md, M_BASE_X, x_new);
        w_u128(&mut md, M_QUOTE_Y, y_new);
        if side == SIDE_LONG {
            let oi = r_u64(&md, M_LONG_OI).checked_add(dx).ok_or(err(ERR_OVERFLOW))?;
            w_u64(&mut md, M_LONG_OI, oi);
        } else {
            let oi = r_u64(&md, M_SHORT_OI).checked_add(dx).ok_or(err(ERR_OVERFLOW))?;
            w_u64(&mut md, M_SHORT_OI, oi);
        }
        let ins = r_u64(&md, M_INSURANCE_BUF).checked_add(fee).ok_or(err(ERR_OVERFLOW))?;
        let tot = r_u64(&md, M_TOTAL_COLLAT).checked_add(net_collat).ok_or(err(ERR_OVERFLOW))?;
        w_u64(&mut md, M_INSURANCE_BUF, ins);
        w_u64(&mut md, M_TOTAL_COLLAT, tot);
    }

    {
        let mut pd = pos_pda.try_borrow_mut_data()?;
        pd[P_DISC..P_DISC + 8].copy_from_slice(&POS_DISC);
        pd[P_MARKET..P_MARKET + 32].copy_from_slice(market.key());
        pd[P_OWNER..P_OWNER + 32].copy_from_slice(owner.key());
        w_u64(&mut pd, P_POS_ID, pos_id);
        w_u64(&mut pd, P_BASE_SIZE, dx);
        w_u64(&mut pd, P_ENTRY_NOTIONAL, notional);
        w_u64(&mut pd, P_COLLATERAL, net_collat);
        w_i128(&mut pd, P_ENTRY_FUNDING, entry_funding);
        pd[P_SIDE] = side;
        pd[P_BUMP] = pos_bump;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 3: ClosePosition (instant vAMM curve close with bounded solvency)
// Accounts: [owner(s,w), market(w), pos_pda(w), vault_usdc(w), owner_usdc(w), token]
// ---------------------------------------------------------------------------------------------------------

fn ix_close_position(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 6 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let owner = &accounts[0];
    let market = &accounts[1];
    let pos_pda = &accounts[2];
    let vault_usdc = &accounts[3];
    let owner_usdc = &accounts[4];
    if !owner.is_signer() || !pos_pda.is_owned_by(program_id) || pos_pda.data_len() != POS_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;

    let (side, dx, entry_notional, collateral, entry_funding) = {
        let pd = pos_pda.try_borrow_data()?;
        if pd[P_DISC..P_DISC + 8] != POS_DISC
            || &r_pk(&pd, P_MARKET) != market.key()
            || &r_pk(&pd, P_OWNER) != owner.key()
        {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        (
            pd[P_SIDE],
            r_u64(&pd, P_BASE_SIZE),
            r_u64(&pd, P_ENTRY_NOTIONAL),
            r_u64(&pd, P_COLLATERAL),
            r_i128(&pd, P_ENTRY_FUNDING),
        )
    };

    let vault_bal = spl_token_amount(vault_usdc)?;
    let (oracle_acct, nonce, mkt_bump, paid) = {
        let mut md = market.try_borrow_mut_data()?;
        if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let x = r_u128(&md, M_BASE_X);
        let y = r_u128(&md, M_QUOTE_Y);
        let fee_bps = r_u64(&md, M_TAKER_FEE_BPS) as u128;

        let (x_new, y_new, close_notional_u128) = if side == SIDE_LONG {
            close_long_base(x, y, dx as u128).ok_or(err(ERR_CURVE_MATH))?
        } else {
            close_short_base(x, y, dx as u128).ok_or(err(ERR_CURVE_MATH))?
        };
        let close_notional: u64 = close_notional_u128.try_into().map_err(|_| err(ERR_OVERFLOW))?;

        let curve_pnl: i128 = if side == SIDE_LONG {
            close_notional as i128 - entry_notional as i128
        } else {
            entry_notional as i128 - close_notional as i128
        };
        let cum_now = if side == SIDE_LONG {
            r_i128(&md, M_CUM_FUND_LONG)
        } else {
            r_i128(&md, M_CUM_FUND_SHORT)
        };
        let fund_delta = cum_now.checked_sub(entry_funding).ok_or(err(ERR_OVERFLOW))?;
        let funding_owed = fund_delta
            .checked_mul(dx as i128)
            .ok_or(err(ERR_OVERFLOW))?
            / (FUNDING_SCALE as i128);
        let fee = mul_div_ceil_u128(close_notional as u128, fee_bps, BPS)
            .ok_or(err(ERR_OVERFLOW))? as u64;

        let raw_equity = (collateral as i128)
            .checked_add(curve_pnl)
            .ok_or(err(ERR_OVERFLOW))?
            .checked_sub(funding_owed)
            .ok_or(err(ERR_OVERFLOW))?
            .checked_sub(fee as i128)
            .ok_or(err(ERR_OVERFLOW))?;

        let raw_payout: u64 = if raw_equity > 0 {
            raw_equity.try_into().unwrap_or(u64::MAX)
        } else {
            0
        };
        let paid = settle_payout(vault_bal, raw_payout);

        w_u128(&mut md, M_BASE_X, x_new);
        w_u128(&mut md, M_QUOTE_Y, y_new);
        if side == SIDE_LONG {
            let v = r_u64(&md, M_LONG_OI).saturating_sub(dx);
            w_u64(&mut md, M_LONG_OI, v);
        } else {
            let v = r_u64(&md, M_SHORT_OI).saturating_sub(dx);
            w_u64(&mut md, M_SHORT_OI, v);
        }
        let mut ins = r_u64(&md, M_INSURANCE_BUF);
        if raw_equity < 0 {
            ins = ins.saturating_sub((-raw_equity).try_into().unwrap_or(u64::MAX));
        } else {
            ins = ins.saturating_add(fee);
        }
        w_u64(&mut md, M_INSURANCE_BUF, ins);
        let tc = r_u64(&md, M_TOTAL_COLLAT).saturating_sub(collateral);
        w_u64(&mut md, M_TOTAL_COLLAT, tc);

        (r_pk(&md, M_ORACLE_ACCT), md[M_NONCE], md[M_BUMP], paid)
    };

    let nonce_b = [nonce];
    let mb = [mkt_bump];
    let mkt_seeds = [
        Seed::from(MARKET_SEED),
        Seed::from(oracle_acct.as_ref()),
        Seed::from(&nonce_b[..]),
        Seed::from(&mb[..]),
    ];
    cpi_spl_transfer_pda(vault_usdc, owner_usdc, market, paid, &mkt_seeds)?;
    close_pda(pos_pda, owner)
}

// ---------------------------------------------------------------------------------------------------------
// Tag 4: AddMargin
// Data[1..]: add_usdc(8)
// Accounts: [owner(s,w), market(w), pos_pda(w), owner_usdc(w), vault_usdc(w), token]
// ---------------------------------------------------------------------------------------------------------

fn ix_add_margin(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 8 || accounts.len() < 6 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let owner = &accounts[0];
    let market = &accounts[1];
    let pos_pda = &accounts[2];
    let owner_usdc = &accounts[3];
    let vault_usdc = &accounts[4];
    let add_usdc = r_u64(args, 0);
    if !owner.is_signer() || add_usdc == 0 || !pos_pda.is_owned_by(program_id) || pos_pda.data_len() != POS_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;
    {
        let md = market.try_borrow_data()?;
        if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let pd = pos_pda.try_borrow_data()?;
        if pd[P_DISC..P_DISC + 8] != POS_DISC
            || &r_pk(&pd, P_MARKET) != market.key()
            || &r_pk(&pd, P_OWNER) != owner.key()
        {
            return Err(err(ERR_BAD_ACCOUNT));
        }
    }
    cpi_spl_transfer_user(owner_usdc, vault_usdc, owner, add_usdc)?;
    {
        let mut pd = pos_pda.try_borrow_mut_data()?;
        let c = r_u64(&pd, P_COLLATERAL).checked_add(add_usdc).ok_or(err(ERR_OVERFLOW))?;
        w_u64(&mut pd, P_COLLATERAL, c);
    }
    {
        let mut md = market.try_borrow_mut_data()?;
        let t = r_u64(&md, M_TOTAL_COLLAT).checked_add(add_usdc).ok_or(err(ERR_OVERFLOW))?;
        w_u64(&mut md, M_TOTAL_COLLAT, t);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 5: Liquidate (permissionless maintenance-margin liquidation)
// Accounts: [liquidator(s,w), market(w), pos_pda(w), vault_usdc(w), liquidator_usdc(w), token]
// ---------------------------------------------------------------------------------------------------------

fn ix_liquidate(program_id: &Pubkey, accounts: &[AccountInfo]) -> ProgramResult {
    if accounts.len() < 6 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let liquidator = &accounts[0];
    let market = &accounts[1];
    let pos_pda = &accounts[2];
    let vault_usdc = &accounts[3];
    let liquidator_usdc = &accounts[4];
    if !liquidator.is_signer() || !pos_pda.is_owned_by(program_id) || pos_pda.data_len() != POS_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;

    let (side, dx, entry_notional, collateral, entry_funding) = {
        let pd = pos_pda.try_borrow_data()?;
        if pd[P_DISC..P_DISC + 8] != POS_DISC || &r_pk(&pd, P_MARKET) != market.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        (
            pd[P_SIDE],
            r_u64(&pd, P_BASE_SIZE),
            r_u64(&pd, P_ENTRY_NOTIONAL),
            r_u64(&pd, P_COLLATERAL),
            r_i128(&pd, P_ENTRY_FUNDING),
        )
    };

    let vault_bal = spl_token_amount(vault_usdc)?;
    let (oracle_acct, nonce, mkt_bump, bounty_paid) = {
        let mut md = market.try_borrow_mut_data()?;
        if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let maint_bps = r_u64(&md, M_MAINT_BPS) as u128;
        let x = r_u128(&md, M_BASE_X);
        let y = r_u128(&md, M_QUOTE_Y);
        let (x_new, y_new, close_notional_u128) = if side == SIDE_LONG {
            close_long_base(x, y, dx as u128).ok_or(err(ERR_CURVE_MATH))?
        } else {
            close_short_base(x, y, dx as u128).ok_or(err(ERR_CURVE_MATH))?
        };
        let close_notional: u64 = close_notional_u128.try_into().map_err(|_| err(ERR_OVERFLOW))?;

        let curve_pnl: i128 = if side == SIDE_LONG {
            close_notional as i128 - entry_notional as i128
        } else {
            entry_notional as i128 - close_notional as i128
        };
        let cum_now = if side == SIDE_LONG {
            r_i128(&md, M_CUM_FUND_LONG)
        } else {
            r_i128(&md, M_CUM_FUND_SHORT)
        };
        let fund_delta = cum_now.checked_sub(entry_funding).ok_or(err(ERR_OVERFLOW))?;
        let funding_owed = fund_delta
            .checked_mul(dx as i128)
            .ok_or(err(ERR_OVERFLOW))?
            / (FUNDING_SCALE as i128);

        let equity = (collateral as i128)
            .checked_add(curve_pnl)
            .ok_or(err(ERR_OVERFLOW))?
            .checked_sub(funding_owed)
            .ok_or(err(ERR_OVERFLOW))?;

        let maint_req = ((entry_notional as u128) * maint_bps / BPS) as i128;
        if equity >= maint_req {
            return Err(err(ERR_NOT_LIQUIDATABLE));
        }

        let (bounty_paid, ins_delta_pos, ins_delta_neg) = if equity > 0 {
            let eq_u64: u64 = equity.try_into().unwrap_or(u64::MAX);
            let raw_bounty = (eq_u64 / 5).min(((entry_notional as u128) * 200 / BPS) as u64);
            let b_paid = settle_payout(vault_bal, raw_bounty);
            (b_paid, eq_u64.saturating_sub(b_paid), 0u64)
        } else {
            (0u64, 0u64, (-equity).try_into().unwrap_or(u64::MAX))
        };

        w_u128(&mut md, M_BASE_X, x_new);
        w_u128(&mut md, M_QUOTE_Y, y_new);
        if side == SIDE_LONG {
            let v = r_u64(&md, M_LONG_OI).saturating_sub(dx);
            w_u64(&mut md, M_LONG_OI, v);
        } else {
            let v = r_u64(&md, M_SHORT_OI).saturating_sub(dx);
            w_u64(&mut md, M_SHORT_OI, v);
        }
        let ins = r_u64(&md, M_INSURANCE_BUF)
            .saturating_add(ins_delta_pos)
            .saturating_sub(ins_delta_neg);
        w_u64(&mut md, M_INSURANCE_BUF, ins);
        let tc = r_u64(&md, M_TOTAL_COLLAT).saturating_sub(collateral);
        w_u64(&mut md, M_TOTAL_COLLAT, tc);

        (r_pk(&md, M_ORACLE_ACCT), md[M_NONCE], md[M_BUMP], bounty_paid)
    };

    let nonce_b = [nonce];
    let mb = [mkt_bump];
    let mkt_seeds = [
        Seed::from(MARKET_SEED),
        Seed::from(oracle_acct.as_ref()),
        Seed::from(&nonce_b[..]),
        Seed::from(&mb[..]),
    ];
    cpi_spl_transfer_pda(vault_usdc, liquidator_usdc, market, bounty_paid, &mkt_seeds)?;
    close_pda(pos_pda, liquidator)
}

// ---------------------------------------------------------------------------------------------------------
// Tag 6: ReanchorDepth (permissionless `c * X, c * Y` scaling ONLY when `long_oi == short_oi`)
// Data[1..]: scale_mult(8) (`2..=10`)
// Accounts: [market(w)]
// ---------------------------------------------------------------------------------------------------------

fn ix_reanchor_depth(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 8 || accounts.is_empty() {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let market = &accounts[0];
    verify_market_acct(program_id, market)?;
    let mult = r_u64(args, 0) as u128;
    if !(2..=10).contains(&mult) {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let mut md = market.try_borrow_mut_data()?;
    if r_u64(&md, M_LONG_OI) != r_u64(&md, M_SHORT_OI) {
        return Err(err(ERR_NET_OI_NONZERO));
    }
    let x_new = r_u128(&md, M_BASE_X).checked_mul(mult).ok_or(err(ERR_OVERFLOW))?;
    let y_new = r_u128(&md, M_QUOTE_Y).checked_mul(mult).ok_or(err(ERR_OVERFLOW))?;
    w_u128(&mut md, M_BASE_X, x_new);
    w_u128(&mut md, M_QUOTE_Y, y_new);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 7: PlaceJitOrder (2-second zero-slippage maker auction)
// Data[1..]: side(1) + order_id(8) + collateral(8) + notional(8) + limit_price(8) + ttl_slots(1) = 34 B
// Accounts: [owner(s,w), market(w), owner_usdc(w), vault_usdc(w), jit_pda(w), system, token]
// ---------------------------------------------------------------------------------------------------------

fn ix_place_jit_order(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 34 || accounts.len() < 7 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let owner = &accounts[0];
    let market = &accounts[1];
    let owner_usdc = &accounts[2];
    let vault_usdc = &accounts[3];
    let jit_pda = &accounts[4];
    if !owner.is_signer() || jit_pda.data_len() != 0 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;

    let side = args[0];
    let order_id = r_u64(args, 1);
    let collateral = r_u64(args, 9);
    let notional = r_u64(args, 17);
    let limit_price = r_u64(args, 25);
    let ttl_slots = (args[33] as u64).clamp(2, 30);
    if side > SIDE_SHORT || collateral < MIN_COLLATERAL || notional < collateral || limit_price == 0 {
        return Err(err(ERR_INVALID_CONFIG));
    }

    {
        let md = market.try_borrow_data()?;
        if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let max_lev = r_u64(&md, M_MAX_LEV);
        if (notional as u128) > (collateral as u128) * (max_lev as u128) {
            return Err(err(ERR_LEVERAGE_EXCEEDED));
        }
    }

    let oid_b = order_id.to_le_bytes();
    let (exp_jit, jit_bump) =
        find_program_address(&[JIT_SEED, market.key(), owner.key(), &oid_b], program_id);
    if &exp_jit != jit_pda.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    cpi_spl_transfer_user(owner_usdc, vault_usdc, owner, collateral)?;

    let jb = [jit_bump];
    let jit_seeds = [
        Seed::from(JIT_SEED),
        Seed::from(market.key().as_ref()),
        Seed::from(owner.key().as_ref()),
        Seed::from(&oid_b[..]),
        Seed::from(&jb[..]),
    ];
    cpi_create_pda(owner, jit_pda, program_id, JIT_SIZE, &jit_seeds)?;

    let expiry = Clock::get()?.slot.saturating_add(ttl_slots);
    let mut jd = jit_pda.try_borrow_mut_data()?;
    jd[J_DISC..J_DISC + 8].copy_from_slice(&JIT_DISC);
    jd[J_MARKET..J_MARKET + 32].copy_from_slice(market.key());
    jd[J_OWNER..J_OWNER + 32].copy_from_slice(owner.key());
    w_u64(&mut jd, J_ORDER_ID, order_id);
    w_u64(&mut jd, J_COLLATERAL, collateral);
    w_u64(&mut jd, J_NOTIONAL, notional);
    w_u64(&mut jd, J_LIMIT_PRICE, limit_price);
    w_u64(&mut jd, J_EXPIRY_SLOT, expiry);
    jd[J_SIDE] = side;
    jd[J_BUMP] = jit_bump;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 8: FillOrCancelJitOrder
//   mode=0 (Fill): Data[1..]: mode(1) + taker_pos_id(8) + maker_pos_id(8) + exec_price(8) + maker_collat(8) = 33 B
//     Accounts: [maker(s,w), market(w), jit_pda(w), taker_owner(w), maker_usdc(w), vault_usdc(w),
//                taker_pos_pda(w), maker_pos_pda(w), system, token]
//   mode=1 (Cancel): Data[1..]: mode(1) = 1 B
//     Accounts: [owner(s,w), market(w), jit_pda(w), vault_usdc(w), owner_usdc(w), token]
// ---------------------------------------------------------------------------------------------------------

fn ix_fill_or_cancel_jit(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.is_empty() {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let mode = args[0];
    if mode == 1 {
        if accounts.len() < 6 {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let owner = &accounts[0];
        let market = &accounts[1];
        let jit_pda = &accounts[2];
        let vault_usdc = &accounts[3];
        let owner_usdc = &accounts[4];
        if !owner.is_signer() || !jit_pda.is_owned_by(program_id) || jit_pda.data_len() != JIT_SIZE {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        verify_market_acct(program_id, market)?;
        let collateral = {
            let jd = jit_pda.try_borrow_data()?;
            if jd[J_DISC..J_DISC + 8] != JIT_DISC
                || &r_pk(&jd, J_MARKET) != market.key()
                || &r_pk(&jd, J_OWNER) != owner.key()
            {
                return Err(err(ERR_BAD_ACCOUNT));
            }
            r_u64(&jd, J_COLLATERAL)
        };
        let (oracle_acct, nonce, mkt_bump) = {
            let md = market.try_borrow_data()?;
            if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
                return Err(err(ERR_BAD_ACCOUNT));
            }
            (r_pk(&md, M_ORACLE_ACCT), md[M_NONCE], md[M_BUMP])
        };
        let nonce_b = [nonce];
        let mb = [mkt_bump];
        let mkt_seeds = [
            Seed::from(MARKET_SEED),
            Seed::from(oracle_acct.as_ref()),
            Seed::from(&nonce_b[..]),
            Seed::from(&mb[..]),
        ];
        cpi_spl_transfer_pda(vault_usdc, owner_usdc, market, collateral, &mkt_seeds)?;
        return close_pda(jit_pda, owner);
    }

    if mode != 0 || args.len() != 33 || accounts.len() < 10 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let maker = &accounts[0];
    let market = &accounts[1];
    let jit_pda = &accounts[2];
    let taker_owner = &accounts[3];
    let maker_usdc = &accounts[4];
    let vault_usdc = &accounts[5];
    let taker_pos = &accounts[6];
    let maker_pos = &accounts[7];
    if !maker.is_signer()
        || !jit_pda.is_owned_by(program_id)
        || jit_pda.data_len() != JIT_SIZE
        || taker_pos.data_len() != 0
        || maker_pos.data_len() != 0
    {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    verify_market_acct(program_id, market)?;

    let taker_pos_id = r_u64(args, 1);
    let maker_pos_id = r_u64(args, 9);
    let exec_price = r_u64(args, 17);
    let maker_collat = r_u64(args, 25);
    if exec_price == 0 || maker_collat < MIN_COLLATERAL {
        return Err(err(ERR_INVALID_CONFIG));
    }

    let (taker_side, taker_collat, notional, limit_price, expiry_slot) = {
        let jd = jit_pda.try_borrow_data()?;
        if jd[J_DISC..J_DISC + 8] != JIT_DISC
            || &r_pk(&jd, J_MARKET) != market.key()
            || &r_pk(&jd, J_OWNER) != taker_owner.key()
        {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        (
            jd[J_SIDE],
            r_u64(&jd, J_COLLATERAL),
            r_u64(&jd, J_NOTIONAL),
            r_u64(&jd, J_LIMIT_PRICE),
            r_u64(&jd, J_EXPIRY_SLOT),
        )
    };
    if Clock::get()?.slot > expiry_slot {
        return Err(err(ERR_JIT_EXPIRED));
    }
    if (taker_side == SIDE_LONG && exec_price > limit_price)
        || (taker_side == SIDE_SHORT && exec_price < limit_price)
    {
        return Err(err(ERR_LIMIT_PRICE));
    }
    let maker_side = 1 - taker_side;

    let (dx, cf_taker, cf_maker) = {
        let md = market.try_borrow_data()?;
        if &r_pk(&md, M_VAULT_USDC) != vault_usdc.key() {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let max_lev = r_u64(&md, M_MAX_LEV);
        if (notional as u128) > (maker_collat as u128) * (max_lev as u128) {
            return Err(err(ERR_LEVERAGE_EXCEEDED));
        }
        let dx_u128 = mul_div_floor_u128(notional as u128, PRICE_SCALE, exec_price as u128)
            .ok_or(err(ERR_OVERFLOW))?;
        if dx_u128 == 0 {
            return Err(err(ERR_ZERO_AMOUNT));
        }
        let dx: u64 = dx_u128.try_into().map_err(|_| err(ERR_OVERFLOW))?;
        let cf_l = r_i128(&md, M_CUM_FUND_LONG);
        let cf_s = r_i128(&md, M_CUM_FUND_SHORT);
        let (cft, cfm) = if taker_side == SIDE_LONG { (cf_l, cf_s) } else { (cf_s, cf_l) };
        (dx, cft, cfm)
    };

    let tpid_b = taker_pos_id.to_le_bytes();
    let (exp_tp, tp_bump) =
        find_program_address(&[POS_SEED, market.key(), taker_owner.key(), &tpid_b], program_id);
    if &exp_tp != taker_pos.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let mpid_b = maker_pos_id.to_le_bytes();
    let (exp_mp, mp_bump) =
        find_program_address(&[POS_SEED, market.key(), maker.key(), &mpid_b], program_id);
    if &exp_mp != maker_pos.key() {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    cpi_spl_transfer_user(maker_usdc, vault_usdc, maker, maker_collat)?;

    let tpb = [tp_bump];
    let tp_seeds = [
        Seed::from(POS_SEED),
        Seed::from(market.key().as_ref()),
        Seed::from(taker_owner.key().as_ref()),
        Seed::from(&tpid_b[..]),
        Seed::from(&tpb[..]),
    ];
    cpi_create_pda(maker, taker_pos, program_id, POS_SIZE, &tp_seeds)?;

    let mpb = [mp_bump];
    let mp_seeds = [
        Seed::from(POS_SEED),
        Seed::from(market.key().as_ref()),
        Seed::from(maker.key().as_ref()),
        Seed::from(&mpid_b[..]),
        Seed::from(&mpb[..]),
    ];
    cpi_create_pda(maker, maker_pos, program_id, POS_SIZE, &mp_seeds)?;

    // V7: JIT match leaves vAMM curve (X, Y) completely untouched and adds +dx to BOTH L & S OI!
    {
        let mut md = market.try_borrow_mut_data()?;
        let loi = r_u64(&md, M_LONG_OI).checked_add(dx).ok_or(err(ERR_OVERFLOW))?;
        let soi = r_u64(&md, M_SHORT_OI).checked_add(dx).ok_or(err(ERR_OVERFLOW))?;
        let tot = r_u64(&md, M_TOTAL_COLLAT)
            .checked_add(taker_collat)
            .ok_or(err(ERR_OVERFLOW))?
            .checked_add(maker_collat)
            .ok_or(err(ERR_OVERFLOW))?;
        w_u64(&mut md, M_LONG_OI, loi);
        w_u64(&mut md, M_SHORT_OI, soi);
        w_u64(&mut md, M_TOTAL_COLLAT, tot);
    }

    {
        let mut td = taker_pos.try_borrow_mut_data()?;
        td[P_DISC..P_DISC + 8].copy_from_slice(&POS_DISC);
        td[P_MARKET..P_MARKET + 32].copy_from_slice(market.key());
        td[P_OWNER..P_OWNER + 32].copy_from_slice(taker_owner.key());
        w_u64(&mut td, P_POS_ID, taker_pos_id);
        w_u64(&mut td, P_BASE_SIZE, dx);
        w_u64(&mut td, P_ENTRY_NOTIONAL, notional);
        w_u64(&mut td, P_COLLATERAL, taker_collat);
        w_i128(&mut td, P_ENTRY_FUNDING, cf_taker);
        td[P_SIDE] = taker_side;
        td[P_BUMP] = tp_bump;
    }
    {
        let mut md = maker_pos.try_borrow_mut_data()?;
        md[P_DISC..P_DISC + 8].copy_from_slice(&POS_DISC);
        md[P_MARKET..P_MARKET + 32].copy_from_slice(market.key());
        md[P_OWNER..P_OWNER + 32].copy_from_slice(maker.key());
        w_u64(&mut md, P_POS_ID, maker_pos_id);
        w_u64(&mut md, P_BASE_SIZE, dx);
        w_u64(&mut md, P_ENTRY_NOTIONAL, notional);
        w_u64(&mut md, P_COLLATERAL, maker_collat);
        w_i128(&mut md, P_ENTRY_FUNDING, cf_maker);
        md[P_SIDE] = maker_side;
        md[P_BUMP] = mp_bump;
    }

    close_pda(jit_pda, taker_owner)
}
