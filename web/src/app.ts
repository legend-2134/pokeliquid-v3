// Pokeliquid — Card Shop UI backed 100% by Trustless Solana Mainnet pl-vamm + pl-oracle + pl-mm-vault
import { MARKET_PRESETS, type MarketPreset } from "./markets";
import {
  type MmVaultAddrs,
  type MmVaultState,
  type OracleState,
  type VammAddrs,
  type VammMarketState,
  type VammPositionState,
  SIDE_LONG,
  SIDE_SHORT,
  decodeMmVault,
  decodeOracle,
  decodeVammMarket,
  decodeVammPosition,
  deriveMmVaultAddrs,
  deriveOraclePda,
  deriveVammAddrs,
  deriveVammPosPda,
  formatUsd6,
  ixCreateAtaIdempotent,
  ixMmDeposit,
  ixMmWithdraw,
  ixOracleSettleTwap,
  ixVammApplyFunding,
  ixVammClosePosition,
  ixVammOpenPosition,
  markVammPosEquity,
  oracleEffectiveStatus,
  parseUsd6,
  vammMarkPrice,
} from "./protocol";
import {
  SolanaRpc,
  type TransactionInstruction,
  deriveAssociatedTokenAddress,
} from "./solana";
import { type ConnectedWallet, connectWallet, initWalletDiscovery } from "./wallet";

const STORAGE_KEY = "pokeliquid_shop_v35_cfg";

interface Config {
  rpcUrl: string;
  oracleProgram: string;
  vammProgram: string;
  vaultProgram: string;
  usdcMint: string;
}

const DEFAULT_CFG: Config = {
  rpcUrl: "https://solana-rpc.publicnode.com",
  oracleProgram: "UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz",
  vammProgram: "2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K",
  vaultProgram: "FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3",
  usdcMint: "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
};

function loadConfig(): Config {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return { ...DEFAULT_CFG };
    const cfg = { ...DEFAULT_CFG, ...(JSON.parse(raw) as Partial<Config>) };
    // Solana's default RPC rejects browser Origin headers with HTTP 403; migrate automatically.
    if (!cfg.rpcUrl || cfg.rpcUrl.includes("api.mainnet-beta.solana.com")) {
      cfg.rpcUrl = DEFAULT_CFG.rpcUrl;
    }
    return cfg;
  } catch {
    return { ...DEFAULT_CFG };
  }
}

function saveConfig(cfg: Config): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(cfg));
  } catch {
    // ignore storage errors
  }
}

interface MarketSnap {
  preset: MarketPreset;
  oraclePda: string;
  vammAddrs: VammAddrs;
  oracle: OracleState | null;
  vamm: VammMarketState | null;
}

type ViewTab = "shop" | "trade" | "earn" | "verify";

interface AppState {
  cfg: Config;
  wallet: ConnectedWallet | null;
  view: ViewTab;
  filter: "all" | "index" | "sealed" | "single";
  search: string;
  selectedIdx: number;
  slot: bigint;
  snaps: MarketSnap[];
  positions: VammPositionState[];
  mmAddrs: MmVaultAddrs | null;
  mmVault: MmVaultState | null;
  mmFreeUsdc: bigint;
  mmNav: bigint;
  userUsdc: bigint;
  userMmShares: bigint;
  tradeSide: number;
  busy: boolean;
  toast: { kind: "ok" | "err" | "info"; text: string } | null;
}

const state: AppState = {
  cfg: loadConfig(),
  wallet: null,
  view: "shop",
  filter: "all",
  search: "",
  selectedIdx: 0,
  slot: 0n,
  snaps: [],
  positions: [],
  mmAddrs: null,
  mmVault: null,
  mmFreeUsdc: 0n,
  mmNav: 0n,
  userUsdc: 0n,
  userMmShares: 0n,
  tradeSide: SIDE_LONG,
  busy: false,
  toast: null,
};

function el<K extends keyof HTMLElementTagNameMap>(id: string): HTMLElementTagNameMap[K] {
  return document.getElementById(id) as HTMLElementTagNameMap[K];
}

function setToast(kind: "ok" | "err" | "info", text: string): void {
  state.toast = { kind, text };
  renderToast();
  if (kind !== "err") {
    setTimeout(() => {
      if (state.toast?.text === text) {
        state.toast = null;
        renderToast();
      }
    }, 6500);
  }
}

