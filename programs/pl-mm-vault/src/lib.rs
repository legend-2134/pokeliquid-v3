#![no_std]
#![allow(unexpected_cfgs)]

//! Pokeliquid v3.6 — Hardened `pl-mm-vault` (Open, Non-Custodial, Closed-Loop 1x vAMM
//! Curve-Arb Market-Maker Vault, Pinocchio sBPFv3).
//!
//! Hardened in v3.6 against cross-contract & liquidation attacks:
//! 1. **Flash-Loan Live-Mark NAV Sandwich Protection (2 layers):**
//!    - Every active `(market, pos_pda, oracle)` triple is valued at BOTH exact vAMM close equity
//!      and `pl-oracle` EWMA equity. `Deposit` uses `max(eq_mark, eq_oracle)` (a mark dump can
//!      never mint discounted shares); `Withdraw` uses `min(eq_mark, eq_oracle)` (a mark pump can
//!      never inflate payouts).
//!    - While any live position is open (`live_active > 0`), partial withdrawals pay a `50 bps`
//!      (`0.50%`) anti-churn fee retained inside `vault_usdc` for remaining LPs (`0%` when flat).
//! 2. **Liquidation-Safe Slot Pruning (Zero Brick Risk):**
//!    - If an active `pos_pda` is ever liquidated on `pl-vamm` (`data_len == 0`, owner = System),
//!      `compute_live_nav` values it at `0` instead of reverting, and ANY caller can permissionlessly
//!      call `Tag 4 ArbClosePosition` to prune the dead slot without CPIing `ClosePosition`.
//! 3. **Minimal 5-Tag Attack Surface (`0..4`) + Strict 1x Unleveraged Arb:**
//!    - Dead `Tag 5 JitFillOrder` permanently removed (`ERR_UNKNOWN_TAG`).
//!    - `Tag 3 ArbOpenPosition` enforces `notional == collateral` (strict 1x, zero leverage).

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

pub const VAULT_DISC: [u8; 8] = *b"PLVMVT01";
pub const VAMM_MKT_DISC: [u8; 8] = *b"PLVAMM01";
pub const VAMM_POS_DISC: [u8; 8] = *b"PLVPOS01";
pub const ORACLE_DISC: [u8; 8] = *b"PLORCL01";

pub const VAULT_SEED: &[u8] = b"pl_vamm_mm";
pub const AUTH_SEED: &[u8] = b"pl_vamm_auth";
pub const USDC_SEED: &[u8] = b"pl_vamm_usdc";
pub const SHARES_SEED: &[u8] = b"pl_vamm_shares";

pub const MAX_ACTIVE_POS: usize = 12;
pub const SLOT_STRIDE: usize = 64; // market(32) + pos_pda(32)
pub const VAULT_HEADER_SIZE: usize = 240;
pub const VAULT_SIZE: usize = VAULT_HEADER_SIZE + MAX_ACTIVE_POS * SLOT_STRIDE; // 1008 bytes

pub const VAMM_MKT_SIZE: usize = 352;
pub const VAMM_POS_SIZE: usize = 144;
pub const ORACLE_SIZE: usize = 184;
pub const SPL_MINT_SIZE: usize = 82;
pub const SPL_TOKEN_ACC_SIZE: usize = 165;

pub const BPS: u128 = 10_000;
pub const PRICE_SCALE: u128 = 1_000_000;
pub const FUNDING_SCALE: i128 = 1_000_000_000_000;
pub const MIN_FIRST_DEPOSIT_FLOOR: u64 = 1000;
pub const MIN_UNWIND_TIMEOUT_SLOTS: u64 = 50;
/// LP-retained anti-sandwich exit fee (0.50%) applied ONLY on partial withdrawals while positions are open.
pub const ACTIVE_EXIT_FEE_BPS: u128 = 50;

pub const SIDE_LONG: u8 = 0;
pub const SIDE_SHORT: u8 = 1;

pub const SYSTEM_PROGRAM_ID: Pubkey = [0u8; 32];
/// TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA
pub const TOKEN_PROGRAM_ID: Pubkey = [
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133,
    237, 95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
];

// MmVault offsets (1008 bytes)
const V_DISC: usize = 0;
const V_VAMM_PROG: usize = 8;
const V_USDC_MINT: usize = 40;
const V_VAULT_USDC: usize = 72;
const V_SHARE_MINT: usize = 104;
const V_BOT_AUTH: usize = 136;
const V_MIN_FIRST_DEP: usize = 168;
const V_MAX_MKT_BPS: usize = 176;
const V_MIN_LIQUID_BPS: usize = 184;
const V_UNWIND_TIMEOUT: usize = 192;
const V_TOTAL_SHARES: usize = 200;
const V_LAST_BOT_SLOT: usize = 208;
const V_NEXT_POS_ID: usize = 216;
const V_VAULT_ID: usize = 224;
const V_BUMP: usize = 225;
const V_AUTH_BUMP: usize = 226;
const V_ACTIVE_COUNT: usize = 227;
// [240..1008]: 12 slots of 64 bytes: market(32) + pos_pda(32)

// pl-vamm VammMarket offsets (352 bytes)
const M_ORACLE_PROG: usize = 8;
const M_ORACLE_ACCT: usize = 40;
const M_TAKER_FEE_BPS: usize = 152;
const M_BASE_X: usize = 184;
const M_QUOTE_Y: usize = 200;
const M_CUM_FUND_LONG: usize = 232;
const M_CUM_FUND_SHORT: usize = 248;

