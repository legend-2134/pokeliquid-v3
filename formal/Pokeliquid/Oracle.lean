import Pokeliquid.Prelude

/-!
# Pokeliquid v3 — `pl-oracle` Formal Specification & Proofs

Zero-admin, permissionless zkTLS oracle with:
- Immutable per-market genesis feed specification (`OracleSpec`);
- Minimum slot spacing (`minObsSlots ≥ 5`) preventing single-slot manipulation;
- Hard per-observation step clamp (`maxStepBps < 10_000`) + adaptive EWMA smoothing;
- Exact cumulative TWAP tracking and deterministic, permissionless feed-death sunset
  (`Active → StaleReduceOnly → SettledTwap`).
-/

namespace Pokeliquid.Oracle

/-- Lifecycle state of an oracle feed, determined purely by slot elapsed time. -/
inductive FeedStatus where
  | active
  | staleReduceOnly
  | settledTwap
  deriving DecidableEq, Repr

/-- Immutable genesis configuration bound at permissionless market creation. -/
structure OracleSpec where
  marketId        : Nat
  minObsSlots     : Nat
  maxStepBps      : Nat
  ewmaAlphaBps    : Nat
  staleSlots      : Nat
  twapSettleSlots : Nat
  deriving DecidableEq, Repr

/-- Genesis validity predicate enforced on `CreateMarketOracle`. -/
def ValidSpec (s : OracleSpec) : Prop :=
  5 ≤ s.minObsSlots ∧
  0 < s.maxStepBps ∧
  s.maxStepBps < BPS ∧
  0 < s.ewmaAlphaBps ∧
  s.ewmaAlphaBps ≤ BPS ∧
  0 < s.staleSlots ∧
  s.staleSlots < s.twapSettleSlots

/-- On-chain state of a `MarketOracle` PDA. -/
structure OracleState where
  spec         : OracleSpec
  seq          : Nat
  ewma         : Nat
  lastObsSlot  : Nat
  twapNum      : Nat
  twapDen      : Nat
  settled      : Bool
  settledPrice : Nat
  deriving DecidableEq, Repr

/-- Core invariant maintained across every reachable oracle state. -/
def OracleInv (st : OracleState) : Prop :=
  ValidSpec st.spec ∧
  0 < st.ewma ∧
  0 < st.twapDen ∧
  st.twapDen ≤ st.twapNum ∧
  (st.settled = true → 0 < st.settledPrice ∧ st.ewma = st.settledPrice)

/-- Verified zkTLS attestation payload (after `alt_bn128` Groth16 check against WebPKI roots). -/
structure ZkTlsAttestation where
  marketId   : Nat
  rawPrice   : Nat
  proofValid : Bool
  deriving DecidableEq, Repr

/-- Permissionless market-oracle initialization. -/
def initOracle (spec : OracleSpec) (initPrice initSlot : Nat) : Option OracleState :=
  if 5 ≤ spec.minObsSlots ∧
     0 < spec.maxStepBps ∧ spec.maxStepBps < BPS ∧
     0 < spec.ewmaAlphaBps ∧ spec.ewmaAlphaBps ≤ BPS ∧
     0 < spec.staleSlots ∧ spec.staleSlots < spec.twapSettleSlots ∧
     0 < initPrice then
    some {
      spec := spec
      seq := 1
      ewma := initPrice
      lastObsSlot := initSlot
      twapNum := initPrice
      twapDen := 1
      settled := false
      settledPrice := 0
    }
  else
    none

/-- Pure deterministic feed status at `nowSlot`. -/
def effectiveStatus (st : OracleState) (nowSlot : Nat) : FeedStatus :=
  if st.settled then .settledTwap
  else if nowSlot ≥ st.lastObsSlot + st.spec.twapSettleSlots then .settledTwap
  else if nowSlot ≥ st.lastObsSlot + st.spec.staleSlots then .staleReduceOnly
  else .active

