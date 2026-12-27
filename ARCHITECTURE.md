# Pokeliquid v3 — Immutable, $0-TVL PvP Perpetual Pools + Open JIT MM Vault

Pokeliquid v3 replaces the custodial Node/SQLite v2 engine with a **zero-admin, immutable, $0-protocol-TVL**
perpetuals protocol on Solana — paired with a **separate, open, non-custodial, closed-loop JIT Market-Maker Vault**
where anyone can deposit USDC to earn skew funding & spread — formally verified top-to-bottom in Lean 4.

## Live Solana Mainnet Deployment

| Component | Mainnet Address | Size / Binary SHA-256 | Notes |
|---|---|---|---|
| **`pl-oracle`** | `UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz` | `28,032 B` (`a6d07817...`) | 8 flagship TCG markets live (Mode 1 Ed25519; Mode 0 Groth16 ready) |
| **`pl-pools`** | `7KwF8TatzGgKNBLtGMRX1ceoFXGRmvjmbY5vHtadxbL` | `61,032 B` (`4214646b...`) | 8 isolated 2x PvP perpetual pools live |
| **`pl-mm-vault`** | `FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3` | `73,536 B` (`f389d247...`) | Open non-custodial JIT MM Vault (`PLMMVT01`) |
| **`pl-vamm`** | `2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K` | `65,600 B` (`867fd48b...`) | Zero-seed, zero-cap, wash-trade-proof vAMM perps (`PLVAMM01`, 8 live markets) |
| **Open MM Vault #0** | `41XaznYboQTgW6bW9uDSB9X73eSJ5E89hb33RfE9EUbW` | Share mint `Dpxukcvtkv2JMqUYWvx47kDbUpe7QS2zqkVF1yEnoWeM` | 25% max/card, 20% instant-withdraw reserve, 4,500-slot (~30m) permissionless unwind |
| **Static RPC Terminal** | `https://www.pokeliquid.xyz` (`/v3/index.html`) | `48 KB` total (`app.js` 33 KB) | Zero backend, zero npm deps, direct Solana JSON-RPC |

*(Upgrade authority on all 3 programs is held temporarily by `FuAxDCdPd7cAwwp5ZozWKV8cZvGtT1urKmq9bdh1dj1F` for post-launch smoke testing until explicitly burned `--final`.)*

## Architecture Overview

1. **`programs/pl-oracle` (Immutable zkTLS Oracle & Permissionless Market Factory — 28,032 B sBPF v3)**
   - Verifies permissionless BN254 Groth16 (`sol_alt_bn128_group_op` + `sol_sha256` 704 B VK pinning, Mode 0)
     or Ed25519 (`Ed25519SigVerify` precompile + `Sysvar1nstructions`, Mode 1) attestations of upstream Pokémon
     TCG feeds — **zero oracle admin key**.
   - Enforces minimum slot spacing (`minObsSlots ≥ 5`), hard per-observation step clamping (`maxStepBps < 10_000`),
     and integer EWMA smoothing (`formal/Pokeliquid/Oracle.lean`).
   - Deterministic, permissionless feed-death sunset (`Active → StaleReduceOnly → SettledTwap`) freezes the
     exact on-chain cumulative TWAP so no admin upgrade is ever needed if an upstream API breaks.

2. **`programs/pl-pools` (Immutable JIT-Balanced PvP Perpetual Pools — 61,032 B sBPF v3)**
   - **$0 required protocol TVL**, **zero liquidations**, **zero bad debt**, **zero cross-market contagion**.
   - Every market is an isolated Long Pool (`L`) vs. Short Pool (`S`) with SPL share tokens and immutable genesis
     config (`leverageX ∈ [1, 5]`, `maxTickMoveBps < 10_000`, `maxFundingBps < 10_000`, `mintBurnFeeBps ≤ 200`).
   - **Matched-side value transfer:** `T = ⌊r · min(L, S)⌋` conserves `L + S` to the exact micro-USDC and guarantees
     strict positivity (`L > 0 ∧ S > 0 → L' > 0 ∧ S' > 0`) for any sequence of oracle prices.
   - **Skew funding:** majority side pays minority side only when `L > 0 ∧ S > 0` (preventing empty-side donation theft).
   - **Two-phase delayed commits (`targetSeq = oracle.seq + 1`):** eliminates oracle-latency front-running AND
     enables **Just-in-Time (JIT) balancing** before the tick lands.
   - **Fees retained in-pool:** 0% protocol extraction; full final redemption & `TwapRedeem` charge 0% (zero trapped dust).