function shortAddr(a: string): string {
  return a.length > 12 ? `${a.slice(0, 5)}…${a.slice(-5)}` : a;
}

function formatTagPrice(microUsd: bigint): string {
  const n = Number(microUsd) / 1e6;
  if (n <= 0) return "--";
  return n >= 1000
    ? `$${n.toLocaleString(undefined, { maximumFractionDigits: 0 })}`
    : `$${n.toFixed(2)}`;
}

function readSplAmount(raw: Uint8Array | null): bigint {
  if (!raw || raw.length < 72) return 0n;
  const dv = new DataView(raw.buffer, raw.byteOffset, raw.byteLength);
  return dv.getBigUint64(64, true);
}

function setView(v: ViewTab): void {
  state.view = v;
  window.scrollTo({ top: 0, behavior: "smooth" });
  renderAll();
  if (v === "trade") void refreshPositions();
}

function openTrade(idx: number, side?: number): void {
  state.selectedIdx = idx;
  if (side !== undefined) state.tradeSide = side;
  const snap = state.snaps[idx];
  const maxLev = snap?.vamm ? Number(snap.vamm.maxLeverage) : MARKET_PRESETS[idx]!.maxLev;
  const levEl = el<"input">("in-lev");
  levEl.max = String(maxLev);
  if (Number(levEl.value) > maxLev) levEl.value = String(maxLev);
  syncNotionalFromLev();
  setView("trade");
}

function syncNotionalFromLev(): void {
  const c = parseFloat(el<"input">("in-collat").value) || 0;
  const lev = parseFloat(el<"input">("in-lev").value) || 1;
  el<"strong">("lbl-lev-val").textContent = `${lev.toFixed(1)}×`;
  if (c > 0) el<"input">("in-notional").value = (c * lev).toFixed(2);
}

async function refresh(): Promise<void> {
  const rpc = new SolanaRpc(state.cfg.rpcUrl.trim());
  const oProg = state.cfg.oracleProgram.trim();
  const vProg = state.cfg.vammProgram.trim();
  const mvProg = state.cfg.vaultProgram.trim();
  const usdcMint = state.cfg.usdcMint.trim();

  const derived = MARKET_PRESETS.map((preset) => {
    const oraclePda = deriveOraclePda(oProg, preset.marketId);
    const vammAddrs = deriveVammAddrs(vProg, oraclePda, 0);
    return { preset, oraclePda, vammAddrs };
  });
  state.mmAddrs = deriveMmVaultAddrs(mvProg, vProg, usdcMint, 0);

  // Batch ALL 10 oracles + 10 vAMM markets + MM Vault #0 + Vault USDC in ONE RPC call!
  const keys: string[] = [
    ...derived.map((d) => d.oraclePda),
    ...derived.map((d) => d.vammAddrs.market),
    state.mmAddrs.vault,
    state.mmAddrs.vaultUsdc,
  ];
  let userUsdcIdx = -1;
  let userShIdx = -1;
  if (state.wallet) {
    userUsdcIdx = keys.length;
    keys.push(deriveAssociatedTokenAddress(state.wallet.pubkey, usdcMint));
    userShIdx = keys.length;
    keys.push(deriveAssociatedTokenAddress(state.wallet.pubkey, state.mmAddrs.shareMint));
  }

  try {
    const [slot, accounts] = await Promise.all([rpc.getSlot(), rpc.getMultipleAccounts(keys)]);
    state.slot = slot;
    const n = derived.length;
    state.snaps = derived.map((d, i) => {
      const oRaw = accounts[i] ?? null;
      const vRaw = accounts[n + i] ?? null;
      return {
        ...d,
        oracle: oRaw ? decodeOracle(oRaw) : null,
        vamm: vRaw ? decodeVammMarket(vRaw) : null,
      };
    });

    const mvRaw = accounts[2 * n] ?? null;
    const mvUsdcRaw = accounts[2 * n + 1] ?? null;
    state.mmVault = mvRaw ? decodeMmVault(mvRaw) : null;
    state.mmFreeUsdc = readSplAmount(mvUsdcRaw);

    if (userUsdcIdx >= 0) {
      state.userUsdc = readSplAmount(accounts[userUsdcIdx] ?? null);
      state.userMmShares = readSplAmount(accounts[userShIdx] ?? null);
    } else {
      state.userUsdc = 0n;
      state.userMmShares = 0n;
    }

    // Live mark-to-market NAV for Vault #0
    let nav = state.mmFreeUsdc;
    if (state.mmVault && state.mmVault.active.length > 0) {
      const posKeys = state.mmVault.active.flatMap((a) => [a.market, a.posPda]);
      const posAccs = await rpc.getMultipleAccounts(posKeys);
      for (let i = 0; i < state.mmVault.active.length; i++) {
        const mRaw = posAccs[i * 2] ?? null;
        const pRaw = posAccs[i * 2 + 1] ?? null;
        const dm = mRaw ? decodeVammMarket(mRaw) : null;
        const dp = pRaw ? decodeVammPosition(pRaw, state.mmVault.active[i]!.posPda) : null;
        if (dm && dp) nav += markVammPosEquity(dm, dp);
      }
    }
    state.mmNav = nav;

    if (state.view === "trade") {
      await refreshPositions();
    }
  } catch (e) {
    setToast("err", `RPC read failed: ${(e as Error).message}`);
  }
  renderAll();
}

