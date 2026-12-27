-- SPDX-License-Identifier: AGPL-3.0-only
-- Uses lean-svm (https://github.com/asymmetric-research/lean-svm, AGPL-3.0); see NOTICE.
import BytecodeProofs.PlOracle.Load
import BytecodeProofs.PlPools.Load
import Svm.Proof.Steps

/-!
# Exhaustive Static Syscall & CPI Confinement Proofs (`pl_oracle.so` & `pl_pools.so`)

Every single instruction word in the pinned deployed ELF binaries (`3,400` words in
`pl_oracle.so`, `7,522` words in `pl_pools.so`) is scanned in the Lean kernel (`decide +kernel`).

For EVERY feature set `f` and EVERY VM state `s`, if `Svm.step (prog f) s = .syscall k after`:
- **`pl_oracle.so`**: `(s.pc, k)` is one of the 14 audited syscall sites. In particular, the
  ONLY CPI site (`sol_invoke_signed_c = 0xa22b9c85`) in the entire binary is at `pc = 354`
  (SystemProgram `CreateAccount` inside `InitOracle`).
- **`pl_pools.so`**: `(s.pc, k)` is one of the 14 audited syscall sites. In particular, the
  ONLY CPI sites (`sol_invoke_signed_c = 0xa22b9c85`) in the entire binary are at
  `pc ∈ {77, 513, 906, 5927}` (SystemProgram `CreateAccount` + SPL Token CPIs).
-/

namespace BytecodeProofs
open Svm

/-- Murmur3-32 hash of `sol_invoke_signed_c`. -/
def hashInvokeSignedC : U32 := 0xa22b9c85

/-- Kernel-decidable scan over all `size` words of an sBPF v3 program:
every external syscall (`call` with `src = 0`) must match `(pc, hash) ∈ allowed`. -/
def auditSyscalls (size : Nat) (word : Nat → U64) (allowed : List (Nat × U32)) :
    Nat → Nat → Bool
  | 0, i => !(i < size)
  | fuel + 1, i =>
    if i < size then
      let ok := match decode .v3 (RawInstr.ofWord (word i)) with
        | some (.call src k) =>
          if src.val == 0 then allowed.any (fun p => p.1 == i && p.2 == k) else true
        | _ => true
      ok && auditSyscalls size word allowed fuel (i + 1)
    else true

theorem auditSyscalls_mem {size : Nat} {word : Nat → U64} {allowed : List (Nat × U32)} :
    ∀ fuel i pc src k,
      size - i ≤ fuel →
      auditSyscalls size word allowed fuel i = true →
      i ≤ pc → pc < size →
      decode .v3 (RawInstr.ofWord (word pc)) = some (.call src k) →
      src.val = 0 →
      (pc, k) ∈ allowed
  | 0, i, pc, _, _, hfuel, _, hle, hlt, _, _ => by omega
  | fuel + 1, i, pc, src, k, hfuel, hok, hle, hlt, hdec, hsrc => by
    have hi : i < size := by omega
    simp only [auditSyscalls, hi, ite_true, Bool.and_eq_true] at hok
    obtain ⟨hcur, hrest⟩ := hok
    by_cases heq : pc = i
    · subst heq
      rw [hdec] at hcur
      simp only [hsrc, beq_self_eq_true, ite_true, List.any_eq_true, Bool.and_eq_true,
        beq_iff_eq] at hcur
      obtain ⟨⟨a, b⟩, hmem, rfl, rfl⟩ := hcur
      exact hmem
    · exact auditSyscalls_mem fuel (i + 1) pc src k (by omega) hrest (by omega) hlt hdec hsrc

/-- In sBPF v3 (`staticSyscalls = true`), `Svm.exec` produces `.syscall k _` only from
a `.call src k` instruction with `src.val = 0`. -/
theorem exec_v3_syscall_origin {p : Program} {m next : Machine} {i : Instr} {k : U32}
    (hv : p.version = .v3) (h : exec p m i = .syscall k next) :
    ∃ src, i = .call src k ∧ src.val = 0 := by
  cases i <;> simp only [exec, hv, SbpfVersion.staticSyscalls, ite_true] at h
  all_goals repeat' split at h
  all_goals first | contradiction | (cases h; exact ⟨_, rfl, by assumption⟩)

/-- If `auditSyscalls` accepts all `size` words of an sBPF v3 program, then EVERY syscall
executed by `Svm.step` at any reachable or unreachable PC is in `allowed`. -/
theorem step_syscall_confined {p : Program} {size : Nat} {word : Nat → U64}
    {allowed : List (Nat × U32)}
    (hv : p.version = .v3)
    (hsz : p.text.size = size)
    (hinstr : ∀ pc, pc < size → p.instrAt pc = decode .v3 (RawInstr.ofWord (word pc)))
    (haudit : auditSyscalls size word allowed size 0 = true)
    {s after : VmState} {k : U32}
    (hstep : step p s = .syscall k after) :
    (s.pc, k) ∈ allowed := by
  cases hcu : s.cu with
  | zero => rw [step_zero hcu] at hstep; cases hstep
  | succ n =>
    cases hf : p.instrAt s.pc with
    | none =>
      obtain ⟨_, _, hfault⟩ := step_no_instr (s := s) hf
      rw [hfault] at hstep; cases hstep
    | some ins =>
      rw [step_exec hcu hf] at hstep
      cases he : exec p s.toMachine ins <;> simp only [he, ExecResult.withCu] at hstep
      all_goals try contradiction
      cases hstep
      obtain ⟨src, rfl, hsrc⟩ := exec_v3_syscall_origin hv he
      have hlt : s.pc < size := by
        unfold Program.instrAt at hf
        cases ht : p.text[s.pc]? with
        | none => rw [ht] at hf; cases hf
        | some _ =>
          by_cases hlt' : s.pc < p.text.size
          · omega
          · rw [Array.getElem?_eq_none (Nat.le_of_not_lt hlt')] at ht; cases ht
      rw [hinstr s.pc hlt] at hf
      exact auditSyscalls_mem size 0 s.pc src k (Nat.le_refl _) haudit (Nat.zero_le _) hlt hf hsrc

/-! ## `pl_oracle.so`: Exhaustive Syscall & CPI Confinement -/

namespace PlOracle

/-- All 14 audited external syscall sites in `pl_oracle.so` (`a6d07817`). -/
def auditedSyscalls : List (Nat × U32) :=
  [ (94,   0x48504a38) -- sol_try_find_program_address
  , (127,  0xbf7188f6) -- sol_get_rent_sysvar
  , (354,  0xa22b9c85) -- sol_invoke_signed_c (CreateAccount in InitOracle)
  , (1194, 0xae0c318b) -- sol_alt_bn128_group_op
  , (1236, 0x11f49d86) -- sol_sha256
  , (1572, 0xae0c318b) -- sol_alt_bn128_group_op
  , (1839, 0xae0c318b) -- sol_alt_bn128_group_op
  , (1932, 0x207559bd) -- sol_log_
  , (1936, 0x207559bd) -- sol_log_
  , (2166, 0xb6fc1a11) -- abort
  , (2193, 0xd56b5fe9) -- sol_get_clock_sysvar
  , (2234, 0x5fdcde31) -- sol_memcmp_
  , (2240, 0x717cc4a3) -- sol_memcpy_
  , (2245, 0x3770fb22) -- sol_memset_
  ]

theorem audit_ok :
    auditSyscalls 3400 (wordOf elfNat (232 + 312)) auditedSyscalls 3400 0 = true := by
  decide +kernel

/-- **Exhaustive syscall confinement (`pl_oracle.so`).**
Across all 3,400 instruction words and every feature set `f`, every syscall step
matches one of the 14 audited `(pc, hash)` entries. -/
theorem syscalls_confined (f : FeatureSet) {s after : VmState} {k : U32}
    (hstep : step (prog f) s = .syscall k after) :
    (s.pc, k) ∈ auditedSyscalls :=
  step_syscall_confined (prog_version f) (by simp [prog, loaded, toProgram_text, textWords_size])
    (prog_instrAt f) audit_ok hstep

/-- **Single CPI site (`pl_oracle.so`).**
`sol_invoke_signed_c` can ONLY execute at `pc = 354` across the entire deployed ELF. -/
theorem cpi_only_at_pc354 (f : FeatureSet) {s after : VmState}
    (hstep : step (prog f) s = .syscall hashInvokeSignedC after) :
    s.pc = 354 := by
  have h := syscalls_confined f hstep
  simp only [auditedSyscalls, hashInvokeSignedC, List.mem_cons, List.not_mem_nil, or_false,
    Prod.mk.injEq] at h
  rcases h with ⟨_, h⟩ | ⟨_, h⟩ | ⟨hp, _⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ |
    ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩
  · exact absurd h (by decide)
  · exact absurd h (by decide)
  · exact hp
  all_goals exact absurd h (by decide)

end PlOracle

/-! ## `pl_pools.so`: Exhaustive Syscall & CPI Confinement -/

namespace PlPools

/-- All 14 audited external syscall sites in `pl_pools.so` (`4214646b`). -/
def auditedSyscalls : List (Nat × U32) :=
  [ (77,   0xa22b9c85) -- sol_invoke_signed_c (CPI site 1)
  , (513,  0xa22b9c85) -- sol_invoke_signed_c (CPI site 2)
  , (565,  0x9377323c) -- sol_create_program_address
  , (906,  0xa22b9c85) -- sol_invoke_signed_c (CPI site 3)
  , (5927, 0xa22b9c85) -- sol_invoke_signed_c (CPI site 4)
  , (5944, 0x48504a38) -- sol_try_find_program_address
  , (6003, 0x207559bd) -- sol_log_
  , (6007, 0x207559bd) -- sol_log_
  , (6221, 0xb6fc1a11) -- abort
  , (6278, 0xd56b5fe9) -- sol_get_clock_sysvar
  , (6319, 0xbf7188f6) -- sol_get_rent_sysvar
  , (6356, 0x5fdcde31) -- sol_memcmp_
  , (6362, 0x717cc4a3) -- sol_memcpy_
  , (6367, 0x3770fb22) -- sol_memset_
  ]

theorem audit_ok :
    auditSyscalls 7522 (wordOf elfNat (232 + 336)) auditedSyscalls 7522 0 = true := by
  decide +kernel

/-- **Exhaustive syscall confinement (`pl_pools.so`).**
Across all 7,522 instruction words and every feature set `f`, every syscall step
matches one of the 14 audited `(pc, hash)` entries. -/
theorem syscalls_confined (f : FeatureSet) {s after : VmState} {k : U32}
    (hstep : step (prog f) s = .syscall k after) :
    (s.pc, k) ∈ auditedSyscalls :=
  step_syscall_confined (prog_version f) (by simp [prog, loaded, toProgram_text, textWords_size])
    (prog_instrAt f) audit_ok hstep

/-- **Exact 4-site CPI confinement (`pl_pools.so`).**
`sol_invoke_signed_c` can ONLY execute at `pc ∈ {77, 513, 906, 5927}` across the entire deployed ELF. -/
theorem cpi_only_at_four_sites (f : FeatureSet) {s after : VmState}
    (hstep : step (prog f) s = .syscall hashInvokeSignedC after) :
    s.pc = 77 ∨ s.pc = 513 ∨ s.pc = 906 ∨ s.pc = 5927 := by
  have h := syscalls_confined f hstep
  simp only [auditedSyscalls, hashInvokeSignedC, List.mem_cons, List.not_mem_nil, or_false,
    Prod.mk.injEq] at h
  rcases h with ⟨hp, _⟩ | ⟨hp, _⟩ | ⟨_, h⟩ | ⟨hp, _⟩ | ⟨hp, _⟩ | ⟨_, h⟩ | ⟨_, h⟩ |
    ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩
  · exact Or.inl hp
  · exact Or.inr (Or.inl hp)
  · exact absurd h (by decide)
  · exact Or.inr (Or.inr (Or.inl hp))
  · exact Or.inr (Or.inr (Or.inr hp))
  all_goals exact absurd h (by decide)

end PlPools

end BytecodeProofs
