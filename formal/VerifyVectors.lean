import Pokeliquid

open Pokeliquid
open Pokeliquid.Oracle
open Pokeliquid.Pool

/-!
Boundary vector emitter for Lean-vs-Rust differential testing (`formal/diff`).
Emits deterministic lines comparing the proven Lean 4 specifications against the
verbatim pure arithmetic extracted from `programs/pl-oracle/src/lib.rs` and
`programs/pl-pools/src/lib.rs`.
-/

def main : IO Unit := do
  -- 1. Oracle clampStep + stepEwma
  let prevs := [1, 2, 10, 999, 10000, 1000000, 290730000, 1000000000000]
  let raws  := [0, 1, 5, 900, 10000, 11000, 500000, 290730000, 350000000, 999999999999, 5000000000000]
  let steps := [1, 100, 500, 1000, 2000, 9999]
  let alphas := [1, 100, 1000, 3000, 5000, 10000]
  for p in prevs do
    for r in raws do
      for s in steps do
        let cl := clampStep p r s
        for a in alphas do
          let ew := stepEwma p cl a
          IO.println s!"ORACLE_EWMA {p} {r} {s} {a} {cl} {ew}"

  -- 2. Oracle updateOracle + settleOracleTwap
  let slots := [100, 104, 105, 110, 199, 200, 250]
  let settleds := [false, true]
  for setl in settleds do
    for sl in slots do
      for raw in [0, 1, 1000000, 2500000, 90000000] do
        let st : OracleState := {
          spec := {
            marketId := 42
            minObsSlots := 5
            maxStepBps := 1000
            ewmaAlphaBps := 3000
            staleSlots := 50
            twapSettleSlots := 100
          }
          seq := 7
          ewma := 1000000
          lastObsSlot := 100
          twapNum := 50000000
          twapDen := 50
          settled := setl
          settledPrice := if setl then 1000000 else 0
        }
        let att : ZkTlsAttestation := { marketId := 42, rawPrice := raw, proofValid := true }
        let sFlag := if setl then 1 else 0
        match updateOracle st sl att with
        | none => IO.println s!"ORACLE_UPD {sFlag} {sl} {raw} ERR"
        | some st' =>
          IO.println s!"ORACLE_UPD {sFlag} {sl} {raw} OK {st'.seq} {st'.ewma} {st'.twapNum} {st'.twapDen}"
      let st : OracleState := {
        spec := {
          marketId := 42
          minObsSlots := 5
          maxStepBps := 1000
          ewmaAlphaBps := 3000
          staleSlots := 50
          twapSettleSlots := 100
        }
        seq := 7
        ewma := 1000000
        lastObsSlot := 100
        twapNum := 50000077
        twapDen := 50
        settled := setl
        settledPrice := if setl then 1000000 else 0
      }
      let sFlag := if setl then 1 else 0
      match settleOracleTwap st sl with
      | none => IO.println s!"ORACLE_TWAP {sFlag} {sl} ERR"
      | some st' => IO.println s!"ORACLE_TWAP {sFlag} {sl} OK {st'.seq} {st'.settledPrice}"

  -- 3. Pool computeTickTransfer
  let bals := [0, 1, 2, 100, 9999, 1000000, 50000000, 1000000000000]
  let p0s  := [0, 1, 1000000, 290730000]
  let p1s  := [1, 500000, 950000, 1000000, 1050000, 2000000, 350000000]
  let levs := [1, 3, 5]
  let caps := [100, 5000, 9999]
  for l in bals do
    for s in bals do
      for p0 in p0s do
        for p1 in p1s do
          for lev in levs do
            for cap in caps do
              let (nl, ns) := computeTickTransfer l s p0 p1 lev cap
              IO.println s!"POOL_TICK {l} {s} {p0} {p1} {lev} {cap} {nl} {ns}"

  -- 4. Pool computeSkewFunding
  let dts    := [0, 1, 10, 100, 10000, 1000000]
  let slopes := [0, 1, 5, 50, 1000]
  let fcaps  := [0, 100, 500, 9999]
  for l in bals do
    for s in bals do
      for dt in dts do
        for sl in slopes do
          for fc in fcaps do
            let (nl, ns) := computeSkewFunding l s dt sl fc
            IO.println s!"POOL_FUND {l} {s} {dt} {sl} {fc} {nl} {ns}"

  -- 5. Pool calcMintShares
  let deps   := [0, 1, 10, 999, 1000, 1001, 10000, 1000000, 500000000000]
  let pbals  := [0, 1, 1000, 1000000, 500000000000]
  let tshs   := [0, 1, 1000, 999999, 1000000, 250000000000]
  let fees   := [0, 1, 20, 200]
  for dep in deps do
    for pb in pbals do
      for ts in tshs do
        for fee in fees do
          match calcMintShares dep pb ts fee 1000 with
          | none => IO.println s!"POOL_MINT {dep} {pb} {ts} {fee} 1000 ERR"
          | some (m, nb) => IO.println s!"POOL_MINT {dep} {pb} {ts} {fee} 1000 OK {m} {nb}"

  -- 6. Pool calcBurnShares
  let burns := [0, 1, 2, 500, 999, 1000, 1001, 500000, 1000000, 250000000000]
  for br in burns do
    for pb in pbals do
      for ts in tshs do
        for fee in fees do
          match calcBurnShares br pb ts fee with
          | none => IO.println s!"POOL_BURN {br} {pb} {ts} {fee} ERR"
          | some (pay, nb) => IO.println s!"POOL_BURN {br} {pb} {ts} {fee} OK {pay} {nb}"
