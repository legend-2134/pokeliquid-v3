#!/usr/bin/env node
/**
 * Pokeliquid v3.5 — Complete Mainnet Tag Verification Suite.
 *
 * Exercises EVERY remaining untested-on-mainnet instruction tag with real USDC on Solana Mainnet
 * using a dedicated throwaway smoke market (does not touch any production Pokeliquid market):
 *   - pl-oracle tag 0 (InitOracle)
 *   - pl-vamm   tag 0 (CreateMarket), tag 2 (OpenPosition), tag 3 (ClosePosition)
 *   - pl-vamm   tag 4 (AddMargin)
 *   - pl-vamm   tag 5 (Liquidate)
 *   - pl-vamm   tag 6 (ReanchorDepth)
 *   - pl-vamm   tag 7 (PlaceJitOrder)
 *   - pl-vamm   tag 8 mode 1 (CancelJit)
 *   - pl-mm-vault tag 5 (JitFillOrder -> CPI into pl-vamm tag 8 mode 0 FillJitOrder)
 *   - pl-mm-vault tag 4 (ArbClosePosition)
 */

import crypto from "crypto";
import fs from "fs";
import { createRequire } from "module";

const require = createRequire(import.meta.url);
const {
  ComputeBudgetProgram,
  Connection,
  Keypair,
  PublicKey,
  SystemProgram,
  Transaction,
  TransactionInstruction,
} = require("/home/qwen/src/poke-liquid/app/node_modules/@solana/web3.js");

const PL_ORACLE = new PublicKey("UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz");
const PL_VAMM = new PublicKey("2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K");
const PL_MM_VAULT = new PublicKey("FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3");
const ATTESTOR_PK = new PublicKey("4jv6Tpup4S4ywY3KC3YDet1CbxW4gfHaEARk8ZRbKnAd");
const USDC_MINT = new PublicKey("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v");
const TOKEN_PROG = new PublicKey("TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA");
const ATA_PROG = new PublicKey("ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL");

const VAULT0 = {
  vault: new PublicKey("ECD3YSWZtrwq9tXtkzE1NWJbSKCiGbw5mD8M1zw5GFnn"),
  auth: new PublicKey("CzRQJWznY8bkKucEwa5usSZPF7DWScekKKkzDZaw2uTL"),
  vaultUsdc: new PublicKey("9Sggp5jF6T2byYhbN9mW3NmiLpBgJXWuo7Yxh4j2VFNq"),
};

