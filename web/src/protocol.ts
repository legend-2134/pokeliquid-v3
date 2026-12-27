// Canonical binary decoders, PDA derivations, math views, and instruction builders
// matching `programs/pl-oracle/src/lib.rs` and `programs/pl-pools/src/lib.rs` byte-for-byte.

import {
  ASSOCIATED_TOKEN_PROGRAM_ID,
  SYSTEM_PROGRAM_ID,
  TOKEN_PROGRAM_ID,
  type TransactionInstruction,
  base58Encode,
  bytesEqual,
  concatBytes,
  findProgramAddressSync,
  pubkeyBytes,
  sha256,
  utf8,
} from "./solana";

export const BPS = 10_000n;
export const SIDE_LONG = 0;
export const SIDE_SHORT = 1;

export type FeedStatus = "Active" | "StaleReduceOnly" | "SettledTwap";

export interface OracleState {
  marketId: Uint8Array;
  verifierKey: Uint8Array;
  minObsSlots: bigint;
  maxStepBps: bigint;
  ewmaAlphaBps: bigint;
  staleSlots: bigint;
  twapSettleSlots: bigint;
  seq: bigint;
  ewma: bigint;
  lastObsSlot: bigint;
  twapNum: bigint;
  twapDen: bigint;
  settledPrice: bigint;
  settled: boolean;
  verifierMode: number;
  bump: number;
}

export interface PoolState {
  oracleProgram: string;
  oracleAccount: string;
  marketId: Uint8Array;
  usdcMint: string;
  vaultUsdc: string;
  longMint: string;
  shortMint: string;
  longEscrow: string;
  shortEscrow: string;
  leverageX: bigint;
  maxTickMoveBps: bigint;
  maxFundingBps: bigint;
  fundingSlope: bigint;
  feeBps: bigint;
  minFirstDeposit: bigint;
  longBalance: bigint;
  longShares: bigint;
  shortBalance: bigint;
  shortShares: bigint;
  lastSeq: bigint;
  lastPrice: bigint;
  lastSlot: bigint;
  pendingDeposits: bigint;
  settled: boolean;
  bump: number;
}

export interface CommitState {
  pubkey?: string;
  pool: string;
  owner: string;
  commitId: bigint;
  amount: bigint;
  targetSeq: bigint;
  side: number;
  isDeposit: boolean;
  bump: number;
}

export interface PoolAddrs {
  pool: string;
  vault: string;
  longMint: string;
  shortMint: string;
  longEscrow: string;
  shortEscrow: string;
}

function u64LE(v: bigint): Uint8Array {
  const b = new Uint8Array(8);
  new DataView(b.buffer).setBigUint64(0, v, true);
  return b;
}

function readU64LE(data: Uint8Array, off: number): bigint {
  return new DataView(data.buffer, data.byteOffset + off, 8).getBigUint64(0, true);
}

function readU128LE(data: Uint8Array, off: number): bigint {
  const lo = readU64LE(data, off);
  const hi = readU64LE(data, off + 8);
  return lo | (hi << 64n);
}

function readPubkey(data: Uint8Array, off: number): string {
  return base58Encode(data.subarray(off, off + 32));
}

export function marketIdFromTcgplayer(productId: number, printing = "Foil"): Uint8Array {
  return sha256(utf8(`mpapi.tcgplayer.com:${productId}:${printing}`));
}

export function deriveOraclePda(oracleProgram: string, marketId: Uint8Array): string {
  const [pda] = findProgramAddressSync([utf8("pl_oracle"), marketId], oracleProgram);
  return pda;
}

export function derivePoolAddrs(
  poolsProgram: string,
  oraclePda: string,
  leverageX: number,
): PoolAddrs {
  const [pool] = findProgramAddressSync(
    [utf8("pl_pool"), pubkeyBytes(oraclePda), new Uint8Array([leverageX & 0xff])],
    poolsProgram,
  );
  const pb = pubkeyBytes(pool);
  const [vault] = findProgramAddressSync([utf8("pl_vault"), pb], poolsProgram);
  const [longMint] = findProgramAddressSync([utf8("pl_long_mint"), pb], poolsProgram);
  const [shortMint] = findProgramAddressSync([utf8("pl_short_mint"), pb], poolsProgram);
  const [longEscrow] = findProgramAddressSync([utf8("pl_escrow"), pb, new Uint8Array([0])], poolsProgram);
  const [shortEscrow] = findProgramAddressSync([utf8("pl_escrow"), pb, new Uint8Array([1])], poolsProgram);
  return { pool, vault, longMint, shortMint, longEscrow, shortEscrow };
}

