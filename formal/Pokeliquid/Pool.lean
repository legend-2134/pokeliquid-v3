import Pokeliquid.Prelude
import Pokeliquid.Oracle

/-!
# Pokeliquid v3 — `pl-pools` Formal Specification & Proofs

Zero-admin, $0-protocol-TVL, JIT-balanced PvP Perpetual Pools:
- Each market is an isolated Long Pool (`L`) vs. Short Pool (`S`) with SPL share tokens;
- Matched-side transfer `T = ⌊r · min(L, S)⌋` conserves `L + S` to the exact micro-USDC
  and guarantees strict positivity (`L > 0 ∧ S > 0 → L' > 0 ∧ S' > 0`, zero liquidations);
- Skew funding flows strictly from majority → minority (only when both sides are non-empty,
  ruling out empty-side donation attacks) and pays separate permissionless MM bots;
- Two-phase delayed commits (`targetSeq = oracle.seq + 1`) eliminate oracle front-running
  while enabling JIT balancing by external MM bots on the same tick;
- Permissionless stale-commit cancellation and 0%-fee TWAP settlement guarantee exit liveness.
-/

namespace Pokeliquid.Pool

open Pokeliquid.Oracle

/-- Market side of a PvP perpetual pool. -/
inductive Side where
  | long
  | short
  deriving DecidableEq, Repr

/-- Immutable genesis configuration for a permissionlessly created pool. -/
structure PoolConfig where
  oracleMarketId         : Nat
  leverageX              : Nat
  maxTickMoveBps         : Nat
  maxFundingBps          : Nat
  fundingSlopeBpsPerSlot : Nat
  mintBurnFeeBps         : Nat
  minFirstDeposit        : Nat
  deriving DecidableEq, Repr

/-- Genesis validity predicate enforced on `createPool`. -/
def ValidPoolConfig (c : PoolConfig) : Prop :=
  1 ≤ c.leverageX ∧
  c.leverageX ≤ 5 ∧
  0 < c.maxTickMoveBps ∧
  c.maxTickMoveBps < BPS ∧
  c.maxFundingBps < BPS ∧
  c.mintBurnFeeBps ≤ 200 ∧
  1000 ≤ c.minFirstDeposit

/-- Accounting state for one side (Long or Short) of a pool. -/
structure SidePool where
  balance : Nat
  shares  : Nat
  deriving DecidableEq, Repr

/-- Pending delayed deposit or withdrawal commit. -/
structure PendingCommit where
  id        : Nat
  owner     : Nat
  side      : Side
  isDeposit : Bool
  amount    : Nat
  targetSeq : Nat
  claimed   : Bool
  deriving DecidableEq, Repr

/-- On-chain state of a `Pool` PDA and its isolated SPL USDC vault ATA. -/
structure PoolState where
  cfg             : PoolConfig
  long            : SidePool
  short           : SidePool
  lastSeq         : Nat
  lastPrice       : Nat
  lastSlot        : Nat
  pendingDeposits : Nat
  vaultUsdc       : Nat
  settled         : Bool
  deriving DecidableEq, Repr

/-- Helper to read one side of a pool. -/
def getSide (st : PoolState) : Side → SidePool
  | .long  => st.long
  | .short => st.short

/-- Helper to update one side of a pool. -/
def setSide (st : PoolState) (side : Side) (sp : SidePool) : PoolState :=
  match side with
  | .long  => { st with long := sp }
  | .short => { st with short := sp }

/-- Global invariant maintained across every reachable pool state:
    1. Valid immutable genesis config;
    2. Last oracle price is strictly positive;
    3. Exact side correspondence (`shares = 0 ↔ balance = 0`, preventing empty-side donation theft);
    4. Global vault solvency (`vaultUsdc ≥ L + S + pendingDeposits`). -/
def PoolInv (st : PoolState) : Prop :=
  ValidPoolConfig st.cfg ∧
  0 < st.lastPrice ∧
  (st.long.shares = 0 ↔ st.long.balance = 0) ∧
  (st.short.shares = 0 ↔ st.short.balance = 0) ∧
  st.long.balance + st.short.balance + st.pendingDeposits ≤ st.vaultUsdc

/-! ### Pure Mathematical Core (transcribed 1:1 into Pinocchio Rust `pure.rs`) -/

/-- Exact matched-side PvP value transfer on an oracle price tick `p0 → p1`. -/
def computeTickTransfer (L S p0 p1 leverageX maxTickMoveBps : Nat) : Nat × Nat :=
  if p0 = 0 then (L, S)
  else
    let rawBps   := mulDivFloor (natDiff p1 p0) BPS p0
    let effBps   := min (rawBps * leverageX) maxTickMoveBps
    let matched  := min L S
    let transfer := mulDivFloor matched effBps BPS
    if p1 ≥ p0 then
      (L + transfer, S - transfer)
    else
      (L - transfer, S + transfer)

/-- Exact skew funding transfer from majority → minority side.
    Disabled when either side is empty (`L = 0 ∨ S = 0`) to prevent empty-side donation attacks. -/
def computeSkewFunding (L S dt fundingSlope maxFundingBps : Nat) : Nat × Nat :=
  if L = 0 ∨ S = 0 ∨ L = S then (L, S)
  else
    let total   := L + S
    let skewBps := mulDivFloor (natDiff L S) BPS total
    let rateBps := min (mulDivFloor (skewBps * dt) fundingSlope BPS) maxFundingBps
    if L > S then
      let f := mulDivFloor L rateBps BPS
      (L - f, S + f)
    else
      let f := mulDivFloor S rateBps BPS
      (L + f, S - f)

/-- Pure share minting with fee retained inside the pool, floor rounding favoring existing
    holders, and exact `u64::MAX` overflow rejection matching the Pinocchio Rust implementation. -/
def calcMintShares (depositUsdc poolBal totalShares feeBps minFirstDeposit : Nat) :
    Option (Nat × Nat) :=
  let fee := mulDivCeil depositUsdc feeBps BPS
  let netDeposit := depositUsdc - fee
  if netDeposit = 0 then none
  else if totalShares = 0 then
    if poolBal = 0 ∧ minFirstDeposit ≤ depositUsdc ∧ depositUsdc ≤ U64_MAX then
      some (netDeposit, depositUsdc)
    else
      none
  else if poolBal = 0 then
    none
  else
    let minted := mulDivFloor netDeposit totalShares poolBal
    if minted = 0 ∨ minted > U64_MAX ∨ poolBal + depositUsdc > U64_MAX then none
    else some (minted, poolBal + depositUsdc)

/-- Pure share burning with floor rounding favoring remaining holders, and 0%-fee full exit
    when burning the final shares so zero dust can ever be trapped. -/
def calcBurnShares (burnShares poolBal totalShares feeBps : Nat) : Option (Nat × Nat) :=
  if burnShares = 0 ∨ totalShares = 0 ∨ burnShares > totalShares ∨ poolBal = 0 then
    none
  else if burnShares = totalShares then
    some (poolBal, 0)
  else
    let gross  := mulDivFloor burnShares poolBal totalShares
    let fee    := mulDivCeil gross feeBps BPS
    let payout := gross - fee
    some (payout, poolBal - payout)