async function refreshPositions(): Promise<void> {
  const snap = state.snaps[state.selectedIdx];
  if (!snap?.vamm) {
    state.positions = [];
    return;
  }
  try {
    const rpc = new SolanaRpc(state.cfg.rpcUrl.trim());
    const rawPos = await rpc.getProgramAccounts(state.cfg.vammProgram.trim(), 144, {
      offset: 8,
      bytes: snap.vammAddrs.market,
    });
    state.positions = rawPos
      .map((p) => decodeVammPosition(p.data, p.pubkey))
      .filter((p): p is VammPositionState => p !== null);
  } catch {
    state.positions = [];
  }
  renderTradeView();
}

async function runTx(label: string, build: (wallet: ConnectedWallet) => TransactionInstruction[]): Promise<void> {
  if (!state.wallet) {
    setToast("err", "Connect a Solana wallet first.");
    return;
  }
  state.busy = true;
  renderAll();
  try {
    const rpc = new SolanaRpc(state.cfg.rpcUrl.trim());
    const ixs = build(state.wallet);
    setToast("info", `Signing ${label}…`);
    const sig = await state.wallet.sendTransaction(rpc, ixs);
    setToast("ok", `${label} confirmed: ${sig}`);
    setTimeout(() => void refresh(), 1600);
  } catch (e) {
    setToast("err", `${label} failed: ${(e as Error).message}`);
  } finally {
    state.busy = false;
    renderAll();
  }
}

function renderToast(): void {
  const box = el<"div">("toast");
  if (!state.toast) {
    box.className = "toast hidden";
    box.textContent = "";
    return;
  }
  box.className = `toast ${state.toast.kind}`;
  box.textContent = state.toast.text;
}

function renderSlabCardHtml(snap: MarketSnap, idx: number, interactive = true): string {
  const m = snap.preset;
  const mark = snap.vamm ? vammMarkPrice(snap.vamm) : (snap.oracle?.ewma ?? 0n);
  const oracle = snap.oracle?.ewma ?? mark;
  const premPct =
    oracle > 0n && mark > 0n ? Number(((mark - oracle) * 10000n) / oracle) / 100 : 0;
  const up = premPct >= 0;
  const isCard = m.category === "single";
  const sticker =
    m.category === "index"
      ? `<span class="slab-sticker index">INDEX 5×</span>`
      : m.category === "sealed"
        ? `<span class="slab-sticker sealed">SEALED 5×</span>`
        : Number(mark) >= 300_000_000
          ? `<span class="slab-sticker chase">CHASE</span>`
          : "";

  const hoverBtns = interactive
    ? `<div class="slab-hover-actions">
        <button class="slab-btn-l" data-quick-l="${idx}" type="button">↑ Long</button>
        <button class="slab-btn-s" data-quick-s="${idx}" type="button">↓ Short</button>
      </div>`
    : "";

  return `<div class="slab-wrap" data-slab-idx="${idx}">
    <div class="slab-persp">
      <div class="slab-case" data-tilt="1">
        ${sticker}
        <div class="slab-label">
          <span>${m.shortCode}</span>
          <span>${m.badge}</span>
        </div>
        <div class="slab-art ${isCard ? "card-ratio" : "box-ratio"}">
          <img src="${m.image}" alt="${m.name}" loading="lazy" draggable="false" />
          <div class="slab-holo"></div>
          <div class="slab-shine"></div>
        </div>
        ${hoverBtns}
      </div>
    </div>
    <div class="tag-string"></div>
    <button class="price-tag" data-open-idx="${idx}" type="button">
      <span class="tag-px">${formatTagPrice(mark)}</span>
      <span class="tag-chg ${up ? "up" : "dn"}">${up ? "▲" : "▼"}${Math.abs(premPct).toFixed(1)}%</span>
    </button>
    <button class="slab-caption" data-open-idx="${idx}" type="button">
      <div class="slab-title">${m.name}</div>
      <div class="slab-sub">${m.subtitle} · ${m.depthUsd}</div>
    </button>
  </div>`;
}