// pl-oracle MarketOracle offsets (184 bytes)
const O_EWMA: usize = 120;
const O_SETTLED_PRICE: usize = 160;
const O_SETTLED: usize = 168;

// pl-vamm Position offsets (144 bytes)
const P_MARKET: usize = 8;
const P_OWNER: usize = 40;
const P_BASE_SIZE: usize = 80;
const P_ENTRY_NOTIONAL: usize = 88;
const P_COLLATERAL: usize = 96;
const P_ENTRY_FUNDING: usize = 104;
const P_SIDE: usize = 120;

// Error codes (8001..8012)
pub const ERR_INVALID_CONFIG: u32 = 8001;
pub const ERR_BAD_ACCOUNT: u32 = 8002;
pub const ERR_ZERO_AMOUNT: u32 = 8003;
pub const ERR_MIN_DEPOSIT: u32 = 8004;
pub const ERR_ZERO_SHARES: u32 = 8005;
pub const ERR_INSUFFICIENT_LIQUIDITY: u32 = 8006;
pub const ERR_CAP_EXCEEDED: u32 = 8007;
pub const ERR_ACTIVE_FULL: u32 = 8008;
pub const ERR_UNAUTHORIZED_BOT: u32 = 8009;
pub const ERR_OVERFLOW: u32 = 8010;
pub const ERR_UNKNOWN_TAG: u32 = 8011;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavMode {
    Deposit,
    Withdraw,
    ArbOpen,
}

// ---------------------------------------------------------------------------------------------------------
// Pure Mathematical Core (verbatim-matched to formal/Pokeliquid/{MmVault,Vamm}.lean)
// ---------------------------------------------------------------------------------------------------------

#[inline(always)]
fn div_ceil_u128(n: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    Some(n.checked_add(d - 1)? / d)
}

#[inline(always)]
fn mul_div_floor_u128(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    Some(a.checked_mul(b)? / d)
}

#[inline(always)]
fn mul_div_ceil_u128(a: u128, b: u128, d: u128) -> Option<u128> {
    if d == 0 {
        return None;
    }
    div_ceil_u128(a.checked_mul(b)?, d)
}

/// Exact position equity at an arbitrary close notional (clamped `>= 0`).
fn equity_at_close_notional(
    mkt_data: &[u8],
    pos_data: &[u8],
    close_notional: u128,
) -> Result<u64, ProgramError> {
    let fee_bps = r_u64(mkt_data, M_TAKER_FEE_BPS) as u128;
    let dx = r_u64(pos_data, P_BASE_SIZE) as u128;
    let entry_notional = r_u64(pos_data, P_ENTRY_NOTIONAL) as i128;
    let collateral = r_u64(pos_data, P_COLLATERAL) as i128;
    let entry_funding = r_i128(pos_data, P_ENTRY_FUNDING);
    let side = pos_data[P_SIDE];

    let close_i128: i128 = close_notional.try_into().map_err(|_| err(ERR_OVERFLOW))?;
    let curve_pnl: i128 = if side == SIDE_LONG {
        close_i128.checked_sub(entry_notional).ok_or(err(ERR_OVERFLOW))?
    } else {
        entry_notional.checked_sub(close_i128).ok_or(err(ERR_OVERFLOW))?
    };
    let cum_now = if side == SIDE_LONG {
        r_i128(mkt_data, M_CUM_FUND_LONG)
    } else {
        r_i128(mkt_data, M_CUM_FUND_SHORT)
    };
    let fund_delta = cum_now.checked_sub(entry_funding).ok_or(err(ERR_OVERFLOW))?;
    let funding_owed = fund_delta
        .checked_mul(dx as i128)
        .ok_or(err(ERR_OVERFLOW))?
        / FUNDING_SCALE;
    let fee = mul_div_ceil_u128(close_notional, fee_bps, BPS).ok_or(err(ERR_OVERFLOW))? as i128;

    let eq = collateral
        .checked_add(curve_pnl)
        .ok_or(err(ERR_OVERFLOW))?
        .checked_sub(funding_owed)
        .ok_or(err(ERR_OVERFLOW))?
        .checked_sub(fee)
        .ok_or(err(ERR_OVERFLOW))?;
    Ok(if eq > 0 { eq.try_into().unwrap_or(u64::MAX) } else { 0 })
}

/// Exact current close-on-curve equity of a `pl-vamm` Position (clamped `>= 0`).
fn mark_position_equity(mkt_data: &[u8], pos_data: &[u8]) -> Result<u64, ProgramError> {
    let x = r_u128(mkt_data, M_BASE_X);
    let y = r_u128(mkt_data, M_QUOTE_Y);
    let dx = r_u64(pos_data, P_BASE_SIZE) as u128;
    let side = pos_data[P_SIDE];

    if x == 0 || y == 0 || dx == 0 {
        return Ok(0);
    }
    let k = x.checked_mul(y).ok_or(err(ERR_OVERFLOW))?;
    let close_notional: u128 = if side == SIDE_LONG {
        let x_new = x.checked_add(dx).ok_or(err(ERR_OVERFLOW))?;
        let y_new = div_ceil_u128(k, x_new).ok_or(err(ERR_OVERFLOW))?;
        y.saturating_sub(y_new)
    } else {
        if dx >= x {
            return Ok(0);
        }
        let x_new = x - dx;
        let y_new = div_ceil_u128(k, x_new).ok_or(err(ERR_OVERFLOW))?;
        y_new.saturating_sub(y)
    };
    equity_at_close_notional(mkt_data, pos_data, close_notional)
}