/-! ### Pool State Transitions (All 100% Permissionless, Zero Admin) -/

/-- Permissionless pool creation bound to an active `MarketOracle`. -/
def createPool (cfg : PoolConfig) (oracle : OracleState) : Option PoolState :=
  if 1 ≤ cfg.leverageX ∧ cfg.leverageX ≤ 5 ∧
     0 < cfg.maxTickMoveBps ∧ cfg.maxTickMoveBps < BPS ∧
     cfg.maxFundingBps < BPS ∧
     cfg.mintBurnFeeBps ≤ 200 ∧
     1000 ≤ cfg.minFirstDeposit ∧
     oracle.spec.marketId = cfg.oracleMarketId ∧
     oracle.settled = false ∧
     0 < oracle.ewma then
    some {
      cfg := cfg
      long := { balance := 0, shares := 0 }
      short := { balance := 0, shares := 0 }
      lastSeq := oracle.seq
      lastPrice := oracle.ewma
      lastSlot := oracle.lastObsSlot
      pendingDeposits := 0
      vaultUsdc := 0
      settled := false
    }
  else
    none

/-- Permissionless tick crank: applies price transfer + skew funding for `oracle.seq > st.lastSeq`. -/
def applyTick (st : PoolState) (oracle : OracleState) : Option PoolState :=
  if st.settled then none
  else if oracle.spec.marketId ≠ st.cfg.oracleMarketId then none
  else if oracle.seq ≤ st.lastSeq then none
  else if oracle.ewma = 0 then none
  else
    let (l1, s1) := computeTickTransfer st.long.balance st.short.balance
                      st.lastPrice oracle.ewma st.cfg.leverageX st.cfg.maxTickMoveBps
    let dt := oracle.lastObsSlot - st.lastSlot
    let (l2, s2) := computeSkewFunding l1 s1 dt st.cfg.fundingSlopeBpsPerSlot st.cfg.maxFundingBps
    some {
      st with
      long := { st.long with balance := l2 }
      short := { st.short with balance := s2 }
      lastSeq := oracle.seq
      lastPrice := oracle.ewma
      lastSlot := oracle.lastObsSlot
      settled := oracle.settled
    }