function attachSlabTiltAndClicks(container: HTMLElement): void {
  container.querySelectorAll<HTMLElement>(".slab-wrap").forEach((wrap) => {
    const idx = Number(wrap.dataset.slabIdx);
    const card = wrap.querySelector<HTMLElement>(".slab-case");
    const holo = wrap.querySelector<HTMLElement>(".slab-holo");
    if (card && holo) {
      card.addEventListener("pointermove", (e) => {
        if (e.pointerType !== "mouse") return;
        const r = card.getBoundingClientRect();
        const x = (e.clientX - r.left) / r.width;
        const y = (e.clientY - r.top) / r.height;
        const rx = (0.5 - y) * 14;
        const ry = (x - 0.5) * 14;
        card.style.transform = `rotateX(${rx}deg) rotateY(${ry}deg) translateY(-6px)`;
        holo.style.opacity = "1";
        holo.style.background = `radial-gradient(circle at ${x * 100}% ${y * 100}%, rgba(255,255,255,0.55) 0%, rgba(255,255,255,0) 45%), linear-gradient(${115 + ry * 4}deg, rgba(255,0,128,0.18), rgba(255,200,0,0.18) 30%, rgba(0,255,180,0.18) 60%, rgba(80,120,255,0.18))`;
      });
      card.addEventListener("pointerleave", () => {
        card.style.transform = "rotateX(0deg) rotateY(0deg) translateY(0px)";
        holo.style.opacity = "0";
      });
      card.addEventListener("click", () => openTrade(idx));
    }
    wrap.querySelectorAll<HTMLElement>("[data-open-idx]").forEach((b) => {
      b.addEventListener("click", () => openTrade(idx));
    });
    const bl = wrap.querySelector<HTMLButtonElement>("[data-quick-l]");
    if (bl) {
      bl.addEventListener("click", (e) => {
        e.stopPropagation();
        openTrade(idx, SIDE_LONG);
      });
    }
    const bs = wrap.querySelector<HTMLButtonElement>("[data-quick-s]");
    if (bs) {
      bs.addEventListener("click", (e) => {
        e.stopPropagation();
        openTrade(idx, SIDE_SHORT);
      });
    }
  });
}

function renderShopView(): void {
  const q = state.search.trim().toLowerCase();
  const matches = (s: MarketSnap): boolean => {
    if (state.filter !== "all" && s.preset.category !== state.filter) return false;
    if (!q) return true;
    return (
      s.preset.symbol.toLowerCase().includes(q) ||
      s.preset.name.toLowerCase().includes(q) ||
      s.preset.subtitle.toLowerCase().includes(q)
    );
  };

  const snaps =
    state.snaps.length > 0
      ? state.snaps
      : MARKET_PRESETS.map((preset) => ({
          preset,
          oraclePda: "",
          vammAddrs: { market: "", vaultUsdc: "" },
          oracle: null,
          vamm: null,
        }));

  const featured = snaps
    .map((s, idx) => ({ s, idx }))
    .filter(({ s }) => s.preset.category !== "single" && matches(s));
  const singles = snaps
    .map((s, idx) => ({ s, idx }))
    .filter(({ s }) => s.preset.category === "single" && matches(s));

  el<"section">("shelf-featured").classList.toggle("hidden", featured.length === 0);
  el<"section">("shelf-cards").classList.toggle("hidden", singles.length === 0);

  const gf = el<"div">("grid-featured");
  gf.innerHTML = featured.map(({ s, idx }) => renderSlabCardHtml(s, idx, true)).join("");
  attachSlabTiltAndClicks(gf);

  const gc = el<"div">("grid-cards");
  gc.innerHTML = singles.map(({ s, idx }) => renderSlabCardHtml(s, idx, true)).join("");
  attachSlabTiltAndClicks(gc);

  el<"strong">("banner-vault-nav").textContent = `${formatUsd6(state.mmNav)} NAV`;
}

