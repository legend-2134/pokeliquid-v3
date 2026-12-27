/-!
# Pokeliquid v3 — Exact Integer Arithmetic Prelude

Shared fixed-point constants and exact floor/ceil division lemmas mirroring the
Pinocchio Rust `pure` arithmetic core (`u64` / `u128`, `overflow-checks = true`).
-/

namespace Pokeliquid

/-- Basis-point denominator (100% = 10,000 bps). -/
def BPS : Nat := 10000

/-- Price scaling denominator ($1.00 = 1,000,000 micro-USD). -/
def PRICE_SCALE : Nat := 1000000

/-- Maximum `u64` value (`2^64 - 1`), matching Rust `u64::MAX`. -/
def U64_MAX : Nat := 18446744073709551615

/-- Absolute difference on `Nat`. -/
def natDiff (a b : Nat) : Nat :=
  if a ≥ b then a - b else b - a

/-- Exact floor multiplication-division: `⌊a * b / d⌋`. -/
def mulDivFloor (a b d : Nat) : Nat :=
  (a * b) / d

/-- Exact ceiling multiplication-division: `⌈a * b / d⌉` (returns `0` if `d = 0`). -/
def mulDivCeil (a b d : Nat) : Nat :=
  if d == 0 then 0 else (a * b + d - 1) / d

theorem bps_pos : 0 < BPS := by decide

theorem natDiff_comm (a b : Nat) : natDiff a b = natDiff b a := by
  unfold natDiff
  split <;> split <;> omega

theorem natDiff_self (a : Nat) : natDiff a a = 0 := by
  unfold natDiff
  split <;> omega

theorem mulDivFloor_mul_le (a b d : Nat) :
    mulDivFloor a b d * d ≤ a * b := by
  unfold mulDivFloor
  exact Nat.div_mul_le_self (a * b) d

theorem mulDivFloor_le_left (a b d : Nat) (hb : b ≤ d) (hd : 0 < d) :
    mulDivFloor a b d ≤ a := by
  unfold mulDivFloor
  have h1 : a * b ≤ a * d := Nat.mul_le_mul_left a hb
  have h2 : (a * b) / d ≤ (a * d) / d := Nat.div_le_div_right h1
  rw [Nat.mul_div_cancel a hd] at h2
  exact h2

theorem mulDivFloor_lt_left (a b d : Nat) (ha : 0 < a) (hb : b < d) :
    mulDivFloor a b d < a := by
  unfold mulDivFloor
  have hd : 0 < d := Nat.lt_of_le_of_lt (Nat.zero_le b) hb
  have h1 : a * b < a * d := Nat.mul_lt_mul_of_pos_left hb ha
  exact (Nat.div_lt_iff_lt_mul hd).2 h1

theorem mulDivFloor_mono_left (a₁ a₂ b d : Nat) (h : a₁ ≤ a₂) :
    mulDivFloor a₁ b d ≤ mulDivFloor a₂ b d := by
  unfold mulDivFloor
  exact Nat.div_le_div_right (Nat.mul_le_mul_right b h)

theorem mulDivFloor_mono_mid (a b₁ b₂ d : Nat) (h : b₁ ≤ b₂) :
    mulDivFloor a b₁ d ≤ mulDivFloor a b₂ d := by
  unfold mulDivFloor
  exact Nat.div_le_div_right (Nat.mul_le_mul_left a h)

theorem mulDivFloor_zero_left (b d : Nat) : mulDivFloor 0 b d = 0 := by
  simp [mulDivFloor]

theorem mulDivFloor_zero_mid (a d : Nat) : mulDivFloor a 0 d = 0 := by
  simp [mulDivFloor]

theorem mulDivCeil_ge_floor (a b d : Nat) (hd : 0 < d) :
    mulDivFloor a b d ≤ mulDivCeil a b d := by
  unfold mulDivFloor mulDivCeil
  have hne : (d == 0) = false := by
    cases d with
    | zero => omega
    | succ _ => rfl
  rw [hne]
  simp only [Bool.false_eq_true, ↓reduceIte]
  exact Nat.div_le_div_right (by omega)

theorem mulDivCeil_le_left (a b d : Nat) (hb : b ≤ d) (hd : 0 < d) :
    mulDivCeil a b d ≤ a := by
  unfold mulDivCeil
  have hne : (d == 0) = false := by
    cases d with
    | zero => omega
    | succ _ => rfl
  rw [hne]
  simp only [Bool.false_eq_true, ↓reduceIte]
  have h1 : a * b ≤ a * d := Nat.mul_le_mul_left a hb
  have h2 : a * b + d - 1 < (a + 1) * d := by
    have hmul : (a + 1) * d = a * d + d := Nat.succ_mul a d
    omega
  have h3 : (a * b + d - 1) / d < a + 1 := (Nat.div_lt_iff_lt_mul hd).2 h2
  omega

end Pokeliquid
