-- SPDX-License-Identifier: AGPL-3.0-only
-- Uses lean-svm (https://github.com/asymmetric-research/lean-svm, AGPL-3.0); see NOTICE.
import BytecodeProofs.PlPools.Code
import Svm.Proof.Path
import Svm.Proof.Exits

/-!
# `pl_pools.so` (`4214646b`): symbolic & concrete unknown-tag rejection traces

Proves on the pinned sBPF v3 bytecode of `pl_pools.so` (entry pc `6009`, `process_instruction` at pc `1050`):
- `error_epilogue_rejects`: from pc `6106` with `r0 = 2` (Pinocchio `InvalidInstructionData`)
  and `frames = []`, exits in 11 instructions with `r0 = 0x3_0000_0000`, memory unchanged.
- `entry_rejects_empty`: from entry pc `6009` with 0 accounts, `len = 0`, `r10 = 0x2_0000_1000`,
  and `stack.size = stackMax`, executes `entrypoint -> call 1050 -> exit -> epilogue -> exit`
  in 41 instructions with `r0 = InvalidInstructionData`, zero syscalls, and `input/heap/rodata`
  completely untouched.
- `entry_rejects_unknown_tag`: from entry pc `6009` with 0 accounts, ANY `len ≠ 0`
  (`¬ len + 16 < len`), and ANY `tag ∉ {0, 1, 2, 3, 4, 5, 6, 7}`, executes all 8 tag checks
  inside `process_instruction` and exits in 67 instructions with `r0 = InvalidInstructionData`,
  zero syscalls, and `input/heap/rodata` completely untouched.
- `run_rejects_unknown_tag`: full `Svm.run` for EVERY feature set `f`, EVERY `SyscallHandler σ`,
  EVERY host env `env`, and EVERY `cu ≥ 67`.
- `run_concrete_tag09`: concrete end-to-end `Svm.run` from `(prog f).initState 200000 mem09`.
-/

namespace BytecodeProofs.PlPools
open Svm

/-- `ProgramError::InvalidInstructionData` as the SVM return code (`3 << 32`). -/
def invalidInstructionData : U64 := 0x300000000

private theorem steps_then_exit {p : Program} {n k : Nat} {m mid fin : Machine}
    (hs : Machine.Steps p n m mid) (hx : ExitsIn p k mid fin) : ExitsIn p (n + k) m fin := by
  induction hs with
  | refl => simpa using hx
  | next hi he _ ih => simpa [Nat.succ_add] using ExitsIn.next hi he (ih hx)

private theorem runsTo_then_exit {p : Program} {n k : Nat} {m : Machine} {cut : Machine → Prop}
    {Q : Machine → Prop} (h1 : RunsTo p n m cut)
    (h2 : ∀ mid, cut mid → ∃ fin, ExitsIn p k mid fin ∧ Q fin) :
    ∃ fin, ExitsIn p (n + k) m fin ∧ Q fin := by
  obtain ⟨mid, steps, hmid⟩ := h1
  obtain ⟨fin, hexit, hq⟩ := h2 mid hmid
  exact ⟨fin, steps_then_exit steps hexit, hq⟩

private theorem stack_translate_v3 (f : FeatureSet) (M : Memory) (w : Bool) {s : Nat}
    (hs : s + 8 ≤ M.stack.size) (hlt : s < 2 ^ 32) {addr : U64}
    (ha : addr = UInt64.ofNat (0x200000000 + s)) :
    M.translate (prog f).memCfg addr 8 w = some ⟨.stack, s⟩ := by
  have hseg : (addr >>> 32).toNat = 2 := by
    rw [ha]
    simp only [UInt64.toNat_shiftRight, UInt64.toNat_ofNat', UInt64.reduceToNat,
      Nat.reduceMod, Nat.reducePow]
    omega
  have hoff : (addr &&& 0xffffffff).toNat = s := by
    rw [ha, UInt64.toNat_and, UInt64.toNat_ofNat']
    have hmod : (0x200000000 + s) % 18446744073709551616 = 0x200000000 + s := by omega
    rw [hmod]
    have h2 : (0x200000000 + s) &&& 0xffffffff = (0x200000000 + s) % 2 ^ 32 := by
      simpa using Nat.and_two_pow_sub_one_eq_mod (0x200000000 + s) 32
    rw [show (0xffffffff : UInt64).toNat = 0xffffffff by decide, h2]
    omega
  have hg : (prog f).memCfg.stackGaps = false := by
    simp [Program.memCfg, Program.stackGaps, prog_version f, SbpfVersion.stackFrameGaps]
  simp only [Memory.translate, hseg, hoff, hg]
  have hfit : 8 ≤ M.stack.size - min s M.stack.size := by omega
  simp [hfit]

private theorem stack_read_v3 (f : FeatureSet) (M : Memory) {s : Nat}
    (hs : s + 8 ≤ M.stack.size) (hlt : s < 2 ^ 32) {addr : U64}
    (ha : addr = UInt64.ofNat (0x200000000 + s)) :
    M.read? (prog f).memCfg addr 8 = some (loadLE64 M.stack s 8) := by
  simp only [Memory.read?, stack_translate_v3 f M false hs hlt ha]
  rfl

private theorem stack_store_size (M : Memory) (s : Nat) (v : U64) :
    (M.store ⟨.stack, s⟩ 8 v).stack.size = M.stack.size := by
  simp [Memory.store, Memory.setBytes, Memory.bytes, storeLE64, storeLE_size]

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

private theorem read_input_store_stack (c : MemCfg) (M : Memory) (s : Nat) (v : U64)
    {addr : U64} (hin : (addr >>> 32).toNat = 4) (k : Nat) :
    (M.store ⟨.stack, s⟩ 8 v).read? c addr k = M.read? c addr k :=
  read_input_eq c (by simp [Memory.store, Memory.setBytes]) hin k

private theorem exec_ja_to {p : Program} {m : Machine} {off : U16} {pc t : Nat}
    (atPc : m.pc = pc) (ht : jumpTarget pc off = t) :
    exec p m (.ja off) = .next (m.setPc t) := by
  simp [exec, atPc, ht]

private theorem exec_jmp_to {p : Program} {m : Machine} {c : Cond} {d : Reg} {src : Operand}
    {off : U16} {pc t : Nat} (atPc : m.pc = pc) (ht : jumpTarget pc off = t)
    (h : c.eval (m.getReg d) (src.sx m) = true) :
    exec p m (.jmp .w64 c d src off) = .next (m.setPc t) := by
  simp [exec, h, atPc, ht]

private theorem exec_ret_frame (p : Program) (m : Machine) (fr : Frame) (hfr : m.frames = [fr]) :
    exec p m .exit = .next
      (((((((m.setReg 6 fr.r6).setReg 7 fr.r7).setReg 8 fr.r8).setReg 9 fr.r9).setReg 10 fr.r10).setFrames []).setPc
        (fr.pc + 1)) := by
  simp [exec, hfr]

/-- **Error epilogue** (pc 6106 -> 6111, 11 instructions): when `process_instruction` returns
`r0 = 2` (`ProgramError::InvalidInstructionData`), the entrypoint converts it to
`0x3_0000_0000` and exits cleanly with memory unchanged and zero syscalls. -/
theorem error_epilogue_rejects (f : FeatureSet) (m : Machine) (hpc : m.pc = 6106)
    (hfr : m.frames = []) (hr0 : m.getReg 0 = 2) :
    ∃ m', ExitsIn (prog f) 11 m m' ∧ m'.getReg 0 = invalidInstructionData ∧ m'.mem = m.mem := by
  refine ⟨?m', ?hx, ?hr, ?hm⟩
  case hx =>
    refine ExitsIn.next_at hpc (i6106 f) (by simp [sbpf, hr0] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6107 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6108 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6109 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6110 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6112 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6113 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6114 f) (by simp [sbpf] <;> rfl) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6211 f)
      (exec_lddw_at (by simp [sbpf, hpc]) (w6212 f) 0 0) ?_
    refine ExitsIn.next_at (by simp [sbpf, hpc]) (i6213 f)
      (exec_ja_to (by simp [sbpf, hpc]) (by decide : jumpTarget 6213 65433 = 6111)) ?_
    exact ExitsIn.exit_at (by simp [sbpf]) (i6111 f) (by simp [sbpf, hfr] <;> rfl)
  case hr => simp [sbpf, invalidInstructionData]; decide
  case hm => simp [sbpf]

private theorem exec_call_1050 (f : FeatureSet) (m : Machine) (hpc : m.pc = 6105)
    (hfr : m.frames = []) :
    exec (prog f) m (.call 1 4294962240) =
      .next (((m.setFrames [Frame.mk (m.getReg 6) (m.getReg 7) (m.getReg 8)
        (m.getReg 9) (m.getReg 10) 6105]).setReg 10
        (m.getReg 10 + 4096)).setPc 1050) := by
  have hsz : (prog f).text.size = 7522 := by
    simp [prog, loaded, toProgram_text, textWords_size]
  have hbump : (prog f).stackBump = 4096 := by
    simp [Program.stackBump, Program.stackGaps, prog_version f,
      SbpfVersion.stackFrameGaps, SbpfVersion.manualStackFrameBump, stackFrameSize]
  simp only [exec, prog_version f, SbpfVersion.staticSyscalls, ite_true, hpc, hsz,
    pushFrame, hfr, List.length_nil, maxCallDepth, hbump, pure, Except.pure]
  rfl

/-- **Entrypoint prefix** (pc `6009 -> 1050`, 22 instructions): parses 0 accounts, reads
instruction length `len`, and calls `process_instruction` at pc `1050`. -/
private theorem entry_to_proc (f : FeatureSet) (m : Machine) (hpc : m.pc = 6009)
    (hfr : m.frames = []) (hr10 : m.getReg 10 = 0x200001000) (len : U64)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some len)
    (hov : ¬ len + 16 < len) :
    RunsTo (prog f) 22 m (fun m1 =>
      m1.pc = 1050 ∧
      (∃ fr, m1.frames = [fr] ∧ fr.pc = 6105) ∧
      m1.getReg 4 = m.getReg 1 + 16 ∧
      m1.getReg 5 = len ∧
      m1.getReg 10 = 0x200002000 ∧
      m1.mem = m.mem) := by
  have segA : RunsTo (prog f) 11 m (fun m0 =>
      m0.pc = 6095 ∧ m0.frames = [] ∧
      m0.getReg 0 = len + 16 ∧ m0.getReg 2 = 16 ∧ m0.getReg 4 = m.getReg 1 ∧
      m0.getReg 5 = len ∧ m0.getReg 10 = 0x200001000 ∧ m0.mem = m.mem) := by
    refine RunsTo.next_at hpc (i6009 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6010 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hn] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6011 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6087 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6088 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6089 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6090 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6091 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6092 f)
      (by rw [exec_load_read]; simp [sbpf, MemSz.bytes, hl] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6093 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i6094 f) (by simp [sbpf] <;> rfl) ?_
    exact RunsTo.done ⟨by simp [sbpf, hpc], by simp [sbpf, hfr], by simp [sbpf],
      by simp [sbpf], by simp [sbpf], by simp [sbpf], by simp [sbpf, hr10], by simp [sbpf]⟩
  refine RunsTo.bind (k := 11) segA fun m0 ⟨hpc0, hfr0, hr00, hr20, hr40, hr50, hr100, hm0⟩ => ?_
  refine RunsTo.next_at hpc0 (i6095 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6096 f) (by simp [sbpf, hr00, hr50, hov] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6097 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6098 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6099 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6100 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6101 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6102 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6103 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6104 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc0]) (i6105 f)
    (exec_call_1050 f _ (by simp [sbpf, hpc0]) (by simp [sbpf, hfr0])) ?_
  refine RunsTo.done ⟨rfl, ⟨_, rfl, rfl⟩, ?_, ?_, ?_, ?_⟩
  · simp [sbpf, hr40, hr20]
  · simp [sbpf, hr50]
  · simp [sbpf, hr100]
  · simp [sbpf, hm0]

