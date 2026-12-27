#!/usr/bin/env bash
# Deploy pl_oracle.so + pl_pools.so (sBPF v3) to Solana devnet or localnet.
# Usage:
#   ./scripts/deploy-devnet.sh --devnet [--keypair ~/.config/solana/pokeliquid-v3-devnet.json]
#   ./scripts/deploy-devnet.sh --local  [--keypair /tmp/local-payer.json]
set -euo pipefail
export PATH="/home/qwen/.local/bin:$PATH"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

MODE="${1:---devnet}"
KEYPAIR="${3:-$HOME/.config/solana/pokeliquid-v3-devnet.json}"

if [ "$MODE" = "--local" ]; then
  URL="http://127.0.0.1:8899"
elif [ "$MODE" = "--devnet" ]; then
  URL="https://api.devnet.solana.com"
else
  echo "Usage: $0 --devnet|--local [--keypair <path>]"; exit 1
fi

echo "Deploying Pokeliquid v3 (sBPF v3) to $URL using $(solana-keygen pubkey "$KEYPAIR")"
ORACLE_OUT=$(solana program deploy "$ROOT/programs/pl-oracle/target/deploy/pl_oracle.so" --url "$URL" --keypair "$KEYPAIR")
echo "$ORACLE_OUT"
POOLS_OUT=$(solana program deploy "$ROOT/programs/pl-pools/target/deploy/pl_pools.so" --url "$URL" --keypair "$KEYPAIR")
echo "$POOLS_OUT"
