-- SPDX-License-Identifier: AGPL-3.0-only
-- Uses lean-svm (https://github.com/asymmetric-research/lean-svm, AGPL-3.0); see NOTICE.
import BytecodeProofs.PlOracle.Code
import Svm.Proof.Path
import Svm.Proof.Exits

/-!
# `pl_oracle.so` (`a6d07817`): symbolic & concrete unknown-tag rejection traces

Proves on the pinned sBPF v3 bytecode of `pl_oracle.so` (entry pc `1938`):
- `dispatch_rejects`: at pc `2032`, ANY tag `∉ {0, 1, 2}` exits in 8 instructions with
  `ProgramError::InvalidInstructionData` (`0x3_0000_0000`), memory unchanged, zero syscalls.
- `entry_rejects_empty`: from entry pc `1938` with 0 accounts and empty data (`len = 0`),
  exits in 18 instructions with `InvalidInstructionData`, memory unchanged, zero syscalls.
- `entry_rejects_unknown_tag`: from entry pc `1938` with 0 accounts, ANY non-empty data
  (`len ≠ 0`, `¬ len + 16 < len`), and ANY tag `∉ {0, 1, 2}`, exits in 27 instructions with
  `InvalidInstructionData`, memory unchanged, zero syscalls.
- `run_rejects_unknown_tag`: lifts `entry_rejects_unknown_tag` to `Svm.run` for EVERY
  feature set `f`, EVERY `SyscallHandler σ`, EVERY host environment `env`, and EVERY `cu ≥ 27`.
- `run_concrete_tag09`: concrete end-to-end `Svm.run` from `(prog f).initState 200000 mem09`.
-/

namespace BytecodeProofs.PlOracle
open Svm

/-- `ProgramError::InvalidInstructionData` as the SVM return code (`3 << 32`). -/
def invalidInstructionData : U64 := 0x300000000

/-- **Dispatch block** (pc 2032): any tag outside `{0, 1, 2}` exits in 8 instructions
with `InvalidInstructionData`, memory unchanged, and zero syscalls. -/
theorem dispatch_rejects (f : FeatureSet) (m : Machine) (hpc : m.pc = 2032) (hfr : m.frames = [])
    (tag : U64) (hread : m.mem.read? (prog f).memCfg (m.getReg 0) 1 = some tag)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2) :
    ∃ m', ExitsIn (prog f) 8 m m' ∧ m'.getReg 0 = invalidInstructionData ∧ m'.mem = m.mem := by
  refine ⟨?m', ?hx, ?hr, ?hm⟩
  case hx =>
    refine ExitsIn.next_at hpc (i2032 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hread] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2033 f) (by simp [sbpf, h2] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2034 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2035 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2036 f) (by simp [sbpf, h1] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2037 f) (by simp [sbpf, h0] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2087 f)
      (exec_lddw_at (by simp [sbpf, hpc]) (w2088 f) 0 0) ?_
    exact ExitsIn.exit_at (by simp [sbpf, hpc]) (i2089 f) (by simp [sbpf, hfr] <;> rfl)
  case hr => simp [sbpf, invalidInstructionData]; decide
  case hm => simp [sbpf]

/-- **Entry to exit, empty instruction data** (18 instructions). -/
theorem entry_rejects_empty (f : FeatureSet) (m : Machine) (hpc : m.pc = 1938)
    (hfr : m.frames = [])
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some 0) :
    ∃ m', ExitsIn (prog f) 18 m m' ∧ m'.getReg 0 = invalidInstructionData ∧ m'.mem = m.mem := by
  refine ⟨?m', ?hx, ?hr, ?hm⟩
  case hx =>
    refine ExitsIn.next_at hpc (i1938 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hn] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i1939 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2015 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2016 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2017 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2018 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2019 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2020 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hl] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2021 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2022 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2023 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2024 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2025 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2026 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2027 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2028 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2087 f)
      (exec_lddw_at (by simp [sbpf, hpc]) (w2088 f) 0 0) ?_
    exact ExitsIn.exit_at (by simp [sbpf, hpc]) (i2089 f) (by simp [sbpf, hfr] <;> rfl)
  case hr => simp [sbpf, invalidInstructionData]; decide
  case hm => simp [sbpf]

