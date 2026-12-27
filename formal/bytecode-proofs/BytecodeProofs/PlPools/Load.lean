-- SPDX-License-Identifier: AGPL-3.0-only
-- Uses lean-svm (https://github.com/asymmetric-research/lean-svm, AGPL-3.0); see NOTICE.
import BytecodeProofs.PlPools.Elf

/-!
# `pl_pools.so` (`4214646b`): sBPF v3 ELF load, static verification & SIMD-0500 deployability

ELF layout (re-checked in the Lean kernel):
* `.rodata` at file offset `0xe8` (232), `0x150` (336) bytes, mapped at `0x0`;
* `.text` at file offset `0x238` (568), `0xeb10` (60,176) bytes = 7,522 words, mapped at `0x1_0000_0000`;
* entry `0x1_0000_bbc8` -> entry pc `6009`.
-/

namespace BytecodeProofs.PlPools
open Svm

def loaded : Elf.Loaded :=
  ⟨.v3, elf.extract 232 (232 + 336 + 60176), 336, 336, 0, 7522, 60176, 6009, []⟩

theorem elf_size : elf.size = 61032 := natByteArray_size _ _

theorem elf_eq : elf = natByteArray 61032 elfNat := by unfold elf elfLen; rfl

theorem image_eq : loaded.image = (natByteArray 61032 elfNat).extract 232 (232 + 336 + 60176) := by
  show elf.extract _ _ = _
  rw [elf_eq]

theorem header_flags : (Elf.Ehdr.read elf 0).flags = 3 := by decide +kernel

theorem header_entry : (Elf.Ehdr.read elf 0).entry = 0x10000bbc8 := by decide +kernel

theorem header_peek : peekFacts elf 336 60176 232 0x100000000 = true := by decide +kernel

/-- **ELF load.** For every loader configuration admitting sBPF v3, `Svm.Elf.load` accepts `pl_pools.so`. -/
theorem load (cfg : Elf.Config) (h1 : cfg.minVersion ≤ 3) (h2 : 3 ≤ cfg.maxVersion) :
    Elf.load cfg elf = .ok loaded := by
  rw [load_strict_v3 cfg elf 336 60176 232 0x100000000 h1 h2
    (by rw [elf_size]; decide) header_flags header_peek, header_entry]
  rfl

/-- **ELF load under every feature set & deploy mode.** -/
theorem load_configFor (f : FeatureSet) (deploy : Bool) :
    Elf.load (Elf.configFor f deploy) elf = .ok loaded :=
  load _ (configFor_admits_v3 f deploy).1 (configFor_admits_v3 f deploy).2

/-- Kernel verification of all 7,522 sBPF v3 instruction words. -/
theorem vFrom_ok :
    vFrom .v3 7522 (opOf elfNat (232 + 336) 7522) (wordOf elfNat (232 + 336)) 7522 0 = true := by
  decide +kernel

theorem verify_image (p : Program) (hver : p.version = loaded.version)
    (htext : p.text = loaded.textWords) : verify p = .ok () :=
  verify_of_image loaded 61032 elfNat 232 (232 + 336 + 60176) image_eq (by decide) (by decide)
    (by decide) vFrom_ok p hver htext

/-- **Static verification.** `Svm.verify` accepts `pl_pools.so` under every feature set & deploy mode. -/
theorem verify_ok (f : FeatureSet) (deploy : Bool) :
    verify (loaded.toProgram f deploy) = .ok () :=
  verify_image _ rfl rfl

/-- **Deployable (SIMD-0500).** `Svm.deployable` accepts `pl_pools.so` under every feature set. -/
theorem deployable_ok (f current : FeatureSet) :
    deployable f elf true current = true := by
  have hcfg : Elf.load { Elf.configFor f true with minVersion := 3 } elf = .ok loaded :=
    load _ (Nat.le_refl 3) (configFor_admits_v3 f true).2
  simp only [deployable, ite_true, hcfg]
  rw [verify_image _ rfl rfl]
  decide

abbrev prog (f : FeatureSet) : Program := loaded.toProgram f false

theorem prog_version (f : FeatureSet) : (prog f).version = .v3 := rfl
theorem prog_entryPc (f : FeatureSet) : (prog f).entryPc = 6009 := rfl

theorem prog_text (f : FeatureSet) (pc : Nat) (h : pc < 7522) :
    (prog f).text[pc]? = some (wordOf elfNat (232 + 336) pc) :=
  text_getElem? loaded 61032 elfNat 232 (232 + 336 + 60176) image_eq (by decide) (by decide) f false pc h

theorem prog_instrAt (f : FeatureSet) (pc : Nat) (h : pc < 7522) :
    (prog f).instrAt pc = decode .v3 (RawInstr.ofWord (wordOf elfNat (232 + 336) pc)) := by
  simp only [Program.instrAt, prog_text f pc h, Option.bind_some, prog_version]

end BytecodeProofs.PlPools