function renderTradeView(): void {
  const snap = state.snaps[state.selectedIdx];
  // Top quick-switch market strip
  const strip = el<"div">("trade-market-strip");
  strip.innerHTML = MARKET_PRESETS.map(
    (m, i) =>
      `<button class="strip-btn ${i === state.selectedIdx ? "active" : ""}" data-sw="${i}" type="button">${m.symbol}</button>`,
  ).join("");
  strip.querySelectorAll<HTMLButtonElement>("[data-sw]").forEach((b) => {
    b.addEventListener("click", () => openTrade(Number(b.dataset.sw)));
  });

  if (!snap) return;

  // Slab showcase on left
  const prev = el<"div">("trade-slab-preview");
  prev.innerHTML = renderSlabCardHtml(snap, state.selectedIdx, false);
  attachSlabTiltAndClicks(prev);
  el<"div">("trade-pdas").textContent =
    `vAMM: ${shortAddr(snap.vammAddrs.market)} · Oracle: ${shortAddr(snap.oraclePda)}`;

  const maxLev = snap.vamm ? Number(snap.vamm.maxLeverage) : snap.preset.maxLev;
  el<"h2">("mkt-title").textContent = `${snap.preset.name} (${snap.preset.symbol})`;
  el<"div">("mkt-subtitle").textContent = `${snap.preset.subtitle} · Virtual Depth ${snap.preset.depthUsd} · Zero OI Caps`;

  const stPill = el<"span">("trade-feed-status");
  if (!snap.oracle) {
    stPill.className = "pill muted";
    stPill.textContent = "Loading Oracle…";
    el<"div">("stat-oracle").textContent = "—";
    el<"div">("stat-seq").textContent = "—";
  } else {
    const st = oracleEffectiveStatus(snap.oracle, state.slot);
    stPill.className = `pill ${st === "Active" ? "ok" : st === "StaleReduceOnly" ? "warn" : "danger"}`;
    stPill.textContent = `${st} · ${maxLev}× Max · 30d Sunset`;
    const oPx = snap.oracle.settled ? snap.oracle.settledPrice : snap.oracle.ewma;
    el<"div">("stat-oracle").textContent = formatUsd6(oPx);
    el<"div">("stat-seq").textContent = `seq #${snap.oracle.seq}`;
  }

  if (snap.vamm) {
    const vm = snap.vamm;
    const mk = vammMarkPrice(vm);
    el<"div">("stat-mark").textContent = formatUsd6(mk);
    if (snap.oracle && snap.oracle.ewma > 0n) {
      const bps = Number(((mk - snap.oracle.ewma) * 10000n) / snap.oracle.ewma);
      el<"div">("stat-prem").textContent = `${bps >= 0 ? "+" : ""}${(bps / 100).toFixed(2)}% vs TCGplayer`;
    }
    const loi = vm.longOiBase;
    const soi = vm.shortOiBase;
    const tot = loi + soi;
    const pct = tot > 0n ? Number((loi * 1000n) / tot) / 10 : 50;
    el<"div">("stat-oi").textContent = `${(Number(loi) / 1e6).toFixed(2)} L / ${(Number(soi) / 1e6).toFixed(2)} S`;
    el<"div">("stat-depth").textContent = `Depth ${formatUsd6(vm.quoteReserveY)}`;
    el<"div">("stat-ins").textContent = formatUsd6(vm.insuranceBuffer);
    el<"span">("stat-fee").textContent =
      `${(Number(vm.takerFeeBps) / 100).toFixed(2)}% fee · ${vm.maxFundingBps} bps/hr cap`;
    el<"div">("bar-long").style.width = `${pct}%`;
    el<"div">("stat-skew").textContent =
      tot === 0n ? "Balanced (0 open OI)" : `${pct.toFixed(1)}% Long / ${(100 - pct).toFixed(1)}% Short`;
  }

  el<"button">("side-long").className = state.tradeSide === SIDE_LONG ? "side-btn long active" : "side-btn long";
  el<"button">("side-short").className = state.tradeSide === SIDE_SHORT ? "side-btn short active" : "side-btn short";
  el<"label">("lbl-notional").textContent = `Notional Position Size (USDC, up to ${maxLev}×)`;
  const openBtn = el<"button">("btn-vamm-open");
  openBtn.className = state.tradeSide === SIDE_LONG ? "btn-green full" : "btn-red full";
  openBtn.disabled = state.busy || !snap.vamm;
  openBtn.textContent =
    state.tradeSide === SIDE_LONG ? "↑ Open Instant LONG Position" : "↓ Open Instant SHORT Position";

  const myPos = state.wallet ? state.positions.filter((p) => p.owner === state.wallet!.pubkey) : [];
  el<"div">("bal-usdc").textContent = formatUsd6(state.userUsdc);
  el<"div">("bal-pos-cnt").textContent = String(myPos.length);

  const canFund = Boolean(
    snap.vamm && state.slot >= snap.vamm.lastFundingSlot + snap.vamm.fundingIntervalSlots,
  );
  el<"button">("btn-vamm-fund").disabled = state.busy || !canFund;
  el<"button">("btn-settle-twap").disabled =
    state.busy ||
    !snap.oracle ||
    snap.oracle.settled ||
    oracleEffectiveStatus(snap.oracle, state.slot) !== "SettledTwap";

  const tbody = el<"tbody">("positions-body");
  if (state.positions.length === 0) {
    tbody.innerHTML = `<tr><td colspan="7" class="empty">No open positions on ${snap.preset.symbol} yet.</td></tr>`;
  } else {
    tbody.innerHTML = state.positions
      .map((p, i) => {
        const badge = p.side === SIDE_LONG ? '<span class="tag long">LONG</span>' : '<span class="tag short">SHORT</span>';
        const eq = snap.vamm ? markVammPosEquity(snap.vamm, p) : p.collateral;
        const mine = Boolean(state.wallet && p.owner === state.wallet.pubkey);
        const btn = mine
          ? `<button class="btn-sm ok" data-close="${i}" type="button">Close</button>`
          : `<span class="muted">Active</span>`;
        return `<tr>
          <td>${badge}</td>
          <td>${(Number(p.baseSize) / 1e6).toFixed(4)}</td>
          <td>${formatUsd6(p.entryNotional)}</td>
          <td>${formatUsd6(p.collateral)}</td>
          <td>${formatUsd6(eq)}</td>
          <td class="mono">${shortAddr(p.owner)}${mine ? " (you)" : ""}</td>
          <td>${btn}</td>
        </tr>`;
      })
      .join("");
    tbody.querySelectorAll<HTMLButtonElement>("[data-close]").forEach((b) => {
      b.addEventListener("click", () => {
        const p = state.positions[Number(b.dataset.close)]!;
        void handleVammClose(p);
      });
    });
  }
}