3. **`programs/pl-mm-vault` (Separate, Open, Non-Custodial JIT MM Vault — 73,536 B sBPF v3)**
   - **Anyone can deposit USDC** and receive pro-rata SPL MM Vault shares valued against live mark-to-market NAV
     across free USDC + all active `pl-pools` positions + in-flight commits (`formal/Pokeliquid/MmVault.lean`).
   - **Closed-loop custody:** vault USDC can ONLY go to LP share-burn withdrawals or CPI into pinned `pl-pools`
     with the vault's own 0-byte `vault_auth` PDA (`["pl_mm_auth", vault]`) as `owner`. The bot authority has
     **zero withdrawal privilege** and cannot redirect funds.
   - **Hard on-chain risk caps:** `max_pool_bps` per card (25% on Vault #0), `min_liquid_bps` instant-withdraw
     reserve (20% on Vault #0), and **permissionless unwind escape hatch** (`Tag 6 JitCommitWithdraw`) if the
     bot ever goes offline for `unwind_timeout_slots` (~30 min).

4. **`zktls-prover/` (Real BN254 Groth16 zkTLS Prover Pipeline)**
   - `ark-groth16` + `ark-bn254` R1CS circuit (`ZkTlsOracleCircuit`) binding `[market_id_fr, raw_price_fr, next_seq_fr]`
     public inputs to private TLS response transcript & WebPKI root commitment witnesses, verified end-to-end
     against compiled `pl_oracle.so` inside LiteSVM.

5. **`mm-bot/` (Live Mainnet Cranker & Multi-Market JIT MM Bot Daemons)**
   - `mainnet_cranker` (`pokeliquid-v3-cranker.service`): sweeps TCGplayer sequentially (`< 1 req/s`), fast-settles
     pending commits within 20s, and runs `ApplyTick` across all 8 markets.
   - `vault_mm_bot` (`pokeliquid-v3-mmbot.service`): watches all 8 mainnet pools every 12s, enforces a 150 bps
     TCGplayer spot-vs-EWMA toxic-flow guard, JIT-matches net retail imbalance via `pl-mm-vault`, auto-claims
     ready commits, and auto-unwinds excess positions.

6. **`web/` (Zero-Backend, Zero-Dependency Static Solana RPC Trading Terminal)**
   - 48 KB static bundle (`web/dist/{index.html,styles.css,app.js}`), zero server, zero API proxy, zero npm deps.
   - Direct Solana JSON-RPC reads + Wallet Standard / injected wallet signing for both PvP perpetual pools AND
     one-click **Open JIT MM Vault** USDC deposits & share withdrawals with live mark-to-market NAV.

## Verification Pipeline (ZapLabs Bar — 112 Dual-Kernel Theorems)

| Layer | Artifact | Verified Result |
|---|---|---|
| **1. Pure Lean 4 Formal Spec & Proofs** | `formal/Pokeliquid/{Prelude,Oracle,Pool,MmVault,Vamm,AuditCheck}.lean` + `formal/audit.sh` | **74 theorems** (12 Prelude + 13 Oracle + 24 Pool + 8 MmVault + 17 Vamm), 0 sorry/admit/native_decide/axiom, accepted by `leanchecker` + `nanoda_bin` |
| **2. Verbatim Lean-vs-Rust Differential Suite** | `formal/VerifyVectors.lean` + `formal/diff/run.sh` | **29,340 vectors compared, 0 mismatches** |
| **3. On-Chain LiteSVM & Live Validator E2E** | `tests/tests/{e2e,mm_vault_e2e,vamm_e2e}.rs`, `mm-bot/tests/jit_litesvm.rs`, `zktls-prover/tests/groth16_litesvm.rs` | **10/10 integration & unit tests pass** (incl. live TCGplayer +30% wash-trade attack sim, $20k JIT whale match, 3-program MM Vault E2E, Groth16, live Agave validator) |
| **4. Zero-Backend Static RPC UI** | `web/{src,tests,dist}` (`bun test && bun run build`) | **9/9 unit tests pass (69 assertions)**, 38 KB JS zero-dependency static bundle + live mainnet Vault #0 & `ZARD-151` vAMM RPC decode verified |
| **5. `lean-svm` sBPF v3 Bytecode Proofs** | `formal/bytecode-proofs/{BytecodeProofs,check.sh}` | **38 theorems** on pinned `pl_oracle.so` (3,400w) + `pl_pools.so` (7,522w) + `pl_mm_vault.so` (9,087w) + `pl_vamm.so` (8,099w) — **28,108 sBPF v3 instructions** verified by `leanchecker` + `nanoda_bin` |