/-- Inside `process_instruction` with `len = 0`: returns `r0 = 2` to pc `6106` in 8 instructions. -/
private theorem proc_rejects_empty (f : FeatureSet) (m : Machine) (hpc : m.pc = 1050)
    (fr : Frame) (hfr : m.frames = [fr]) (hfrpc : fr.pc = 6105)
    (hr5 : m.getReg 5 = 0) (hr10 : m.getReg 10 = 0x200002000)
    (hstk : 0x1320 ≤ m.mem.stack.size) :
    RunsTo (prog f) 8 m (fun m2 =>
      m2.pc = 6106 ∧ m2.frames = [] ∧ m2.getReg 0 = 2 ∧
      m2.mem.input = m.mem.input ∧ m2.mem.heap = m.mem.heap ∧ m2.mem.rodata = m.mem.rodata) := by
  refine RunsTo.next_at hpc (i1050 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc]) (i1051 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc]) (i1052 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc]) (i1053 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc]) (i1054 f)
    (exec_store_translated _ _ _ _ _ _ (loc := ⟨.stack, 0x1300⟩)
      (stack_translate_v3 f _ true (s := 0x1300) (by simp only [sbpf]; omega) (by decide)
        (by simp [sbpf, hr10]))) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc]) (i1055 f)
    (exec_jmp_to (by simp [sbpf, hpc]) (by decide : jumpTarget 1055 1133 = 2189)
      (by simp [sbpf, hr5])) ?_
  refine RunsTo.next_at (by simp [sbpf]) (i2189 f)
    (exec_load_of_read _ _ _ _ _ _ rfl
      (stack_read_v3 f _ (s := 0x1300) (by simp only [sbpf, MemSz.bytes, stack_store_size]; omega)
        (by decide) (by simp [sbpf, hr10]))) ?_
  refine RunsTo.next_at (by simp [sbpf]) (i2190 f)
    (exec_ret_frame _ _ fr (by simp [sbpf, hfr])) ?_
  exact RunsTo.done ⟨by simp [sbpf, hfrpc], by simp [sbpf], by simp [sbpf],
    by simp [sbpf, Memory.store, Memory.setBytes],
    by simp [sbpf, Memory.store, Memory.setBytes],
    by simp [sbpf, Memory.store, Memory.setBytes]⟩