/-- **Entry to exit, any unknown tag** (27 instructions). For zero accounts, any non-empty
instruction data (`len ≠ 0`, `¬ len + 16 < len`), and any tag outside `{0, 1, 2}`, the
deployed `pl_oracle.so` exits with `InvalidInstructionData`, memory unchanged, zero syscalls. -/
theorem entry_rejects_unknown_tag (f : FeatureSet) (m : Machine) (hpc : m.pc = 1938)
    (hfr : m.frames = []) (len tag : U64)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some len)
    (ht : m.mem.read? (prog f).memCfg (m.getReg 1 + 16) 1 = some tag)
    (hlen : len ≠ 0) (hov : ¬ len + 16 < len)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2) :
    ∃ m', ExitsIn (prog f) 27 m m' ∧ m'.getReg 0 = invalidInstructionData ∧ m'.mem = m.mem := by
  refine ⟨?m', ?hx, ?hr, ?hm⟩
  case hx =>
    refine ExitsIn.next_at hpc (i1938 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hn] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i1939 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2015 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2016 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2017 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2018 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2019 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2020 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hl] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2021 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2022 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2023 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2024 f) (by simp [sbpf, hov] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2025 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2026 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2027 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2028 f) (by simp [sbpf, hlen] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2029 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2030 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2031 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2032 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, ht] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2033 f) (by simp [sbpf, h2] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2034 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2035 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2036 f) (by simp [sbpf, h1] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2037 f) (by simp [sbpf, h0] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i2087 f)
      (exec_lddw_at (by simp [sbpf, hpc]) (w2088 f) 0 0) ?_
    exact ExitsIn.exit_at (by simp [sbpf, hpc]) (i2089 f) (by simp [sbpf, hfr] <;> rfl)
  case hr => simp [sbpf, invalidInstructionData]; decide
  case hm => simp [sbpf]

/-- **Full `Svm.run` symbolic rejection** for any unknown tag outside `{0, 1, 2}`
under EVERY feature set `f`, EVERY `SyscallHandler σ`, EVERY host env `env`, and `cu ≥ 27`. -/
theorem run_rejects_unknown_tag (f : FeatureSet) (m : Machine) (hpc : m.pc = 1938)
    (hfr : m.frames = []) (len tag : U64)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some len)
    (ht : m.mem.read? (prog f).memCfg (m.getReg 1 + 16) 1 = some tag)
    (hlen : len ≠ 0) (hov : ¬ len + 16 < len)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2)
    {σ : Type} (h : SyscallHandler σ) (env : σ) (cu : Nat) (hcu : 27 ≤ cu) :
    ∃ m' : Machine, Svm.run (prog f) h ({ m with cu } : VmState) env =
        .exit ({ m' with cu := cu - 27 } : VmState) env ∧
      m'.getReg 0 = invalidInstructionData ∧ m'.mem = m.mem := by
  obtain ⟨m', hx, hr, hm⟩ :=
    entry_rejects_unknown_tag f m hpc hfr len tag hn hl ht hlen hov h0 h1 h2
  exact ⟨m', hx.run h env cu hcu, hr, hm⟩

/-- Input region: 0 accounts, 1-byte data `[0x09]`, 32-byte program ID. -/
def input09 : ByteArray :=
  ⟨#[0, 0, 0, 0, 0, 0, 0, 0,  1, 0, 0, 0, 0, 0, 0, 0,  9] ++ Array.replicate 32 0⟩

private def mem09With (ro stk hp : ByteArray) : Memory :=
  { rodata := ro, stack := stk, heap := hp
    input := #[{ vaddrOffset := 0, data := input09, addressSpaceReserved := input09.size,
                 writable := true }] }

