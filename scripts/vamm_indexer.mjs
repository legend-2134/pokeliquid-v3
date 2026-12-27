#!/usr/bin/env node
/**
 * Pokeliquid v3.5 — On-Chain `pl-vamm` Fill & Mark Indexer.
 *
 * Watches all confirmed Solana Mainnet `pl-vamm` OpenPosition (tag 2) & ClosePosition (tag 3) txs,
 * records post-trade vAMM mark prices (`y / x`) into the live candle history, and publishes
 * `vamm-trades.json` to our public Gist so Activity & Trade History reflect every real fill.
 */

import crypto from "crypto";
import fs from "fs";
import { execFileSync } from "child_process";
import { createRequire } from "module";

const require = createRequire(import.meta.url);
const { Connection, PublicKey } = require("/home/qwen/src/poke-liquid/app/node_modules/@solana/web3.js");
const bs58 = require("/home/qwen/src/poke-liquid/app/node_modules/bs58");

const PL_ORACLE = new PublicKey("UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz");
const PL_VAMM = new PublicKey("2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K");
const USDC_MINT = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

const STATE_DIR = "/home/qwen/.local/share/pokeliquid-v3";
const TRADES_FILE = `${STATE_DIR}/vamm-trades.json`;
const RAW_TICKS_FILE = `${STATE_DIR}/ticks-raw.json`;
const HIST_FILE = `${STATE_DIR}/price-history.json`;
const GIST_ID = fs.readFileSync("/home/qwen/.config/pokeliquid-v3/price-history-gist.txt", "utf8").trim();
const MANIFEST = JSON.parse(fs.readFileSync("/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json", "utf8"));

const SYM_TO_META = {
  "POKE-TOP8": ["MODERN-CHASE", "MODERN-CHASE"],
  "ES-BOX": ["EVOLVING-SKIES-BB", "ES-BOX"],
  "151-BNDL": ["SV151-BUNDLE", "151-BNDL"],
  "PE-ETB": ["PRISMATIC-ETB", "ETB"],
  "ZARD-151": ["CHARIZARD-199/165-151", "CHARIZARD-151"],
  "MOONBREON": ["UMBREON-VMAX-AA-ES", "UMBREON-VMAX-AA"],
  "GREN-CR": ["GRENINJA-116/086-CR", "GRENINJA"],
  "ZARD-PFL": ["CHARIZARD-125/094-PFL", "CHARIZARD-X"],
  "GENG-AH": ["GENGAR-284/217-AH", "GENGAR"],
  "UMBR-PE": ["UMBREON-161/131-PE", "UMBREON"],
  "LATI-TU": ["LATIAS-LATIOS-GX-170-TU", "LATIAS-LATIOS-GX"],
  "MEW-PF": ["MEW-232/091-PF", "MEW"],
  "PIKA-SS": ["PIKACHU-238/191-SS", "PIKACHU-SS"],
  "GIRA-LO": ["GIRATINA-V-186/196-LO", "GIRATINA-V"],
  "LUGIA-ST": ["LUGIA-V-AA-ST", "LUGIA-V-AA"],
  "KARP-PE": ["MAGIKARP-203/193-PE", "MAGIKARP-IR"],
  "BLST-151": ["BLASTOISE-EX-200/165-151", "BLASTOISE-EX-200/165-151"],
  "VENU-151": ["VENUSAUR-EX-198/165-151", "VENUSAUR-EX-198/165-151"],
  "ZAPD-151": ["ZAPDOS-EX-202/165-151", "ZAPDOS-EX-202/165-151"],
  "SQRT-151": ["SQUIRTLE-170/165-151", "SQUIRTLE-170/165-151"],
  "CHRM-151": ["CHARMANDER-168/165-151", "CHARMANDER-168/165-151"],
  "PIKA-151": ["PIKACHU-173/165-151", "PIKACHU-IR-151"],
  "DRAG-AH": ["MEGA-DRAGONITE-EX-290/217-AH", "MEGA-DRAGONITE-SIR"],
  "MEWT-CZ": ["MEWTWO-VSTAR-GG44-CZ", "MEWTWO-VSTAR-GG44"],
  "GIRA-CZ": ["GIRATINA-GG69/GG70-CZ", "GIRATINA"],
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

function buildPdaLookup() {
  const map = new Map();
  for (const m of MANIFEST) {
    const pair = SYM_TO_META[m.symbol];
    if (pair) map.set(m.vamm_market_pda, { marketId: pair[0], pam: pair[1] });
  }
  const files = [
    "/home/qwen/src/poke-liquid/app/src/lib/markets.ts",
    "/home/qwen/src/poke-liquid/app/src/lib/markets-top.ts",
  ];
  for (const f of files) {
    const txt = fs.readFileSync(f, "utf8");
    const blocks = txt.match(/\{[^{}]+\}/g) || [];
    for (const blk of blocks) {
      const im = blk.match(/"?id"?\s*:\s*"([^"]+)"/);
      const pm = blk.match(/"?priceApiMarket"?\s*:\s*"([^"]+)"/);
      if (!im || !pm) continue;
      const midHash = crypto.createHash("sha256").update(`pokeliquid:v35:cat:${im[1]}`).digest();
      const [oraclePk] = PublicKey.findProgramAddressSync([Buffer.from("pl_oracle"), midHash], PL_ORACLE);
      const [mktPk] = PublicKey.findProgramAddressSync([Buffer.from("pl_vamm_mkt"), oraclePk.toBuffer(), Buffer.from([0])], PL_VAMM);
      const k = mktPk.toBase58();
      if (!map.has(k)) map.set(k, { marketId: im[1], pam: pm[1] });
    }
  }
  return map;
}

