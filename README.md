# Pokeliquid v3.6 — Formally Verified Pokémon Card Perpetuals on Solana

[![Website](https://img.shields.io/badge/Live-pokeliquid.xyz-3fb96a)](https://www.pokeliquid.xyz)
[![Solana](https://img.shields.io/badge/Solana-Mainnet%20v3.6-9945FF)](https://solscan.io/account/8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1)
[![Lean 4](https://img.shields.io/badge/Lean%204-74%20Math%20%2B%2038%20Bytecode%20Theorems-blue)](./formal)

Pokeliquid v3.6 is a zero-custody, zero-seed, zero-OI-cap virtual AMM perpetuals protocol for Pokémon cards, sealed products, and indexes on **Solana Mainnet**. Every core invariant is formally proven in **Lean 4** and verified down to deployed **sBPF v3 bytecode** with **`lean-svm`** across dual independent kernels (`leanchecker` + `nanoda_bin`, `0 sorry`, `0` custom axioms).

---

## Live Solana Mainnet Programs (v3.6 Hardened)

| Program | Mainnet Program ID | Size | Deployed SHA-256 | Upgrade Authority | Solscan |
| :--- | :--- | ---: | :--- | :--- | :--- |
| **`pl-oracle`** | `UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz` | `28,032 B` | `a6d078176948300073d1899e62debf68a5395cd9aec7b469599eed8c5b84bb03` | **`none` (`--final`)** | [View ↗](https://solscan.io/account/UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz) |
| **`pl-vamm`** | `8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1` | `53,312 B` | `7136bc9f76d849cf28fbc58f5fb2762b688860c493773fb172413caa4850d52e` | `Burn-in (OtterSec Verified)` | [View ↗](https://solscan.io/account/8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1) |
| **`pl-mm-vault`** | `8Sf1jedoWRJJhjHtJExkhpavrbuSkCr18dUN1Z625SU4` | `46,232 B` | `0241b3d5324255679f648db4e7054a2889dabda1770c181e9e858edab485885e` | `Burn-in (OtterSec Verified)` | [View ↗](https://solscan.io/account/8Sf1jedoWRJJhjHtJExkhpavrbuSkCr18dUN1Z625SU4) |

### Live Hardened Non-Custodial vAMM MM Vault #0 (`PLVMVT01`)
- **Vault PDA:** `4REbH83Q82wiVvfopuudCLsMEosjydCrQFhRgHqiEoov` ([Solscan ↗](https://solscan.io/account/4REbH83Q82wiVvfopuudCLsMEosjydCrQFhRgHqiEoov))
- **Vault Authority PDA:** `ShNtqUHPhLoyjK44rMJVtQdHvFnTu2sZnK5cfdA8Hkn`
- **Vault USDC Account:** `FEvMzjbPAKN1NkdaWvKbzq2R3BDEvcaTXjPVkFFQYnuw`
- **SPL Share Mint:** `9JzWsDkCAnG8YYUtmYToNZ4Ussop9AWmUE9eXFh9jjC3`
- **v3.6 Hardening Invariants:**
  - **Anti-Sandwich Conservative NAV:** `Deposit` prices open positions at `max(vamm_mark_eq, oracle_eq)`; `Withdraw` prices at `min(vamm_mark_eq, oracle_eq)` + `50 bps` LP-retained exit fee while positions are open (`0%` when flat).
  - **Liquidation-Safe Slot Pruning:** Liquidated/closed `Position` PDAs value at `$0` and can be pruned permissionlessly immediately (zero vault-brick risk).
  - **Strict 1x Unleveraged Arb:** On-chain `notional == collateral` enforcement, `25%` on-chain max market exposure (`5%` bot cap), `20%` instant liquid reserve, `30m` permissionless unwind escape hatch, zero operator withdrawal authority.

---

## Architecture

- **`programs/pl-oracle`** — Rate-limited EWMA oracle supporting Mode 1 Ed25519 attestation & Mode 0 Groth16 zkTLS proofs, 10% max step per update, and 30-day TWAP sunset.
- **`programs/pl-vamm`** — Minimal 6-tag (`0..5`) constant-product virtual AMM (`x · y = k`) with **$0 seed liquidity**, **zero OI caps**, **0.15% taker fee** routed 100% into each market's in-market insurance buffer, **2 bps/hr capped zero-sum funding**, **5% single-tx price impact guard**, and permissionless liquidations. (JIT & ReanchorDepth permanently removed in v3.6.)
- **`programs/pl-mm-vault`** — Minimal 5-tag (`0..4`) permissionless non-custodial 1x market-making vault with anti-sandwich dual-oracle NAV and liquidation-safe pruning.
- **`formal/`** — Complete Lean 4 formal verification suite (74 pure math theorems + 38 `lean-svm` sBPF v3 bytecode theorems over every compiled program word).
- **`mm-bot/` & `scripts/`** — Oracle, hourly funding & permissionless liquidation cranker (`vamm_cranker`), live-TCGplayer-confirmed half-peg MM bot with `-4%` stop-loss & `-5%` 1h circuit breaker (`vamm_mm_bot`), on-chain fill indexer, and live price-history recorder.

---

## Independent Verification

### 1. Verify On-Chain Bytecode Matches This Repo's Proven Binaries
```bash
solana program dump UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz /tmp/onchain_oracle.so --url https://api.mainnet-beta.solana.com
solana program dump 8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1 /tmp/onchain_vamm.so --url https://api.mainnet-beta.solana.com
solana program dump 8Sf1jedoWRJJhjHtJExkhpavrbuSkCr18dUN1Z625SU4 /tmp/onchain_vault.so --url https://api.mainnet-beta.solana.com
sha256sum /tmp/onchain_*.so formal/bytecode-proofs/bin/pl_{oracle,vamm,mm_vault}.so
```

### 2. Re-Run Lean 4 Dual-Kernel Formal Audit
```bash
./formal/audit.sh
```

### 3. Reproducible Build Toolchain
- `solanafoundation/solana-verifiable-build:4.4.2` (`solana-cli 4.4.2`, `--arch v3`)
- See [`ARCHITECTURE.md`](./ARCHITECTURE.md) and [`VAMM_SPEC.md`](./VAMM_SPEC.md) for full specification and theorem index.