/-- Inside `process_instruction` with `len ≠ 0` and `tag ∉ {0..7}`:
returns `r0 = 2` to pc `6106` in 34 instructions, writing only 4 stack slots. -/
private theorem proc_rejects_unknown_tag (f : FeatureSet) (m : Machine) (hpc : m.pc = 1050)
    (fr : Frame) (hfr : m.frames = [fr]) (hfrpc : fr.pc = 6105)
    (hr5 : m.getReg 5 ≠ 0) (hr10 : m.getReg 10 = 0x200002000)
    (hstk : 0x1320 ≤ m.mem.stack.size)
    (hin4 : (m.getReg 4 >>> 32).toNat = 4)
    (tag : U64) (htag : m.mem.read? (prog f).memCfg (m.getReg 4) 1 = some tag)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2) (h3 : tag ≠ 3)
    (h4 : tag ≠ 4) (h5 : tag ≠ 5) (h6 : tag ≠ 6) (h7 : tag ≠ 7) :
    RunsTo (prog f) 34 m (fun m2 =>
      m2.pc = 6106 ∧ m2.frames = [] ∧ m2.getReg 0 = 2 ∧
      m2.mem.input = m.mem.input ∧ m2.mem.heap = m.mem.heap ∧ m2.mem.rodata = m.mem.rodata) := by
  -- Segment 1 (11 steps): pc 1050 -> 1061 (spills r1, r4; reads tag into r1)
  have seg1 : RunsTo (prog f) 11 m (fun m1 =>
      m1.pc = 1061 ∧ m1.frames = [fr] ∧ m1.getReg 0 = 2 ∧ m1.getReg 1 = tag ∧
      m1.getReg 10 = 0x200002000 ∧ 0x1320 ≤ m1.mem.stack.size ∧
      m1.mem.input = m.mem.input ∧ m1.mem.heap = m.mem.heap ∧ m1.mem.rodata = m.mem.rodata) := by
    refine RunsTo.next_at hpc (i1050 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1051 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1052 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1053 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1054 f)
      (exec_store_translated _ _ _ _ _ _ (loc := ⟨.stack, 0x1300⟩)
        (stack_translate_v3 f _ true (s := 0x1300) (by simp only [sbpf]; omega) (by decide)
          (by simp [sbpf, hr10]))) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1055 f) (by simp [sbpf, hr5] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1056 f)
      (exec_store_translated _ _ _ _ _ _ (loc := ⟨.stack, 0x1310⟩)
        (stack_translate_v3 f _ true (s := 0x1310)
          (by simp only [sbpf, MemSz.bytes, stack_store_size]; omega) (by decide)
          (by simp [sbpf, hr10]))) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1057 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1058 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1059 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc]) (i1060 f)
      (exec_load_of_read _ _ _ _ _ _ (addr := m.getReg 4) (value := tag)
        (by simp [sbpf])
        (by
          simp only [sbpf, MemSz.bytes]
          rw [read_input_store_stack _ _ _ _ hin4 1, read_input_store_stack _ _ _ _ hin4 1]
          exact htag)) ?_
    exact RunsTo.done ⟨by simp [sbpf, hpc], by simp [sbpf, hfr], by simp [sbpf], by simp [sbpf],
      by simp [sbpf, hr10],
      by simp only [sbpf, MemSz.bytes, stack_store_size]; exact hstk,
      by simp [sbpf, Memory.store, Memory.setBytes],
      by simp [sbpf, Memory.store, Memory.setBytes],
      by simp [sbpf, Memory.store, Memory.setBytes]⟩
  -- Segment 2a (10 steps): pc 1061 -> 1071 (spills r6, r2 to stack)
  refine RunsTo.bind (k := 23) seg1 fun m1 ⟨hpc1, hfr1, hr01, hr11, hr101, hstk1, hin1, hhp1, hro1⟩ => ?_
  have seg2a : RunsTo (prog f) 10 m1 (fun m2 =>
      m2.pc = 1071 ∧ m2.frames = [fr] ∧ m2.getReg 0 = 2 ∧ m2.getReg 1 = tag ∧
      m2.getReg 10 = 0x200002000 ∧ 0x1320 ≤ m2.mem.stack.size ∧
      m2.mem.input = m.mem.input ∧ m2.mem.heap = m.mem.heap ∧ m2.mem.rodata = m.mem.rodata) := by
    refine RunsTo.next_at hpc1 (i1061 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1062 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1063 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1064 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1065 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1066 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1067 f)
      (exec_store_translated _ _ _ _ _ _ (loc := ⟨.stack, 0x1318⟩)
        (stack_translate_v3 f _ true (s := 0x1318) (by simp only [sbpf]; omega) (by decide)
          (by simp [sbpf, hr101]))) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1068 f)
      (exec_store_translated _ _ _ _ _ _ (loc := ⟨.stack, 0x1308⟩)
        (stack_translate_v3 f _ true (s := 0x1308)
          (by simp only [sbpf, MemSz.bytes, stack_store_size]; omega) (by decide)
          (by simp [sbpf, hr101]))) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1069 f) (by simp [sbpf] <;> rfl) ?_
    refine RunsTo.next_at (by simp [sbpf, hpc1]) (i1070 f) (by simp [sbpf] <;> rfl) ?_
    exact RunsTo.done ⟨by simp [sbpf, hpc1], by simp [sbpf, hfr1], by simp [sbpf, hr01],
      by simp [sbpf, hr11], by simp [sbpf, hr101],
      by simp only [sbpf, MemSz.bytes, stack_store_size]; exact hstk1,
      by simp [sbpf, Memory.store, Memory.setBytes, hin1],
      by simp [sbpf, Memory.store, Memory.setBytes, hhp1],
      by simp [sbpf, Memory.store, Memory.setBytes, hro1]⟩
  -- Segment 2b (13 steps): pc 1071 -> 6106 (all 8 tag checks fail -> 1561 -> 2189 -> exit)
  refine RunsTo.bind (k := 13) seg2a fun m2 ⟨hpc2, hfr2, hr02, hr12, hr102, hstk2, hin2, hhp2, hro2⟩ => ?_
  refine RunsTo.next_at hpc2 (i1071 f) (by simp [sbpf, hr12, h7] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1072 f) (by simp [sbpf, hr12, h1] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1073 f) (by simp [sbpf, hr12, h2] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1074 f) (by simp [sbpf, hr12, h3] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1075 f) (by simp [sbpf, hr12, h4] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1076 f) (by simp [sbpf, hr12, h5] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1077 f)
    (exec_load_of_read _ _ _ _ _ _ rfl
      (stack_read_v3 f _ (s := 0x1308) (by simp only [sbpf]; omega) (by decide)
        (by simp [sbpf, hr102]))) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1078 f) (by simp [sbpf] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1079 f) (by simp [sbpf, hr12, h6] <;> rfl) ?_
  refine RunsTo.next_at (by simp [sbpf, hpc2]) (i1080 f)
    (exec_jmp_to (by simp [sbpf, hpc2]) (by decide : jumpTarget 1080 480 = 1561)
      (by simp [sbpf, hr12, h0])) ?_
  refine RunsTo.next_at (by simp [sbpf]) (i1561 f)
    (exec_ja_to (by simp [sbpf]) (by decide : jumpTarget 1561 627 = 2189)) ?_
  refine RunsTo.next_at (by simp [sbpf]) (i2189 f)
    (exec_load_of_read _ _ _ _ _ _ rfl
      (stack_read_v3 f _ (s := 0x1300) (by simp only [sbpf]; omega) (by decide)
        (by simp [sbpf, hr102]))) ?_
  refine RunsTo.next_at (by simp [sbpf]) (i2190 f)
    (exec_ret_frame _ _ fr (by simp [sbpf, hfr2])) ?_
  exact RunsTo.done ⟨by simp [sbpf, hfrpc], by simp [sbpf], by simp [sbpf, hr02], hin2, hhp2, hro2⟩