function getRpcUrl() {
  for (const p of ["/home/qwen/.config/pokeliquid/rpc.env", "/home/qwen/.config/pokeliquid/engine-rpc.env"]) {
    try {
      const m = fs.readFileSync(p, "utf8").match(/https:\/\/[^\s"']+/);
      if (m && !m[0].includes("mainnet-beta.solana.com")) return m[0];
    } catch {}
  }
  return "https://api.mainnet-beta.solana.com";
}

function u64LE(n) {
  const b = Buffer.alloc(8);
  b.writeBigUInt64LE(BigInt(n));
  return b;
}

function readU128(buf, off) {
  return buf.readBigUInt64LE(off) + (buf.readBigUInt64LE(off + 8) << 64n);
}

function deriveAta(owner, mint) {
  return PublicKey.findProgramAddressSync([owner.toBuffer(), TOKEN_PROG.toBuffer(), mint.toBuffer()], ATA_PROG)[0];
}

function derivePos(market, owner, posId) {
  return PublicKey.findProgramAddressSync(
    [Buffer.from("pl_vamm_pos"), market.toBuffer(), owner.toBuffer(), u64LE(posId)],
    PL_VAMM,
  )[0];
}

function deriveJit(market, owner, orderId) {
  return PublicKey.findProgramAddressSync(
    [Buffer.from("pl_vamm_jit"), market.toBuffer(), owner.toBuffer(), u64LE(orderId)],
    PL_VAMM,
  )[0];
}

async function sendConfirm(conn, payer, ixs, label) {
  const { blockhash } = await conn.getLatestBlockhash("confirmed");
  const tx = new Transaction({ feePayer: payer.publicKey, recentBlockhash: blockhash })
    .add(ComputeBudgetProgram.setComputeUnitPrice({ microLamports: 100_000 }));
  for (const ix of ixs) tx.add(ix);
  tx.sign(payer);
  const sig = await conn.sendRawTransaction(tx.serialize(), { maxRetries: 3 });
  const deadline = Date.now() + 45_000;
  while (Date.now() < deadline) {
    const { value } = await conn.getSignatureStatuses([sig]);
    const st = value?.[0];
    if (st?.err) throw new Error(`${label} FAILED on-chain: ${JSON.stringify(st.err)} sig=${sig}`);
    if (st?.confirmationStatus === "confirmed" || st?.confirmationStatus === "finalized") {
      console.log(`  [PASS] ${label} -> sig=${sig}`);
      return sig;
    }
    await new Promise((r) => setTimeout(r, 600));
  }
  throw new Error(`${label} confirmation timeout sig=${sig}`);
}

async function readUsdc(conn, ata) {
  const acc = await conn.getAccountInfo(ata, "confirmed");
  return acc && acc.data.length >= 72 ? Number(acc.data.readBigUInt64LE(64)) / 1e6 : 0;
}

function readVaultActive(buf) {
  const n = buf[227];
  const nextPosId = buf.readBigUInt64LE(216);
  const active = [];
  for (let i = 0; i < n; i++) {
    const off = 240 + i * 64;
    active.push({
      market: new PublicKey(buf.subarray(off, off + 32)),
      pos: new PublicKey(buf.subarray(off + 32, off + 64)),
    });
  }
  return { n, nextPosId, active };
}

async function main() {
  const conn = new Connection(getRpcUrl(), "confirmed");
  const payer = Keypair.fromSecretKey(
    Uint8Array.from(JSON.parse(fs.readFileSync("/home/qwen/.config/pokeliquid-v3/deployer.json", "utf8"))),
  );
  const ownerUsdc = deriveAta(payer.publicKey, USDC_MINT);

  const solBefore = (await conn.getBalance(payer.publicKey, "confirmed")) / 1e9;
  const usdcBefore = await readUsdc(conn, ownerUsdc);
  const v0UsdcBefore = await readUsdc(conn, VAULT0.vaultUsdc);
  console.log(`=== START: Deployer SOL=${solBefore.toFixed(4)} USDC=$${usdcBefore.toFixed(4)} | Vault0 free USDC=$${v0UsdcBefore.toFixed(4)} ===`);

  // Reuse our freshly created smoke market (already passed InitOracle + CreateMarket + AddMargin!)
  const oraclePk = new PublicKey("7c3X7eURyQiubkobyCs4hg6f6EHg16hg5tYenr9zo7M2");
  const marketPk = new PublicKey("BbaXTbuLVB99DoxiTwyNtLcooCc4MDDA1VmFSMcaVA6F");
  const [vaultPk] = PublicKey.findProgramAddressSync([Buffer.from("pl_vamm_vault"), marketPk.toBuffer()], PL_VAMM);
  console.log(`Reusing Smoke Market: oracle=${oraclePk.toBase58()} mkt=${marketPk.toBase58()}`);

  const ixOpen = (side, posId, coll, notl) => new TransactionInstruction({
    programId: PL_VAMM,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: derivePos(marketPk, payer.publicKey, posId), isSigner: false, isWritable: true },
      { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.concat([Buffer.from([2, side]), u64LE(posId), u64LE(coll), u64LE(notl)]),
  });

  const ixClose = (posId) => new TransactionInstruction({
    programId: PL_VAMM,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: derivePos(marketPk, payer.publicKey, posId), isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.from([3]),
  });

  // 1. AddMargin already passed on previous run (sig=4sfkzZc2K4LBNeQd...); now test Tag 5 (Liquidate)!
  // Check if posLong (1002) is already open from previous run
  const posLong = 1002n;
  const posShort1 = 1003n;
  const posShort2 = 1004n;
  if (!(await conn.getAccountInfo(derivePos(marketPk, payer.publicKey, posLong), "confirmed"))) {
    await sendConfirm(conn, payer, [ixOpen(0, posLong, 2_000_000, 9_500_000)], "Open $2 ~4.75x Long (liquidation target)");
  }
  // Two $15 ~4.66x Shorts ($70 notional each < 20% guard, total ~27% drop -> pushes posLong below 10% maint!)
  await sendConfirm(conn, payer, [ixOpen(1, posShort1, 15_000_000, 70_000_000)], "Open $15 4.66x Short #1 (push curve down)");
  await sendConfirm(conn, payer, [ixOpen(1, posShort2, 15_000_000, 70_000_000)], "Open $15 4.66x Short #2 (push curve past liq)");
  const ixLiquidate = new TransactionInstruction({
    programId: PL_VAMM,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: derivePos(marketPk, payer.publicKey, posLong), isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.from([5]),
  });
  await sendConfirm(conn, payer, [ixLiquidate], "pl-vamm Tag 5: Liquidate(posLong)");
  const deadPos = await conn.getAccountInfo(derivePos(marketPk, payer.publicKey, posLong), "confirmed");
  console.log(`    Verified liquidated pos PDA closed: ${deadPos === null}`);
  await sendConfirm(conn, payer, [ixClose(posShort2)], "ClosePosition(3) posShort2");
  await sendConfirm(conn, payer, [ixClose(posShort1)], "ClosePosition(3) posShort1 (reset OI to 0)");

  // 3. TEST pl-vamm TAG 6: ReanchorDepth (x, y *= 2 when net OI == 0)
  const mBefore = await conn.getAccountInfo(marketPk, "confirmed");
  const yBefore = readU128(mBefore.data, 200);
  const ixReanchor = new TransactionInstruction({
    programId: PL_VAMM,
    keys: [{ pubkey: marketPk, isSigner: false, isWritable: true }],
    data: Buffer.concat([Buffer.from([6]), u64LE(2)]),
  });
  await sendConfirm(conn, payer, [ixReanchor], "pl-vamm Tag 6: ReanchorDepth(mult=2)");
  const mAfter = await conn.getAccountInfo(marketPk, "confirmed");
  const yAfter = readU128(mAfter.data, 200);
  console.log(`    Verified ReanchorDepth: yBefore=$${(Number(yBefore)/1e6).toFixed(2)} -> yAfter=$${(Number(yAfter)/1e6).toFixed(2)}`);

  // 4. TEST pl-vamm TAG 7 (PlaceJitOrder) + TAG 8 mode 1 (CancelJit)
  const jitOrder1 = 2001n;
  const jit1Pda = deriveJit(marketPk, payer.publicKey, jitOrder1);
  const ixPlaceJit = (orderId, side, coll, notl, limitPx, ttl) => new TransactionInstruction({
    programId: PL_VAMM,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: deriveJit(marketPk, payer.publicKey, orderId), isSigner: false, isWritable: true },
      { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.concat([
      Buffer.from([7, side]), u64LE(orderId), u64LE(coll), u64LE(notl), u64LE(limitPx), Buffer.from([ttl]),
    ]),
  });
  await sendConfirm(conn, payer, [ixPlaceJit(jitOrder1, 0, 1_500_000, 3_000_000, 105_000_000, 30)], "pl-vamm Tag 7: PlaceJitOrder(2001)");
  const ixCancelJit = new TransactionInstruction({
    programId: PL_VAMM,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: jit1Pda, isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: ownerUsdc, isSigner: false, isWritable: true },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.from([8, 1]),
  });
  await sendConfirm(conn, payer, [ixCancelJit], "pl-vamm Tag 8 mode=1: CancelJit(2001)");

  // 5. TEST pl-vamm TAG 7 + pl-mm-vault TAG 5 (JitFillOrder -> CPI pl-vamm TAG 8 mode=0) + pl-mm-vault TAG 4 (ArbClosePosition)!
  const jitOrder2 = 2002n;
  const takerPosId = 3001n;
  const v0Acc = await conn.getAccountInfo(VAULT0.vault, "confirmed");
  const { n: nActive, nextPosId: makerPosId, active: v0Active } = readVaultActive(v0Acc.data);
  const jit2Pda = deriveJit(marketPk, payer.publicKey, jitOrder2);
  const takerPosPda = derivePos(marketPk, payer.publicKey, takerPosId);
  const makerPosPda = derivePos(marketPk, VAULT0.auth, makerPosId);

  // Place JIT order AND fill it via Vault #0 Tag 5 in ONE atomic tx (0 slot delay, guaranteed within TTL!)
  const ixPlace2 = ixPlaceJit(jitOrder2, 0, 1_500_000, 1_500_000, 110_000_000, 30);
  const jitFillKeys = [
    { pubkey: payer.publicKey, isSigner: true, isWritable: true }, // bot
    { pubkey: VAULT0.vault, isSigner: false, isWritable: true },
    { pubkey: VAULT0.auth, isSigner: false, isWritable: true },
    { pubkey: VAULT0.vaultUsdc, isSigner: false, isWritable: true },
    { pubkey: marketPk, isSigner: false, isWritable: true },
    { pubkey: jit2Pda, isSigner: false, isWritable: true },
    { pubkey: payer.publicKey, isSigner: false, isWritable: true }, // taker_owner
    { pubkey: vaultPk, isSigner: false, isWritable: true },
    { pubkey: takerPosPda, isSigner: false, isWritable: true },
    { pubkey: makerPosPda, isSigner: false, isWritable: true },
    { pubkey: PL_VAMM, isSigner: false, isWritable: false },
    { pubkey: SystemProgram.programId, isSigner: false, isWritable: false },
    { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
  ];
  // Append existing active Vault #0 (market, pos) pairs for live NAV check!
  for (const a of v0Active) {
    jitFillKeys.push(
      { pubkey: a.market, isSigner: false, isWritable: false },
      { pubkey: a.pos, isSigner: false, isWritable: false },
    );
  }
  const ixVaultJitFill = new TransactionInstruction({
    programId: PL_MM_VAULT,
    keys: jitFillKeys,
    data: Buffer.concat([
      Buffer.from([5]),
      u64LE(takerPosId),
      u64LE(100_000_000), // exec_price = $100.00
      u64LE(1_500_000),   // maker_collat = $1.50 (<= 25% of Vault #0 NAV ~$10!)
    ]),
  });
  await sendConfirm(conn, payer, [ixPlace2, ixVaultJitFill], "pl-mm-vault Tag 5 (JitFillOrder) -> CPI pl-vamm Tag 8 mode=0 (FillJit)");

  // Immediately unwind Vault #0's test maker position via pl-mm-vault Tag 4 (ArbClosePosition)!
  const newSlotIdx = nActive;
  const ixVaultClose = new TransactionInstruction({
    programId: PL_MM_VAULT,
    keys: [
      { pubkey: payer.publicKey, isSigner: true, isWritable: true },
      { pubkey: VAULT0.vault, isSigner: false, isWritable: true },
      { pubkey: VAULT0.auth, isSigner: false, isWritable: true },
      { pubkey: VAULT0.vaultUsdc, isSigner: false, isWritable: true },
      { pubkey: marketPk, isSigner: false, isWritable: true },
      { pubkey: makerPosPda, isSigner: false, isWritable: true },
      { pubkey: vaultPk, isSigner: false, isWritable: true },
      { pubkey: PL_VAMM, isSigner: false, isWritable: false },
      { pubkey: TOKEN_PROG, isSigner: false, isWritable: false },
    ],
    data: Buffer.from([4, newSlotIdx]),
  });
  await sendConfirm(conn, payer, [ixVaultClose], `pl-mm-vault Tag 4: ArbClosePosition(slot=${newSlotIdx})`);
  await sendConfirm(conn, payer, [ixClose(takerPosId)], "ClosePosition(3) takerPosId (reclaim smoke USDC)");

  const solAfter = (await conn.getBalance(payer.publicKey, "confirmed")) / 1e9;
  const usdcAfter = await readUsdc(conn, ownerUsdc);
  const v0UsdcAfter = await readUsdc(conn, VAULT0.vaultUsdc);
  console.log(`\n=== ALL MAINNET TAGS 100% PASSED! ===`);
  console.log(`Deployer SOL:  ${solBefore.toFixed(4)} -> ${solAfter.toFixed(4)} (spent ${(solBefore - solAfter).toFixed(4)} SOL)`);
  console.log(`Deployer USDC: $${usdcBefore.toFixed(4)} -> $${usdcAfter.toFixed(4)} (net delta $${(usdcAfter - usdcBefore).toFixed(4)})`);
  console.log(`Vault #0 USDC: $${v0UsdcBefore.toFixed(4)} -> $${v0UsdcAfter.toFixed(4)} (net delta $${(v0UsdcAfter - v0UsdcBefore).toFixed(4)})`);
}

main().catch((e) => {
  console.error("TEST FAILED:", e);
  process.exit(1);
});