export function deriveCommitPda(
  poolsProgram: string,
  pool: string,
  owner: string,
  commitId: bigint,
): string {
  const [pda] = findProgramAddressSync(
    [utf8("pl_commit"), pubkeyBytes(pool), pubkeyBytes(owner), u64LE(commitId)],
    poolsProgram,
  );
  return pda;
}

// ---------------------------------------------------------------------------
// Account Decoders (184B Oracle, 416B Pool, 104B Commit)
// ---------------------------------------------------------------------------

const ORACLE_DISC = utf8("PLORCL01");
const POOL_DISC = utf8("PLPOOL01");
const COMMIT_DISC = utf8("PLCMIT01");

export function decodeOracle(data: Uint8Array): OracleState | null {
  if (data.length !== 184 || !bytesEqual(data.subarray(0, 8), ORACLE_DISC)) return null;
  return {
    marketId: data.slice(8, 40),
    verifierKey: data.slice(40, 72),
    minObsSlots: readU64LE(data, 72),
    maxStepBps: readU64LE(data, 80),
    ewmaAlphaBps: readU64LE(data, 88),
    staleSlots: readU64LE(data, 96),
    twapSettleSlots: readU64LE(data, 104),
    seq: readU64LE(data, 112),
    ewma: readU64LE(data, 120),
    lastObsSlot: readU64LE(data, 128),
    twapNum: readU128LE(data, 136),
    twapDen: readU64LE(data, 152),
    settledPrice: readU64LE(data, 160),
    settled: data[168] !== 0,
    verifierMode: data[169]!,
    bump: data[170]!,
  };
}

export function decodePool(data: Uint8Array): PoolState | null {
  if (data.length !== 416 || !bytesEqual(data.subarray(0, 8), POOL_DISC)) return null;
  return {
    oracleProgram: readPubkey(data, 8),
    oracleAccount: readPubkey(data, 40),
    marketId: data.slice(72, 104),
    usdcMint: readPubkey(data, 104),
    vaultUsdc: readPubkey(data, 136),
    longMint: readPubkey(data, 168),
    shortMint: readPubkey(data, 200),
    longEscrow: readPubkey(data, 232),
    shortEscrow: readPubkey(data, 264),
    leverageX: readU64LE(data, 296),
    maxTickMoveBps: readU64LE(data, 304),
    maxFundingBps: readU64LE(data, 312),
    fundingSlope: readU64LE(data, 320),
    feeBps: readU64LE(data, 328),
    minFirstDeposit: readU64LE(data, 336),
    longBalance: readU64LE(data, 344),
    longShares: readU64LE(data, 352),
    shortBalance: readU64LE(data, 360),
    shortShares: readU64LE(data, 368),
    lastSeq: readU64LE(data, 376),
    lastPrice: readU64LE(data, 384),
    lastSlot: readU64LE(data, 392),
    pendingDeposits: readU64LE(data, 400),
    settled: data[408] !== 0,
    bump: data[409]!,
  };
}

export function decodeCommit(data: Uint8Array, pubkey?: string): CommitState | null {
  if (data.length !== 104 || !bytesEqual(data.subarray(0, 8), COMMIT_DISC)) return null;
  return {
    pubkey,
    pool: readPubkey(data, 8),
    owner: readPubkey(data, 40),
    commitId: readU64LE(data, 72),
    amount: readU64LE(data, 80),
    targetSeq: readU64LE(data, 88),
    side: data[96]!,
    isDeposit: data[97] !== 0,
    bump: data[98]!,
  };
}

// ---------------------------------------------------------------------------
// Analytical Helpers (matching Lean 4 Formal Spec)
// ---------------------------------------------------------------------------