/-- **Entry to exit, empty instruction data** (41 instructions). -/
theorem entry_rejects_empty (f : FeatureSet) (m : Machine) (hpc : m.pc = 6009)
    (hfr : m.frames = []) (hr10 : m.getReg 10 = 0x200001000)
    (hstk : 0x1320 ≤ m.mem.stack.size)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some 0) :
    ∃ m', ExitsIn (prog f) 41 m m' ∧ m'.getReg 0 = invalidInstructionData ∧
      m'.mem.input = m.mem.input ∧ m'.mem.heap = m.mem.heap ∧ m'.mem.rodata = m.mem.rodata := by
  have p1 := entry_to_proc f m hpc hfr hr10 0 hn hl (by decide)
  have p12 : RunsTo (prog f) 30 m (fun m2 =>
      m2.pc = 6106 ∧ m2.frames = [] ∧ m2.getReg 0 = 2 ∧
      m2.mem.input = m.mem.input ∧ m2.mem.heap = m.mem.heap ∧ m2.mem.rodata = m.mem.rodata) :=
    RunsTo.bind (k := 8) p1 fun m1 ⟨hpc1, ⟨fr, hfr1, hfrpc⟩, _, hr5, hr101, hm1⟩ => by
      have := proc_rejects_empty f m1 hpc1 fr hfr1 hfrpc hr5 hr101 (hm1 ▸ hstk)
      simpa [hm1] using this
  exact runsTo_then_exit (k := 11) p12 fun m2 ⟨hpc2, hfr2, hr02, hin2, hhp2, hro2⟩ => by
    obtain ⟨m', hx, hr, hm⟩ := error_epilogue_rejects f m2 hpc2 hfr2 hr02
    exact ⟨m', hx, hr, by rw [hm]; exact hin2, by rw [hm]; exact hhp2, by rw [hm]; exact hro2⟩