function renderEarnView(): void {
  const mmBadge = el<"span">("mm-badge");
  if (!state.mmVault || !state.mmAddrs) {
    el<"div">("mm-pda").textContent = "Loading Vault #0…";
    mmBadge.className = "pill muted";
    mmBadge.textContent = "Loading";
    el<"button">("btn-mm-dep").disabled = true;
    el<"button">("btn-mm-wd").disabled = true;
    return;
  }
  const deployed = state.mmNav > state.mmFreeUsdc ? state.mmNav - state.mmFreeUsdc : 0n;
  const sharePx =
    state.mmVault.totalShares > 0n ? Number(state.mmNav) / Number(state.mmVault.totalShares) : 1.0;
  const userVal =
    state.mmVault.totalShares > 0n ? (state.userMmShares * state.mmNav) / state.mmVault.totalShares : 0n;
  el<"div">("mm-pda").textContent =
    `Vault #0: ${state.mmAddrs.vault} · Share Mint: ${shortAddr(state.mmVault.shareMint)} · ${state.mmVault.active.length} active positions`;
  mmBadge.className = "pill ok";
  mmBadge.textContent = "Non-Custodial · 0% Fee";
  el<"div">("mm-nav").textContent = formatUsd6(state.mmNav);
  el<"div">("mm-share-px").textContent =
    `$${sharePx.toFixed(4)} / share · ${(Number(state.mmVault.totalShares) / 1e6).toFixed(2)} sh`;
  el<"div">("mm-free").textContent = formatUsd6(state.mmFreeUsdc);
  el<"div">("mm-deployed").textContent = formatUsd6(deployed);
  el<"div">("mm-user-sh").textContent = `${(Number(state.userMmShares) / 1e6).toFixed(4)} sh`;
  el<"div">("mm-user-val").textContent = `≈ ${formatUsd6(userVal)}`;
  el<"button">("btn-mm-dep").disabled = state.busy;
  el<"button">("btn-mm-wd").disabled = state.busy || state.userMmShares <= 0n;
}