/// Exact oracle-marked equity of a `pl-vamm` Position using `pl-oracle` EWMA price (clamped `>= 0`).
fn oracle_position_equity(
    mkt_data: &[u8],
    pos_data: &[u8],
    oracle_price: u64,
) -> Result<u64, ProgramError> {
    let dx = r_u64(pos_data, P_BASE_SIZE) as u128;
    if dx == 0 || oracle_price == 0 {
        return Ok(0);
    }
    let oracle_notional = mul_div_floor_u128(dx, oracle_price as u128, PRICE_SCALE)
        .ok_or(err(ERR_OVERFLOW))?;
    equity_at_close_notional(mkt_data, pos_data, oracle_notional)
}

/// Deposit share minting matching `MmVault.lean` (`V1_deposit_non_dilutive`).
fn mint_shares_for_deposit(
    amount: u64,
    nav: u64,
    total_shares: u64,
    min_first: u64,
) -> Result<u64, ProgramError> {
    if amount == 0 {
        return Err(err(ERR_ZERO_AMOUNT));
    }
    if total_shares == 0 {
        if amount < min_first {
            return Err(err(ERR_MIN_DEPOSIT));
        }
        Ok(amount)
    } else {
        if nav == 0 {
            return Err(err(ERR_OVERFLOW));
        }
        let s = mul_div_floor_u128(amount as u128, total_shares as u128, nav as u128)
            .ok_or(err(ERR_OVERFLOW))? as u64;
        if s == 0 {
            return Err(err(ERR_ZERO_SHARES));
        }
        Ok(s)
    }
}

/// Withdraw payout matching `MmVault.lean` (`V2_withdraw_non_dilutive`, `V3_withdraw_full_zero_dust`).
fn payout_for_withdraw(burn_shares: u64, nav: u64, total_shares: u64) -> Result<u64, ProgramError> {
    if burn_shares == 0 || burn_shares > total_shares || total_shares == 0 {
        return Err(err(ERR_ZERO_SHARES));
    }
    if burn_shares == total_shares {
        Ok(nav)
    } else {
        Ok(mul_div_floor_u128(burn_shares as u128, nav as u128, total_shares as u128)
            .ok_or(err(ERR_OVERFLOW))? as u64)
    }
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
fn r_i128(d: &[u8], o: usize) -> i128 {
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[o..o + 16]);
    i128::from_le_bytes(b)
}

#[inline(always)]
fn r_pk(d: &[u8], o: usize) -> Pubkey {
    let mut k = [0u8; 32];
    k.copy_from_slice(&d[o..o + 32]);
    k
}

#[inline(always)]
fn slot_off(idx: usize) -> usize {
    VAULT_HEADER_SIZE + idx * SLOT_STRIDE
}

#[inline(always)]
fn spl_token_amount(acc: &AccountInfo) -> Result<u64, ProgramError> {
    if !acc.is_owned_by(&TOKEN_PROGRAM_ID) || acc.data_len() < SPL_TOKEN_ACC_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let d = acc.try_borrow_data()?;
    Ok(r_u64(&d, 64))
}

fn read_oracle_price(oracle_acc: &AccountInfo, expected_prog: &Pubkey) -> Result<u64, ProgramError> {
    if !oracle_acc.is_owned_by(expected_prog) || oracle_acc.data_len() != ORACLE_SIZE {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let d = oracle_acc.try_borrow_data()?;
    if d[0..8] != ORACLE_DISC {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let px = if d[O_SETTLED] != 0 {
        r_u64(&d, O_SETTLED_PRICE)
    } else {
        r_u64(&d, O_EWMA)
    };
    if px == 0 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    Ok(px)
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
    let ix = Instruction { program_id: &SYSTEM_PROGRAM_ID, accounts: &metas, data: &data };
    let signers = [Signer::from(seeds)];
    slice_invoke_signed(&ix, &[payer, new_acct], &signers)
}

#[inline(never)]
fn cpi_init_mint<'a>(mint: &'a AccountInfo, authority: &Pubkey, decimals: u8) -> ProgramResult {
    let mut data = [0u8; 35];
    data[0] = 20; // InitializeMint2
    data[1] = decimals;
    data[2..34].copy_from_slice(authority);
    data[34] = 0; // no freeze authority
    let metas = [AccountMeta::writable(mint.key())];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
    invoke(&ix, &[mint])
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
    let metas = [AccountMeta::writable(token_acct.key()), AccountMeta::readonly(mint.key())];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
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
    data[0] = 3;
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(auth.key()),
    ];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
    invoke(&ix, &[src, dst, auth])
}

#[inline(never)]
fn cpi_spl_transfer_auth<'a>(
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
    data[0] = 3;
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(auth.key()),
    ];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
    let signers = [Signer::from(seeds)];
    slice_invoke_signed(&ix, &[src, dst, auth], &signers)
}

#[inline(never)]
fn cpi_spl_mint_to<'a>(
    mint: &'a AccountInfo,
    dst: &'a AccountInfo,
    auth: &'a AccountInfo,
    amount: u64,
    seeds: &[Seed<'a>],
) -> ProgramResult {
    let mut data = [0u8; 9];
    data[0] = 7; // MintTo
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(mint.key()),
        AccountMeta::writable(dst.key()),
        AccountMeta::readonly_signer(auth.key()),
    ];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
    let signers = [Signer::from(seeds)];
    slice_invoke_signed(&ix, &[mint, dst, auth], &signers)
}

