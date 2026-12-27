//! Canonical PDA derivation, account decoders, and instruction builders for `pl-oracle` & `pl-pools`.

use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};

pub const SYSTEM_PROG: Address = Address::new_from_array([0u8; 32]);
pub const TOKEN_PROG: Address = Address::new_from_array([
    6, 221, 246, 225, 215, 101, 161, 147, 217, 203, 225, 70, 206, 235, 121, 172, 28, 180, 133, 237,
    95, 91, 55, 145, 58, 140, 245, 133, 126, 255, 0, 169,
]);
pub const IX_SYSVAR: Address = Address::new_from_array([
    6, 167, 213, 23, 24, 123, 209, 102, 53, 218, 212, 4, 85, 253, 194, 192, 193, 36, 198, 143, 33,
    86, 117, 165, 219, 186, 203, 95, 8, 0, 0, 0,
]);
pub const ED25519_PROG: Address = Address::new_from_array([
    3, 125, 70, 214, 124, 147, 251, 190, 18, 249, 66, 143, 131, 141, 64, 255, 5, 112, 116, 73, 39,
    244, 138, 100, 252, 202, 112, 68, 128, 0, 0, 0,
]);
/// ComputeBudget111111111111111111111111111111
pub const COMPUTE_BUDGET_PROG: Address = Address::new_from_array([
    3, 6, 70, 111, 229, 33, 23, 50, 255, 236, 173, 186, 114, 195, 155, 231, 188, 140, 229, 187,
    197, 247, 18, 107, 44, 67, 155, 58, 64, 0, 0, 0,
]);

