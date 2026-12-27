import Pokeliquid

-- Prelude (12 theorems)
#print axioms Pokeliquid.bps_pos
#print axioms Pokeliquid.natDiff_comm
#print axioms Pokeliquid.natDiff_self
#print axioms Pokeliquid.mulDivFloor_mul_le
#print axioms Pokeliquid.mulDivFloor_le_left
#print axioms Pokeliquid.mulDivFloor_lt_left
#print axioms Pokeliquid.mulDivFloor_mono_left
#print axioms Pokeliquid.mulDivFloor_mono_mid
#print axioms Pokeliquid.mulDivFloor_zero_left
#print axioms Pokeliquid.mulDivFloor_zero_mid
#print axioms Pokeliquid.mulDivCeil_ge_floor
#print axioms Pokeliquid.mulDivCeil_le_left

-- Oracle (13 theorems)
#print axioms Pokeliquid.Oracle.clampStep_diff_le
#print axioms Pokeliquid.Oracle.clampStep_pos
#print axioms Pokeliquid.Oracle.stepEwma_diff_le
#print axioms Pokeliquid.Oracle.stepEwma_pos
#print axioms Pokeliquid.Oracle.initOracle_establishes_inv
#print axioms Pokeliquid.Oracle.oracle_min_slot_spacing_enforced
#print axioms Pokeliquid.Oracle.oracle_requires_valid_zktls
#print axioms Pokeliquid.Oracle.oracle_step_bounded
#print axioms Pokeliquid.Oracle.updateOracle_preserves_inv
#print axioms Pokeliquid.Oracle.settleOracleTwap_preserves_inv
#print axioms Pokeliquid.Oracle.oracle_settled_is_terminal
#print axioms Pokeliquid.Oracle.oracle_stale_deterministic_sunset
#print axioms Pokeliquid.Oracle.oracle_run_preserves_inv

-- Pool (24 theorems)
#print axioms Pokeliquid.Pool.T1_tick_transfer_conserves_total
#print axioms Pokeliquid.Pool.T1b_skew_funding_conserves_total
#print axioms Pokeliquid.Pool.T1c_applyTick_conserves_total
#print axioms Pokeliquid.Pool.T2_tick_transfer_preserves_pos
#print axioms Pokeliquid.Pool.T2_tick_transfer_preserves_zero
#print axioms Pokeliquid.Pool.T2b_skew_funding_preserves_pos
#print axioms Pokeliquid.Pool.T2c_tick_step_preserves_zero_iff
#print axioms Pokeliquid.Pool.T2c_applyTick_preserves_zero_iff
#print axioms Pokeliquid.Pool.T3b_mint_non_dilutive
#print axioms Pokeliquid.Pool.T3c_burn_non_dilutive
#print axioms Pokeliquid.Pool.T3_createPool_establishes_inv
#print axioms Pokeliquid.Pool.T3_applyTick_preserves_inv
#print axioms Pokeliquid.Pool.T3_commitDeposit_preserves_inv
#print axioms Pokeliquid.Pool.T3_claimDeposit_preserves_inv
#print axioms Pokeliquid.Pool.T3_cancelStaleDeposit_preserves_inv
#print axioms Pokeliquid.Pool.T3_claimWithdraw_preserves_inv
#print axioms Pokeliquid.Pool.T3_twapRedeem_preserves_inv
#print axioms Pokeliquid.Pool.T4_deposit_frontrun_impossible
#print axioms Pokeliquid.Pool.T4b_withdraw_frontrun_impossible
#print axioms Pokeliquid.Pool.T6_stale_deposit_exit_liveness
#print axioms Pokeliquid.Pool.T6b_twap_full_exit_liveness
#print axioms Pokeliquid.Pool.T7_balanced_exact_leverage
#print axioms Pokeliquid.Pool.T7b_skew_funding_pays_minority
#print axioms Pokeliquid.Pool.T5_runPool_preserves_inv_and_cfg

-- MmVault (8 theorems)
#print axioms Pokeliquid.MmVault.V1_deposit_non_dilutive
#print axioms Pokeliquid.MmVault.V2_withdraw_non_dilutive
#print axioms Pokeliquid.MmVault.V3_withdraw_full_zero_dust
#print axioms Pokeliquid.MmVault.V4_jitDeploy_conserves_nav
#print axioms Pokeliquid.MmVault.V5_deposit_preserves_inv
#print axioms Pokeliquid.MmVault.V6_withdraw_preserves_inv
#print axioms Pokeliquid.MmVault.V7_jitDeploy_preserves_inv
#print axioms Pokeliquid.MmVault.V8_permissionless_unwind_liveness

-- Vamm (17 theorems)
#print axioms Pokeliquid.Vamm.divCeil_eq
#print axioms Pokeliquid.Vamm.divCeil_mul_ge
#print axioms Pokeliquid.Vamm.divCeil_mono_left
#print axioms Pokeliquid.Vamm.divCeil_mul_cancel_left
#print axioms Pokeliquid.Vamm.mulDivCeil_mul_ge
#print axioms Pokeliquid.Vamm.V1a_openLong_preserves_k
#print axioms Pokeliquid.Vamm.V1b_openShort_preserves_k
#print axioms Pokeliquid.Vamm.V1c_closeLong_preserves_k
#print axioms Pokeliquid.Vamm.V1d_closeShort_preserves_k
#print axioms Pokeliquid.Vamm.V2a_roundtrip_long_no_free_money
#print axioms Pokeliquid.Vamm.V2b_roundtrip_short_no_free_money
#print axioms Pokeliquid.Vamm.V3_funding_strictly_zero_sum
#print axioms Pokeliquid.Vamm.V4_funding_oracle_bounded
#print axioms Pokeliquid.Vamm.V5_funding_empty_side_zero
#print axioms Pokeliquid.Vamm.V6_reanchor_preserves_mark_price
#print axioms Pokeliquid.Vamm.V7_jitMatch_preserves_curve_and_skew
#print axioms Pokeliquid.Vamm.V8_settlePayout_preserves_solvency
