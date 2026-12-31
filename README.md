# Pokeliquid v3.5 — Immutable, Formally Verified Pokémon Card Perpetuals on Solana

[![Website](https://img.shields.io/badge/Live-pokeliquid.xyz-3fb96a)](https://www.pokeliquid.xyz)
[![Solana](https://img.shields.io/badge/Solana-Mainnet%20Immutable-9945FF)](https://solscan.io/account/8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1)
[![Lean 4](https://img.shields.io/badge/Lean%204-74%20Math%20%2B%2038%20Bytecode%20Theorems-blue)](./formal)

Pokeliquid v3.5 is a zero-custody, zero-seed, zero-OI-cap virtual AMM perpetuals protocol for Pokémon cards, sealed products, and indexes on **Solana Mainnet**. Every core invariant is formally proven in **Lean 4** and verified down to deployed **sBPF v3 bytecode** with **`lean-svm`** across dual independent kernels (`leanchecker` + `nanoda_bin`, `0 sorry`, `0` custom axioms).

All three Solana Mainnet program upgrade authorities have been **permanently burned (`Authority: none`)**.

---

## Live Immutable Solana Mainnet Programs

| Program | Mainnet Program ID | Size | Deployed SHA-256 | Upgrade Authority | Solscan |
| :--- | :--- | ---: | :--- | :--- | :--- |
| **`pl-oracle`** | `UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz` | `28,032 B` | `a6d078176948300073d1899e62debf68a5395cd9aec7b469599eed8c5b84bb03` | **`none` (`--final`)** | [View ↗](https://solscan.io/account/UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz) |
| **`pl-vamm`** | `8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1` | `53,312 B` | `7136bc9f76d849cf28fbc58f5fb2762b688860c493773fb172413caa4850d52e` | **`none` (`--final`)** | [View ↗](https://solscan.io/account/8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1) |
| **`pl-mm-vault`** | `FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3` | `48,792 B` | `70fdb924f46b7c62afbe6c8009c9274852e06afd446f27f0da79c991fbbd1b40` | **`none` (`--final`)** | [View ↗](https://solscan.io/account/FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3) |

### Live Open Non-Custodial vAMM MM Vault #0 (`PLVMVT01`)
- **Vault PDA:** `ECD3YSWZtrwq9tXtkzE1NWJbSKCiGbw5mD8M1zw5GFnn` ([Solscan ↗](https://solscan.io/account/ECD3YSWZtrwq9tXtkzE1NWJbSKCiGbw5mD8M1zw5GFnn))
- **Vault Authority PDA:** `CzRQJWznY8bkKucEwa5usSZPF7DWScekKKkzDZaw2uTL`
- **Vault USDC Account:** `9Sggp5jF6T2byYhbN9mW3NmiLpBgJXWuo7Yxh4j2VFNq`
- **SPL Share Mint:** `G1madqE73HgBARPqVt7x8w1SGo5dsgB9nBDtYaAsYWWB`
- **Invariants:** 0% vault fee, instant deposit/withdraw from 20% minimum liquid reserve, 25% max single-market exposure, 30-min permissionless unwind if bot idles, zero operator withdrawal authority.

---

## Architecture

- **`programs/pl-oracle`** — Rate-limited EWMA oracle supporting Mode 1 Ed25519 attestation & Mode 0 Groth16 zkTLS proofs, 10% max step per update, and 30-day TWAP sunset.
- **`programs/pl-vamm`** — Constant-product virtual AMM (`x · y = k`) with **$0 seed liquidity**, **zero OI caps**, **0.15% taker fee** routed 100% into each market's in-market insurance buffer, **2 bps/hr capped zero-sum funding**, **5% single-tx price impact guard**, permissionless liquidations, depth re-anchoring, and 2-second JIT maker auctions.
- **`programs/pl-mm-vault`** — Permissionless non-custodial market-making vault whose keeper bot can *only* open/close positions inside `pl-vamm` (curve-arb + JIT fills) and can never withdraw funds to itself.
- **`formal/`** — Complete Lean 4 formal verification suite (74 pure math theorems + 38 `lean-svm` sBPF v3 bytecode theorems over every compiled program word).
- **`mm-bot/` & `scripts/`** — Oracle & funding cranker, automated curve-arb MM vault bot, on-chain fill indexer, and live price-history recorder.

---

## Independent Verification

### 1. Verify On-Chain Bytecode Matches This Repo's Proven Binaries
```bash
solana program dump UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz /tmp/onchain_oracle.so --url https://api.mainnet-beta.solana.com
solana program dump 8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1 /tmp/onchain_vamm.so --url https://api.mainnet-beta.solana.com
solana program dump FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3 /tmp/onchain_vault.so --url https://api.mainnet-beta.solana.com
sha256sum /tmp/onchain_*.so formal/bytecode-proofs/bin/pl_{oracle,vamm,mm_vault}.so
```

### 2. Re-Run Lean 4 Dual-Kernel Formal Audit
```bash
./formal/audit.sh
```

### 3. Reproducible Build Toolchain
- `solana-cli 4.4.2` (`Agave`)
- `cargo-build-sbf 4.5.0` (`platform-tools v1.57`, `Rust 1.95.0`, target `sbpfv3-solana-solana`)
- See [`ARCHITECTURE.md`](./ARCHITECTURE.md) and [`VAMM_SPEC.md`](./VAMM_SPEC.md) for full specification and theorem index.
