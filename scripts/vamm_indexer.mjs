#!/usr/bin/env node
/**
 * Pokeliquid v3.5 — On-Chain `pl-vamm` Fill, Mark & Permissionless Market Auto-Discovery Indexer.
 *
 * 1. Watches all confirmed Solana Mainnet `pl-vamm` CreateVammMarket (tag 0), OpenPosition (tag 2),
 *    and ClosePosition (tag 3) txs.
 * 2. Auto-discovers ANY newly spun-up catalog OR custom TCGplayer (`SPL Memo: pl:v35:tcg:<id>`)
 *    `pl-vamm` market whose `pl-oracle` uses our attestor key, appends it to
 *    `~/.config/pokeliquid-v3/vamm-flagship-mainnet.json` (so `vamm_cranker` and `vamm_mm_bot`
 *    automatically crank oracle updates, hourly funding, and Vault #0 arb!), and publishes
 *    custom markets to `custom-markets.json` in our public Gist for the frontend.
 * 3. Records post-trade vAMM mark prices (`y / x`) into live candle history and publishes
 *    `vamm-trades.json` to our public Gist.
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
const MEMO_PROGRAM = "MemoSq4gqABAXKb96qnH8TysNcWxMyWCqXgDLGmfcHr";
const PL_ATTESTOR = "3Q2p6c5B48yV3P1B9t38tK1b3c1A5hN7M6n8u2a5w6e2"; // checked dynamically from attestor.json below
const USDC_MINT = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

const STATE_DIR = "/home/qwen/.local/share/pokeliquid-v3";
const TRADES_FILE = `${STATE_DIR}/vamm-trades.json`;
const CUSTOM_FILE = `${STATE_DIR}/custom-markets.json`;
const COMMUNITY_CRANKER_FILE = `${STATE_DIR}/community-cranker.json`;
const CURSOR_FILE = `${STATE_DIR}/vamm-indexer-cursor.json`;
const MANIFEST_FILE = "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json";
const POLL_INTERVAL_MS = Number(process.env.VAMM_INDEXER_POLL_MS || "60000");
const RAW_TICKS_FILE = `${STATE_DIR}/ticks-raw.json`;
const HIST_FILE = `${STATE_DIR}/price-history.json`;
const GIST_ID = fs.readFileSync("/home/qwen/.config/pokeliquid-v3/price-history-gist.txt", "utf8").trim();

// Load real attestor pubkey so we only add markets whose on-chain oracle our cranker can sign for
function getAttestorPubkeyBase58() {
  try {
    const { Keypair } = require("/home/qwen/src/poke-liquid/app/node_modules/@solana/web3.js");
    const kp = Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync("/home/qwen/.config/pokeliquid-v3/attestor.json", "utf8"))));
    return kp.publicKey.toBase58();
  } catch {
    return PL_ATTESTOR;
  }
}
const ATTESTOR_PK = getAttestorPubkeyBase58();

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

function loadManifest() {
  try {
    return JSON.parse(fs.readFileSync(MANIFEST_FILE, "utf8"));
  } catch {
    return [];
  }
}

function loadCommunityCranker() {
  try {
    return JSON.parse(fs.readFileSync(COMMUNITY_CRANKER_FILE, "utf8"));
  } catch {
    return [];
  }
}

function saveCommunityCranker(list) {
  fs.mkdirSync(STATE_DIR, { recursive: true });
  const tmp = `${COMMUNITY_CRANKER_FILE}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(list, null, 2));
  fs.renameSync(tmp, COMMUNITY_CRANKER_FILE);
}

// IMPORTANT: Community spun-up markets NEVER auto-enroll into `vamm-flagship-mainnet.json` (which Vault #0 MM bot arbs).
// They only enter `community-cranker.json` (oracle + funding cranker) and stay pending 3-5d manual MM approval!
function appendToCommunityCrankerIfNew(entry) {
  const flagship = loadManifest();
  if (flagship.some((x) => x.vamm_market_pda === entry.vamm_market_pda)) return false;
  const list = loadCommunityCranker();
  if (list.some((x) => x.vamm_market_pda === entry.vamm_market_pda)) return false;
  list.push({ ...entry, mm_status: "pending_approval", discovered_at: Math.floor(Date.now() / 1000) });
  saveCommunityCranker(list);
  console.log(`[vamm-indexer] AUTO-DISCOVERED community market (oracle-only, MM pending 3-5d approval): ${entry.symbol} (${entry.vamm_market_pda})`);
  return true;
}

function loadCustomMarkets() {
  try {
    const j = JSON.parse(fs.readFileSync(CUSTOM_FILE, "utf8"));
    return Array.isArray(j?.markets) ? j.markets : [];
  } catch {
    return [];
  }
}

function saveCustomMarkets(markets) {
  fs.mkdirSync(STATE_DIR, { recursive: true });
  fs.writeFileSync(CUSTOM_FILE, JSON.stringify({ updated_at: Math.floor(Date.now() / 1000), markets }, null, 2));
}

function deriveVammVaultUsdc(marketPk) {
  return PublicKey.findProgramAddressSync([Buffer.from("pl_vamm_vault"), marketPk.toBuffer()], PL_VAMM)[0];
}

function buildPdaLookup() {
  const map = new Map();
  const manifest = loadManifest();
  for (const m of manifest) {
    const pair = SYM_TO_META[m.symbol];
    map.set(m.vamm_market_pda, {
      marketId: pair ? pair[0] : m.symbol,
      pam: pair ? pair[1] : m.symbol,
      name: m.name || m.symbol,
      tcgplayerId: m.tcgplayer_ids?.[0]?.[0] || null,
      category: m.category || "single",
      oraclePda: m.oracle_pda,
      vammMarketPda: m.vamm_market_pda,
      vammVaultUsdc: m.vamm_vault_usdc,
      marketIdHex: m.market_id_hex,
    });
  }
  const files = [
    "/home/qwen/src/poke-liquid/app/src/lib/markets.ts",
    "/home/qwen/src/poke-liquid/app/src/lib/markets-top.ts",
  ];
  for (const f of files) {
    if (!fs.existsSync(f)) continue;
    const txt = fs.readFileSync(f, "utf8");
    const blocks = txt.match(/\{[^{}]+\}/g) || [];
    for (const blk of blocks) {
      const im = blk.match(/"?id"?\s*:\s*"([^"]+)"/);
      const pm = blk.match(/"?priceApiMarket"?\s*:\s*"([^"]+)"/);
      if (!im || !pm) continue;
      const tm = blk.match(/"?tcgplayerId"?\s*:\s*(\d+)/);
      const nm = blk.match(/"?subtitle"?\s*:\s*"([^"]+)"/) || blk.match(/"?name"?\s*:\s*"([^"]+)"/);
      const imgm = blk.match(/"?image"?\s*:\s*"([^"]+)"/);
      const ty = blk.match(/"?type"?\s*:\s*"(CARDS|SEALED|INDEX)"/);
      const midHash = crypto.createHash("sha256").update(`pokeliquid:v35:cat:${im[1]}`).digest();
      const [oraclePk] = PublicKey.findProgramAddressSync([Buffer.from("pl_oracle"), midHash], PL_ORACLE);
      const [mktPk] = PublicKey.findProgramAddressSync([Buffer.from("pl_vamm_mkt"), oraclePk.toBuffer(), Buffer.from([0])], PL_VAMM);
      const k = mktPk.toBase58();
      if (!map.has(k)) {
        const t = ty ? ty[1] : "CARDS";
        const cleanSub = (nm ? nm[1] : im[1]).replace(/\\u00B7/gi, "·");
        map.set(k, {
          marketId: im[1],
          pam: pm[1],
          name: cleanSub.split("·")[0].trim(),
          subtitle: cleanSub,
          image: imgm ? imgm[1] : (tm ? `https://tcgplayer-cdn.tcgplayer.com/product/${tm[1]}_in_400x400.jpg` : ""),
          tcgplayerId: tm ? Number(tm[1]) : null,
          category: t === "INDEX" ? "index" : t === "SEALED" ? "sealed" : "single",
          oraclePda: oraclePk.toBase58(),
          vammMarketPda: k,
          vammVaultUsdc: deriveVammVaultUsdc(mktPk).toBase58(),
          marketIdHex: midHash.toString("hex"),
        });
      }
    }
  }
  for (const cm of loadCustomMarkets()) {
    if (cm.vammMarketPda && !map.has(cm.vammMarketPda)) {
      map.set(cm.vammMarketPda, {
        marketId: cm.id,
        pam: cm.priceApiMarket,
        name: cm.name,
        tcgplayerId: cm.tcgplayerId,
        category: cm.type === "SEALED" ? "sealed" : "single",
        oraclePda: cm.oraclePda,
        vammMarketPda: cm.vammMarketPda,
        vammVaultUsdc: cm.vammVaultUsdc,
        marketIdHex: cm.marketIdHex,
      });
    }
  }
  return map;
}

async function fetchTcgMetadata(productId) {
  let price = 0;
  try {
    const pr = await fetch(`https://mpapi.tcgplayer.com/v2/product/${productId}/pricepoints`, {
      headers: { "user-agent": "pokeliquid-v35-indexer/1.0" },
    });
    if (pr.ok) {
      const arr = await pr.json();
      for (const pref of ["Foil", "Holofoil", "Normal", "1st Edition Holofoil", "Unlimited Holofoil"]) {
        const row = Array.isArray(arr) ? arr.find((x) => x.printingType === pref && Number(x.marketPrice) > 0) : null;
        if (row) { price = Number(row.marketPrice); break; }
      }
      if (!price && Array.isArray(arr)) {
        const any = arr.find((x) => Number(x.marketPrice) > 0);
        if (any) price = Number(any.marketPrice);
      }
    }
  } catch {}

  let name = `TCGplayer #${productId}`;
  let setName = "Pokémon TCG";
  let isSealed = false;
  try {
    const sr = await fetch(`https://mp-search-api.tcgplayer.com/v1/search/request?q=${productId}&isList=false`, {
      method: "POST",
      headers: { "content-type": "application/json", "user-agent": "pokeliquid-v35-indexer/1.0" },
      body: JSON.stringify({ algorithm: "sales_dismax", from: 0, size: 5, filters: { term: { productLineName: ["pokemon", "pokemon-japan"] } } }),
    });
    if (sr.ok) {
      const sj = await sr.json();
      const hits = sj?.results?.[0]?.results || [];
      const hit = hits.find((h) => Number(h.productId) === Number(productId)) || hits[0];
      if (hit && Number(hit.productId) === Number(productId)) {
        name = hit.productName || name;
        setName = hit.setName || setName;
        isSealed = /sealed|booster|box|etb|bundle|tin|case|deck|collection/i.test(
          `${hit.productTypeName || ""} ${hit.productName || ""}`,
        );
        if (!price && Number(hit.marketPrice) > 0) price = Number(hit.marketPrice);
      }
    }
  } catch {}

  return { productId: Number(productId), name, setName, isSealed, price };
}

async function verifyOracleAttestor(conn, oraclePda) {
  try {
    const info = await conn.getAccountInfo(new PublicKey(oraclePda), "confirmed");
    if (!info || info.data.length < 72) return false;
    // pl_oracle header: [0..8] magic "PLORCL01", [8..40] market_id, [40..72] attestor
    if (Buffer.from(info.data.subarray(0, 8)).toString("ascii") !== "PLORCL01") return false;
    const att = new PublicKey(info.data.subarray(40, 72)).toBase58();
    return att === ATTESTOR_PK;
  } catch {
    return false;
  }
}

async function registerCustomTcgMarket(conn, lookup, productId, explicitTitle) {
  const id = `TCG-${productId}`;
  const midHash = crypto.createHash("sha256").update(`pokeliquid:v35:tcg:${productId}`).digest();
  const [oraclePk] = PublicKey.findProgramAddressSync([Buffer.from("pl_oracle"), midHash], PL_ORACLE);
  const [mktPk] = PublicKey.findProgramAddressSync([Buffer.from("pl_vamm_mkt"), oraclePk.toBuffer(), Buffer.from([0])], PL_VAMM);
  const vaultUsdcPk = deriveVammVaultUsdc(mktPk);

  // Must actually exist on-chain with our attestor!
  const [mktInfo, oracleOk] = await Promise.all([
    conn.getAccountInfo(mktPk, "confirmed"),
    verifyOracleAttestor(conn, oraclePk.toBase58()),
  ]);
  if (!mktInfo || mktInfo.data.length !== 352 || !oracleOk) return false;

  const meta = await fetchTcgMetadata(productId);
  const title = (explicitTitle && explicitTitle.trim()) || meta.name;
  const maxLev = Number(mktInfo.data.readBigUInt64LE(144)) || (meta.isSealed ? 5 : 3);
  const depthUsdc = meta.isSealed ? 25000 : 10000;

  const customList = loadCustomMarkets();
  let customChanged = false;
  if (!customList.some((c) => c.id === id)) {
    customList.unshift({
      id,
      priceApiMarket: id,
      name: `${id}-PERP`,
      subtitle: `${title} · ${meta.setName}`,
      type: meta.isSealed ? "SEALED" : "CARDS",
      badge: meta.isSealed ? "SEALED" : "TCG",
      live: true,
      maxLeverage: maxLev,
      tcgplayerId: Number(productId),
      image: `https://tcgplayer-cdn.tcgplayer.com/product/${productId}_in_400x400.jpg`,
      oraclePda: oraclePk.toBase58(),
      vammMarketPda: mktPk.toBase58(),
      vammVaultUsdc: vaultUsdcPk.toBase58(),
      marketIdHex: midHash.toString("hex"),
      createdAt: Math.floor(Date.now() / 1000),
    });
    saveCustomMarkets(customList);
    customChanged = true;
  }

  lookup.set(mktPk.toBase58(), {
    marketId: id,
    pam: id,
    name: title,
    tcgplayerId: Number(productId),
    category: meta.isSealed ? "sealed" : "single",
    oraclePda: oraclePk.toBase58(),
    vammMarketPda: mktPk.toBase58(),
    vammVaultUsdc: vaultUsdcPk.toBase58(),
    marketIdHex: midHash.toString("hex"),
  });

  appendToCommunityCrankerIfNew({
    symbol: id,
    name: title,
    category: meta.isSealed ? "sealed" : "single",
    market_id_hex: midHash.toString("hex"),
    tcgplayer_ids: [[Number(productId), "Auto"]],
    oracle_pda: oraclePk.toBase58(),
    vamm_market_pda: mktPk.toBase58(),
    vamm_vault_usdc: vaultUsdcPk.toBase58(),
    init_quote_depth_usdc: depthUsdc,
    max_leverage: maxLev,
    max_funding_bps_hr: 2,
  });

  return customChanged;
}

async function ensureCatalogMarketInManifest(conn, meta) {
  if (!meta || !meta.tcgplayerId || !meta.oraclePda || !meta.vammMarketPda) return false;
  if (!(await verifyOracleAttestor(conn, meta.oraclePda))) return false;
  let changed = false;

  const list = loadManifest();
  const isFlagship = list.some((x) => x.vamm_market_pda === meta.vammMarketPda);
  if (!isFlagship) {
    if (
      appendToCommunityCrankerIfNew({
        symbol: meta.pam.slice(0, 16),
        name: meta.name || meta.marketId,
        category: meta.category || "single",
        market_id_hex: meta.marketIdHex,
        tcgplayer_ids: [[Number(meta.tcgplayerId), "Auto"]],
        oracle_pda: meta.oraclePda,
        vamm_market_pda: meta.vammMarketPda,
        vamm_vault_usdc: meta.vammVaultUsdc,
        init_quote_depth_usdc: meta.category === "index" ? 50000 : meta.category === "sealed" ? 25000 : 10000,
        max_leverage: meta.category === "single" ? 3 : 5,
        max_funding_bps_hr: 2,
      })
    ) {
      changed = true;
    }
  }

  // Also publish every non-flagship spun-up market to custom-markets.json so it shows live in the Card Shop!
  if (!isFlagship) {
    const customList = loadCustomMarkets();
    if (!customList.some((c) => c.vammMarketPda === meta.vammMarketPda)) {
      customList.unshift({
        id: meta.marketId,
        priceApiMarket: meta.pam,
        name: `${meta.marketId}-PERP`,
        subtitle: meta.subtitle || meta.name || meta.marketId,
        type: meta.category === "sealed" ? "SEALED" : "CARDS",
        badge: meta.category === "sealed" ? "SEALED" : "LIVE",
        live: true,
        maxLeverage: meta.category === "single" ? 3 : 5,
        tcgplayerId: Number(meta.tcgplayerId),
        image: meta.image || `https://tcgplayer-cdn.tcgplayer.com/product/${meta.tcgplayerId}_in_400x400.jpg`,
        oraclePda: meta.oraclePda,
        vammMarketPda: meta.vammMarketPda,
        vammVaultUsdc: meta.vammVaultUsdc,
        marketIdHex: meta.marketIdHex,
        createdAt: Math.floor(Date.now() / 1000),
      });
      saveCustomMarkets(customList);
      changed = true;
    }
  }
  return changed;
}

async function startupScanOnChainMarkets(conn, lookup) {
  try {
    const accs = await conn.getProgramAccounts(PL_VAMM, {
      filters: [{ dataSize: 352 }],
      dataSlice: { offset: 0, length: 8 },
    });
    let added = 0;
    for (const a of accs) {
      const pda = a.pubkey.toBase58();
      const meta = lookup.get(pda);
      if (meta && meta.tcgplayerId) {
        if (await ensureCatalogMarketInManifest(conn, meta)) added++;
      }
    }
    if (added > 0) {
      console.log(`[vamm-indexer] startup scan auto-added +${added} live markets to manifest & custom-markets.json`);
      pushGist([["custom-markets.json", CUSTOM_FILE]]);
    }
  } catch (e) {
    console.error("[vamm-indexer] startup scan err:", e.message);
  }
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

function loadCursor() {
  try {
    const raw = JSON.parse(fs.readFileSync(CURSOR_FILE, "utf8"));
    const seenList = Array.isArray(raw.seenSigs) ? raw.seenSigs.slice(-500) : [];
    return { lastSig: typeof raw.lastSig === "string" ? raw.lastSig : null, seenSigs: seenList, seenSet: new Set(seenList) };
  } catch {
    return { lastSig: null, seenSigs: [], seenSet: new Set() };
  }
}

function saveCursor(cursor) {
  fs.mkdirSync(STATE_DIR, { recursive: true });
  const trimmed = cursor.seenSigs.slice(-500);
  cursor.seenSigs = trimmed;
  cursor.seenSet = new Set(trimmed);
  fs.writeFileSync(CURSOR_FILE, JSON.stringify({ lastSig: cursor.lastSig, seenSigs: trimmed }));
}

function pushGist(files) {
  for (const [remoteName, localPath] of files) {
    try {
      execFileSync("gh", ["gist", "edit", GIST_ID, "-f", remoteName, localPath], { stdio: "pipe", timeout: 30_000 });
    } catch {
      try {
        execFileSync("gh", ["gist", "edit", GIST_ID, "-a", localPath], { stdio: "pipe", timeout: 30_000 });
      } catch (e2) {
        console.error("[indexer] gist edit err:", remoteName, e2.message);
      }
    }
  }
}

async function pollOnce(conn, lookup, state, cursor) {
  const seenTrades = new Set(state.trades.map((t) => t.sig));
  const opts = cursor.lastSig ? { limit: 35, until: cursor.lastSig } : { limit: 35 };
  const sigs = await conn.getSignaturesForAddress(PL_VAMM, opts);
  if (!sigs.length) return false;

  const freshSigs = sigs.filter((s) => !s.err && !seenTrades.has(s.signature) && !cursor.seenSet.has(s.signature)).reverse();
  let added = 0;
  let customAdded = false;
  let fetchFailed = false;
  const touchedMarks = new Map();

  for (const s of freshSigs) {
    let tx;
    try {
      tx = await conn.getTransaction(s.signature, { maxSupportedTransactionVersion: 0, commitment: "confirmed" });
    } catch {
      fetchFailed = true;
      continue;
    }
    cursor.seenSigs.push(s.signature);
    cursor.seenSet.add(s.signature);
    if (!tx || tx.meta?.err) continue;

    const msg = tx.transaction.message;
    const keys = (msg.staticAccountKeys || msg.accountKeys || []).map((k) => k.toBase58());
    const ixs = msg.compiledInstructions || msg.instructions || [];
    const inner = (tx.meta?.innerInstructions || []).flatMap((g) => g.instructions || []);
    const allIxs = [...ixs, ...inner];

    // Check for SPL Memo `pl:v35:tcg:<productId>` or `pl:v35:tcg:<productId>|<title>` on custom market creation!
    for (const ix of allIxs) {
      if (keys[ix.programIdIndex] !== MEMO_PROGRAM) continue;
      try {
        const raw = Buffer.isBuffer(ix.data) ? ix.data : typeof ix.data === "string" ? decodeBase58(ix.data) : Buffer.from(ix.data);
        const memo = raw.toString("utf8").trim();
        const m = memo.match(/^pl:v35:tcg:(\d+)(?:\|(.+))?$/);
        if (m) {
          if (await registerCustomTcgMarket(conn, lookup, m[1], m[2])) customAdded = true;
        }
      } catch {}
    }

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
      const accIdxs = ix.accountKeyIndexes || ix.accounts || [];

      // Tag 0: CreateVammMarket — auto-enroll catalog market into cranker, MM bot & custom-markets.json!
      if (tag === 0) {
        const marketPda = keys[accIdxs[3]] || "";
        const meta = lookup.get(marketPda);
        if (meta && meta.tcgplayerId) {
          if (await ensureCatalogMarketInManifest(conn, meta)) customAdded = true;
        }
        continue;
      }

      if (tag !== 2 && tag !== 3) continue; // Only OpenPosition (2) and ClosePosition (3)

      const wallet = keys[accIdxs[0]] || "";
      const marketPda = keys[accIdxs[1]] || "";
      const meta = lookup.get(marketPda);
      if (!meta || !wallet) continue;

      if (meta.tcgplayerId) {
        if (await ensureCatalogMarketInManifest(conn, meta)) customAdded = true;
      }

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

  if (!fetchFailed && sigs[0]?.signature) {
    cursor.lastSig = sigs[0].signature;
  }
  saveCursor(cursor);

  const gistFiles = [];
  if (customAdded) gistFiles.push(["custom-markets.json", CUSTOM_FILE]);

  if (added > 0) {
    state.trades.sort((a, b) => b.ts - a.ts);
    state.trades = state.trades.slice(0, 200);
    state.updated_at = Math.floor(Date.now() / 1000);
    fs.mkdirSync(STATE_DIR, { recursive: true });
    fs.writeFileSync(TRADES_FILE, JSON.stringify(state));
    gistFiles.push(["vamm-trades.json", TRADES_FILE]);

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
    console.log(`[vamm-indexer] indexed +${added} fills (total=${state.trades.length}, marks=${touchedMarks.size})`);
  }

  if (gistFiles.length > 0) pushGist(gistFiles);
  return added > 0 || customAdded;
}

async function main() {
  const once = process.argv.includes("--once");
  const conn = new Connection(getRpcUrl(), "confirmed");
  const lookup = buildPdaLookup();
  const state = loadState();
  const cursor = loadCursor();
  console.log(`[vamm-indexer] loaded ${lookup.size} catalog+custom PDAs, attestor=${ATTESTOR_PK.slice(0, 8)}.., cached trades=${state.trades.length}`);

  // Ensure custom-markets.json exists locally & on Gist once
  if (!fs.existsSync(CUSTOM_FILE)) {
    saveCustomMarkets([]);
    pushGist([["custom-markets.json", CUSTOM_FILE]]);
  }

  await startupScanOnChainMarkets(conn, lookup);
  await pollOnce(conn, lookup, state, cursor);
  if (once) return;

  let busy = false;
  setInterval(async () => {
    if (busy) return;
    busy = true;
    try {
      await pollOnce(conn, lookup, state, cursor);
    } catch (e) {
      console.error("[vamm-indexer] poll err:", e.message);
    } finally {
      busy = false;
    }
  }, POLL_INTERVAL_MS);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
