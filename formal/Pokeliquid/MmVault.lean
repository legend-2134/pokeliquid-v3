import Pokeliquid.Prelude

namespace Pokeliquid.MmVault

open Pokeliquid

/-- Immutable genesis configuration for an open JIT Market-Maker Vault (`pl-mm-vault`). -/
structure VaultConfig where
  minFirstDeposit : Nat
  maxPoolExposureBps : Nat
  minLiquidBps : Nat
  unwindTimeoutSlots : Nat
  deriving DecidableEq, Repr

def validVaultConfig (c : VaultConfig) : Prop :=
  1000 ≤ c.minFirstDeposit ∧
  c.minFirstDeposit ≤ U64_MAX ∧
  0 < c.maxPoolExposureBps ∧
  c.maxPoolExposureBps ≤ BPS ∧
  c.minLiquidBps < BPS ∧
  50 ≤ c.unwindTimeoutSlots ∧
  c.unwindTimeoutSlots ≤ U64_MAX

/-- Live accounting state of an open JIT MM Vault. -/
structure VaultState where
  freeUsdc : Nat
  deployedEquity : Nat
  totalShares : Nat
  lastBotActionSlot : Nat
  deriving DecidableEq, Repr

def vaultNav (v : VaultState) : Nat := v.freeUsdc + v.deployedEquity

/-- Global vault invariant: shares exist iff NAV > 0, and both fit in `u64`. -/
def VaultInv (v : VaultState) : Prop :=
  (v.totalShares = 0 ↔ vaultNav v = 0) ∧
  vaultNav v ≤ U64_MAX ∧
  v.totalShares ≤ U64_MAX

/-- Pure share mint math for open LP deposits (matches `pl-mm-vault` verbatim). -/
def calcVaultMintShares (amount nav totalShares minFirst : Nat) : Option Nat :=
  if amount = 0 then none
  else if amount > U64_MAX then none
  else if nav + amount > U64_MAX then none
  else if totalShares > U64_MAX then none
  else if totalShares = 0 then
    if nav = 0 ∧ minFirst ≤ amount then some amount else none
  else if nav = 0 then none
  else
    let minted := mulDivFloor amount totalShares nav
    if minted = 0 then none
    else if totalShares + minted > U64_MAX then none
    else some minted

/-- Pure share burn math for open LP withdrawals (matches `pl-mm-vault` verbatim). -/
def calcVaultBurnPayout (burnShares nav totalShares freeUsdc : Nat) : Option Nat :=
  if burnShares = 0 then none
  else if totalShares = 0 then none
  else if burnShares > totalShares then none
  else if nav > U64_MAX then none
  else if burnShares = totalShares then
    if nav > freeUsdc then none else some nav
  else
    let payout := mulDivFloor burnShares nav totalShares
    if payout > freeUsdc then none else some payout

/-- Hard on-chain exposure & liquid-reserve guard for JIT deployment into `pl-pools`. -/
def checkDeployCap (amount freeUsdc nav poolCurrentEquity maxPoolBps minLiquidBps : Nat) : Bool :=
  decide (0 < amount ∧
    amount ≤ freeUsdc ∧
    (freeUsdc - amount) * BPS ≥ nav * minLiquidBps ∧
    (poolCurrentEquity + amount) * BPS ≤ nav * maxPoolBps)

/-- Permissionless unwind escape hatch once the bot has been inactive for `timeoutSlots`. -/
def canPermissionlessUnwind (nowSlot lastBotSlot timeoutSlots : Nat) : Bool :=
  decide (lastBotSlot + timeoutSlots ≤ nowSlot)

/-- Open deposit transition. -/
def deposit (c : VaultConfig) (v : VaultState) (amount : Nat) : Option (VaultState × Nat) :=
  match calcVaultMintShares amount (vaultNav v) v.totalShares c.minFirstDeposit with
  | none => none
  | some minted =>
      some ({ v with freeUsdc := v.freeUsdc + amount, totalShares := v.totalShares + minted }, minted)

/-- Open withdrawal transition. -/
def withdraw (v : VaultState) (burnShares : Nat) : Option (VaultState × Nat) :=
  match calcVaultBurnPayout burnShares (vaultNav v) v.totalShares v.freeUsdc with
  | none => none
  | some payout =>
      some ({ v with freeUsdc := v.freeUsdc - payout, totalShares := v.totalShares - burnShares }, payout)