/-- Hard step clamp: restricts `raw` to `[prev - maxDelta, prev + maxDelta]`. -/
def clampStep (prev raw maxStepBps : Nat) : Nat :=
  let maxDelta := mulDivFloor prev maxStepBps BPS
  if raw ≥ prev then
    min raw (prev + maxDelta)
  else
    max raw (prev - maxDelta)

/-- Exact integer EWMA step toward a clamped observation. -/
def stepEwma (prev clamped alphaBps : Nat) : Nat :=
  if clamped ≥ prev then
    prev + mulDivFloor (clamped - prev) alphaBps BPS
  else
    prev - mulDivFloor (prev - clamped) alphaBps BPS

/-- Permissionless zkTLS price update. -/
def updateOracle (st : OracleState) (nowSlot : Nat) (att : ZkTlsAttestation) : Option OracleState :=
  if st.settled then none
  else if !att.proofValid then none
  else if att.marketId ≠ st.spec.marketId then none
  else if att.rawPrice = 0 then none
  else if nowSlot < st.lastObsSlot + st.spec.minObsSlots then none
  else if nowSlot ≥ st.lastObsSlot + st.spec.twapSettleSlots then none
  else
    let clamped  := clampStep st.ewma att.rawPrice st.spec.maxStepBps
    let nextEwma := stepEwma st.ewma clamped st.spec.ewmaAlphaBps
    let dt       := nowSlot - st.lastObsSlot
    some {
      spec := st.spec
      seq := st.seq + 1
      ewma := nextEwma
      lastObsSlot := nowSlot
      twapNum := st.twapNum + st.ewma * dt
      twapDen := st.twapDen + dt
      settled := false
      settledPrice := 0
    }

/-- Permissionless feed-death TWAP settlement once `twapSettleSlots` elapses without updates. -/
def settleOracleTwap (st : OracleState) (nowSlot : Nat) : Option OracleState :=
  if st.settled then none
  else if nowSlot < st.lastObsSlot + st.spec.twapSettleSlots then none
  else
    let twap := st.twapNum / st.twapDen
    some {
      spec := st.spec
      seq := st.seq + 1
      ewma := twap
      lastObsSlot := nowSlot
      twapNum := st.twapNum
      twapDen := st.twapDen
      settled := true
      settledPrice := twap
    }

/-- All permissionless oracle actions. -/
inductive OracleAction where
  | update (nowSlot : Nat) (att : ZkTlsAttestation)
  | settleTwap (nowSlot : Nat)
  deriving DecidableEq, Repr

/-- Single transition step. -/
def stepOracle (st : OracleState) (act : OracleAction) : Option OracleState :=
  match act with
  | .update nowSlot att => updateOracle st nowSlot att
  | .settleTwap nowSlot => settleOracleTwap st nowSlot

/-- Multi-step execution of an arbitrary action sequence. -/
def runOracle (st : OracleState) : List OracleAction → Option OracleState
  | [] => some st
  | a :: rest =>
    match stepOracle st a with
    | none => none
    | some st' => runOracle st' rest

/-! ### Helper arithmetic bounds for `clampStep` and `stepEwma` -/

theorem clampStep_diff_le (prev raw maxStepBps : Nat) :
    natDiff (clampStep prev raw maxStepBps) prev ≤ mulDivFloor prev maxStepBps BPS := by
  unfold clampStep natDiff
  dsimp only
  split
  · split <;> omega
  · split <;> omega

theorem clampStep_pos (prev raw maxStepBps : Nat) (hp : 0 < prev) (hb : maxStepBps < BPS) :
    0 < clampStep prev raw maxStepBps := by
  have hlt : mulDivFloor prev maxStepBps BPS < prev := mulDivFloor_lt_left prev maxStepBps BPS hp hb
  unfold clampStep
  dsimp only
  split <;> omega