function decodeBase58(s) {
  return Buffer.from(bs58.default ? bs58.default.decode(s) : bs58.decode(s));
}

function readU64LE(buf, off) {
  return Number(buf.readBigUInt64LE(off));
}

async function fetchMarkMicro(conn, mktPda) {
  try {
    const info = await conn.getAccountInfo(new PublicKey(mktPda), "confirmed");
    if (!info || info.data.length !== 352) return 0;
    const x = info.data.readBigUInt64LE(184) + (info.data.readBigUInt64LE(192) << 64n);
    const y = info.data.readBigUInt64LE(200) + (info.data.readBigUInt64LE(208) << 64n);
    if (x <= 0n || y <= 0n) return 0;
    return Number((y * 1_000_000n) / x);
  } catch {
    return 0;
  }
}

function usdcDeltaForOwner(meta, ownerStr) {
  const sum = (list) =>
    (list || [])
      .filter((b) => b.mint === USDC_MINT && b.owner === ownerStr)
      .reduce((acc, b) => acc + BigInt(b.uiTokenAmount?.amount || "0"), 0n);
  return Number(sum(meta?.postTokenBalances) - sum(meta?.preTokenBalances));
}

function loadState() {
  try {
    return JSON.parse(fs.readFileSync(TRADES_FILE, "utf8"));
  } catch {
    return { updated_at: 0, trades: [] };
  }
}

function pushGist(files) {
  for (const [remoteName, localPath] of files) {
    try {
      execFileSync("gh", ["gist", "edit", GIST_ID, "-f", remoteName, localPath], { stdio: "pipe", timeout: 30_000 });
    } catch (e) {
      console.error("[indexer] gist edit err:", remoteName, e.message);
    }
  }
}

