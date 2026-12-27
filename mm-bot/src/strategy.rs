//! Pure, deterministic JIT market-making decision engine.
//!
//! Operates as an unprivileged participant on `pl-pools`:
//! - Never parks idle USDC in empty pools ($0 idle capital across 1,000+ markets);
//! - Watches pending `CommitDeposit` / `CommitWithdraw` PDAs for the next tick (`oracle_seq + 1`);
//! - Submits a matching opposite-side commit on the *same* `target_seq` up to `max_exposure_usdc`;
//! - Automatically unwinds alongside exiting retail flow when the opposite side empties.

pub const SIDE_LONG: u8 = 0;
pub const SIDE_SHORT: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarketRiskConfig {
    /// Maximum USDC exposure the MM bot will commit on this single card pool.
    pub max_exposure_usdc: u64,
    /// Minimum USDC imbalance worth rebalancing (avoids dust churn).
    pub min_imbalance_usdc: u64,
    /// Pool's immutable genesis `min_first_deposit` floor.
    pub min_first_deposit: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSnapshot {
    pub long_balance: u64,
    pub long_shares: u64,
    pub short_balance: u64,
    pub short_shares: u64,
    /// Sum of ALL pending Long deposits (including any already submitted by this MM bot).
    pub pending_long_dep: u64,
    /// Sum of ALL pending Short deposits (including any already submitted by this MM bot).
    pub pending_short_dep: u64,
    /// Sum of ALL pending Long withdraw shares.
    pub pending_long_wd_shares: u64,
    /// Sum of ALL pending Short withdraw shares.
    pub pending_short_wd_shares: u64,
    /// Current Long & Short shares held by this MM bot (excluding already-committed withdrawals).
    pub mm_long_shares: u64,
    pub mm_short_shares: u64,
    /// Available free USDC in the MM bot's wallet.
    pub mm_free_usdc: u64,
    pub settled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitAction {
    None,
    CommitDeposit { side: u8, amount_usdc: u64 },
    CommitWithdraw { side: u8, shares: u64 },
}

fn shares_to_usdc_est(shares: u64, pool_bal: u64, total_shares: u64) -> u64 {
    if total_shares == 0 || shares == 0 {
        return 0;
    }
    (((shares as u128) * (pool_bal as u128)) / (total_shares as u128)) as u64
}

fn usdc_to_shares_est(usdc: u64, pool_bal: u64, total_shares: u64) -> u64 {
    if pool_bal == 0 || total_shares == 0 || usdc == 0 {
        return 0;
    }
    (((usdc as u128) * (total_shares as u128)) / (pool_bal as u128)) as u64
}

/// Computes the next unprivileged JIT action to keep `projected_long ≈ projected_short`
/// without exceeding `cfg.max_exposure_usdc` or stranding MM capital in an empty pool.
pub fn decide_jit_action(cfg: &MarketRiskConfig, snap: &PoolSnapshot) -> JitAction {
    if snap.settled {
        return JitAction::None;
    }

    let est_long_wd = shares_to_usdc_est(
        snap.pending_long_wd_shares,
        snap.long_balance,
        snap.long_shares,
    );
    let est_short_wd = shares_to_usdc_est(
        snap.pending_short_wd_shares,
        snap.short_balance,
        snap.short_shares,
    );

    let proj_long = snap
        .long_balance
        .saturating_sub(est_long_wd)
        .saturating_add(snap.pending_long_dep);
    let proj_short = snap
        .short_balance
        .saturating_sub(est_short_wd)
        .saturating_add(snap.pending_short_dep);

    let mm_long_val = shares_to_usdc_est(snap.mm_long_shares, snap.long_balance, snap.long_shares);
    let mm_short_val =
        shares_to_usdc_est(snap.mm_short_shares, snap.short_balance, snap.short_shares);

    // Case 1: Long side is heavier than Short side -> reduce MM Long or deposit into Short.
    if proj_long > proj_short {
        let diff = proj_long - proj_short;
        if diff < cfg.min_imbalance_usdc && proj_short > 0 {
            return JitAction::None;
        }
        // If MM holds Long shares, unwind Long first (zero idle capital on empty opposite side).
        if snap.mm_long_shares > 0 {
            let wd_shares = if proj_short == 0 {
                snap.mm_long_shares
            } else {
                usdc_to_shares_est(diff, snap.long_balance, snap.long_shares)
                    .min(snap.mm_long_shares)
            };
            if wd_shares > 0 {
                return JitAction::CommitWithdraw {
                    side: SIDE_LONG,
                    shares: wd_shares,
                };
            }
        }
        // Otherwise top up Short side subject to MM risk cap & free USDC.
        let room = cfg.max_exposure_usdc.saturating_sub(mm_short_val);
        let amount = diff.min(room).min(snap.mm_free_usdc);
        let min_needed = if snap.short_shares == 0 {
            cfg.min_first_deposit
        } else {
            cfg.min_imbalance_usdc
        };
        if amount >= min_needed && amount > 0 {
            return JitAction::CommitDeposit {
                side: SIDE_SHORT,
                amount_usdc: amount,
            };
        }
    }

    // Case 2: Short side is heavier than Long side -> reduce MM Short or deposit into Long.
    if proj_short > proj_long {
        let diff = proj_short - proj_long;
        if diff < cfg.min_imbalance_usdc && proj_long > 0 {
            return JitAction::None;
        }
        if snap.mm_short_shares > 0 {
            let wd_shares = if proj_long == 0 {
                snap.mm_short_shares
            } else {
                usdc_to_shares_est(diff, snap.short_balance, snap.short_shares)
                    .min(snap.mm_short_shares)
            };
            if wd_shares > 0 {
                return JitAction::CommitWithdraw {
                    side: SIDE_SHORT,
                    shares: wd_shares,
                };
            }
        }
        let room = cfg.max_exposure_usdc.saturating_sub(mm_long_val);
        let amount = diff.min(room).min(snap.mm_free_usdc);
        let min_needed = if snap.long_shares == 0 {
            cfg.min_first_deposit
        } else {
            cfg.min_imbalance_usdc
        };
        if amount >= min_needed && amount > 0 {
            return JitAction::CommitDeposit {
                side: SIDE_LONG,
                amount_usdc: amount,
            };
        }
    }

    JitAction::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jit_matches_new_retail_long_and_exits_together() {
        let cfg = MarketRiskConfig {
            max_exposure_usdc: 500_000_000,
            min_imbalance_usdc: 1_000_000,
            min_first_deposit: 1000,
        };
        // Retail commits $150 Long on an empty pool -> MM commits $150 Short JIT
        let s1 = PoolSnapshot {
            long_balance: 0,
            long_shares: 0,
            short_balance: 0,
            short_shares: 0,
            pending_long_dep: 150_000_000,
            pending_short_dep: 0,
            pending_long_wd_shares: 0,
            pending_short_wd_shares: 0,
            mm_long_shares: 0,
            mm_short_shares: 0,
            mm_free_usdc: 1_000_000_000,
            settled: false,
        };
        assert_eq!(
            decide_jit_action(&cfg, &s1),
            JitAction::CommitDeposit {
                side: SIDE_SHORT,
                amount_usdc: 150_000_000
            }
        );

        // Retail commits full Long withdrawal -> MM exits full Short on the same tick!
        let s2 = PoolSnapshot {
            long_balance: 150_000_000,
            long_shares: 149_700_000,
            short_balance: 150_000_000,
            short_shares: 149_700_000,
            pending_long_dep: 0,
            pending_short_dep: 0,
            pending_long_wd_shares: 149_700_000,
            pending_short_wd_shares: 0,
            mm_long_shares: 0,
            mm_short_shares: 149_700_000,
            mm_free_usdc: 850_000_000,
            settled: false,
        };
        assert_eq!(
            decide_jit_action(&cfg, &s2),
            JitAction::CommitWithdraw {
                side: SIDE_SHORT,
                shares: 149_700_000
            }
        );
    }

    #[test]
    fn test_jit_respects_per_card_risk_cap() {
        let cfg = MarketRiskConfig {
            max_exposure_usdc: 200_000_000,
            min_imbalance_usdc: 1_000_000,
            min_first_deposit: 1000,
        };
        let s = PoolSnapshot {
            long_balance: 0,
            long_shares: 0,
            short_balance: 0,
            short_shares: 0,
            pending_long_dep: 900_000_000,
            pending_short_dep: 0,
            pending_long_wd_shares: 0,
            pending_short_wd_shares: 0,
            mm_long_shares: 0,
            mm_short_shares: 0,
            mm_free_usdc: 1_000_000_000,
            settled: false,
        };
        assert_eq!(
            decide_jit_action(&cfg, &s),
            JitAction::CommitDeposit {
                side: SIDE_SHORT,
                amount_usdc: 200_000_000
            }
        );
    }
}