theorem stepEwma_diff_le (prev clamped alphaBps : Nat) (ha : alphaBps ≤ BPS) :
    natDiff (stepEwma prev clamped alphaBps) prev ≤ natDiff clamped prev := by
  unfold stepEwma natDiff
  by_cases h : clamped ≥ prev
  · simp only [h, ↓reduceIte]
    have hle : mulDivFloor (clamped - prev) alphaBps BPS ≤ clamped - prev :=
      mulDivFloor_le_left (clamped - prev) alphaBps BPS ha bps_pos
    split <;> omega
  · simp only [h, ↓reduceIte]
    have hle : mulDivFloor (prev - clamped) alphaBps BPS ≤ prev - clamped :=
      mulDivFloor_le_left (prev - clamped) alphaBps BPS ha bps_pos
    split <;> omega

theorem stepEwma_pos (prev clamped alphaBps : Nat)
    (hp : 0 < prev) (hc : 0 < clamped) (ha : alphaBps ≤ BPS) :
    0 < stepEwma prev clamped alphaBps := by
  unfold stepEwma
  by_cases h : clamped ≥ prev
  · simp only [h, ↓reduceIte]
    omega
  · simp only [h, ↓reduceIte]
    have hle : mulDivFloor (prev - clamped) alphaBps BPS ≤ prev - clamped :=
      mulDivFloor_le_left (prev - clamped) alphaBps BPS ha bps_pos
    omega

/-! ### Core Oracle Theorems -/

/-- Genesis initialization always establishes `OracleInv`. -/
theorem initOracle_establishes_inv (spec : OracleSpec) (initPrice initSlot : Nat)
    (st : OracleState) (h : initOracle spec initPrice initSlot = some st) :
    OracleInv st := by
  unfold initOracle at h
  split at h
  · rename_i hcond
    injection h with hst
    subst hst
    rcases hcond with ⟨hmin, hstep0, hstepB, ha0, haB, hst0, hstT, hp0⟩
    refine ⟨⟨hmin, hstep0, hstepB, ha0, haB, hst0, hstT⟩, hp0, ?_, ?_, ?_⟩
    · dsimp only; omega
    · dsimp only; omega
    · intro hfalse; cases hfalse
  · cases h

/-- Single-slot / flash-spike immunity: updates before `minObsSlots` are always rejected. -/
theorem oracle_min_slot_spacing_enforced (st : OracleState) (nowSlot : Nat)
    (att : ZkTlsAttestation) (hslot : nowSlot < st.lastObsSlot + st.spec.minObsSlots) :
    updateOracle st nowSlot att = none := by
  unfold updateOracle
  by_cases h1 : st.settled = true
  · simp [h1]
  · by_cases h2 : att.proofValid = false
    · simp [h1, h2]
    · by_cases h3 : att.marketId ≠ st.spec.marketId
      · simp [h1, h2, h3]
      · by_cases h4 : att.rawPrice = 0
        · simp [h1, h2, h3, h4]
        · simp [h1, h2, h3, h4, hslot]

