-- SPDX-License-Identifier: AGPL-3.0-only
-- Uses lean-svm (https://github.com/asymmetric-research/lean-svm, AGPL-3.0); see NOTICE.
import BytecodeProofs.PlMmVault.Elf

/-!
# `pl_mm_vault.so` v3.6 (`0241b3d5`): sBPF v3 ELF load, static verification & SIMD-0500 deployability

ELF layout (re-checked in the Lean kernel):
* `.rodata` at file offset `0xe8` (232), `0x120` (288) bytes, mapped at `0x0`;
* `.text` at file offset `0x208` (520), `0xb170` (45,424) bytes = 5,678 words, mapped at `0x1_0000_0000`;
* entry `0x1_0000_84c8` -> entry pc `4249`.
-/

namespace BytecodeProofs.PlMmVault
open Svm

def loaded : Elf.Loaded :=
  ⟨.v3, elf.extract 232 (232 + 288 + 45424), 288, 288, 0, 5678, 45424, 4249, []⟩

theorem elf_size : elf.size = 46232 := natByteArray_size _ _

theorem elf_eq : elf = natByteArray 46232 elfNat := by unfold elf elfLen; rfl

theorem image_eq : loaded.image = (natByteArray 46232 elfNat).extract 232 (232 + 288 + 45424) := by
  show elf.extract _ _ = _
  rw [elf_eq]

theorem header_flags : (Elf.Ehdr.read elf 0).flags = 3 := by decide +kernel

theorem header_entry : (Elf.Ehdr.read elf 0).entry = 0x1000084c8 := by decide +kernel

theorem header_peek : peekFacts elf 288 45424 232 0x100000000 = true := by decide +kernel

/-- **ELF load.** For every loader configuration admitting sBPF v3, `Svm.Elf.load` accepts `pl_mm_vault.so` v3.6. -/
theorem load (cfg : Elf.Config) (h1 : cfg.minVersion ≤ 3) (h2 : 3 ≤ cfg.maxVersion) :
    Elf.load cfg elf = .ok loaded := by
  rw [load_strict_v3 cfg elf 288 45424 232 0x100000000 h1 h2
    (by rw [elf_size]; decide) header_flags header_peek, header_entry]
  rfl

/-- **ELF load under every feature set & deploy mode.** -/
theorem load_configFor (f : FeatureSet) (deploy : Bool) :
    Elf.load (Elf.configFor f deploy) elf = .ok loaded :=
  load _ (configFor_admits_v3 f deploy).1 (configFor_admits_v3 f deploy).2

/-- Kernel verification of all 5,678 sBPF v3 instruction words. -/
theorem vFrom_ok :
    vFrom .v3 5678 (opOf elfNat (232 + 288) 5678) (wordOf elfNat (232 + 288)) 5678 0 = true := by
  decide +kernel

theorem verify_image (p : Program) (hver : p.version = loaded.version)
    (htext : p.text = loaded.textWords) : verify p = .ok () :=
  verify_of_image loaded 46232 elfNat 232 (232 + 288 + 45424) image_eq (by decide) (by decide)
    (by decide) vFrom_ok p hver htext

/-- **Static verification.** `Svm.verify` accepts `pl_mm_vault.so` v3.6 under every feature set & deploy mode. -/
theorem verify_ok (f : FeatureSet) (deploy : Bool) :
    verify (loaded.toProgram f deploy) = .ok () :=
  verify_image _ rfl rfl

/-- **Deployable (SIMD-0500).** `Svm.deployable` accepts `pl_mm_vault.so` v3.6 under every feature set. -/
theorem deployable_ok (f current : FeatureSet) :
    deployable f elf true current = true := by
  have hcfg : Elf.load { Elf.configFor f true with minVersion := 3 } elf = .ok loaded :=
    load _ (Nat.le_refl 3) (configFor_admits_v3 f true).2
  simp only [deployable, ite_true, hcfg]
  rw [verify_image _ rfl rfl]
  decide

abbrev prog (f : FeatureSet) : Program := loaded.toProgram f false

theorem prog_version (f : FeatureSet) : (prog f).version = .v3 := rfl
theorem prog_entryPc (f : FeatureSet) : (prog f).entryPc = 4249 := rfl

theorem prog_text (f : FeatureSet) (pc : Nat) (h : pc < 5678) :
    (prog f).text[pc]? = some (wordOf elfNat (232 + 288) pc) :=
  text_getElem? loaded 46232 elfNat 232 (232 + 288 + 45424) image_eq (by decide) (by decide) f false pc h

theorem prog_instrAt (f : FeatureSet) (pc : Nat) (h : pc < 5678) :
    (prog f).instrAt pc = decode .v3 (RawInstr.ofWord (wordOf elfNat (232 + 288) pc)) := by
  simp only [Program.instrAt, prog_text f pc h, Option.bind_some, prog_version]

end BytecodeProofs.PlMmVault
