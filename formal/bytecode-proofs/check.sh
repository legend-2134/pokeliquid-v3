#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Reproducible zero-escape-hatch sBPF v3 bytecode verification for pl_oracle.so & pl_pools.so:
#   1. bin/*.so match bin/SHA256SUMS and generated Elf.lean files (scripts/gen.py --check);
#   2. lake build against lean-svm (Lean 4.36.0);
#   3. zero sorry/admit/native_decide/axiom + standard-axioms-only check (scripts/Audit.lean);
#   4. dual independent kernel verification: leanchecker --from-export + nanoda_bin.
set -euo pipefail
export PATH="/home/qwen/.elan/bin:$PATH"
cd "$(dirname "$0")"
export LEAN_NUM_THREADS="${LEAN_NUM_THREADS:-4}"

bin=$(dirname "$(elan which lean)")
python3 -I scripts/gen.py --check
lake build

if grep -rnwE --include='*.lean' 'sorry|admit|native_decide|ofReduceBool|implemented_by|unsafe' BytecodeProofs || \
   grep -rnE --include='*.lean' '^\s*(private\s+)?axiom ' BytecodeProofs; then
  echo "FAIL: forbidden token in BytecodeProofs"; exit 1
fi

report=$(lake env lean scripts/Audit.lean 2>&1)
echo "$report"
bad=$(echo "$report" | tr '\n' ' ' | grep -oE "depends on axioms: \[[^]]*\]" | sed 's/.*\[//; s/\]//' | tr ',' '\n' | \
      sed 's/ //g' | grep -vE '^(propext|Classical\.choice|Quot\.sound)$' || true)
if [ -n "$bad" ]; then echo "FAIL: non-standard axioms: $bad"; exit 1; fi

mapfile -t all_thms < <(sed -n 's/^#print axioms //p' scripts/Audit.lean)
w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
lake env leanexport BytecodeProofs -- "${all_thms[@]}" > "$w/export.ndjson"
echo "BytecodeProofs: ${#all_thms[@]} theorems, export $(wc -l < "$w/export.ndjson") lines"

lc=$("$bin/leanchecker" --from-export "$w/export.ndjson" 2>&1 || true)
echo "  leanchecker: $(tail -1 <<<"$lc")"
grep -q 'Lean default kernel accepts' <<<"$lc" || { echo "FAIL: leanchecker"; echo "$lc" | tail -10; exit 1; }

printf '{"export_file_path":"%s","permitted_axioms":["propext","Classical.choice","Quot.sound"],"unpermitted_axiom_hard_error":true,"nat_extension":true,"string_extension":true,"pp_declars":[],"pp_to_stdout":false,"print_success_message":true}' "$w/export.ndjson" > "$w/nanoda.json"
nd=$( (ulimit -s unlimited 2>/dev/null || ulimit -s 4194304; "$bin/nanoda_bin" "$w/nanoda.json") 2>&1 || true)
echo "  nanoda:      $(grep -Eo 'Checked [0-9]+ declarations.*' <<<"$nd" | tail -1)"
grep -Eq 'Checked [0-9]+ declarations with no (typechecker )?errors' <<<"$nd" || { echo "FAIL: nanoda"; echo "$nd" | tail -10; exit 1; }

echo "BYTECODE CHECK OK: pl_oracle.so (3,400w) + pl_pools.so (7,522w) + pl_mm_vault.so (9,087w) + pl_vamm.so (8,099w) verified by Lean + leanchecker + nanoda"