/-- Unverified zkTLS proofs or wrong market IDs are always rejected. -/
theorem oracle_requires_valid_zktls (st st' : OracleState) (nowSlot : Nat)
    (att : ZkTlsAttestation) (h : updateOracle st nowSlot att = some st') :
    att.proofValid = true ∧ att.marketId = st.spec.marketId ∧ 0 < att.rawPrice := by
  unfold updateOracle at h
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
            · rename_i _ hnotvalid hnotneq hnotzero _ _
              have hv : att.proofValid = true := by
                cases hp : att.proofValid <;> simp_all
              have hm : att.marketId = st.spec.marketId := Classical.byContradiction hnotneq
              have hr : 0 < att.rawPrice := by omega
              exact ⟨hv, hm, hr⟩

/-- Every accepted oracle price update strictly obeys the per-step BPS bound. -/
theorem oracle_step_bounded (st st' : OracleState) (nowSlot : Nat)
    (att : ZkTlsAttestation) (hinv : OracleInv st)
    (h : updateOracle st nowSlot att = some st') :
    natDiff st'.ewma st.ewma * BPS ≤ st.ewma * st.spec.maxStepBps ∧
    st'.seq = st.seq + 1 ∧
    st'.lastObsSlot ≥ st.lastObsSlot + st.spec.minObsSlots := by
  unfold updateOracle at h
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
            · rename_i _ _ _ _ hslot _
              injection h with hst
              subst hst
              have hha : st.spec.ewmaAlphaBps ≤ BPS := hinv.1.2.2.2.2.1
              have h1 : natDiff (stepEwma st.ewma (clampStep st.ewma att.rawPrice st.spec.maxStepBps)
                          st.spec.ewmaAlphaBps) st.ewma
                        ≤ natDiff (clampStep st.ewma att.rawPrice st.spec.maxStepBps) st.ewma :=
                stepEwma_diff_le st.ewma _ st.spec.ewmaAlphaBps hha
              have h2 : natDiff (clampStep st.ewma att.rawPrice st.spec.maxStepBps) st.ewma
                        ≤ mulDivFloor st.ewma st.spec.maxStepBps BPS :=
                clampStep_diff_le st.ewma att.rawPrice st.spec.maxStepBps
              have h3 : mulDivFloor st.ewma st.spec.maxStepBps BPS * BPS
                        ≤ st.ewma * st.spec.maxStepBps :=
                mulDivFloor_mul_le st.ewma st.spec.maxStepBps BPS
              have hmul : natDiff (stepEwma st.ewma (clampStep st.ewma att.rawPrice st.spec.maxStepBps)
                            st.spec.ewmaAlphaBps) st.ewma * BPS
                          ≤ mulDivFloor st.ewma st.spec.maxStepBps BPS * BPS :=
                Nat.mul_le_mul_right BPS (Nat.le_trans h1 h2)
              exact ⟨Nat.le_trans hmul h3, rfl, by dsimp only; omega⟩

/-- `updateOracle` preserves `OracleInv` (strict positivity, TWAP lower bound, immutable spec). -/
theorem updateOracle_preserves_inv (st st' : OracleState) (nowSlot : Nat)
    (att : ZkTlsAttestation) (hinv : OracleInv st)
    (h : updateOracle st nowSlot att = some st') :
    OracleInv st' ∧ st'.spec = st.spec := by
  unfold updateOracle at h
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
            · injection h with hst
              subst hst
              rcases hinv with ⟨hspec, hewma, hden, hnum, _⟩
              have hclPos : 0 < clampStep st.ewma att.rawPrice st.spec.maxStepBps :=
                clampStep_pos st.ewma att.rawPrice st.spec.maxStepBps hewma hspec.2.2.1
              have hnextPos : 0 < stepEwma st.ewma (clampStep st.ewma att.rawPrice st.spec.maxStepBps)
                                    st.spec.ewmaAlphaBps :=
                stepEwma_pos st.ewma _ st.spec.ewmaAlphaBps hewma hclPos hspec.2.2.2.2.1
              have hdt_ge : nowSlot - st.lastObsSlot ≤ st.ewma * (nowSlot - st.lastObsSlot) := by
                have h1 : 1 * (nowSlot - st.lastObsSlot) ≤ st.ewma * (nowSlot - st.lastObsSlot) :=
                  Nat.mul_le_mul_right (nowSlot - st.lastObsSlot) hewma
                simpa using h1
              refine ⟨⟨hspec, hnextPos, ?_, ?_, ?_⟩, rfl⟩
              · dsimp only; omega
              · dsimp only; omega
              · intro hfalse; cases hfalse

/-- `settleOracleTwap` preserves `OracleInv` and permanently locks `settled = true`. -/
theorem settleOracleTwap_preserves_inv (st st' : OracleState) (nowSlot : Nat)
    (hinv : OracleInv st) (h : settleOracleTwap st nowSlot = some st') :
    OracleInv st' ∧ st'.spec = st.spec ∧ st'.settled = true ∧ 0 < st'.settledPrice := by
  unfold settleOracleTwap at h
  split at h
  · cases h
  · split at h
    · cases h
    · injection h with hst
      subst hst
      rcases hinv with ⟨hspec, _, hden, hnum, _⟩
      have htwapPos : 0 < st.twapNum / st.twapDen := by
        have h1 : 1 ≤ st.twapNum / st.twapDen := (Nat.le_div_iff_mul_le hden).2 (by omega)
        omega
      refine ⟨⟨hspec, htwapPos, hden, hnum, ?_⟩, rfl, rfl, htwapPos⟩
      intro _
      exact ⟨htwapPos, rfl⟩

/-- Once settled, no further price updates or re-settlements are ever accepted. -/
theorem oracle_settled_is_terminal (st : OracleState) (act : OracleAction)
    (hs : st.settled = true) :
    stepOracle st act = none := by
  cases act with
  | update nowSlot att =>
    simp [stepOracle, updateOracle, hs]
  | settleTwap nowSlot =>
    simp [stepOracle, settleOracleTwap, hs]

/-- Permissionless feed-death liveness: if unsettled and `twapSettleSlots` elapsed, TWAP settlement succeeds. -/
theorem oracle_stale_deterministic_sunset (st : OracleState) (nowSlot : Nat)
    (hinv : OracleInv st) (hunsettled : st.settled = false)
    (helapsed : nowSlot ≥ st.lastObsSlot + st.spec.twapSettleSlots) :
    ∃ st', settleOracleTwap st nowSlot = some st' ∧
           st'.settled = true ∧
           0 < st'.settledPrice ∧
           effectiveStatus st' nowSlot = .settledTwap := by
  have hnotlt : ¬ (nowSlot < st.lastObsSlot + st.spec.twapSettleSlots) := by omega
  refine ⟨{
    spec := st.spec
    seq := st.seq + 1
    ewma := st.twapNum / st.twapDen
    lastObsSlot := nowSlot
    twapNum := st.twapNum
    twapDen := st.twapDen
    settled := true
    settledPrice := st.twapNum / st.twapDen
  }, ?_, rfl, ?_, rfl⟩
  · simp [settleOracleTwap, hunsettled, hnotlt]
  · dsimp only
    have hden := hinv.2.2.1
    have hnum := hinv.2.2.2.1
    have h1 : 1 ≤ st.twapNum / st.twapDen := (Nat.le_div_iff_mul_le hden).2 (by omega)
    omega

/-- Multi-step invariant: over ANY arbitrary sequence of actions, `OracleInv` holds,
    genesis `spec` is immutable, and `seq` is monotonically non-decreasing. -/
theorem oracle_run_preserves_inv (st st' : OracleState) (acts : List OracleAction)
    (hinv : OracleInv st) (h : runOracle st acts = some st') :
    OracleInv st' ∧ st'.spec = st.spec ∧ st.seq ≤ st'.seq := by
  induction acts generalizing st with
  | nil =>
    simp [runOracle] at h
    subst h
    exact ⟨hinv, rfl, Nat.le_refl _⟩
  | cons a rest ih =>
    simp only [runOracle] at h
    cases hstep : stepOracle st a with
    | none => simp [hstep] at h
    | some mid =>
      simp only [hstep] at h
      have hmid : OracleInv mid ∧ mid.spec = st.spec ∧ st.seq ≤ mid.seq := by
        cases a with
        | update nowSlot att =>
          have ⟨hi, hs⟩ := updateOracle_preserves_inv st mid nowSlot att hinv hstep
          have ⟨_, hseq, _⟩ := oracle_step_bounded st mid nowSlot att hinv hstep
          exact ⟨hi, hs, by omega⟩
        | settleTwap nowSlot =>
          have ⟨hi, hs, _, _⟩ := settleOracleTwap_preserves_inv st mid nowSlot hinv hstep
          have hseq : mid.seq = st.seq + 1 := by
            simp only [stepOracle] at hstep
            unfold settleOracleTwap at hstep
            split at hstep
            · cases hstep
            · split at hstep
              · cases hstep
              · injection hstep with hEq
                subst hEq
                rfl
          exact ⟨hi, hs, by omega⟩
      have ⟨hfin, hspec, hseq⟩ := ih mid hmid.1 h
      exact ⟨hfin, hspec.trans hmid.2.1, Nat.le_trans hmid.2.2 hseq⟩

end Pokeliquid.Oracle
