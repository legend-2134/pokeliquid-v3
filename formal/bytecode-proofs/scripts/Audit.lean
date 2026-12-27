-- SPDX-License-Identifier: AGPL-3.0-only
import BytecodeProofs

-- pl_oracle.so: ELF load, static verify, SIMD-0500 deployable
#print axioms BytecodeProofs.PlOracle.load
#print axioms BytecodeProofs.PlOracle.load_configFor
#print axioms BytecodeProofs.PlOracle.verify_ok
#print axioms BytecodeProofs.PlOracle.deployable_ok
#print axioms BytecodeProofs.PlOracle.prog_version
#print axioms BytecodeProofs.PlOracle.prog_entryPc

-- pl_oracle.so: exhaustive syscall & single-CPI confinement
#print axioms BytecodeProofs.PlOracle.syscalls_confined
#print axioms BytecodeProofs.PlOracle.cpi_only_at_pc354

-- pl_oracle.so: symbolic & concrete unknown-tag rejection traces
#print axioms BytecodeProofs.PlOracle.dispatch_rejects
#print axioms BytecodeProofs.PlOracle.entry_rejects_empty
#print axioms BytecodeProofs.PlOracle.entry_rejects_unknown_tag
#print axioms BytecodeProofs.PlOracle.run_rejects_unknown_tag
#print axioms BytecodeProofs.PlOracle.run_concrete_tag09

-- pl_pools.so: ELF load, static verify, SIMD-0500 deployable
#print axioms BytecodeProofs.PlPools.load
#print axioms BytecodeProofs.PlPools.load_configFor
#print axioms BytecodeProofs.PlPools.verify_ok
#print axioms BytecodeProofs.PlPools.deployable_ok
#print axioms BytecodeProofs.PlPools.prog_version
#print axioms BytecodeProofs.PlPools.prog_entryPc

-- pl_pools.so: exhaustive syscall & 4-site CPI confinement
#print axioms BytecodeProofs.PlPools.syscalls_confined
#print axioms BytecodeProofs.PlPools.cpi_only_at_four_sites

-- pl_pools.so: symbolic & concrete unknown-tag rejection traces
#print axioms BytecodeProofs.PlPools.error_epilogue_rejects
#print axioms BytecodeProofs.PlPools.entry_rejects_empty
#print axioms BytecodeProofs.PlPools.entry_rejects_unknown_tag
#print axioms BytecodeProofs.PlPools.run_rejects_unknown_tag
#print axioms BytecodeProofs.PlPools.run_concrete_tag09

-- pl_mm_vault.so: ELF load, static verify, SIMD-0500 deployable
#print axioms BytecodeProofs.PlMmVault.load
#print axioms BytecodeProofs.PlMmVault.load_configFor
#print axioms BytecodeProofs.PlMmVault.verify_ok
#print axioms BytecodeProofs.PlMmVault.deployable_ok
#print axioms BytecodeProofs.PlMmVault.prog_version
#print axioms BytecodeProofs.PlMmVault.prog_entryPc

-- pl_vamm.so: ELF load, static verify, SIMD-0500 deployable
#print axioms BytecodeProofs.PlVamm.load
#print axioms BytecodeProofs.PlVamm.load_configFor
#print axioms BytecodeProofs.PlVamm.verify_ok
#print axioms BytecodeProofs.PlVamm.deployable_ok
#print axioms BytecodeProofs.PlVamm.prog_version
#print axioms BytecodeProofs.PlVamm.prog_entryPc