export function oracleEffectiveStatus(o: OracleState, nowSlot: bigint): FeedStatus {
  if (o.settled) return "SettledTwap";
  if (nowSlot >= o.lastObsSlot + o.twapSettleSlots) return "SettledTwap";
  if (nowSlot >= o.lastObsSlot + o.staleSlots) return "StaleReduceOnly";
  return "Active";
}

export function effectiveLeverage(pool: PoolState): { longEff: number; shortEff: number } {
  const l = Number(pool.longBalance);
  const s = Number(pool.shortBalance);
  const k = Number(pool.leverageX);
  const matched = Math.min(l, s);
  return {
    longEff: l > 0 ? (k * matched) / l : 0,
    shortEff: s > 0 ? (k * matched) / s : 0,
  };
}

export function skewDirection(pool: PoolState): { label: string; imbalancePct: number } {
  const l = Number(pool.longBalance);
  const s = Number(pool.shortBalance);
  const tot = l + s;
  if (tot === 0) return { label: "Empty — waiting for JIT match", imbalancePct: 0 };
  if (l === s) return { label: "Balanced (0% skew)", imbalancePct: 0 };
  const pct = (Math.abs(l - s) / tot) * 100;
  return {
    label: l > s ? `Longs pay Shorts (${pct.toFixed(1)}% skew)` : `Shorts pay Longs (${pct.toFixed(1)}% skew)`,
    imbalancePct: pct,
  };
}

export function formatUsd6(microUsd: bigint): string {
  const neg = microUsd < 0n;
  const abs = neg ? -microUsd : microUsd;
  const whole = abs / 1_000_000n;
  const frac = (abs % 1_000_000n).toString().padStart(6, "0").slice(0, 2);
  return `${neg ? "-" : ""}$${whole.toLocaleString()}.${frac}`;
}

export function parseUsd6(input: string): bigint {
  const clean = input.trim().replace(/[$,]/g, "");
  if (!/^\d+(\.\d{0,6})?$/.test(clean)) throw new Error("Enter a valid USDC amount (up to 6 decimals)");
  const [w, f = ""] = clean.split(".");
  return BigInt(w!) * 1_000_000n + BigInt(f.padEnd(6, "0"));
}

// ---------------------------------------------------------------------------
// Instruction Builders (pl-oracle + pl-pools + ATA idempotent)
// ---------------------------------------------------------------------------

export function ixCreateAtaIdempotent(
  payer: string,
  ata: string,
  owner: string,
  mint: string,
): TransactionInstruction {
  return {
    programId: ASSOCIATED_TOKEN_PROGRAM_ID,
    keys: [
      { pubkey: payer, isSigner: true, isWritable: true },
      { pubkey: ata, isSigner: false, isWritable: true },
      { pubkey: owner, isSigner: false, isWritable: false },
      { pubkey: mint, isSigner: false, isWritable: false },
      { pubkey: SYSTEM_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([1]), // CreateIdempotent
  };
}

export function ixOracleSettleTwap(oracleProg: string, oraclePda: string): TransactionInstruction {
  return {
    programId: oracleProg,
    keys: [{ pubkey: oraclePda, isSigner: false, isWritable: true }],
    data: new Uint8Array([2]),
  };
}

export function ixCreatePool(
  poolsProg: string,
  oracleProg: string,
  payer: string,
  oraclePda: string,
  usdcMint: string,
  addrs: PoolAddrs,
  params: {
    leverageX: bigint;
    maxTickMoveBps: bigint;
    maxFundingBps: bigint;
    fundingSlope: bigint;
    feeBps: bigint;
    minFirstDeposit: bigint;
  },
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: payer, isSigner: true, isWritable: true },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
      { pubkey: usdcMint, isSigner: false, isWritable: false },
      { pubkey: addrs.pool, isSigner: false, isWritable: true },
      { pubkey: addrs.vault, isSigner: false, isWritable: true },
      { pubkey: addrs.longMint, isSigner: false, isWritable: true },
      { pubkey: addrs.shortMint, isSigner: false, isWritable: true },
      { pubkey: addrs.longEscrow, isSigner: false, isWritable: true },
      { pubkey: addrs.shortEscrow, isSigner: false, isWritable: true },
      { pubkey: SYSTEM_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: concatBytes(
      new Uint8Array([0]),
      pubkeyBytes(oracleProg),
      u64LE(params.leverageX),
      u64LE(params.maxTickMoveBps),
      u64LE(params.maxFundingBps),
      u64LE(params.fundingSlope),
      u64LE(params.feeBps),
      u64LE(params.minFirstDeposit),
    ),
  };
}

export function ixApplyTick(poolsProg: string, pool: string, oraclePda: string): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([1]),
  };
}