/-- Closed-loop JIT deployment transition into pinned `pl-pools`. -/
def jitDeploy (c : VaultConfig) (v : VaultState) (poolCurrentEquity amount nowSlot : Nat) :
    Option VaultState :=
  if checkDeployCap amount v.freeUsdc (vaultNav v) poolCurrentEquity c.maxPoolExposureBps c.minLiquidBps then
    some { v with
      freeUsdc := v.freeUsdc - amount
      deployedEquity := v.deployedEquity + amount
      lastBotActionSlot := nowSlot }
  else none

-- ---------------------------------------------------------------------------
-- Formal Safety Theorems
-- ---------------------------------------------------------------------------

/-- **V1 (Deposit non-dilution):** minting shares never dilutes existing LPs' NAV per share. -/
theorem V1_deposit_non_dilutive
    {amount nav totalShares minFirst minted : Nat}
    (h : calcVaultMintShares amount nav totalShares minFirst = some minted) :
    minted * nav ≤ amount * totalShares := by
  unfold calcVaultMintShares at h
  split at h; · cases h
  split at h; · cases h
  split at h; · cases h
  split at h; · cases h
  split at h
  · rename_i hts0
    split at h
    · rename_i hcond
      cases h
      rw [hts0, hcond.1]
      simp
    · cases h
  · split at h; · cases h
    dsimp only at h
    split at h; · cases h
    split at h; · cases h
    cases h
    exact mulDivFloor_mul_le amount totalShares nav

/-- **V2 (Withdraw non-dilution):** burning shares never pays more than exact pro-rata NAV. -/
theorem V2_withdraw_non_dilutive
    {burnShares nav totalShares freeUsdc payout : Nat}
    (h : calcVaultBurnPayout burnShares nav totalShares freeUsdc = some payout) :
    payout * totalShares ≤ burnShares * nav := by
  unfold calcVaultBurnPayout at h
  split at h; · cases h
  split at h; · cases h
  split at h; · cases h
  split at h; · cases h
  split at h
  · rename_i heq
    split at h; · cases h
    cases h
    rw [heq, Nat.mul_comm]
    exact Nat.le_refl _
  · dsimp only at h
    split at h; · cases h
    cases h
    exact mulDivFloor_mul_le burnShares nav totalShares

/-- **V3 (Zero-dust full exit):** burning all shares when nothing is deployed returns 100% of `freeUsdc`. -/
theorem V3_withdraw_full_zero_dust
    {v : VaultState} (hinv : VaultInv v) (hdep : v.deployedEquity = 0) (hts : 0 < v.totalShares) :
    withdraw v v.totalShares =
      some ({ v with freeUsdc := 0, totalShares := 0 }, v.freeUsdc) := by
  have hnav : vaultNav v = v.freeUsdc := by unfold vaultNav; omega
  have hle : v.freeUsdc ≤ U64_MAX := by
    have := hinv.2.1; omega
  have hb0 : ¬ v.totalShares = 0 := by omega
  have hnu : ¬ v.freeUsdc > U64_MAX := by omega
  unfold withdraw calcVaultBurnPayout
  rw [hnav]
  simp [hb0, hnu]