pub fn ix_set_compute_unit_price(micro_lamports: u64) -> Instruction {
    let mut d = Vec::with_capacity(9);
    d.push(3u8); // SetComputeUnitPrice
    d.extend_from_slice(&micro_lamports.to_le_bytes());
    Instruction {
        program_id: COMPUTE_BUDGET_PROG,
        accounts: vec![],
        data: d,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct OracleView {
    pub market_id: [u8; 32],
    pub min_obs_slots: u64,
    pub max_step_bps: u64,
    pub ewma_alpha_bps: u64,
    pub stale_slots: u64,
    pub twap_settle_slots: u64,
    pub seq: u64,
    pub ewma: u64,
    pub last_obs_slot: u64,
    pub settled: bool,
    pub verifier_mode: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct PoolAddrs {
    pub pool: Address,
    pub vault: Address,
    pub long_mint: Address,
    pub short_mint: Address,
    pub long_escrow: Address,
    pub short_escrow: Address,
}

#[derive(Debug, Clone, Copy)]
pub struct PoolView {
    pub oracle_program: Address,
    pub oracle_account: Address,
    pub usdc_mint: Address,
    pub vault_usdc: Address,
    pub long_mint: Address,
    pub short_mint: Address,
    pub long_escrow: Address,
    pub short_escrow: Address,
    pub min_first_deposit: u64,
    pub long_balance: u64,
    pub long_shares: u64,
    pub short_balance: u64,
    pub short_shares: u64,
    pub last_seq: u64,
    pub last_price: u64,
    pub pending_deposits: u64,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct CommitView {
    pub pool: Address,
    pub owner: Address,
    pub commit_id: u64,
    pub amount: u64,
    pub target_seq: u64,
    pub side: u8,
    pub is_deposit: bool,
}

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn r_addr(d: &[u8], o: usize) -> Address {
    Address::new_from_array(d[o..o + 32].try_into().unwrap())
}

pub fn derive_oracle_pda(oracle_prog: &Address, market_id: &[u8; 32]) -> Address {
    Address::find_program_address(&[b"pl_oracle", market_id], oracle_prog).0
}

pub fn derive_pool_addrs(pools_prog: &Address, oracle_pda: &Address, leverage_x: u8) -> PoolAddrs {
    let (pool, _) = Address::find_program_address(
        &[b"pl_pool", oracle_pda.as_ref(), &[leverage_x]],
        pools_prog,
    );
    let (vault, _) = Address::find_program_address(&[b"pl_vault", pool.as_ref()], pools_prog);
    let (long_mint, _) =
        Address::find_program_address(&[b"pl_long_mint", pool.as_ref()], pools_prog);
    let (short_mint, _) =
        Address::find_program_address(&[b"pl_short_mint", pool.as_ref()], pools_prog);
    let (long_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool.as_ref(), &[0u8]], pools_prog);
    let (short_escrow, _) =
        Address::find_program_address(&[b"pl_escrow", pool.as_ref(), &[1u8]], pools_prog);
    PoolAddrs {
        pool,
        vault,
        long_mint,
        short_mint,
        long_escrow,
        short_escrow,
    }
}

pub fn derive_commit_pda(
    pools_prog: &Address,
    pool: &Address,
    owner: &Address,
    commit_id: u64,
) -> Address {
    Address::find_program_address(
        &[b"pl_commit", pool.as_ref(), owner.as_ref(), &commit_id.to_le_bytes()],
        pools_prog,
    )
    .0
}

pub fn decode_oracle(data: &[u8]) -> Option<OracleView> {
    if data.len() != 184 || &data[0..8] != b"PLORCL01" {
        return None;
    }
    let mut market_id = [0u8; 32];
    market_id.copy_from_slice(&data[8..40]);
    Some(OracleView {
        market_id,
        min_obs_slots: r_u64(data, 72),
        max_step_bps: r_u64(data, 80),
        ewma_alpha_bps: r_u64(data, 88),
        stale_slots: r_u64(data, 96),
        twap_settle_slots: r_u64(data, 104),
        seq: r_u64(data, 112),
        ewma: r_u64(data, 120),
        last_obs_slot: r_u64(data, 128),
        settled: data[168] != 0,
        verifier_mode: data[169],
    })
}

pub fn decode_pool(data: &[u8]) -> Option<PoolView> {
    if data.len() != 416 || &data[0..8] != b"PLPOOL01" {
        return None;
    }
    Some(PoolView {
        oracle_program: r_addr(data, 8),
        oracle_account: r_addr(data, 40),
        usdc_mint: r_addr(data, 104),
        vault_usdc: r_addr(data, 136),
        long_mint: r_addr(data, 168),
        short_mint: r_addr(data, 200),
        long_escrow: r_addr(data, 232),
        short_escrow: r_addr(data, 264),
        min_first_deposit: r_u64(data, 336),
        long_balance: r_u64(data, 344),
        long_shares: r_u64(data, 352),
        short_balance: r_u64(data, 360),
        short_shares: r_u64(data, 368),
        last_seq: r_u64(data, 376),
        last_price: r_u64(data, 384),
        pending_deposits: r_u64(data, 400),
        settled: data[408] != 0,
    })
}

pub fn ix_ed25519_oracle_attestation(
    sk: &ed25519_dalek::SigningKey,
    market_id: &[u8; 32],
    raw_price: u64,
    next_seq: u64,
) -> Instruction {
    use ed25519_dalek::Signer as EdSigner;
    let mut msg = [0u8; 56];
    msg[0..8].copy_from_slice(b"PLORCL01");
    msg[8..40].copy_from_slice(market_id);
    msg[40..48].copy_from_slice(&raw_price.to_le_bytes());
    msg[48..56].copy_from_slice(&next_seq.to_le_bytes());

    let pk = sk.verifying_key().to_bytes();
    let sig = sk.sign(&msg).to_bytes();
    let mut d = Vec::with_capacity(112 + 56);
    d.push(1u8);
    d.push(0u8);
    d.extend_from_slice(&48u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&16u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&112u16.to_le_bytes());
    d.extend_from_slice(&56u16.to_le_bytes());
    d.extend_from_slice(&0xFFFFu16.to_le_bytes());
    d.extend_from_slice(&pk);
    d.extend_from_slice(&sig);
    d.extend_from_slice(&msg);
    Instruction {
        program_id: ED25519_PROG,
        accounts: vec![],
        data: d,
    }
}

pub fn ix_init_oracle(
    oracle_prog: Address,
    payer: Address,
    oracle_pda: Address,
    market_id: [u8; 32],
    verifier_key: [u8; 32],
    min_obs_slots: u64,
    max_step_bps: u64,
    ewma_alpha_bps: u64,
    stale_slots: u64,
    twap_settle_slots: u64,
    init_price: u64,
    verifier_mode: u8,
) -> Instruction {
    let mut d = Vec::with_capacity(114);
    d.push(0u8);
    d.extend_from_slice(&market_id);
    d.extend_from_slice(&verifier_key);
    d.extend_from_slice(&min_obs_slots.to_le_bytes());
    d.extend_from_slice(&max_step_bps.to_le_bytes());
    d.extend_from_slice(&ewma_alpha_bps.to_le_bytes());
    d.extend_from_slice(&stale_slots.to_le_bytes());
    d.extend_from_slice(&twap_settle_slots.to_le_bytes());
    d.extend_from_slice(&init_price.to_le_bytes());
    d.push(verifier_mode);
    Instruction {
        program_id: oracle_prog,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new(oracle_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
        ],
        data: d,
    }
}

pub fn ix_update_price_ed25519(
    oracle_prog: Address,
    oracle_pda: Address,
    raw_price: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(9);
    d.push(1u8);
    d.extend_from_slice(&raw_price.to_le_bytes());
    Instruction {
        program_id: oracle_prog,
        accounts: vec![
            AccountMeta::new(oracle_pda, false),
            AccountMeta::new_readonly(IX_SYSVAR, false),
        ],
        data: d,
    }
}

pub fn ix_create_pool(
    pools_prog: Address,
    oracle_prog: Address,
    payer: Address,
    oracle_pda: Address,
    usdc_mint: Address,
    pa: &PoolAddrs,
    leverage_x: u64,
    max_tick_move_bps: u64,
    max_funding_bps: u64,
    funding_slope: u64,
    fee_bps: u64,
    min_first_deposit: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(81);
    d.push(0u8);
    d.extend_from_slice(oracle_prog.as_ref());
    d.extend_from_slice(&leverage_x.to_le_bytes());
    d.extend_from_slice(&max_tick_move_bps.to_le_bytes());
    d.extend_from_slice(&max_funding_bps.to_le_bytes());
    d.extend_from_slice(&funding_slope.to_le_bytes());
    d.extend_from_slice(&fee_bps.to_le_bytes());
    d.extend_from_slice(&min_first_deposit.to_le_bytes());
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new_readonly(usdc_mint, false),
            AccountMeta::new(pa.pool, false),
            AccountMeta::new(pa.vault, false),
            AccountMeta::new(pa.long_mint, false),
            AccountMeta::new(pa.short_mint, false),
            AccountMeta::new(pa.long_escrow, false),
            AccountMeta::new(pa.short_escrow, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

pub fn decode_commit(data: &[u8]) -> Option<CommitView> {
    if data.len() != 104 || &data[0..8] != b"PLCMIT01" {
        return None;
    }
    Some(CommitView {
        pool: r_addr(data, 8),
        owner: r_addr(data, 40),
        commit_id: r_u64(data, 72),
        amount: r_u64(data, 80),
        target_seq: r_u64(data, 88),
        side: data[96],
        is_deposit: data[97] != 0,
    })
}

pub fn ix_apply_tick(pools_prog: Address, pool: Address, oracle_pda: Address) -> Instruction {
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
        ],
        data: vec![1u8],
    }
}

pub fn ix_commit_deposit(
    pools_prog: Address,
    owner: Address,
    pool: Address,
    oracle_pda: Address,
    owner_usdc: Address,
    vault_usdc: Address,
    commit_pda: Address,
    side: u8,
    commit_id: u64,
    amount: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(18);
    d.push(2u8);
    d.push(side);
    d.extend_from_slice(&commit_id.to_le_bytes());
    d.extend_from_slice(&amount.to_le_bytes());
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(owner, true),
            AccountMeta::new(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

pub fn ix_claim_deposit(
    pools_prog: Address,
    pool: Address,
    commit_pda: Address,
    owner: Address,
    side_mint: Address,
    owner_share_ata: Address,
) -> Instruction {
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new(owner, false),
            AccountMeta::new(side_mint, false),
            AccountMeta::new(owner_share_ata, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![3u8],
    }
}

pub fn ix_commit_withdraw(
    pools_prog: Address,
    owner: Address,
    pool: Address,
    oracle_pda: Address,
    owner_share_ata: Address,
    side_escrow: Address,
    commit_pda: Address,
    side: u8,
    commit_id: u64,
    shares: u64,
) -> Instruction {
    let mut d = Vec::with_capacity(18);
    d.push(5u8);
    d.push(side);
    d.extend_from_slice(&commit_id.to_le_bytes());
    d.extend_from_slice(&shares.to_le_bytes());
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(owner, true),
            AccountMeta::new_readonly(pool, false),
            AccountMeta::new_readonly(oracle_pda, false),
            AccountMeta::new(owner_share_ata, false),
            AccountMeta::new(side_escrow, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: d,
    }
}

pub fn ix_claim_withdraw(
    pools_prog: Address,
    pool: Address,
    commit_pda: Address,
    owner: Address,
    side_mint: Address,
    side_escrow: Address,
    vault_usdc: Address,
    owner_usdc: Address,
) -> Instruction {
    Instruction {
        program_id: pools_prog,
        accounts: vec![
            AccountMeta::new(pool, false),
            AccountMeta::new(commit_pda, false),
            AccountMeta::new(owner, false),
            AccountMeta::new(side_mint, false),
            AccountMeta::new(side_escrow, false),
            AccountMeta::new(vault_usdc, false),
            AccountMeta::new(owner_usdc, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![6u8],
    }
}