function renderAll(): void {
  el<"button">("btn-wallet").textContent = state.wallet
    ? `${state.wallet.name}: ${shortAddr(state.wallet.pubkey)}`
    : "Connect Wallet";
  const balChip = el<"span">("hdr-usdc");
  balChip.classList.toggle("hidden", !state.wallet);
  balChip.textContent = `${formatUsd6(state.userUsdc)} USDC`;

  for (const tab of ["shop", "trade", "earn", "verify"] as const) {
    el<"div">(`view-${tab}`).classList.toggle("hidden", state.view !== tab);
    el<"button">(`nav-${tab}`).classList.toggle("active", state.view === tab);
  }

  renderShopView();
  if (state.view === "trade") renderTradeView();
  renderEarnView();
  renderToast();
}

async function handleVammOpen(): Promise<void> {
  const snap = state.snaps[state.selectedIdx];
  if (!snap?.vamm) return;
  let collat: bigint;
  let notional: bigint;
  try {
    collat = parseUsd6(el<"input">("in-collat").value);
    notional = parseUsd6(el<"input">("in-notional").value);
  } catch (e) {
    setToast("err", (e as Error).message);
    return;
  }
  const vammProg = state.cfg.vammProgram.trim();
  const posId = BigInt(Date.now());
  await runTx("OpenPosition", (w) => {
    const ownerUsdc = deriveAssociatedTokenAddress(w.pubkey, snap.vamm!.usdcMint);
    const posPda = deriveVammPosPda(vammProg, snap.vammAddrs.market, w.pubkey, posId);
    return [
      ixVammOpenPosition(
        vammProg,
        w.pubkey,
        snap.vammAddrs.market,
        ownerUsdc,
        snap.vamm!.vaultUsdc,
        posPda,
        state.tradeSide,
        posId,
        collat,
        notional,
      ),
    ];
  });
}

async function handleVammClose(p: VammPositionState): Promise<void> {
  const snap = state.snaps[state.selectedIdx];
  if (!snap?.vamm || !p.pubkey) return;
  const vammProg = state.cfg.vammProgram.trim();
  await runTx("ClosePosition", (w) => {
    const ownerUsdc = deriveAssociatedTokenAddress(w.pubkey, snap.vamm!.usdcMint);
    return [
      ixVammClosePosition(
        vammProg,
        w.pubkey,
        snap.vammAddrs.market,
        p.pubkey!,
        snap.vamm!.vaultUsdc,
        ownerUsdc,
      ),
    ];
  });
}

async function handleMmDeposit(): Promise<void> {
  if (!state.mmVault || !state.mmAddrs) return;
  let rawAmt: bigint;
  try {
    rawAmt = parseUsd6(el<"input">("in-mm-dep").value);
  } catch (e) {
    setToast("err", (e as Error).message);
    return;
  }
  const vaultProg = state.cfg.vaultProgram.trim();
  const addrs = state.mmAddrs;
  const vault = state.mmVault;
  await runTx("MmVaultDeposit", (w) => {
    const userUsdc = deriveAssociatedTokenAddress(w.pubkey, vault.usdcMint);
    const userShares = deriveAssociatedTokenAddress(w.pubkey, vault.shareMint);
    return [
      ixCreateAtaIdempotent(w.pubkey, userShares, w.pubkey, vault.shareMint),
      ixMmDeposit(vaultProg, w.pubkey, addrs, userUsdc, userShares, rawAmt, vault.active),
    ];
  });
}

async function handleMmWithdraw(): Promise<void> {
  if (!state.mmVault || !state.mmAddrs) return;
  let rawShares: bigint;
  try {
    rawShares = parseUsd6(el<"input">("in-mm-wd").value);
  } catch (e) {
    setToast("err", (e as Error).message);
    return;
  }
  const vaultProg = state.cfg.vaultProgram.trim();
  const addrs = state.mmAddrs;
  const vault = state.mmVault;
  await runTx("MmVaultWithdraw", (w) => {
    const userUsdc = deriveAssociatedTokenAddress(w.pubkey, vault.usdcMint);
    const userShares = deriveAssociatedTokenAddress(w.pubkey, vault.shareMint);
    return [
      ixCreateAtaIdempotent(w.pubkey, userUsdc, w.pubkey, vault.usdcMint),
      ixMmWithdraw(vaultProg, w.pubkey, addrs, userUsdc, userShares, rawShares, vault.active),
    ];
  });
}