/-- Concrete VM memory for `run_concrete_tag09`. -/
def mem09 : Memory :=
  mem09With loaded.image (Bytes.zeros stackMax) (Bytes.zeros (32 * 1024))

private theorem read_input_eq (c : MemCfg) {M1 M2 : Memory} (hi : M1.input = M2.input)
    {addr : U64} (hin : (addr >>> 32).toNat = 4) (k : Nat) :
    M1.read? c addr k = M2.read? c addr k := by
  have hidx : M1.inputIdx (addr &&& 4294967295).toNat = M2.inputIdx (addr &&& 4294967295).toNat := by
    simp [Memory.inputIdx, hi]
  simp only [Memory.read?, Memory.translate, hin, hidx, hi]
  cases M2.input[M2.inputIdx (addr &&& 4294967295).toNat]? with
  | none => rfl
  | some r =>
    split
    · rfl
    · split
      · rfl
      · simp [Memory.load, Memory.bytes, hi]

private theorem read09_tiny (c : MemCfg) :
    (mem09With ByteArray.empty ByteArray.empty ByteArray.empty).read? c inputRegionStart 8 = some 0 ∧
    (mem09With ByteArray.empty ByteArray.empty ByteArray.empty).read? c (inputRegionStart + 8) 8 = some 1 ∧
    (mem09With ByteArray.empty ByteArray.empty ByteArray.empty).read? c (inputRegionStart + 16) 1 = some 9 := by
  obtain ⟨a, b, d⟩ := c
  cases a <;> cases b <;> cases d <;> decide +kernel

private theorem read09_with (c : MemCfg) (ro stk hp : ByteArray) :
    (mem09With ro stk hp).read? c inputRegionStart 8 = some 0 ∧
    (mem09With ro stk hp).read? c (inputRegionStart + 8) 8 = some 1 ∧
    (mem09With ro stk hp).read? c (inputRegionStart + 16) 1 = some 9 := by
  have ⟨h1, h2, h3⟩ := read09_tiny c
  have hi : (mem09With ro stk hp).input =
      (mem09With ByteArray.empty ByteArray.empty ByteArray.empty).input := rfl
  refine ⟨?_, ?_, ?_⟩
  · rw [read_input_eq c hi (by decide)]; exact h1
  · rw [read_input_eq c hi (by decide)]; exact h2
  · rw [read_input_eq c hi (by decide)]; exact h3

private theorem read09 (c : MemCfg) :
    mem09.read? c inputRegionStart 8 = some 0 ∧
    mem09.read? c (inputRegionStart + 8) 8 = some 1 ∧
    mem09.read? c (inputRegionStart + 16) 1 = some 9 :=
  read09_with c loaded.image (Bytes.zeros stackMax) (Bytes.zeros (32 * 1024))

/-- **Concrete `Svm.run` from `Program.initState`.** Starting `pl_oracle.so` at its ELF
entry point (`pc = 1938`) with 200,000 CU and input `[0x09]` exits after exactly 27 CU with
`r0 = InvalidInstructionData`, memory unchanged, and host environment untouched. -/
theorem run_concrete_tag09 (f : FeatureSet) {σ : Type} (h : SyscallHandler σ) (env : σ) :
    ∃ m' : Machine, Svm.run (prog f) h ((prog f).initState 200000 mem09) env =
        .exit ({ m' with cu := 200000 - 27 } : VmState) env ∧
      m'.getReg 0 = invalidInstructionData ∧ m'.mem = mem09 := by
  have ⟨hn, hl, ht⟩ := read09 (prog f).memCfg
  exact run_rejects_unknown_tag f ((prog f).initState 200000 mem09).toMachine
    (prog_entryPc f) rfl 1 9 hn hl ht (by decide) (by decide)
    (by decide) (by decide) (by decide) h env 200000 (by decide)

end BytecodeProofs.PlOracle