export function ixCommitDeposit(
  poolsProg: string,
  owner: string,
  pool: string,
  oraclePda: string,
  ownerUsdc: string,
  vaultUsdc: string,
  commitPda: string,
  side: number,
  commitId: bigint,
  amount: bigint,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: owner, isSigner: true, isWritable: true },
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: commitPda, isSigner: false, isWritable: true },
      { pubkey: SYSTEM_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: concatBytes(new Uint8Array([2, side & 1]), u64LE(commitId), u64LE(amount)),
  };
}

export function ixClaimDeposit(
  poolsProg: string,
  pool: string,
  commitPda: string,
  owner: string,
  sideMint: string,
  ownerShareAta: string,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: commitPda, isSigner: false, isWritable: true },
      { pubkey: owner, isSigner: false, isWritable: true },
      { pubkey: sideMint, isSigner: false, isWritable: true },
      { pubkey: ownerShareAta, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([3]),
  };
}

export function ixCancelStaleCommit(
  poolsProg: string,
  pool: string,
  oraclePda: string,
  commitPda: string,
  owner: string,
  sourceVault: string,
  ownerDestAta: string,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
      { pubkey: commitPda, isSigner: false, isWritable: true },
      { pubkey: owner, isSigner: false, isWritable: true },
      { pubkey: sourceVault, isSigner: false, isWritable: true },
      { pubkey: ownerDestAta, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([4]),
  };
}

export function ixCommitWithdraw(
  poolsProg: string,
  owner: string,
  pool: string,
  oraclePda: string,
  ownerShareAta: string,
  sideEscrow: string,
  commitPda: string,
  side: number,
  commitId: bigint,
  shares: bigint,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: owner, isSigner: true, isWritable: true },
      { pubkey: pool, isSigner: false, isWritable: false },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
      { pubkey: ownerShareAta, isSigner: false, isWritable: true },
      { pubkey: sideEscrow, isSigner: false, isWritable: true },
      { pubkey: commitPda, isSigner: false, isWritable: true },
      { pubkey: SYSTEM_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: concatBytes(new Uint8Array([5, side & 1]), u64LE(commitId), u64LE(shares)),
  };
}

export function ixClaimWithdraw(
  poolsProg: string,
  pool: string,
  commitPda: string,
  owner: string,
  sideMint: string,
  sideEscrow: string,
  vaultUsdc: string,
  ownerUsdc: string,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: commitPda, isSigner: false, isWritable: true },
      { pubkey: owner, isSigner: false, isWritable: true },
      { pubkey: sideMint, isSigner: false, isWritable: true },
      { pubkey: sideEscrow, isSigner: false, isWritable: true },
      { pubkey: vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([6]),
  };
}