function bindEvents(): void {
  el<"input">("cfg-rpc").value = state.cfg.rpcUrl;
  el<"input">("cfg-vamm-prog").value = state.cfg.vammProgram;
  el<"input">("cfg-oracle-prog").value = state.cfg.oracleProgram;
  el<"input">("cfg-vault-prog").value = state.cfg.vaultProgram;
  el<"input">("cfg-usdc-mint").value = state.cfg.usdcMint;

  el<"button">("btn-home-logo").addEventListener("click", () => setView("shop"));
  el<"button">("nav-shop").addEventListener("click", () => setView("shop"));
  el<"button">("nav-trade").addEventListener("click", () => setView("trade"));
  el<"button">("nav-earn").addEventListener("click", () => setView("earn"));
  el<"button">("nav-verify").addEventListener("click", () => setView("verify"));
  el<"button">("btn-go-earn").addEventListener("click", () => setView("earn"));
  el<"button">("btn-back-shop").addEventListener("click", () => setView("shop"));

  document.querySelectorAll<HTMLButtonElement>("[data-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.filter = btn.dataset.filter as AppState["filter"];
      document.querySelectorAll<HTMLButtonElement>("[data-filter]").forEach((b) => {
        b.classList.toggle("active", b === btn);
      });
      renderShopView();
    });
  });

  el<"input">("shop-search").addEventListener("input", (e) => {
    state.search = (e.target as HTMLInputElement).value;
    renderShopView();
  });

  el<"button">("btn-refresh").addEventListener("click", () => void refresh());
  el<"button">("btn-wallet").addEventListener("click", async () => {
    try {
      state.wallet = await connectWallet();
      setToast("ok", `Connected ${state.wallet.name}`);
      void refresh();
    } catch (e) {
      setToast("err", (e as Error).message);
    }
  });

  el<"button">("side-long").addEventListener("click", () => {
    state.tradeSide = SIDE_LONG;
    renderTradeView();
  });
  el<"button">("side-short").addEventListener("click", () => {
    state.tradeSide = SIDE_SHORT;
    renderTradeView();
  });
  el<"input">("in-collat").addEventListener("input", () => syncNotionalFromLev());
  el<"input">("in-lev").addEventListener("input", () => syncNotionalFromLev());
  el<"button">("btn-vamm-open").addEventListener("click", () => void handleVammOpen());

  el<"button">("btn-vamm-fund").addEventListener("click", () => {
    const snap = state.snaps[state.selectedIdx];
    if (!snap) return;
    void runTx("ApplyFunding", () => [
      ixVammApplyFunding(state.cfg.vammProgram.trim(), snap.vammAddrs.market, snap.oraclePda),
    ]);
  });
  el<"button">("btn-settle-twap").addEventListener("click", () => {
    const snap = state.snaps[state.selectedIdx];
    if (!snap) return;
    void runTx("SettleTwap", () => [
      ixOracleSettleTwap(state.cfg.oracleProgram.trim(), snap.oraclePda),
    ]);
  });

  el<"button">("btn-mm-dep").addEventListener("click", () => void handleMmDeposit());
  el<"button">("btn-mm-wd").addEventListener("click", () => void handleMmWithdraw());

  el<"button">("btn-save-cfg").addEventListener("click", () => {
    state.cfg.rpcUrl = el<"input">("cfg-rpc").value.trim() || DEFAULT_CFG.rpcUrl;
    state.cfg.vammProgram = el<"input">("cfg-vamm-prog").value.trim() || DEFAULT_CFG.vammProgram;
    state.cfg.oracleProgram = el<"input">("cfg-oracle-prog").value.trim() || DEFAULT_CFG.oracleProgram;
    state.cfg.vaultProgram = el<"input">("cfg-vault-prog").value.trim() || DEFAULT_CFG.vaultProgram;
    state.cfg.usdcMint = el<"input">("cfg-usdc-mint").value.trim() || DEFAULT_CFG.usdcMint;
    saveConfig(state.cfg);
    setToast("info", "RPC config saved locally.");
    void refresh();
  });
}

if (typeof document !== "undefined") {
  initWalletDiscovery();
  document.addEventListener("DOMContentLoaded", () => {
    bindEvents();
    renderAll();
    void refresh();
    setInterval(() => void refresh(), 20000);
  });
}
