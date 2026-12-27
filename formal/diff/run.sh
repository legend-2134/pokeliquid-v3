#!/usr/bin/env bash
set -euo pipefail
export PATH="/home/qwen/.elan/bin:/home/qwen/.cargo/bin:$PATH"
cd "$(dirname "$0")/.."
LEAN_NUM_THREADS="${LEAN_NUM_THREADS:-4}" lake build verify-vectors >/dev/null
lake exe verify-vectors > .lake/vectors.txt
nice -n 19 taskset -c 6-11 cargo run --quiet --release --manifest-path diff/Cargo.toml -- .lake/vectors.txt