/-- **Entry to exit, any unknown tag outside `{0..7}`** (67 instructions). -/
theorem entry_rejects_unknown_tag (f : FeatureSet) (m : Machine) (hpc : m.pc = 6009)
    (hfr : m.frames = []) (hr10 : m.getReg 10 = 0x200001000)
    (hstk : 0x1320 ≤ m.mem.stack.size)
    (hin : ((m.getReg 1 + 16) >>> 32).toNat = 4) (len tag : U64)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some len)
    (ht : m.mem.read? (prog f).memCfg (m.getReg 1 + 16) 1 = some tag)
    (hlen : len ≠ 0) (hov : ¬ len + 16 < len)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2) (h3 : tag ≠ 3)
    (h4 : tag ≠ 4) (h5 : tag ≠ 5) (h6 : tag ≠ 6) (h7 : tag ≠ 7) :
    ∃ m', ExitsIn (prog f) 67 m m' ∧ m'.getReg 0 = invalidInstructionData ∧
      m'.mem.input = m.mem.input ∧ m'.mem.heap = m.mem.heap ∧ m'.mem.rodata = m.mem.rodata := by
  have p1 := entry_to_proc f m hpc hfr hr10 len hn hl hov
  have p12 : RunsTo (prog f) 56 m (fun m2 =>
      m2.pc = 6106 ∧ m2.frames = [] ∧ m2.getReg 0 = 2 ∧
      m2.mem.input = m.mem.input ∧ m2.mem.heap = m.mem.heap ∧ m2.mem.rodata = m.mem.rodata) :=
    RunsTo.bind (k := 34) p1 fun m1 ⟨hpc1, ⟨fr, hfr1, hfrpc⟩, hr4, hr5, hr101, hm1⟩ => by
      have := proc_rejects_unknown_tag f m1 hpc1 fr hfr1 hfrpc (hr5 ▸ hlen) hr101
        (hm1 ▸ hstk) (hr4 ▸ hin) tag (by rw [hm1, hr4]; exact ht) h0 h1 h2 h3 h4 h5 h6 h7
      simpa [hm1] using this
  exact runsTo_then_exit (k := 11) p12 fun m2 ⟨hpc2, hfr2, hr02, hin2, hhp2, hro2⟩ => by
    obtain ⟨m', hx, hr, hm⟩ := error_epilogue_rejects f m2 hpc2 hfr2 hr02
    exact ⟨m', hx, hr, by rw [hm]; exact hin2, by rw [hm]; exact hhp2, by rw [hm]; exact hro2⟩