export function ixTwapRedeem(
  poolsProg: string,
  owner: string,
  pool: string,
  sideMint: string,
  ownerShareAta: string,
  vaultUsdc: string,
  ownerUsdc: string,
  side: number,
  shares: bigint,
): TransactionInstruction {
  return {
    programId: poolsProg,
    keys: [
      { pubkey: owner, isSigner: true, isWritable: false },
      { pubkey: pool, isSigner: false, isWritable: true },
      { pubkey: sideMint, isSigner: false, isWritable: true },
      { pubkey: ownerShareAta, isSigner: false, isWritable: true },
      { pubkey: vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: concatBytes(new Uint8Array([7, side & 1]), u64LE(shares)),
  };
}

// ---------------------------------------------------------------------------
// Open vAMM MM Vault v2 (`pl-mm-vault`, 1008B `PLVMVT01`)
// ---------------------------------------------------------------------------

export interface MmVaultActivePos {
  market: string;
  posPda: string;
}

export interface MmVaultState {
  vammProgram: string;
  usdcMint: string;
  vaultUsdc: string;
  shareMint: string;
  botAuthority: string;
  minFirstDeposit: bigint;
  maxMarketBps: bigint;
  minLiquidBps: bigint;
  unwindTimeoutSlots: bigint;
  totalShares: bigint;
  lastBotSlot: bigint;
  nextPosId: bigint;
  vaultId: number;
  bump: number;
  authBump: number;
  active: MmVaultActivePos[];
}

export interface MmVaultAddrs {
  vault: string;
  auth: string;
  vaultUsdc: string;
  shareMint: string;
}

const MM_VAULT_DISC = utf8("PLVMVT01");

export function deriveMmVaultAddrs(
  vaultProg: string,
  vammProg: string,
  usdcMint: string,
  vaultId = 0,
): MmVaultAddrs {
  const [vault] = findProgramAddressSync(
    [utf8("pl_vamm_mm"), pubkeyBytes(vammProg), pubkeyBytes(usdcMint), new Uint8Array([vaultId & 0xff])],
    vaultProg,
  );
  const vb = pubkeyBytes(vault);
  const [auth] = findProgramAddressSync([utf8("pl_vamm_auth"), vb], vaultProg);
  const [vaultUsdc] = findProgramAddressSync([utf8("pl_vamm_usdc"), vb], vaultProg);
  const [shareMint] = findProgramAddressSync([utf8("pl_vamm_shares"), vb], vaultProg);
  return { vault, auth, vaultUsdc, shareMint };
}

export function decodeMmVault(data: Uint8Array): MmVaultState | null {
  if (data.length !== 1008 || !bytesEqual(data.subarray(0, 8), MM_VAULT_DISC)) return null;
  const n = Math.min(data[227]!, 12);
  const active: MmVaultActivePos[] = [];
  for (let i = 0; i < n; i++) {
    const off = 240 + i * 64;
    active.push({
      market: readPubkey(data, off),
      posPda: readPubkey(data, off + 32),
    });
  }
  return {
    vammProgram: readPubkey(data, 8),
    usdcMint: readPubkey(data, 40),
    vaultUsdc: readPubkey(data, 72),
    shareMint: readPubkey(data, 104),
    botAuthority: readPubkey(data, 136),
    minFirstDeposit: readU64LE(data, 168),
    maxMarketBps: readU64LE(data, 176),
    minLiquidBps: readU64LE(data, 184),
    unwindTimeoutSlots: readU64LE(data, 192),
    totalShares: readU64LE(data, 200),
    lastBotSlot: readU64LE(data, 208),
    nextPosId: readU64LE(data, 216),
    vaultId: data[224]!,
    bump: data[225]!,
    authBump: data[226]!,
    active,
  };
}

export function markVammPosEquity(m: VammMarketState, p: VammPositionState): bigint {
  const x = m.baseReserveX;
  const y = m.quoteReserveY;
  const dx = p.baseSize;
  if (x <= 0n || y <= 0n || dx <= 0n) return 0n;
  const k = x * y;
  let closeNotional = 0n;
  if (p.side === SIDE_LONG) {
    const xNew = x + dx;
    const yNew = (k + xNew - 1n) / xNew;
    closeNotional = y > yNew ? y - yNew : 0n;
  } else {
    if (dx >= x) return 0n;
    const xNew = x - dx;
    const yNew = (k + xNew - 1n) / xNew;
    closeNotional = yNew > y ? yNew - y : 0n;
  }
  const curvePnl =
    p.side === SIDE_LONG ? closeNotional - p.entryNotional : p.entryNotional - closeNotional;
  const cumNow = p.side === SIDE_LONG ? m.cumFundingLong : m.cumFundingShort;
  const fundingOwed = ((cumNow - p.entryCumFunding) * dx) / 1_000_000_000_000n;
  const fee = (closeNotional * m.takerFeeBps + 9999n) / 10_000n;
  const eq = p.collateral + curvePnl - fundingOwed - fee;
  return eq > 0n ? eq : 0n;
}

export function ixMmDeposit(
  vaultProg: string,
  user: string,
  addrs: MmVaultAddrs,
  userUsdc: string,
  userShares: string,
  amount: bigint,
  activePositions: MmVaultActivePos[],
): TransactionInstruction {
  const keys = [
    { pubkey: user, isSigner: true, isWritable: false },
    { pubkey: addrs.vault, isSigner: false, isWritable: true },
    { pubkey: addrs.auth, isSigner: false, isWritable: false },
    { pubkey: addrs.vaultUsdc, isSigner: false, isWritable: true },
    { pubkey: addrs.shareMint, isSigner: false, isWritable: true },
    { pubkey: userUsdc, isSigner: false, isWritable: true },
    { pubkey: userShares, isSigner: false, isWritable: true },
    { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
  ];
  for (const ap of activePositions) {
    keys.push(
      { pubkey: ap.market, isSigner: false, isWritable: false },
      { pubkey: ap.posPda, isSigner: false, isWritable: false },
    );
  }
  return { programId: vaultProg, keys, data: concatBytes(new Uint8Array([1]), u64LE(amount)) };
}

export function ixMmWithdraw(
  vaultProg: string,
  user: string,
  addrs: MmVaultAddrs,
  userUsdc: string,
  userShares: string,
  burnShares: bigint,
  activePositions: MmVaultActivePos[],
): TransactionInstruction {
  const keys = [
    { pubkey: user, isSigner: true, isWritable: false },
    { pubkey: addrs.vault, isSigner: false, isWritable: true },
    { pubkey: addrs.auth, isSigner: false, isWritable: false },
    { pubkey: addrs.vaultUsdc, isSigner: false, isWritable: true },
    { pubkey: addrs.shareMint, isSigner: false, isWritable: true },
    { pubkey: userUsdc, isSigner: false, isWritable: true },
    { pubkey: userShares, isSigner: false, isWritable: true },
    { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
  ];
  for (const ap of activePositions) {
    keys.push(
      { pubkey: ap.market, isSigner: false, isWritable: false },
      { pubkey: ap.posPda, isSigner: false, isWritable: false },
    );
  }
  return { programId: vaultProg, keys, data: concatBytes(new Uint8Array([2]), u64LE(burnShares)) };
}

// ---------------------------------------------------------------------------
// Zero-Seed, Zero-Cap vAMM Perpetuals (`pl-vamm`, 352B `PLVAMM01` / 144B `PLVPOS01`)
// ---------------------------------------------------------------------------

export interface VammMarketState {
  oracleProg: string;
  oracleAcct: string;
  usdcMint: string;
  vaultUsdc: string;
  maxLeverage: bigint;
  maintMarginBps: bigint;
  takerFeeBps: bigint;
  maxFundingBps: bigint;
  fundingIntervalSlots: bigint;
  maxTxImpactBps: bigint;
  baseReserveX: bigint;
  quoteReserveY: bigint;
  longOiBase: bigint;
  shortOiBase: bigint;
  cumFundingLong: bigint;
  cumFundingShort: bigint;
  lastFundingSlot: bigint;
  insuranceBuffer: bigint;
  totalCollateral: bigint;
  nonce: number;
}

export interface VammPositionState {
  pubkey?: string;
  market: string;
  owner: string;
  posId: bigint;
  baseSize: bigint;
  entryNotional: bigint;
  collateral: bigint;
  entryCumFunding: bigint;
  side: number;
}

export interface VammAddrs {
  market: string;
  vaultUsdc: string;
}

const VAMM_MKT_DISC = utf8("PLVAMM01");
const VAMM_POS_DISC = utf8("PLVPOS01");

function readU128LE(buf: Uint8Array, off: number): bigint {
  const lo = readU64LE(buf, off);
  const hi = readU64LE(buf, off + 8);
  return lo + (hi << 64n);
}

function readI128LE(buf: Uint8Array, off: number): bigint {
  const u = readU128LE(buf, off);
  return u >= (1n << 127n) ? u - (1n << 128n) : u;
}

export function deriveVammAddrs(vammProg: string, oraclePda: string, nonce = 0): VammAddrs {
  const [market] = findProgramAddressSync(
    [utf8("pl_vamm_mkt"), pubkeyBytes(oraclePda), new Uint8Array([nonce & 0xff])],
    vammProg,
  );
  const [vaultUsdc] = findProgramAddressSync([utf8("pl_vamm_vault"), pubkeyBytes(market)], vammProg);
  return { market, vaultUsdc };
}

export function deriveVammPosPda(
  vammProg: string,
  market: string,
  owner: string,
  posId: bigint,
): string {
  const [pda] = findProgramAddressSync(
    [utf8("pl_vamm_pos"), pubkeyBytes(market), pubkeyBytes(owner), u64LE(posId)],
    vammProg,
  );
  return pda;
}

export function decodeVammMarket(data: Uint8Array): VammMarketState | null {
  if (data.length !== 352 || !bytesEqual(data.subarray(0, 8), VAMM_MKT_DISC)) return null;
  return {
    oracleProg: readPubkey(data, 8),
    oracleAcct: readPubkey(data, 40),
    usdcMint: readPubkey(data, 72),
    vaultUsdc: readPubkey(data, 104),
    maxLeverage: readU64LE(data, 136),
    maintMarginBps: readU64LE(data, 144),
    takerFeeBps: readU64LE(data, 152),
    maxFundingBps: readU64LE(data, 160),
    fundingIntervalSlots: readU64LE(data, 168),
    maxTxImpactBps: readU64LE(data, 176),
    baseReserveX: readU128LE(data, 184),
    quoteReserveY: readU128LE(data, 200),
    longOiBase: readU64LE(data, 216),
    shortOiBase: readU64LE(data, 224),
    cumFundingLong: readI128LE(data, 232),
    cumFundingShort: readI128LE(data, 248),
    lastFundingSlot: readU64LE(data, 264),
    insuranceBuffer: readU64LE(data, 272),
    totalCollateral: readU64LE(data, 280),
    nonce: data[296]!,
  };
}

export function decodeVammPosition(data: Uint8Array, pubkey?: string): VammPositionState | null {
  if (data.length !== 144 || !bytesEqual(data.subarray(0, 8), VAMM_POS_DISC)) return null;
  return {
    pubkey,
    market: readPubkey(data, 8),
    owner: readPubkey(data, 40),
    posId: readU64LE(data, 72),
    baseSize: readU64LE(data, 80),
    entryNotional: readU64LE(data, 88),
    collateral: readU64LE(data, 96),
    entryCumFunding: readI128LE(data, 104),
    side: data[120]!,
  };
}

export function vammMarkPrice(m: VammMarketState): bigint {
  return m.baseReserveX > 0n ? (m.quoteReserveY * 1_000_000n) / m.baseReserveX : 0n;
}

export function ixVammApplyFunding(vammProg: string, market: string, oraclePda: string): TransactionInstruction {
  return {
    programId: vammProg,
    keys: [
      { pubkey: market, isSigner: false, isWritable: true },
      { pubkey: oraclePda, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([1]),
  };
}

export function ixVammOpenPosition(
  vammProg: string,
  owner: string,
  market: string,
  ownerUsdc: string,
  vaultUsdc: string,
  posPda: string,
  side: number,
  posId: bigint,
  collateral: bigint,
  notional: bigint,
): TransactionInstruction {
  return {
    programId: vammProg,
    keys: [
      { pubkey: owner, isSigner: true, isWritable: true },
      { pubkey: market, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: posPda, isSigner: false, isWritable: true },
      { pubkey: SYSTEM_PROGRAM_ID, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: concatBytes(new Uint8Array([2, side & 1]), u64LE(posId), u64LE(collateral), u64LE(notional)),
  };
}

export function ixVammClosePosition(
  vammProg: string,
  owner: string,
  market: string,
  posPda: string,
  vaultUsdc: string,
  ownerUsdc: string,
): TransactionInstruction {
  return {
    programId: vammProg,
    keys: [
      { pubkey: owner, isSigner: true, isWritable: true },
      { pubkey: market, isSigner: false, isWritable: true },
      { pubkey: posPda, isSigner: false, isWritable: true },
      { pubkey: vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROGRAM_ID, isSigner: false, isWritable: false },
    ],
    data: new Uint8Array([3]),
  };
}