#[inline(never)]
fn cpi_spl_burn<'a>(
    src: &'a AccountInfo,
    mint: &'a AccountInfo,
    owner: &'a AccountInfo,
    amount: u64,
) -> ProgramResult {
    let mut data = [0u8; 9];
    data[0] = 8; // Burn
    data[1..9].copy_from_slice(&amount.to_le_bytes());
    let metas = [
        AccountMeta::writable(src.key()),
        AccountMeta::writable(mint.key()),
        AccountMeta::readonly_signer(owner.key()),
    ];
    let ix = Instruction { program_id: &TOKEN_PROGRAM_ID, accounts: &metas, data: &data };
    invoke(&ix, &[src, mint, owner])
}

fn verify_vault(
    program_id: &Pubkey,
    vault_acc: &AccountInfo,
    auth_acc: &AccountInfo,
    vb: &[u8],
) -> Result<(Pubkey, u8), ProgramError> {
    if !vault_acc.is_owned_by(program_id) || vb.len() != VAULT_SIZE || vb[V_DISC..V_DISC + 8] != VAULT_DISC {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let (exp_auth, abump) = find_program_address(&[AUTH_SEED, vault_acc.key()], program_id);
    if auth_acc.key() != &exp_auth || abump != vb[V_AUTH_BUMP] {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    Ok((r_pk(vb, V_VAMM_PROG), abump))
}

/// Computes sandwich-resistant conservative NAV = `free_usdc + sum(pos_equity)`,
/// optional target-market exposure, and count of live (non-liquidated) positions.
///
/// Trailing accounts MUST contain `active_count` triples: `(vamm_market, pos_pda, oracle_acct)`.
/// - `NavMode::Deposit`: values each live position at `max(eq_mark, eq_oracle)`.
/// - `NavMode::Withdraw`: values each live position at `min(eq_mark, eq_oracle)`.
/// - `NavMode::ArbOpen`: values NAV conservatively at `min(eq_mark, eq_oracle)` and
///   market exposure conservatively at `max(eq_mark, eq_oracle)`.
/// - Any liquidated `pos_pda` (`data_len == 0` && owner == System) contributes `0` equity
///   instead of bricking the vault.
fn compute_live_nav(
    vb: &[u8],
    vamm_prog: &Pubkey,
    vault_auth_key: &Pubkey,
    free_usdc: u64,
    trailing: &[AccountInfo],
    target_market: Option<&Pubkey>,
    mode: NavMode,
) -> Result<(u64, u64, usize), ProgramError> {
    let n = vb[V_ACTIVE_COUNT] as usize;
    if n > MAX_ACTIVE_POS || trailing.len() < n * 3 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let mut nav: u128 = free_usdc as u128;
    let mut target_exp: u128 = 0;
    let mut live_active: usize = 0;

    for i in 0..n {
        let off = slot_off(i);
        let exp_mkt = r_pk(vb, off);
        let exp_pos = r_pk(vb, off + 32);
        let mkt_acc = &trailing[i * 3];
        let pos_acc = &trailing[i * 3 + 1];
        let oracle_acc = &trailing[i * 3 + 2];

        if mkt_acc.key() != &exp_mkt
            || pos_acc.key() != &exp_pos
            || !mkt_acc.is_owned_by(vamm_prog)
            || mkt_acc.data_len() != VAMM_MKT_SIZE
        {
            return Err(err(ERR_BAD_ACCOUNT));
        }

        // Liquidated / already-closed Position PDA: equity is 0, never brick the vault!
        if pos_acc.data_len() == 0 && pos_acc.is_owned_by(&SYSTEM_PROGRAM_ID) {
            continue;
        }

        if !pos_acc.is_owned_by(vamm_prog) || pos_acc.data_len() != VAMM_POS_SIZE {
            return Err(err(ERR_BAD_ACCOUNT));
        }

        let md = mkt_acc.try_borrow_data()?;
        let pd = pos_acc.try_borrow_data()?;
        if md[0..8] != VAMM_MKT_DISC
            || pd[0..8] != VAMM_POS_DISC
            || r_pk(&pd, P_MARKET) != exp_mkt
            || &r_pk(&pd, P_OWNER) != vault_auth_key
        {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let exp_oracle_prog = r_pk(&md, M_ORACLE_PROG);
        let exp_oracle_acct = r_pk(&md, M_ORACLE_ACCT);
        if oracle_acc.key() != &exp_oracle_acct {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let oracle_px = read_oracle_price(oracle_acc, &exp_oracle_prog)?;
        let eq_mark = mark_position_equity(&md, &pd)?;
        let eq_oracle = oracle_position_equity(&md, &pd, oracle_px)?;

        let nav_eq = match mode {
            NavMode::Deposit => eq_mark.max(eq_oracle),
            NavMode::Withdraw | NavMode::ArbOpen => eq_mark.min(eq_oracle),
        } as u128;
        let exp_eq = eq_mark.max(eq_oracle) as u128;

        nav = nav.checked_add(nav_eq).ok_or(err(ERR_OVERFLOW))?;
        live_active += 1;
        if let Some(tm) = target_market {
            if &exp_mkt == tm {
                target_exp = target_exp.checked_add(exp_eq).ok_or(err(ERR_OVERFLOW))?;
            }
        }
    }
    Ok((
        nav.try_into().map_err(|_| err(ERR_OVERFLOW))?,
        target_exp.try_into().map_err(|_| err(ERR_OVERFLOW))?,
        live_active,
    ))
}

// ---------------------------------------------------------------------------------------------------------
// Entrypoint Dispatch (Minimal 5-Tag Surface: 0..4; Tag 5 JIT Permanently Removed)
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
        0 => ix_init_vault(program_id, accounts, &data[1..]),
        1 => ix_deposit(program_id, accounts, &data[1..]),
        2 => ix_withdraw(program_id, accounts, &data[1..]),
        3 => ix_arb_open_position(program_id, accounts, &data[1..]),
        4 => ix_arb_close_position(program_id, accounts, &data[1..]),
        _ => Err(err(ERR_UNKNOWN_TAG)),
    }
}

// ---------------------------------------------------------------------------------------------------------
// Tag 0: InitVault
// Data[1..]: vamm_prog(32) + bot_auth(32) + vault_id(1) + min_first(8) + max_mkt_bps(8)
//            + min_liquid_bps(8) + unwind_timeout(8) = 97 B
// Accounts: [payer(s,w), usdc_mint, vault(w), vault_auth, vault_usdc(w), share_mint(w), system, token]
// ---------------------------------------------------------------------------------------------------------

fn ix_init_vault(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 97 || accounts.len() < 8 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let payer = &accounts[0];
    let usdc_mint = &accounts[1];
    let vault = &accounts[2];
    let vault_auth = &accounts[3];
    let vault_usdc = &accounts[4];
    let share_mint = &accounts[5];
    if !payer.is_signer() || vault.data_len() != 0 || vault_usdc.data_len() != 0 || share_mint.data_len() != 0 {
        return Err(err(ERR_BAD_ACCOUNT));
    }
    let vamm_prog = r_pk(args, 0);
    let bot_auth = r_pk(args, 32);
    let vid = args[64];
    let min_first = r_u64(args, 65);
    let max_mkt_bps = r_u64(args, 73);
    let min_liq_bps = r_u64(args, 81);
    let unwind_timeout = r_u64(args, 89);

    if min_first < MIN_FIRST_DEPOSIT_FLOOR
        || max_mkt_bps == 0
        || max_mkt_bps as u128 > BPS
        || min_liq_bps as u128 > BPS
        || unwind_timeout < MIN_UNWIND_TIMEOUT_SLOTS
    {
        return Err(err(ERR_INVALID_CONFIG));
    }

    let vid_b = [vid];
    let (exp_v, vbump) = find_program_address(
        &[VAULT_SEED, vamm_prog.as_ref(), usdc_mint.key(), &vid_b],
        program_id,
    );
    let (exp_a, abump) = find_program_address(&[AUTH_SEED, exp_v.as_ref()], program_id);
    let (exp_u, ubump) = find_program_address(&[USDC_SEED, exp_v.as_ref()], program_id);
    let (exp_s, sbump) = find_program_address(&[SHARES_SEED, exp_v.as_ref()], program_id);
    if vault.key() != &exp_v
        || vault_auth.key() != &exp_a
        || vault_usdc.key() != &exp_u
        || share_mint.key() != &exp_s
    {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let vbs = [vbump];
    let v_seeds = [
        Seed::from(VAULT_SEED),
        Seed::from(vamm_prog.as_ref()),
        Seed::from(usdc_mint.key().as_ref()),
        Seed::from(&vid_b[..]),
        Seed::from(&vbs[..]),
    ];
    cpi_create_pda(payer, vault, program_id, VAULT_SIZE, &v_seeds)?;

    let ubs = [ubump];
    let u_seeds = [Seed::from(USDC_SEED), Seed::from(vault.key().as_ref()), Seed::from(&ubs[..])];
    cpi_create_pda(payer, vault_usdc, &TOKEN_PROGRAM_ID, SPL_TOKEN_ACC_SIZE, &u_seeds)?;
    cpi_init_token_account(vault_usdc, usdc_mint, vault_auth.key())?;

    let sbs = [sbump];
    let s_seeds = [Seed::from(SHARES_SEED), Seed::from(vault.key().as_ref()), Seed::from(&sbs[..])];
    cpi_create_pda(payer, share_mint, &TOKEN_PROGRAM_ID, SPL_MINT_SIZE, &s_seeds)?;
    cpi_init_mint(share_mint, vault_auth.key(), 6)?;

    let now_slot = Clock::get()?.slot;
    let mut d = vault.try_borrow_mut_data()?;
    d[V_DISC..V_DISC + 8].copy_from_slice(&VAULT_DISC);
    d[V_VAMM_PROG..V_VAMM_PROG + 32].copy_from_slice(&vamm_prog);
    d[V_USDC_MINT..V_USDC_MINT + 32].copy_from_slice(usdc_mint.key());
    d[V_VAULT_USDC..V_VAULT_USDC + 32].copy_from_slice(vault_usdc.key());
    d[V_SHARE_MINT..V_SHARE_MINT + 32].copy_from_slice(share_mint.key());
    d[V_BOT_AUTH..V_BOT_AUTH + 32].copy_from_slice(&bot_auth);
    w_u64(&mut d, V_MIN_FIRST_DEP, min_first);
    w_u64(&mut d, V_MAX_MKT_BPS, max_mkt_bps);
    w_u64(&mut d, V_MIN_LIQUID_BPS, min_liq_bps);
    w_u64(&mut d, V_UNWIND_TIMEOUT, unwind_timeout);
    w_u64(&mut d, V_TOTAL_SHARES, 0);
    w_u64(&mut d, V_LAST_BOT_SLOT, now_slot);
    w_u64(&mut d, V_NEXT_POS_ID, 1);
    d[V_VAULT_ID] = vid;
    d[V_BUMP] = vbump;
    d[V_AUTH_BUMP] = abump;
    d[V_ACTIVE_COUNT] = 0;
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 1: Deposit (Open to anyone, 0% fee, anti-sandwich max(mark, oracle) NAV share minting)
// Data[1..]: amount(8)
// Accounts: [user(s), vault(w), vault_auth, vault_usdc(w), share_mint(w), user_usdc(w),
//            user_shares(w), token, ...active (market, pos_pda, oracle) triples]
// ---------------------------------------------------------------------------------------------------------

fn ix_deposit(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 8 || accounts.len() < 8 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let user = &accounts[0];
    let vault = &accounts[1];
    let vault_auth = &accounts[2];
    let vault_usdc = &accounts[3];
    let share_mint = &accounts[4];
    let user_usdc = &accounts[5];
    let user_shares = &accounts[6];
    let amount = r_u64(args, 0);
    if !user.is_signer() || amount == 0 {
        return Err(err(ERR_ZERO_AMOUNT));
    }

    let free_usdc = spl_token_amount(vault_usdc)?;
    let (abump, shares_out) = {
        let vb = vault.try_borrow_data()?;
        let (vamm_prog, ab) = verify_vault(program_id, vault, vault_auth, &vb)?;
        if vault_usdc.key() != &r_pk(&vb, V_VAULT_USDC) || share_mint.key() != &r_pk(&vb, V_SHARE_MINT) {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let (nav, _, _) = compute_live_nav(
            &vb,
            &vamm_prog,
            vault_auth.key(),
            free_usdc,
            &accounts[8..],
            None,
            NavMode::Deposit,
        )?;
        let tot_sh = r_u64(&vb, V_TOTAL_SHARES);
        let min_f = r_u64(&vb, V_MIN_FIRST_DEP);
        let sh = mint_shares_for_deposit(amount, nav, tot_sh, min_f)?;
        (ab, sh)
    };

    cpi_spl_transfer_user(user_usdc, vault_usdc, user, amount)?;
    let abs = [abump];
    let a_seeds = [Seed::from(AUTH_SEED), Seed::from(vault.key().as_ref()), Seed::from(&abs[..])];
    cpi_spl_mint_to(share_mint, user_shares, vault_auth, shares_out, &a_seeds)?;

    let mut vb = vault.try_borrow_mut_data()?;
    let new_tot = r_u64(&vb, V_TOTAL_SHARES).checked_add(shares_out).ok_or(err(ERR_OVERFLOW))?;
    w_u64(&mut vb, V_TOTAL_SHARES, new_tot);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 2: Withdraw (Open to any LP, anti-sandwich min(mark, oracle) NAV + 50 bps LP-retained fee when active)
// Data[1..]: burn_shares(8)
// Accounts: [user(s), vault(w), vault_auth, vault_usdc(w), share_mint(w), user_usdc(w),
//            user_shares(w), token, ...active (market, pos_pda, oracle) triples]
// ---------------------------------------------------------------------------------------------------------

fn ix_withdraw(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 8 || accounts.len() < 8 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let user = &accounts[0];
    let vault = &accounts[1];
    let vault_auth = &accounts[2];
    let vault_usdc = &accounts[3];
    let share_mint = &accounts[4];
    let user_usdc = &accounts[5];
    let user_shares = &accounts[6];
    let burn_shares = r_u64(args, 0);
    if !user.is_signer() || burn_shares == 0 {
        return Err(err(ERR_ZERO_SHARES));
    }

    let free_usdc = spl_token_amount(vault_usdc)?;
    let (abump, payout) = {
        let vb = vault.try_borrow_data()?;
        let (vamm_prog, ab) = verify_vault(program_id, vault, vault_auth, &vb)?;
        if vault_usdc.key() != &r_pk(&vb, V_VAULT_USDC) || share_mint.key() != &r_pk(&vb, V_SHARE_MINT) {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let (nav, _, live_active) = compute_live_nav(
            &vb,
            &vamm_prog,
            vault_auth.key(),
            free_usdc,
            &accounts[8..],
            None,
            NavMode::Withdraw,
        )?;
        let tot_sh = r_u64(&vb, V_TOTAL_SHARES);
        let raw_out = payout_for_withdraw(burn_shares, nav, tot_sh)?;
        // Apply 0.50% LP-retained exit fee when positions are open (0% when flat or on sole-LP full exit)
        let out = if live_active > 0 && burn_shares < tot_sh {
            mul_div_floor_u128(raw_out as u128, BPS - ACTIVE_EXIT_FEE_BPS, BPS)
                .ok_or(err(ERR_OVERFLOW))? as u64
        } else {
            raw_out
        };
        if out > free_usdc {
            return Err(err(ERR_INSUFFICIENT_LIQUIDITY));
        }
        (ab, out)
    };

    cpi_spl_burn(user_shares, share_mint, user, burn_shares)?;
    let abs = [abump];
    let a_seeds = [Seed::from(AUTH_SEED), Seed::from(vault.key().as_ref()), Seed::from(&abs[..])];
    cpi_spl_transfer_auth(vault_usdc, user_usdc, vault_auth, payout, &a_seeds)?;

    let mut vb = vault.try_borrow_mut_data()?;
    let new_tot = r_u64(&vb, V_TOTAL_SHARES).checked_sub(burn_shares).ok_or(err(ERR_OVERFLOW))?;
    w_u64(&mut vb, V_TOTAL_SHARES, new_tot);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 3: ArbOpenPosition (bot_authority ONLY -> closed-loop 1x CPI to pl-vamm Tag 2 OpenPosition)
// Data[1..]: side(1) + collateral(8) + notional(8) = 17 B  (enforces notional == collateral, strict 1x!)
// Accounts: [bot(s), vault(w), vault_auth(w), vault_usdc(w), vamm_mkt(w), vamm_vault(w),
//            new_pos_pda(w), vamm_prog, system, token, ...active (market, pos_pda, oracle) triples]
// ---------------------------------------------------------------------------------------------------------

fn ix_arb_open_position(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 17 || accounts.len() < 10 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let bot = &accounts[0];
    let vault = &accounts[1];
    let vault_auth = &accounts[2];
    let vault_usdc = &accounts[3];
    let vamm_mkt = &accounts[4];
    let vamm_vault = &accounts[5];
    let new_pos = &accounts[6];
    let vamm_prog_acc = &accounts[7];
    let sys_acc = &accounts[8];
    let tok_acc = &accounts[9];
    if !bot.is_signer() || tok_acc.key() != &TOKEN_PROGRAM_ID || sys_acc.key() != &SYSTEM_PROGRAM_ID {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let side = args[0];
    let collateral = r_u64(args, 1);
    let notional = r_u64(args, 9);
    if collateral == 0 || notional == 0 {
        return Err(err(ERR_ZERO_AMOUNT));
    }
    // Hard on-chain 1x unleveraged arb guard: Vault #0 can NEVER take leveraged liquidation risk.
    if notional != collateral {
        return Err(err(ERR_CAP_EXCEEDED));
    }

    let free_usdc = spl_token_amount(vault_usdc)?;
    let (vamm_prog, abump, pos_id, n_active) = {
        let vb = vault.try_borrow_data()?;
        let (vp, ab) = verify_vault(program_id, vault, vault_auth, &vb)?;
        if bot.key() != &r_pk(&vb, V_BOT_AUTH)
            || vamm_prog_acc.key() != &vp
            || vault_usdc.key() != &r_pk(&vb, V_VAULT_USDC)
        {
            return Err(err(ERR_UNAUTHORIZED_BOT));
        }
        let n = vb[V_ACTIVE_COUNT] as usize;
        if n >= MAX_ACTIVE_POS {
            return Err(err(ERR_ACTIVE_FULL));
        }
        let (nav, mkt_exp, _) = compute_live_nav(
            &vb,
            &vp,
            vault_auth.key(),
            free_usdc,
            &accounts[10..],
            Some(vamm_mkt.key()),
            NavMode::ArbOpen,
        )?;
        let max_mkt_bps = r_u64(&vb, V_MAX_MKT_BPS) as u128;
        let min_liq_bps = r_u64(&vb, V_MIN_LIQUID_BPS) as u128;
        if collateral > free_usdc {
            return Err(err(ERR_INSUFFICIENT_LIQUIDITY));
        }
        let free_after = (free_usdc - collateral) as u128;
        if free_after.checked_mul(BPS).ok_or(err(ERR_OVERFLOW))?
            < (nav as u128).checked_mul(min_liq_bps).ok_or(err(ERR_OVERFLOW))?
        {
            return Err(err(ERR_CAP_EXCEEDED));
        }
        let mkt_after = (mkt_exp as u128).checked_add(collateral as u128).ok_or(err(ERR_OVERFLOW))?;
        if mkt_after.checked_mul(BPS).ok_or(err(ERR_OVERFLOW))?
            > (nav as u128).checked_mul(max_mkt_bps).ok_or(err(ERR_OVERFLOW))?
        {
            return Err(err(ERR_CAP_EXCEEDED));
        }
        (vp, ab, r_u64(&vb, V_NEXT_POS_ID), n)
    };

    // CPI into pl-vamm Tag 2 OpenPosition with vault_auth as owner/signer
    let mut cpi_d = [0u8; 26];
    cpi_d[0] = 2; // OpenPosition
    cpi_d[1] = side;
    cpi_d[2..10].copy_from_slice(&pos_id.to_le_bytes());
    cpi_d[10..18].copy_from_slice(&collateral.to_le_bytes());
    cpi_d[18..26].copy_from_slice(&notional.to_le_bytes());

    let metas = [
        AccountMeta::writable_signer(vault_auth.key()),
        AccountMeta::writable(vamm_mkt.key()),
        AccountMeta::writable(vault_usdc.key()),
        AccountMeta::writable(vamm_vault.key()),
        AccountMeta::writable(new_pos.key()),
        AccountMeta::readonly(&SYSTEM_PROGRAM_ID),
        AccountMeta::readonly(&TOKEN_PROGRAM_ID),
    ];
    let ix = Instruction { program_id: &vamm_prog, accounts: &metas, data: &cpi_d };
    let abs = [abump];
    let a_seeds = [Seed::from(AUTH_SEED), Seed::from(vault.key().as_ref()), Seed::from(&abs[..])];
    let signers = [Signer::from(&a_seeds)];
    slice_invoke_signed(
        &ix,
        &[vault_auth, vamm_mkt, vault_usdc, vamm_vault, new_pos, sys_acc, tok_acc],
        &signers,
    )?;

    let now_slot = Clock::get()?.slot;
    let mut vb = vault.try_borrow_mut_data()?;
    let off = slot_off(n_active);
    vb[off..off + 32].copy_from_slice(vamm_mkt.key());
    vb[off + 32..off + 64].copy_from_slice(new_pos.key());
    vb[V_ACTIVE_COUNT] = (n_active + 1) as u8;
    w_u64(&mut vb, V_NEXT_POS_ID, pos_id.checked_add(1).ok_or(err(ERR_OVERFLOW))?);
    w_u64(&mut vb, V_LAST_BOT_SLOT, now_slot);
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Tag 4: ArbClosePosition (bot_authority anytime, OR ANYONE permissionlessly after unwind_timeout_slots,
//        OR ANYONE immediately if pos_pda was liquidated on pl-vamm!)
// Data[1..]: slot_idx(1)
// Accounts: [caller(s), vault(w), vault_auth(w), vault_usdc(w), vamm_mkt(w), pos_pda(w),
//            vamm_vault(w), vamm_prog, token]
// ---------------------------------------------------------------------------------------------------------

fn ix_arb_close_position(program_id: &Pubkey, accounts: &[AccountInfo], args: &[u8]) -> ProgramResult {
    if args.len() != 1 || accounts.len() < 9 {
        return Err(err(ERR_INVALID_CONFIG));
    }
    let caller = &accounts[0];
    let vault = &accounts[1];
    let vault_auth = &accounts[2];
    let vault_usdc = &accounts[3];
    let vamm_mkt = &accounts[4];
    let pos_pda = &accounts[5];
    let vamm_vault = &accounts[6];
    let vamm_prog_acc = &accounts[7];
    let tok_acc = &accounts[8];
    if !caller.is_signer() || tok_acc.key() != &TOKEN_PROGRAM_ID {
        return Err(err(ERR_BAD_ACCOUNT));
    }

    let slot_idx = args[0] as usize;
    let now_slot = Clock::get()?.slot;
    let already_liquidated = pos_pda.data_len() == 0 && pos_pda.is_owned_by(&SYSTEM_PROGRAM_ID);

    let (vamm_prog, abump, is_bot, n_active) = {
        let vb = vault.try_borrow_data()?;
        let (vp, ab) = verify_vault(program_id, vault, vault_auth, &vb)?;
        if vamm_prog_acc.key() != &vp || vault_usdc.key() != &r_pk(&vb, V_VAULT_USDC) {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let n = vb[V_ACTIVE_COUNT] as usize;
        if slot_idx >= n {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let off = slot_off(slot_idx);
        if vamm_mkt.key() != &r_pk(&vb, off) || pos_pda.key() != &r_pk(&vb, off + 32) {
            return Err(err(ERR_BAD_ACCOUNT));
        }
        let bot_ok = caller.key() == &r_pk(&vb, V_BOT_AUTH);
        if !bot_ok && !already_liquidated {
            let last_s = r_u64(&vb, V_LAST_BOT_SLOT);
            let timeout = r_u64(&vb, V_UNWIND_TIMEOUT);
            if now_slot < last_s.saturating_add(timeout) {
                return Err(err(ERR_UNAUTHORIZED_BOT));
            }
        }
        (vp, ab, bot_ok, n)
    };

    if !already_liquidated {
        // CPI into pl-vamm Tag 3 ClosePosition with vault_auth as owner/signer -> USDC returns to vault_usdc!
        let cpi_d = [3u8];
        let metas = [
            AccountMeta::writable_signer(vault_auth.key()),
            AccountMeta::writable(vamm_mkt.key()),
            AccountMeta::writable(pos_pda.key()),
            AccountMeta::writable(vamm_vault.key()),
            AccountMeta::writable(vault_usdc.key()),
            AccountMeta::readonly(&TOKEN_PROGRAM_ID),
        ];
        let ix = Instruction { program_id: &vamm_prog, accounts: &metas, data: &cpi_d };
        let abs = [abump];
        let a_seeds = [Seed::from(AUTH_SEED), Seed::from(vault.key().as_ref()), Seed::from(&abs[..])];
        let signers = [Signer::from(&a_seeds)];
        slice_invoke_signed(
            &ix,
            &[vault_auth, vamm_mkt, pos_pda, vamm_vault, vault_usdc, tok_acc],
            &signers,
        )?;
    }

    // Swap-remove slot_idx from active_slots
    let mut vb = vault.try_borrow_mut_data()?;
    let last_idx = n_active - 1;
    if slot_idx != last_idx {
        let src_off = slot_off(last_idx);
        let dst_off = slot_off(slot_idx);
        let mut tmp = [0u8; SLOT_STRIDE];
        tmp.copy_from_slice(&vb[src_off..src_off + SLOT_STRIDE]);
        vb[dst_off..dst_off + SLOT_STRIDE].copy_from_slice(&tmp);
    }
    let last_off = slot_off(last_idx);
    for b in vb[last_off..last_off + SLOT_STRIDE].iter_mut() {
        *b = 0;
    }
    vb[V_ACTIVE_COUNT] = last_idx as u8;
    if is_bot {
        w_u64(&mut vb, V_LAST_BOT_SLOT, now_slot);
    }
    Ok(())
}