async function pollOnce(conn, lookup, state) {
  const seen = new Set(state.trades.map((t) => t.sig));
  const sigs = await conn.getSignaturesForAddress(PL_VAMM, { limit: 35 });
  const freshSigs = sigs.filter((s) => !s.err && !seen.has(s.signature)).reverse();
  if (!freshSigs.length) return false;

  let added = 0;
  const touchedMarks = new Map();

  for (const s of freshSigs) {
    let tx;
    try {
      tx = await conn.getTransaction(s.signature, { maxSupportedTransactionVersion: 0, commitment: "confirmed" });
    } catch {
      continue;
    }
    if (!tx || tx.meta?.err) continue;

    const msg = tx.transaction.message;
    const keys = (msg.staticAccountKeys || msg.accountKeys || []).map((k) => k.toBase58());
    const ixs = msg.compiledInstructions || msg.instructions || [];
    const inner = (tx.meta?.innerInstructions || []).flatMap((g) => g.instructions || []);
    const allIxs = [...ixs, ...inner];

    for (const ix of allIxs) {
      const progIdx = ix.programIdIndex;
      if (keys[progIdx] !== PL_VAMM.toBase58()) continue;
      let data;
      try {
        data = Buffer.isBuffer(ix.data) ? ix.data : typeof ix.data === "string" ? decodeBase58(ix.data) : Buffer.from(ix.data);
      } catch {
        continue;
      }
      const tag = data[0];
      if (tag !== 2 && tag !== 3) continue; // Only OpenPosition (2) and ClosePosition (3)

      const accIdxs = ix.accountKeyIndexes || ix.accounts || [];
      const wallet = keys[accIdxs[0]] || "";
      const marketPda = keys[accIdxs[1]] || "";
      const meta = lookup.get(marketPda);
      if (!meta || !wallet) continue;

      const ts = tx.blockTime || Math.floor(Date.now() / 1000);
      const markMicro = await fetchMarkMicro(conn, marketPda);
      if (markMicro > 0) touchedMarks.set(meta.pam, [ts, Number((markMicro / 1e6).toFixed(4))]);

      if (tag === 2 && data.length >= 26) {
        const direction = data[1] === 0 ? "long" : "short";
        const collateral = readU64LE(data, 10);
        const notional = readU64LE(data, 18);
        const leverage = collateral > 0 ? Math.max(1, Math.round(notional / collateral)) : 1;
        state.trades.unshift({
          id: state.trades.length + 1,
          ts,
          sig: s.signature,
          wallet,
          marketId: meta.marketId,
          pam: meta.pam,
          marketPda,
          action: "open",
          direction,
          collateral,
          notional,
          leverage,
          price: markMicro,
          pnl: null,
        });
        added++;
      } else if (tag === 3) {
        const delta = usdcDeltaForOwner(tx.meta, wallet);
        const priorOpen = state.trades.find((t) => t.action === "open" && t.wallet === wallet && t.marketPda === marketPda);
        const collateral = priorOpen?.collateral ?? 0;
        const notional = priorOpen?.notional ?? 0;
        const leverage = priorOpen?.leverage ?? 1;
        const direction = priorOpen?.direction ?? "long";
        const pnl = collateral > 0 ? delta - collateral : null;
        state.trades.unshift({
          id: state.trades.length + 1,
          ts,
          sig: s.signature,
          wallet,
          marketId: meta.marketId,
          pam: meta.pam,
          marketPda,
          action: "close",
          direction,
          collateral,
          notional,
          leverage,
          price: markMicro,
          pnl,
        });
        added++;
      }
      break;
    }
  }

  if (added === 0) return false;

  state.trades.sort((a, b) => b.ts - a.ts);
  state.trades = state.trades.slice(0, 200);
  state.updated_at = Math.floor(Date.now() / 1000);
  fs.mkdirSync(STATE_DIR, { recursive: true });
  fs.writeFileSync(TRADES_FILE, JSON.stringify(state));

  // Also inject post-trade mark ticks straight into ticks-raw.json & price-history.json so all users see live wicks!
  const gistFiles = [["vamm-trades.json", TRADES_FILE]];
  if (touchedMarks.size > 0 && fs.existsSync(HIST_FILE)) {
    try {
      const hist = JSON.parse(fs.readFileSync(HIST_FILE, "utf8"));
      const rawTicks = fs.existsSync(RAW_TICKS_FILE) ? JSON.parse(fs.readFileSync(RAW_TICKS_FILE, "utf8")) : {};
      for (const [pam, [ts, px]] of touchedMarks.entries()) {
        hist.latest[pam] = px;
        hist.series[pam] = [...(hist.series[pam] || []), [ts, px]].slice(-140);
        rawTicks[pam] = [...(rawTicks[pam] || []), [ts, px]].slice(-140);
      }
      hist.updated_at = state.updated_at;
      fs.writeFileSync(HIST_FILE, JSON.stringify(hist));
      fs.writeFileSync(RAW_TICKS_FILE, JSON.stringify(rawTicks));
      gistFiles.push(["price-history.json", HIST_FILE]);
    } catch (e) {
      console.error("[indexer] tick merge err:", e.message);
    }
  }

  pushGist(gistFiles);
  console.log(`[vamm-indexer] indexed +${added} fills (total=${state.trades.length}, marks=${touchedMarks.size})`);
  return true;
}

async function main() {
  const once = process.argv.includes("--once");
  const conn = new Connection(getRpcUrl(), "confirmed");
  const lookup = buildPdaLookup();
  const state = loadState();
  console.log(`[vamm-indexer] loaded ${lookup.size} catalog PDAs, ${state.trades.length} cached trades`);

  await pollOnce(conn, lookup, state);
  if (once) return;

  setInterval(() => {
    pollOnce(conn, lookup, state).catch((e) => console.error("[vamm-indexer] poll err:", e.message));
  }, 20_000);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