/-- Phase 1 (Deposit): lock USDC in vault and stamp `targetSeq = oracle.seq + 1`. -/
def commitDeposit (st : PoolState) (oracle : OracleState) (nowSlot owner id amount : Nat)
    (side : Side) : Option (PoolState × PendingCommit) :=
  if st.settled then none
  else if oracle.spec.marketId ≠ st.cfg.oracleMarketId then none
  else if effectiveStatus oracle nowSlot ≠ .active then none
  else if amount = 0 then none
  else
    let st' := {
      st with
      pendingDeposits := st.pendingDeposits + amount
      vaultUsdc := st.vaultUsdc + amount
    }
    let c : PendingCommit := {
      id := id
      owner := owner
      side := side
      isDeposit := true
      amount := amount
      targetSeq := oracle.seq + 1
      claimed := false
    }
    some (st', c)

/-- Phase 2 (Deposit): permissionlessly settle a deposit strictly after `targetSeq` has been applied. -/
def claimDeposit (st : PoolState) (c : PendingCommit) : Option (PoolState × Nat) :=
  if st.settled then none
  else if c.claimed then none
  else if !c.isDeposit then none
  else if st.lastSeq < c.targetSeq then none
  else if st.pendingDeposits < c.amount then none
  else
    let sp := getSide st c.side
    match calcMintShares c.amount sp.balance sp.shares st.cfg.mintBurnFeeBps st.cfg.minFirstDeposit with
    | none => none
    | some (minted, newBal) =>
      let st1 := setSide st c.side { balance := newBal, shares := sp.shares + minted }
      some ({ st1 with pendingDeposits := st.pendingDeposits - c.amount }, minted)

/-- Permissionless escape hatch: cancel a pending deposit and refund 100% if feed stalls/settles
    before `targetSeq` arrives. -/
def cancelStaleDeposit (st : PoolState) (oracle : OracleState) (nowSlot : Nat)
    (c : PendingCommit) : Option (PoolState × Nat) :=
  if c.claimed then none
  else if !c.isDeposit then none
  else if oracle.spec.marketId ≠ st.cfg.oracleMarketId then none
  else if effectiveStatus oracle nowSlot = .active then none
  else if c.targetSeq ≤ st.lastSeq then none
  else if st.pendingDeposits < c.amount then none
  else if st.vaultUsdc < c.amount then none
  else
    some ({
      st with
      pendingDeposits := st.pendingDeposits - c.amount
      vaultUsdc := st.vaultUsdc - c.amount
    }, c.amount)

/-- Phase 1 (Withdraw): commit shares for burn at `targetSeq = oracle.seq + 1`.
    Permitted in both `active` and `staleReduceOnly` feed states. -/
def commitWithdraw (st : PoolState) (oracle : OracleState) (nowSlot owner id shares : Nat)
    (side : Side) : Option PendingCommit :=
  if st.settled then none
  else if oracle.spec.marketId ≠ st.cfg.oracleMarketId then none
  else if effectiveStatus oracle nowSlot = .settledTwap then none
  else if shares = 0 then none
  else
    some {
      id := id
      owner := owner
      side := side
      isDeposit := false
      amount := shares
      targetSeq := oracle.seq + 1
      claimed := false
    }

/-- Phase 2 (Withdraw): permissionlessly burn shares strictly after `targetSeq` has been applied. -/
def claimWithdraw (st : PoolState) (c : PendingCommit) : Option (PoolState × Nat) :=
  if c.claimed then none
  else if c.isDeposit then none
  else if st.lastSeq < c.targetSeq then none
  else
    let sp := getSide st c.side
    match calcBurnShares c.amount sp.balance sp.shares st.cfg.mintBurnFeeBps with
    | none => none
    | some (payout, newBal) =>
      if st.vaultUsdc < payout then none
      else
        let st1 := setSide st c.side { balance := newBal, shares := sp.shares - c.amount }
        some ({ st1 with vaultUsdc := st.vaultUsdc - payout }, payout)

/-- Terminal permissionless exit once the pool has applied the final `SettledTwap` oracle price.
    Always charges `0%` exit fee. -/
def twapRedeem (st : PoolState) (side : Side) (shares : Nat) : Option (PoolState × Nat) :=
  if !st.settled then none
  else
    let sp := getSide st side
    match calcBurnShares shares sp.balance sp.shares 0 with
    | none => none
    | some (payout, newBal) =>
      if st.vaultUsdc < payout then none
      else
        let st1 := setSide st side { balance := newBal, shares := sp.shares - shares }
        some ({ st1 with vaultUsdc := st.vaultUsdc - payout }, payout)

/-! ### T1: Exact Pool Value Conservation -/

/-- Price tick transfers conserve `L + S` to the exact micro-USDC. -/
theorem T1_tick_transfer_conserves_total (L S p0 p1 leverageX maxTickMoveBps : Nat)
    (hmax : maxTickMoveBps ≤ BPS) :
    let (L', S') := computeTickTransfer L S p0 p1 leverageX maxTickMoveBps
    L' + S' = L + S := by
  unfold computeTickTransfer
  by_cases hp0 : p0 = 0
  · simp [hp0]
  · simp only [hp0, ↓reduceIte]
    let rawBps := mulDivFloor (natDiff p1 p0) BPS p0
    let effBps := min (rawBps * leverageX) maxTickMoveBps
    let matched := min L S
    let transfer := mulDivFloor matched effBps BPS
    have heff : effBps ≤ BPS := Nat.le_trans (Nat.min_le_right _ _) hmax
    have htr : transfer ≤ matched := mulDivFloor_le_left matched effBps BPS heff bps_pos
    have htrL : transfer ≤ L := Nat.le_trans htr (Nat.min_le_left L S)
    have htrS : transfer ≤ S := Nat.le_trans htr (Nat.min_le_right L S)
    by_cases hdir : p1 ≥ p0
    · simp only [hdir, ↓reduceIte]
      change (L + transfer) + (S - transfer) = L + S
      omega
    · simp only [hdir, ↓reduceIte]
      change (L - transfer) + (S + transfer) = L + S
      omega

/-- Skew funding conserves `L + S` to the exact micro-USDC. -/
theorem T1b_skew_funding_conserves_total (L S dt fundingSlope maxFundingBps : Nat)
    (hmax : maxFundingBps ≤ BPS) :
    let (L', S') := computeSkewFunding L S dt fundingSlope maxFundingBps
    L' + S' = L + S := by
  unfold computeSkewFunding
  by_cases hskip : L = 0 ∨ S = 0 ∨ L = S
  · simp [hskip]
  · simp only [hskip, ↓reduceIte]
    let total := L + S
    let skewBps := mulDivFloor (natDiff L S) BPS total
    let rateBps := min (mulDivFloor (skewBps * dt) fundingSlope BPS) maxFundingBps
    have hrate : rateBps ≤ BPS := Nat.le_trans (Nat.min_le_right _ _) hmax
    by_cases hgt : L > S
    · simp only [hgt, ↓reduceIte]
      have hf : mulDivFloor L rateBps BPS ≤ L := mulDivFloor_le_left L rateBps BPS hrate bps_pos
      change (L - mulDivFloor L rateBps BPS) + (S + mulDivFloor L rateBps BPS) = L + S
      omega
    · simp only [hgt, ↓reduceIte]
      have hf : mulDivFloor S rateBps BPS ≤ S := mulDivFloor_le_left S rateBps BPS hrate bps_pos
      change (L + mulDivFloor S rateBps BPS) + (S - mulDivFloor S rateBps BPS) = L + S
      omega

/-- Full `applyTick` strictly conserves `long.balance + short.balance`. -/
theorem T1c_applyTick_conserves_total (st st' : PoolState) (oracle : OracleState)
    (hinv : PoolInv st) (h : applyTick st oracle = some st') :
    st'.long.balance + st'.short.balance = st.long.balance + st.short.balance := by
  unfold applyTick at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · injection h with hst
          subst hst
          have hmaxT : st.cfg.maxTickMoveBps ≤ BPS := Nat.le_of_lt hinv.1.2.2.2.1
          have hmaxF : st.cfg.maxFundingBps ≤ BPS := Nat.le_of_lt hinv.1.2.2.2.2.1
          have h1 := T1_tick_transfer_conserves_total st.long.balance st.short.balance
                       st.lastPrice oracle.ewma st.cfg.leverageX st.cfg.maxTickMoveBps hmaxT
          have h2 := T1b_skew_funding_conserves_total
                       (computeTickTransfer st.long.balance st.short.balance
                         st.lastPrice oracle.ewma st.cfg.leverageX st.cfg.maxTickMoveBps).1
                       (computeTickTransfer st.long.balance st.short.balance
                         st.lastPrice oracle.ewma st.cfg.leverageX st.cfg.maxTickMoveBps).2
                       (oracle.lastObsSlot - st.lastSlot)
                       st.cfg.fundingSlopeBpsPerSlot st.cfg.maxFundingBps hmaxF
          dsimp only at h1 h2 ⊢
          exact h2.trans h1

/-! ### T2: Strict Positivity / Zero Insolvency & Empty-Side Preservation -/

/-- If both sides are positive, a price tick strictly preserves positivity (zero insolvency). -/
theorem T2_tick_transfer_preserves_pos (L S p0 p1 leverageX maxTickMoveBps : Nat)
    (hL : 0 < L) (hS : 0 < S) (hmax : maxTickMoveBps < BPS) :
    let (L', S') := computeTickTransfer L S p0 p1 leverageX maxTickMoveBps
    0 < L' ∧ 0 < S' := by
  unfold computeTickTransfer
  by_cases hp0 : p0 = 0
  · simp [hp0, hL, hS]
  · simp only [hp0, ↓reduceIte]
    let rawBps := mulDivFloor (natDiff p1 p0) BPS p0
    let effBps := min (rawBps * leverageX) maxTickMoveBps
    let matched := min L S
    let transfer := mulDivFloor matched effBps BPS
    have hmPos : 0 < matched := by omega
    have heffLt : effBps < BPS := Nat.lt_of_le_of_lt (Nat.min_le_right _ _) hmax
    have htrLt : transfer < matched := mulDivFloor_lt_left matched effBps BPS hmPos heffLt
    by_cases hdir : p1 ≥ p0
    · simp only [hdir, ↓reduceIte]
      change 0 < L + transfer ∧ 0 < S - transfer
      omega
    · simp only [hdir, ↓reduceIte]
      change 0 < L - transfer ∧ 0 < S + transfer
      omega

/-- If either side is zero, `computeTickTransfer` is a strict no-op (zero empty-side theft). -/
theorem T2_tick_transfer_preserves_zero (L S p0 p1 leverageX maxTickMoveBps : Nat)
    (hz : L = 0 ∨ S = 0) :
    computeTickTransfer L S p0 p1 leverageX maxTickMoveBps = (L, S) := by
  unfold computeTickTransfer
  by_cases hp0 : p0 = 0
  · simp [hp0]
  · simp only [hp0, ↓reduceIte]
    have hm : min L S = 0 := by omega
    simp [hm, mulDivFloor_zero_left]

/-- If both sides are positive, skew funding strictly preserves positivity. -/
theorem T2b_skew_funding_preserves_pos (L S dt fundingSlope maxFundingBps : Nat)
    (hL : 0 < L) (hS : 0 < S) (hmax : maxFundingBps < BPS) :
    let (L', S') := computeSkewFunding L S dt fundingSlope maxFundingBps
    0 < L' ∧ 0 < S' := by
  unfold computeSkewFunding
  by_cases hskip : L = 0 ∨ S = 0 ∨ L = S
  · simp [hskip, hL, hS]
  · simp only [hskip, ↓reduceIte]
    let total := L + S
    let skewBps := mulDivFloor (natDiff L S) BPS total
    let rateBps := min (mulDivFloor (skewBps * dt) fundingSlope BPS) maxFundingBps
    have hrateLt : rateBps < BPS := Nat.lt_of_le_of_lt (Nat.min_le_right _ _) hmax
    by_cases hgt : L > S
    · simp only [hgt, ↓reduceIte]
      have hfLt : mulDivFloor L rateBps BPS < L := mulDivFloor_lt_left L rateBps BPS hL hrateLt
      change 0 < L - mulDivFloor L rateBps BPS ∧ 0 < S + mulDivFloor L rateBps BPS
      omega
    · simp only [hgt, ↓reduceIte]
      have hfLt : mulDivFloor S rateBps BPS < S := mulDivFloor_lt_left S rateBps BPS hS hrateLt
      change 0 < L + mulDivFloor S rateBps BPS ∧ 0 < S - mulDivFloor S rateBps BPS
      omega

/-- Combined tick + funding step preserves zero/positivity on each side. -/
theorem T2c_tick_step_preserves_zero_iff (L S p0 p1 leverageX maxTickMoveBps dt slope maxF : Nat)
    (hmaxT : maxTickMoveBps < BPS) (hmaxF : maxF < BPS) :
    let (l1, s1) := computeTickTransfer L S p0 p1 leverageX maxTickMoveBps
    let (l2, s2) := computeSkewFunding l1 s1 dt slope maxF
    (l2 = 0 ↔ L = 0) ∧ (s2 = 0 ↔ S = 0) := by
  cases htr : computeTickTransfer L S p0 p1 leverageX maxTickMoveBps with
  | mk l1 s1 =>
    cases hfn : computeSkewFunding l1 s1 dt slope maxF with
    | mk l2 s2 =>
      dsimp only
      rw [hfn]
      dsimp only
      by_cases hboth : 0 < L ∧ 0 < S
      · rcases hboth with ⟨hL, hS⟩
        have h1 := T2_tick_transfer_preserves_pos L S p0 p1 leverageX maxTickMoveBps
                     hL hS hmaxT
        rw [htr] at h1
        have h2 := T2b_skew_funding_preserves_pos l1 s1 dt slope maxF h1.1 h1.2 hmaxF
        rw [hfn] at h2
        rcases h2 with ⟨hl2, hs2⟩
        constructor <;> constructor <;> intro hz <;> omega
      · have hz : L = 0 ∨ S = 0 := by omega
        have h1 := T2_tick_transfer_preserves_zero L S p0 p1 leverageX maxTickMoveBps hz
        rw [htr] at h1
        injection h1 with hl1 hs1
        have hskip : l1 = 0 ∨ s1 = 0 ∨ l1 = s1 := by
          rcases hz with hL0 | hS0
          · exact Or.inl (by omega)
          · exact Or.inr (Or.inl (by omega))
        have h2 : computeSkewFunding l1 s1 dt slope maxF = (l1, s1) := by
          simp [computeSkewFunding, hskip]
        rw [hfn] at h2
        injection h2 with hl2 hs2
        rw [hl2, hs2, hl1, hs1]
        exact ⟨Iff.rfl, Iff.rfl⟩

/-- Exact side zero/positivity preservation across `applyTick`. -/
theorem T2c_applyTick_preserves_zero_iff (st st' : PoolState) (oracle : OracleState)
    (hinv : PoolInv st) (h : applyTick st oracle = some st') :
    (st'.long.balance = 0 ↔ st.long.balance = 0) ∧
    (st'.short.balance = 0 ↔ st.short.balance = 0) := by
  unfold applyTick at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · injection h with hst
          subst hst
          exact T2c_tick_step_preserves_zero_iff st.long.balance st.short.balance
            st.lastPrice oracle.ewma st.cfg.leverageX st.cfg.maxTickMoveBps
            (oracle.lastObsSlot - st.lastSlot) st.cfg.fundingSlopeBpsPerSlot st.cfg.maxFundingBps
            hinv.1.2.2.2.1 hinv.1.2.2.2.2.1

/-! ### T3: Share Non-Dilution & Global Vault Solvency Across Every Instruction -/

/-- Minting shares never dilutes existing shareholders (`newBal / newShares ≥ oldBal / oldShares`). -/
theorem T3b_mint_non_dilutive (depositUsdc poolBal totalShares feeBps minFirst minted newBal : Nat)
    (hsh : 0 < totalShares)
    (h : calcMintShares depositUsdc poolBal totalShares feeBps minFirst = some (minted, newBal)) :
    poolBal * (totalShares + minted) ≤ newBal * totalShares ∧
    newBal = poolBal + depositUsdc ∧
    0 < minted := by
  unfold calcMintShares at h
  dsimp only at h
  by_cases hnet : depositUsdc - mulDivCeil depositUsdc feeBps BPS = 0
  · simp [hnet] at h
  · have hsh0 : totalShares ≠ 0 := by omega
    simp only [hnet, hsh0, ↓reduceIte] at h
    by_cases hpb : poolBal = 0
    · simp [hpb] at h
    · simp only [hpb, ↓reduceIte] at h
      by_cases hm0 : mulDivFloor (depositUsdc - mulDivCeil depositUsdc feeBps BPS) totalShares poolBal = 0 ∨
                     mulDivFloor (depositUsdc - mulDivCeil depositUsdc feeBps BPS) totalShares poolBal > U64_MAX ∨
                     poolBal + depositUsdc > U64_MAX
      · simp [hm0] at h
      · simp only [hm0, ↓reduceIte] at h
        injection h with hpair
        have hmEq : mulDivFloor (depositUsdc - mulDivCeil depositUsdc feeBps BPS) totalShares poolBal = minted :=
          congrArg Prod.fst hpair
        have hbEq : poolBal + depositUsdc = newBal := congrArg Prod.snd hpair
        have hmul1 : minted * poolBal ≤ (depositUsdc - mulDivCeil depositUsdc feeBps BPS) * totalShares := by
          rw [← hmEq]
          exact mulDivFloor_mul_le (depositUsdc - mulDivCeil depositUsdc feeBps BPS) totalShares poolBal
        have hnetLe : depositUsdc - mulDivCeil depositUsdc feeBps BPS ≤ depositUsdc :=
          Nat.sub_le depositUsdc (mulDivCeil depositUsdc feeBps BPS)
        have hmul2 : (depositUsdc - mulDivCeil depositUsdc feeBps BPS) * totalShares ≤ depositUsdc * totalShares :=
          Nat.mul_le_mul_right totalShares hnetLe
        have hmul3 : poolBal * minted ≤ depositUsdc * totalShares := by
          rw [Nat.mul_comm poolBal minted]
          exact Nat.le_trans hmul1 hmul2
        have hdist1 : poolBal * (totalShares + minted) = poolBal * totalShares + poolBal * minted :=
          Nat.mul_add poolBal totalShares minted
        have hdist2 : (poolBal + depositUsdc) * totalShares =
                      poolBal * totalShares + depositUsdc * totalShares :=
          Nat.add_mul poolBal depositUsdc totalShares
        refine ⟨?_, hbEq.symm, by omega⟩
        rw [← hbEq, hdist1, hdist2]
        exact Nat.add_le_add_left hmul3 (poolBal * totalShares)

/-- Burning shares never dilutes remaining shareholders, bounds `payout ≤ poolBal`,
    and preserves strict positivity on partial burns (and exact 0 on full burn). -/
theorem T3c_burn_non_dilutive (burnShares poolBal totalShares feeBps payout newBal : Nat)
    (h : calcBurnShares burnShares poolBal totalShares feeBps = some (payout, newBal)) :
    payout + newBal = poolBal ∧
    poolBal * (totalShares - burnShares) ≤ newBal * totalShares ∧
    (totalShares - burnShares = 0 ↔ newBal = 0) := by
  unfold calcBurnShares at h
  by_cases hbad : burnShares = 0 ∨ totalShares = 0 ∨ burnShares > totalShares ∨ poolBal = 0
  · simp [hbad] at h
  · simp only [hbad, ↓reduceIte] at h
    by_cases hfull : burnShares = totalShares
    · simp only [hfull, ↓reduceIte] at h
      injection h with hpair
      have hpEq : poolBal = payout := congrArg Prod.fst hpair
      have hbEq : 0 = newBal := congrArg Prod.snd hpair
      subst hpEq; subst hbEq
      simp [hfull]
    · simp only [hfull, ↓reduceIte] at h
      injection h with hpair
      have hpEq : mulDivFloor burnShares poolBal totalShares -
                  mulDivCeil (mulDivFloor burnShares poolBal totalShares) feeBps BPS = payout :=
        congrArg Prod.fst hpair
      have hbEq : poolBal - (mulDivFloor burnShares poolBal totalShares -
                  mulDivCeil (mulDivFloor burnShares poolBal totalShares) feeBps BPS) = newBal :=
        congrArg Prod.snd hpair
      have hbEq2 : poolBal - payout = newBal := by rw [← hpEq]; exact hbEq
      have hltBurn : burnShares < totalShares := by omega
      have hpbPos : 0 < poolBal := by omega
      have hgrossLt : mulDivFloor burnShares poolBal totalShares < poolBal := by
        have hcomm : mulDivFloor burnShares poolBal totalShares =
                     mulDivFloor poolBal burnShares totalShares := by
          unfold mulDivFloor; rw [Nat.mul_comm]
        rw [hcomm]
        exact mulDivFloor_lt_left poolBal burnShares totalShares hpbPos hltBurn
      have hpLeGross : payout ≤ mulDivFloor burnShares poolBal totalShares := by
        rw [← hpEq]; exact Nat.sub_le _ _
      have hpLtBal : payout < poolBal := Nat.lt_of_le_of_lt hpLeGross hgrossLt
      have hsum : payout + newBal = poolBal := by omega
      have hmulP : payout * totalShares ≤ burnShares * poolBal := by
        have h1 : payout * totalShares ≤
                  mulDivFloor burnShares poolBal totalShares * totalShares :=
          Nat.mul_le_mul_right totalShares hpLeGross
        exact Nat.le_trans h1 (mulDivFloor_mul_le burnShares poolBal totalShares)
      have hsub1 : poolBal * (totalShares - burnShares) =
                   poolBal * totalShares - poolBal * burnShares :=
        Nat.mul_sub_left_distrib poolBal totalShares burnShares
      have hsub2 : (poolBal - payout) * totalShares =
                   poolBal * totalShares - payout * totalShares :=
        Nat.mul_sub_right_distrib poolBal payout totalShares
      have hnd : poolBal * (totalShares - burnShares) ≤ newBal * totalShares := by
        rw [← hbEq2, hsub1, hsub2, Nat.mul_comm poolBal burnShares]
        exact Nat.sub_le_sub_left hmulP (poolBal * totalShares)
      refine ⟨hsum, hnd, ?_⟩
      constructor <;> intro hz <;> omega

/-- `createPool` establishes `PoolInv` with zero TVL (`vaultUsdc = 0`). -/
theorem T3_createPool_establishes_inv (cfg : PoolConfig) (oracle : OracleState) (st : PoolState)
    (h : createPool cfg oracle = some st) :
    PoolInv st ∧ st.vaultUsdc = 0 := by
  unfold createPool at h
  split at h
  · rename_i hcond
    injection h with hst
    subst hst
    rcases hcond with ⟨hl1, hl5, hmt0, hmtB, hmfB, hfee, hmin, _, _, hewma⟩
    exact ⟨⟨⟨hl1, hl5, hmt0, hmtB, hmfB, hfee, hmin⟩, hewma, by simp, by simp, by simp⟩, rfl⟩
  · cases h

/-- `applyTick` preserves `PoolInv` and never modifies genesis `cfg`. -/
theorem T3_applyTick_preserves_inv (st st' : PoolState) (oracle : OracleState)
    (hinv : PoolInv st) (h : applyTick st oracle = some st') :
    PoolInv st' ∧ st'.cfg = st.cfg := by
  have hcons := T1c_applyTick_conserves_total st st' oracle hinv h
  have hzero := T2c_applyTick_preserves_zero_iff st st' oracle hinv h
  unfold applyTick at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · rename_i _ _ _ hewmaNe
          injection h with hst
          subst hst
          rcases hinv with ⟨hcfg, _, hLiff, hSiff, hsolv⟩
          refine ⟨⟨hcfg, by dsimp only; omega, ?_, ?_, ?_⟩, rfl⟩
          · exact hLiff.trans hzero.1.symm
          · exact hSiff.trans hzero.2.symm
          · dsimp only at hcons ⊢; omega

/-- `commitDeposit` preserves `PoolInv` and stamps `targetSeq = oracle.seq + 1`. -/
theorem T3_commitDeposit_preserves_inv (st st' : PoolState) (oracle : OracleState)
    (nowSlot owner id amount : Nat) (side : Side) (c : PendingCommit)
    (hinv : PoolInv st) (h : commitDeposit st oracle nowSlot owner id amount side = some (st', c)) :
    PoolInv st' ∧ st'.cfg = st.cfg ∧ c.targetSeq = oracle.seq + 1 := by
  unfold commitDeposit at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · injection h with hpair
          have hst : { st with pendingDeposits := st.pendingDeposits + amount,
                               vaultUsdc := st.vaultUsdc + amount } = st' :=
            congrArg Prod.fst hpair
          have hc : { id := id, owner := owner, side := side, isDeposit := true,
                      amount := amount, targetSeq := oracle.seq + 1, claimed := false } = c :=
            congrArg Prod.snd hpair
          subst hst; subst hc
          rcases hinv with ⟨hcfg, hp, hL, hS, hsolv⟩
          exact ⟨⟨hcfg, hp, hL, hS, by dsimp only; omega⟩, rfl, rfl⟩

/-- `claimDeposit` preserves `PoolInv`, enforces `st.lastSeq ≥ c.targetSeq`, and never alters `cfg`. -/
theorem T3_claimDeposit_preserves_inv (st st' : PoolState) (c : PendingCommit) (minted : Nat)
    (hinv : PoolInv st) (h : claimDeposit st c = some (st', minted)) :
    PoolInv st' ∧ st'.cfg = st.cfg ∧ c.targetSeq ≤ st.lastSeq ∧ 0 < minted := by
  unfold claimDeposit at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · split at h
          · cases h
          · rename_i _ _ _ hseq hpend
            cases hm : calcMintShares c.amount (getSide st c.side).balance (getSide st c.side).shares
                          st.cfg.mintBurnFeeBps st.cfg.minFirstDeposit with
            | none => simp [hm] at h
            | some res =>
              rcases res with ⟨m, newBal⟩
              simp only [hm] at h
              injection h with hpair
              have hst : { setSide st c.side { balance := newBal,
                                               shares := (getSide st c.side).shares + m } with
                           pendingDeposits := st.pendingDeposits - c.amount } = st' :=
                congrArg Prod.fst hpair
              have hmEq : m = minted := congrArg Prod.snd hpair
              subst hst; subst hmEq
              have hmProps : newBal = (getSide st c.side).balance + c.amount ∧ 0 < m ∧ 0 < newBal := by
                unfold calcMintShares at hm
                dsimp only at hm
                by_cases hnet : c.amount - mulDivCeil c.amount st.cfg.mintBurnFeeBps BPS = 0
                · simp [hnet] at hm
                · simp only [hnet, ↓reduceIte] at hm
                  by_cases hs0 : (getSide st c.side).shares = 0
                  · simp only [hs0, ↓reduceIte] at hm
                    split at hm
                    · rename_i hgen
                      injection hm with hp
                      have h1 := congrArg Prod.fst hp
                      have h2 := congrArg Prod.snd hp
                      dsimp only at h1 h2
                      exact ⟨by omega, by omega, by omega⟩
                    · cases hm
                  · simp only [hs0, ↓reduceIte] at hm
                    by_cases hb0 : (getSide st c.side).balance = 0
                    · simp [hb0] at hm
                    · simp only [hb0, ↓reduceIte] at hm
                      by_cases hm0 : mulDivFloor (c.amount - mulDivCeil c.amount st.cfg.mintBurnFeeBps BPS)
                                       (getSide st c.side).shares (getSide st c.side).balance = 0 ∨
                                     mulDivFloor (c.amount - mulDivCeil c.amount st.cfg.mintBurnFeeBps BPS)
                                       (getSide st c.side).shares (getSide st c.side).balance > U64_MAX ∨
                                     (getSide st c.side).balance + c.amount > U64_MAX
                      · simp [hm0] at hm
                      · simp only [hm0, ↓reduceIte] at hm
                        injection hm with hp
                        have h1 := congrArg Prod.fst hp
                        have h2 := congrArg Prod.snd hp
                        dsimp only at h1 h2
                        exact ⟨by omega, by omega, by omega⟩
              rcases hinv with ⟨hcfg, hprice, hL, hS, hsolv⟩
              cases hside : c.side <;> simp only [hside, getSide] at hmProps
              · refine ⟨⟨hcfg, hprice, ?_, hS, ?_⟩, ?_, by omega, hmProps.2.1⟩
                · dsimp only [setSide, getSide, hside]; constructor <;> intro hz <;> omega
                · dsimp only [setSide, getSide, hside]; omega
                · simp [setSide]
              · refine ⟨⟨hcfg, hprice, hL, ?_, ?_⟩, ?_, by omega, hmProps.2.1⟩
                · dsimp only [setSide, getSide, hside]; constructor <;> intro hz <;> omega
                · dsimp only [setSide, getSide, hside]; omega
                · simp [setSide]

/-- `cancelStaleDeposit` preserves `PoolInv` and returns 100% of `c.amount`. -/
theorem T3_cancelStaleDeposit_preserves_inv (st st' : PoolState) (oracle : OracleState)
    (nowSlot refund : Nat) (c : PendingCommit)
    (hinv : PoolInv st) (h : cancelStaleDeposit st oracle nowSlot c = some (st', refund)) :
    PoolInv st' ∧ st'.cfg = st.cfg ∧ refund = c.amount := by
  unfold cancelStaleDeposit at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · split at h
        · cases h
        · split at h
          · cases h
          · split at h
            · cases h
            · split at h
              · cases h
              · rename_i _ _ _ _ _ hpend hvault
                injection h with hpair
                have hst : { st with pendingDeposits := st.pendingDeposits - c.amount,
                                     vaultUsdc := st.vaultUsdc - c.amount } = st' :=
                  congrArg Prod.fst hpair
                have hr : c.amount = refund := congrArg Prod.snd hpair
                subst hst; subst hr
                rcases hinv with ⟨hcfg, hp, hL, hS, hsolv⟩
                exact ⟨⟨hcfg, hp, hL, hS, by dsimp only; omega⟩, rfl, rfl⟩

/-- `claimWithdraw` preserves `PoolInv`, enforces `st.lastSeq ≥ c.targetSeq`, and never alters `cfg`. -/
theorem T3_claimWithdraw_preserves_inv (st st' : PoolState) (c : PendingCommit) (payout : Nat)
    (hinv : PoolInv st) (h : claimWithdraw st c = some (st', payout)) :
    PoolInv st' ∧ st'.cfg = st.cfg ∧ c.targetSeq ≤ st.lastSeq := by
  unfold claimWithdraw at h
  split at h
  · cases h
  · split at h
    · cases h
    · split at h
      · cases h
      · rename_i _ _ hseq
        cases hb : calcBurnShares c.amount (getSide st c.side).balance (getSide st c.side).shares
                      st.cfg.mintBurnFeeBps with
        | none => simp [hb] at h
        | some res =>
          rcases res with ⟨p, newBal⟩
          simp only [hb] at h
          split at h
          · cases h
          · rename_i hvault
            injection h with hpair
            have hst : { setSide st c.side { balance := newBal,
                                             shares := (getSide st c.side).shares - c.amount } with
                         vaultUsdc := st.vaultUsdc - p } = st' :=
              congrArg Prod.fst hpair
            have hpEq : p = payout := congrArg Prod.snd hpair
            subst hst; subst hpEq
            have ⟨hsum, _, hiff⟩ := T3c_burn_non_dilutive c.amount (getSide st c.side).balance
                                     (getSide st c.side).shares st.cfg.mintBurnFeeBps p newBal hb
            rcases hinv with ⟨hcfg, hprice, hL, hS, hsolv⟩
            cases hside : c.side <;> simp only [hside, getSide] at hsum hiff
            · refine ⟨⟨hcfg, hprice, ?_, hS, ?_⟩, ?_, by omega⟩
              · simpa [hside, setSide, getSide] using hiff
              · dsimp only [setSide, getSide, hside]; omega
              · simp [setSide]
            · refine ⟨⟨hcfg, hprice, hL, ?_, ?_⟩, ?_, by omega⟩
              · simpa [hside, setSide, getSide] using hiff
              · dsimp only [setSide, getSide, hside]; omega
              · simp [setSide]

/-- `twapRedeem` preserves `PoolInv` and allows clean 0%-fee exit after feed sunset. -/
theorem T3_twapRedeem_preserves_inv (st st' : PoolState) (side : Side) (shares payout : Nat)
    (hinv : PoolInv st) (h : twapRedeem st side shares = some (st', payout)) :
    PoolInv st' ∧ st'.cfg = st.cfg := by
  unfold twapRedeem at h
  split at h
  · cases h
  · cases hb : calcBurnShares shares (getSide st side).balance (getSide st side).shares 0 with
    | none => simp [hb] at h
    | some res =>
      rcases res with ⟨p, newBal⟩
      simp only [hb] at h
      split at h
      · cases h
      · injection h with hpair
        have hst : { setSide st side { balance := newBal,
                                       shares := (getSide st side).shares - shares } with
                     vaultUsdc := st.vaultUsdc - p } = st' :=
          congrArg Prod.fst hpair
        have hpEq : p = payout := congrArg Prod.snd hpair
        subst hst; subst hpEq
        have ⟨hsum, _, hiff⟩ := T3c_burn_non_dilutive shares (getSide st side).balance
                                 (getSide st side).shares 0 p newBal hb
        rcases hinv with ⟨hcfg, hprice, hL, hS, hsolv⟩
        cases side <;> simp only [getSide] at hsum hiff
        · refine ⟨⟨hcfg, hprice, ?_, hS, ?_⟩, rfl⟩
          · simpa [setSide, getSide] using hiff
          · dsimp only [setSide, getSide]; omega
        · refine ⟨⟨hcfg, hprice, hL, ?_, ?_⟩, rfl⟩
          · simpa [setSide, getSide] using hiff
          · dsimp only [setSide, getSide]; omega

/-! ### T4: Front-Run Immunity -/

/-- No deposit committed at `oracle.seq` can ever be claimed while `st.lastSeq ≤ oracle.seq`. -/
theorem T4_deposit_frontrun_impossible (st st0 st' : PoolState) (oracle : OracleState)
    (nowSlot owner id amount : Nat) (side : Side) (c : PendingCommit)
    (hcom : commitDeposit st0 oracle nowSlot owner id amount side = some (st', c))
    (hpre : st.lastSeq ≤ oracle.seq) :
    claimDeposit st c = none := by
  have htarget : c.targetSeq = oracle.seq + 1 := by
    unfold commitDeposit at hcom
    split at hcom
    · cases hcom
    · split at hcom
      · cases hcom
      · split at hcom
        · cases hcom
        · split at hcom
          · cases hcom
          · injection hcom with hpair
            have hc := congrArg Prod.snd hpair
            dsimp only at hc
            rw [← hc]
  have hlt : st.lastSeq < c.targetSeq := by omega
  unfold claimDeposit
  by_cases h1 : st.settled = true
  · simp [h1]
  · by_cases h2 : c.claimed = true
    · simp [h1, h2]
    · by_cases h3 : c.isDeposit = false
      · simp [h1, h2, h3]
      · simp [h1, h2, h3, hlt]

/-- No withdrawal committed at `oracle.seq` can ever be claimed while `st.lastSeq ≤ oracle.seq`. -/
theorem T4b_withdraw_frontrun_impossible (st st0 : PoolState) (oracle : OracleState)
    (nowSlot owner id shares : Nat) (side : Side) (c : PendingCommit)
    (hcom : commitWithdraw st0 oracle nowSlot owner id shares side = some c)
    (hpre : st.lastSeq ≤ oracle.seq) :
    claimWithdraw st c = none := by
  have htarget : c.targetSeq = oracle.seq + 1 := by
    unfold commitWithdraw at hcom
    split at hcom
    · cases hcom
    · split at hcom
      · cases hcom
      · split at hcom
        · cases hcom
        · split at hcom
          · cases hcom
          · injection hcom with hc
            rw [← hc]
  have hlt : st.lastSeq < c.targetSeq := by omega
  unfold claimWithdraw
  by_cases h1 : c.claimed = true
  · simp [h1]
  · by_cases h2 : c.isDeposit = true
    · simp [h1, h2]
    · simp [h1, h2, hlt]

/-! ### T6: Unconditional Exit Liveness (Stale Cancel & Full TWAP Redemption) -/

/-- Whenever the oracle leaves `active` before `c.targetSeq` arrives, `cancelStaleDeposit`
    unconditionally succeeds and returns 100% of `c.amount`. -/
theorem T6_stale_deposit_exit_liveness (st : PoolState) (oracle : OracleState)
    (nowSlot : Nat) (c : PendingCommit)
    (hinv : PoolInv st)
    (hmatch : oracle.spec.marketId = st.cfg.oracleMarketId)
    (hunclaimed : c.claimed = false) (hisdep : c.isDeposit = true)
    (hnonact : effectiveStatus oracle nowSlot ≠ .active)
    (hpending : st.lastSeq < c.targetSeq)
    (hpendAmt : c.amount ≤ st.pendingDeposits) :
    ∃ st', cancelStaleDeposit st oracle nowSlot c = some (st', c.amount) := by
  have hvault : c.amount ≤ st.vaultUsdc := by
    have hsolv := hinv.2.2.2.2
    omega
  have h1 : ¬ (c.targetSeq ≤ st.lastSeq) := by omega
  have h2 : ¬ (st.pendingDeposits < c.amount) := by omega
  have h3 : ¬ (st.vaultUsdc < c.amount) := by omega
  have h4 : ¬ (oracle.spec.marketId ≠ st.cfg.oracleMarketId) := by omega
  refine ⟨{ st with pendingDeposits := st.pendingDeposits - c.amount,
                    vaultUsdc := st.vaultUsdc - c.amount }, ?_⟩
  simp [cancelStaleDeposit, hunclaimed, hisdep, h4, hnonact, h1, h2, h3]

/-- Once settled on TWAP, any valid share holder can exit permissionlessly at 0% fee,
    and redeeming all shares returns the entire side balance (0 trapped dust). -/
theorem T6b_twap_full_exit_liveness (st : PoolState) (side : Side)
    (hinv : PoolInv st) (hsettled : st.settled = true)
    (hshares : 0 < (getSide st side).shares) :
    ∃ st', twapRedeem st side (getSide st side).shares = some (st', (getSide st side).balance) ∧
           (getSide st' side).balance = 0 ∧
           (getSide st' side).shares = 0 := by
  rcases hinv with ⟨_, _, hL, hS, hsolv⟩
  have hbalPos : 0 < (getSide st side).balance := by
    cases side <;> simp only [getSide] at hshares ⊢
    · cases hzb : st.long.balance with
      | zero => have hsh0 := hL.2 hzb; omega
      | succ _ => exact Nat.succ_pos _
    · cases hzb : st.short.balance with
      | zero => have hsh0 := hS.2 hzb; omega
      | succ _ => exact Nat.succ_pos _
  have hvaultLe : (getSide st side).balance ≤ st.vaultUsdc := by
    cases side <;> simp only [getSide] <;> omega
  have hshNe : (getSide st side).shares ≠ 0 := by omega
  have hbalNe : (getSide st side).balance ≠ 0 := by omega
  have hburn : calcBurnShares (getSide st side).shares (getSide st side).balance
                 (getSide st side).shares 0 = some ((getSide st side).balance, 0) := by
    unfold calcBurnShares
    simp [hshNe, hbalNe]
  have hnotVaultLt : ¬ (st.vaultUsdc < (getSide st side).balance) := by omega
  refine ⟨{ setSide st side { balance := 0, shares := 0 } with
            vaultUsdc := st.vaultUsdc - (getSide st side).balance }, ?_, ?_, ?_⟩
  · unfold twapRedeem
    simp only [hsettled, Bool.not_true, Bool.false_eq_true, ↓reduceIte, hburn, hnotVaultLt]
    simp
  · cases side <;> rfl
  · cases side <;> rfl

/-! ### T7: Balanced-Pool Exact Leverage & MM Skew-Funding Alignment -/

/-- When balanced (`L = S`), both sides experience the exact full leveraged transfer
    `⌊L · effBps / BPS⌋` and zero skew funding. -/
theorem T7_balanced_exact_leverage (L p0 p1 leverageX maxTickMoveBps dt slope maxF : Nat)
    (hp0 : p0 ≠ 0) :
    let effBps := min (mulDivFloor (natDiff p1 p0) BPS p0 * leverageX) maxTickMoveBps
    let tr := mulDivFloor L effBps BPS
    computeTickTransfer L L p0 p1 leverageX maxTickMoveBps =
      (if p1 ≥ p0 then (L + tr, L - tr) else (L - tr, L + tr)) ∧
    computeSkewFunding L L dt slope maxF = (L, L) := by
  constructor
  · unfold computeTickTransfer
    simp [hp0]
  · unfold computeSkewFunding
    simp

/-- When Longs outweigh Shorts (`L > S > 0`), skew funding strictly transfers value
    from Long → Short (directly paying permissionless MM bots & hedgers on the light side). -/
theorem T7b_skew_funding_pays_minority (L S dt slope maxF : Nat)
    (hS : 0 < S) (hgt : L > S) (hmax : maxF ≤ BPS) :
    let (L', S') := computeSkewFunding L S dt slope maxF
    L' ≤ L ∧ S ≤ S' ∧ L' + S' = L + S := by
  have hcons := T1b_skew_funding_conserves_total L S dt slope maxF hmax
  unfold computeSkewFunding at hcons ⊢
  have hskip : ¬ (L = 0 ∨ S = 0 ∨ L = S) := by omega
  simp only [hskip, hgt, ↓reduceIte] at hcons ⊢
  omega

/-! ### T5: Zero-Admin Multi-Step Trace Invariance -/

/-- All state-mutating instructions on a `pl-pools` market (100% permissionless, zero admin). -/
inductive PoolAction where
  | applyTick (oracle : OracleState)
  | commitDeposit (oracle : OracleState) (nowSlot owner id amount : Nat) (side : Side)
  | claimDeposit (c : PendingCommit)
  | cancelStaleDeposit (oracle : OracleState) (nowSlot : Nat) (c : PendingCommit)
  | claimWithdraw (c : PendingCommit)
  | twapRedeem (side : Side) (shares : Nat)
  deriving DecidableEq, Repr

/-- Single state transition step on a pool. -/
def stepPool (st : PoolState) (act : PoolAction) : Option PoolState :=
  match act with
  | .applyTick oracle => applyTick st oracle
  | .commitDeposit oracle nowSlot owner id amount side =>
      (commitDeposit st oracle nowSlot owner id amount side).map Prod.fst
  | .claimDeposit c => (claimDeposit st c).map Prod.fst
  | .cancelStaleDeposit oracle nowSlot c => (cancelStaleDeposit st oracle nowSlot c).map Prod.fst
  | .claimWithdraw c => (claimWithdraw st c).map Prod.fst
  | .twapRedeem side shares => (twapRedeem st side shares).map Prod.fst

/-- Execution of an arbitrary sequence of permissionless pool transactions. -/
def runPool (st : PoolState) : List PoolAction → Option PoolState
  | [] => some st
  | a :: rest =>
    match stepPool st a with
    | none => none
    | some st' => runPool st' rest

/-- Across ANY arbitrary sequence of pool transactions, global vault solvency (`PoolInv`) holds
    and the immutable genesis `cfg` can never be modified. -/
theorem T5_runPool_preserves_inv_and_cfg (st st' : PoolState) (acts : List PoolAction)
    (hinv : PoolInv st) (h : runPool st acts = some st') :
    PoolInv st' ∧ st'.cfg = st.cfg := by
  induction acts generalizing st with
  | nil =>
    simp [runPool] at h
    subst h
    exact ⟨hinv, rfl⟩
  | cons a rest ih =>
    simp only [runPool] at h
    cases hstep : stepPool st a with
    | none => simp [hstep] at h
    | some mid =>
      simp only [hstep] at h
      have hmid : PoolInv mid ∧ mid.cfg = st.cfg := by
        cases a with
        | applyTick oracle =>
          exact T3_applyTick_preserves_inv st mid oracle hinv hstep
        | commitDeposit oracle nowSlot owner id amount side =>
          simp only [stepPool, Option.map_eq_some_iff] at hstep
          rcases hstep with ⟨⟨s, c⟩, hcom, hfst⟩
          dsimp only at hfst; subst hfst
          have ⟨hi, hc, _⟩ := T3_commitDeposit_preserves_inv st s oracle nowSlot owner id amount side c hinv hcom
          exact ⟨hi, hc⟩
        | claimDeposit c =>
          simp only [stepPool, Option.map_eq_some_iff] at hstep
          rcases hstep with ⟨⟨s, m⟩, hcl, hfst⟩
          dsimp only at hfst; subst hfst
          have ⟨hi, hc, _, _⟩ := T3_claimDeposit_preserves_inv st s c m hinv hcl
          exact ⟨hi, hc⟩
        | cancelStaleDeposit oracle nowSlot c =>
          simp only [stepPool, Option.map_eq_some_iff] at hstep
          rcases hstep with ⟨⟨s, r⟩, hcan, hfst⟩
          dsimp only at hfst; subst hfst
          have ⟨hi, hc, _⟩ := T3_cancelStaleDeposit_preserves_inv st s oracle nowSlot r c hinv hcan
          exact ⟨hi, hc⟩
        | claimWithdraw c =>
          simp only [stepPool, Option.map_eq_some_iff] at hstep
          rcases hstep with ⟨⟨s, p⟩, hcw, hfst⟩
          dsimp only at hfst; subst hfst
          have ⟨hi, hc, _⟩ := T3_claimWithdraw_preserves_inv st s c p hinv hcw
          exact ⟨hi, hc⟩
        | twapRedeem side shares =>
          simp only [stepPool, Option.map_eq_some_iff] at hstep
          rcases hstep with ⟨⟨s, p⟩, htr, hfst⟩
          dsimp only at hfst; subst hfst
          exact T3_twapRedeem_preserves_inv st s side shares p hinv htr
      have ⟨hfin, hcfg⟩ := ih mid hmid.1 h
      exact ⟨hfin, hcfg.trans hmid.2⟩

end Pokeliquid.Pool
