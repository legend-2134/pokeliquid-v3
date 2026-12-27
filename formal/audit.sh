#!/usr/bin/env bash
# Zero-escape-hatch formal proof audit for Pokeliquid v3:
#   1. clean lake build (0 errors, 0 warnings; warningAsError = true);
#   2. zero sorry / admit / native_decide / ofReduceBool / implemented_by / unsafe / axiom;
#   3. every theorem in Pokeliquid/*.lean is audited in AuditCheck.lean and uses only
#      standard Lean axioms (propext / Classical.choice / Quot.sound) or none;
#   4. dual independent kernel re-check via leanchecker --from-export and nanoda_bin.
set -euo pipefail
export LC_ALL=C
export PATH="/home/qwen/.elan/bin:$PATH"
cd "$(dirname "$0")"
export LEAN_NUM_THREADS="${LEAN_NUM_THREADS:-4}"

start=$(date +%s.%N)
if ! out=$(lake build 2>&1); then
  echo "$out" | grep -E "^(error|warning)" || echo "$out"
  echo "FAIL: lake build failed"
  exit 1
fi
if echo "$out" | grep -qE "^(warning|error)"; then
  echo "$out" | grep -E "^(warning|error)"
  echo "FAIL: warnings"
  exit 1
fi
end=$(date +%s.%N)

scan_files=(Pokeliquid Pokeliquid.lean)
hits=$(grep -rnwE --include="*.lean" "sorry|admit|native_decide|ofReduceBool|implemented_by|unsafe" "${scan_files[@]}" || true)
if [ -n "$hits" ]; then
  echo "FAIL: forbidden tokens:"
  echo "$hits"
  exit 1
fi
axhits=$(grep -rnE --include="*.lean" "^[[:space:]]*(private[[:space:]]+)?axiom[[:space:]]" "${scan_files[@]}" || true)
if [ -n "$axhits" ]; then
  echo "FAIL: custom axiom declaration:"
  echo "$axhits"
  exit 1
fi

report=$(lake env lean Pokeliquid/AuditCheck.lean 2>&1)
echo "$report"
flat=$(echo "$report" | tr '\n' ' ' | sed 's/  */ /g')
total=$(echo "$flat" | grep -oE "'[A-Za-z0-9_.]+' (depends on axioms|does not depend on any axioms)" | wc -l)
bad=$(echo "$flat" | grep -oE "depends on axioms: \[[^]]*\]" | sed 's/.*\[//; s/\]//' | tr ',' '\n' | \
      sed 's/ //g' | grep -vE '^(propext|Classical\.choice|Quot\.sound)$' || true)
if [ -n "$bad" ]; then
  echo "FAIL: non-standard axioms: $bad"
  exit 1
fi

theorems=$(grep -hcE "^(private )?theorem " Pokeliquid/*.lean | awk '{s+=$1} END{print s}')
[ "$total" -eq "$theorems" ] || { echo "FAIL: audited $total of $theorems theorems"; exit 1; }

missing=$(comm -23 \
  <(grep -hoE "^(private )?theorem [A-Za-z0-9_.]+" Pokeliquid/*.lean | awk '{print $NF}' | awk -F. '{print $NF}' | sort -u) \
  <(sed -n 's/^#print axioms //p' Pokeliquid/AuditCheck.lean | awk -F. '{print $NF}' | sort -u))
if [ -n "$missing" ]; then
  echo "FAIL: theorems missing from AuditCheck.lean: $missing"
  exit 1
fi

bin=$(dirname "$(elan which lean 2>/dev/null || command -v lean)")
for t in leanexport leanchecker nanoda_bin; do
  [ -x "$bin/$t" ] || { echo "FAIL: missing $bin/$t"; exit 1; }
done

mapfile -t all_thms < <(sed -n 's/^#print axioms //p' Pokeliquid/AuditCheck.lean)
[ "${#all_thms[@]}" -eq "$theorems" ] || { echo "FAIL: AuditCheck.lean count mismatch (${#all_thms[@]} vs $theorems)"; exit 1; }

w=$(mktemp -d); trap 'rm -rf "$w"' EXIT
lake env leanexport Pokeliquid -- "${all_thms[@]}" > "$w/export.ndjson"
echo "Pokeliquid: ${#all_thms[@]} theorems, export $(wc -l < "$w/export.ndjson") lines"

lc=$("$bin/leanchecker" --from-export "$w/export.ndjson" 2>&1 || true)
echo "  leanchecker: $(tail -1 <<<"$lc")"
grep -q "Lean default kernel accepts" <<<"$lc" || { echo "FAIL: leanchecker"; echo "$lc" | tail -10; exit 1; }

printf '{"export_file_path":"%s","permitted_axioms":["propext","Classical.choice","Quot.sound"],"unpermitted_axiom_hard_error":true,"nat_extension":true,"string_extension":true,"pp_declars":[],"pp_to_stdout":false,"print_success_message":true}' "$w/export.ndjson" > "$w/nanoda.json"
nd=$( (ulimit -s unlimited 2>/dev/null || ulimit -s 4194304; "$bin/nanoda_bin" "$w/nanoda.json") 2>&1 || true)
echo "  nanoda:      $(grep -Eo 'Checked [0-9]+ declarations.*' <<<"$nd" | tail -1)"
grep -Eq 'Checked [0-9]+ declarations with no (typechecker )?errors' <<<"$nd" || { echo "FAIL: nanoda"; echo "$nd" | tail -10; exit 1; }

echo "AUDIT OK: $theorems theorems, 0 sorry/admit/native_decide/axiom, leanchecker + nanoda accepted" \
  "(lake build $(awk -v a="$start" -v b="$end" 'BEGIN{printf "%.1f", b-a}')s)"