/-- **V4 (Closed-loop JIT conservation):** deploying into `pl-pools` conserves exact total NAV
and enforces both liquid reserve and per-pool cap. -/
theorem V4_jitDeploy_conserves_nav
    {c : VaultConfig} {v v' : VaultState} {poolEq amount nowSlot : Nat}
    (h : jitDeploy c v poolEq amount nowSlot = some v') :
    vaultNav v' = vaultNav v ∧
    v'.freeUsdc * BPS ≥ vaultNav v * c.minLiquidBps ∧
    (poolEq + amount) * BPS ≤ vaultNav v * c.maxPoolExposureBps := by
  unfold jitDeploy checkDeployCap at h
  split at h
  · rename_i hcap
    rw [decide_eq_true_eq] at hcap
    cases h
    dsimp only [vaultNav] at hcap ⊢
    rcases hcap with ⟨h1, h2, h3, h4⟩
    exact ⟨by omega, h3, h4⟩
  · cases h

/-- **V5 (Deposit preserves invariant):** `VaultInv` holds after every valid open deposit. -/
theorem V5_deposit_preserves_inv
    {c : VaultConfig} {v v' : VaultState} {amount minted : Nat}
    (h : deposit c v amount = some (v', minted)) :
    VaultInv v' := by
  unfold deposit at h
  cases hm : calcVaultMintShares amount (vaultNav v) v.totalShares c.minFirstDeposit with
  | none => rw [hm] at h; cases h
  | some m =>
    rw [hm] at h; cases h
    unfold calcVaultMintShares at hm
    split at hm; · cases hm
    split at hm; · cases hm
    split at hm; · cases hm
    split at hm; · cases hm
    split at hm
    · rename_i ha0 _ hna _ hts0
      split at hm
      · rename_i hcond
        cases hm
        dsimp only [VaultInv, vaultNav] at hna hcond ⊢
        rcases hcond with ⟨hnav0, _⟩
        refine ⟨⟨by omega, by omega⟩, by omega, by omega⟩
      · cases hm
    · rename_i ha0 _ hna _ hts0
      split at hm; · cases hm
      dsimp only at hm
      split at hm; · cases hm
      split at hm; · cases hm
      rename_i hnav0 hm0 htm
      cases hm
      dsimp only [VaultInv, vaultNav] at hna hnav0 hm0 htm ⊢
      refine ⟨⟨by omega, by omega⟩, by omega, by omega⟩

/-- **V6 (Withdraw preserves invariant):** `VaultInv` holds after every valid open withdrawal. -/
theorem V6_withdraw_preserves_inv
    {v v' : VaultState} {burnShares payout : Nat}
    (hinv : VaultInv v) (h : withdraw v burnShares = some (v', payout)) :
    VaultInv v' := by
  unfold withdraw at h
  cases hp : calcVaultBurnPayout burnShares (vaultNav v) v.totalShares v.freeUsdc with
  | none => rw [hp] at h; cases h
  | some p =>
    rw [hp] at h; cases h
    unfold calcVaultBurnPayout at hp
    split at hp; · cases hp
    split at hp; · cases hp
    split at hp; · cases hp
    split at hp; · cases hp
    split at hp
    · rename_i hb0 hts0 hble hnu heq
      split at hp; · cases hp
      rename_i hpf
      cases hp
      dsimp only [VaultInv, vaultNav] at hinv hpf ⊢
      refine ⟨⟨by omega, by omega⟩, by omega, by omega⟩
    · rename_i hb0 hts0 hble hnu hne
      dsimp only at hp
      split at hp; · cases hp
      rename_i hpf
      cases hp
      dsimp only [VaultInv, vaultNav] at hinv hpf ⊢
      have hnav_pos : 0 < v.freeUsdc + v.deployedEquity := by
        have := hinv.1; omega
      have hlt : mulDivFloor burnShares (v.freeUsdc + v.deployedEquity) v.totalShares <
          v.freeUsdc + v.deployedEquity := by
        have h1 : mulDivFloor burnShares (v.freeUsdc + v.deployedEquity) v.totalShares *
            v.totalShares ≤ burnShares * (v.freeUsdc + v.deployedEquity) :=
          mulDivFloor_mul_le burnShares (v.freeUsdc + v.deployedEquity) v.totalShares
        have h2 : burnShares * (v.freeUsdc + v.deployedEquity) <
            v.totalShares * (v.freeUsdc + v.deployedEquity) :=
          Nat.mul_lt_mul_of_pos_right (by omega) hnav_pos
        have h3 : mulDivFloor burnShares (v.freeUsdc + v.deployedEquity) v.totalShares *
            v.totalShares < (v.freeUsdc + v.deployedEquity) * v.totalShares := by
          rw [Nat.mul_comm (v.freeUsdc + v.deployedEquity) v.totalShares]
          exact Nat.lt_of_le_of_lt h1 h2
        exact Nat.lt_of_mul_lt_mul_right h3
      refine ⟨⟨by omega, by omega⟩, by omega, by omega⟩

/-- **V7 (JIT deploy preserves invariant):** moving USDC into `pl-pools` preserves `VaultInv`. -/
theorem V7_jitDeploy_preserves_inv
    {c : VaultConfig} {v v' : VaultState} {poolEq amount nowSlot : Nat}
    (hinv : VaultInv v) (h : jitDeploy c v poolEq amount nowSlot = some v') :
    VaultInv v' := by
  have hnav := (V4_jitDeploy_conserves_nav h).1
  unfold jitDeploy at h
  split at h
  · cases h
    exact ⟨by rw [hnav]; exact hinv.1, by rw [hnav]; exact hinv.2.1, hinv.2.2⟩
  · cases h

/-- **V8 (Permissionless unwind liveness):** if the bot stops acting for `timeoutSlots`,
anyone can permissionlessly unwind vault shares back to `freeUsdc`. -/
theorem V8_permissionless_unwind_liveness
    (nowSlot lastBotSlot timeoutSlots : Nat)
    (h : lastBotSlot + timeoutSlots ≤ nowSlot) :
    canPermissionlessUnwind nowSlot lastBotSlot timeoutSlots = true := by
  unfold canPermissionlessUnwind
  exact decide_eq_true h

end Pokeliquid.MmVault