/-- **Full `Svm.run` symbolic rejection** for any unknown tag outside `{0..7}`
under EVERY feature set `f`, EVERY `SyscallHandler σ`, EVERY host env `env`, and `cu ≥ 67`. -/
theorem run_rejects_unknown_tag (f : FeatureSet) (m : Machine) (hpc : m.pc = 6009)
    (hfr : m.frames = []) (hr10 : m.getReg 10 = 0x200001000)
    (hstk : 0x1320 ≤ m.mem.stack.size)
    (hin : ((m.getReg 1 + 16) >>> 32).toNat = 4) (len tag : U64)
    (hn : m.mem.read? (prog f).memCfg (m.getReg 1) 8 = some 0)
    (hl : m.mem.read? (prog f).memCfg (m.getReg 1 + 8) 8 = some len)
    (ht : m.mem.read? (prog f).memCfg (m.getReg 1 + 16) 1 = some tag)
    (hlen : len ≠ 0) (hov : ¬ len + 16 < len)
    (h0 : tag ≠ 0) (h1 : tag ≠ 1) (h2 : tag ≠ 2) (h3 : tag ≠ 3)
    (h4 : tag ≠ 4) (h5 : tag ≠ 5) (h6 : tag ≠ 6) (h7 : tag ≠ 7)
    {σ : Type} (h : SyscallHandler σ) (env : σ) (cu : Nat) (hcu : 67 ≤ cu) :
    ∃ m' : Machine, Svm.run (prog f) h ({ m with cu } : VmState) env =
        .exit ({ m' with cu := cu - 67 } : VmState) env ∧
      m'.getReg 0 = invalidInstructionData ∧
      m'.mem.input = m.mem.input ∧ m'.mem.heap = m.mem.heap ∧ m'.mem.rodata = m.mem.rodata := by
  obtain ⟨m', hx, hr, hin', hhp', hro'⟩ :=
    entry_rejects_unknown_tag f m hpc hfr hr10 hstk hin len tag hn hl ht hlen hov
      h0 h1 h2 h3 h4 h5 h6 h7
  exact ⟨m', hx.run h env cu hcu, hr, hin', hhp', hro'⟩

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

/-- **Concrete `Svm.run` from `Program.initState`.** Starting `pl_pools.so` at its ELF
entry point (`pc = 6009`) with 200,000 CU and input `[0x09]` exits after exactly 67 CU with
`r0 = InvalidInstructionData`, `input/heap/rodata` untouched, and host environment untouched. -/
theorem run_concrete_tag09 (f : FeatureSet) {σ : Type} (h : SyscallHandler σ) (env : σ) :
    ∃ m' : Machine, Svm.run (prog f) h ((prog f).initState 200000 mem09) env =
        .exit ({ m' with cu := 200000 - 67 } : VmState) env ∧
      m'.getReg 0 = invalidInstructionData ∧
      m'.mem.input = mem09.input ∧ m'.mem.heap = mem09.heap ∧ m'.mem.rodata = mem09.rodata := by
  have ⟨hn, hl, ht⟩ := read09 (prog f).memCfg
  have hr10 : ((prog f).initState 200000 mem09).toMachine.getReg 10 = 0x200001000 := by
    simp only [Program.initState, Machine.getReg, prog_version f, SbpfVersion.manualStackFrameBump,
      stackRegionStart, stackFrameSize]
    rfl
  have hstk : 0x1320 ≤ mem09.stack.size := by
    show 0x1320 ≤ (Array.replicate stackMax 0).size
    rw [Array.size_replicate]
    decide
  have hin : ((((prog f).initState 200000 mem09).toMachine.getReg 1 + 16) >>> 32).toNat = 4 := by
    have hr1 : ((prog f).initState 200000 mem09).toMachine.getReg 1 = inputRegionStart := by
      simp [Program.initState, Machine.getReg]
    rw [hr1]
    decide
  exact run_rejects_unknown_tag f ((prog f).initState 200000 mem09).toMachine
    (prog_entryPc f) rfl hr10 hstk hin 1 9 hn hl ht (by decide) (by decide)
    (by decide) (by decide) (by decide) (by decide) (by decide) (by decide) (by decide) (by decide)
    h env 200000 (by decide)

end BytecodeProofs.PlPools
