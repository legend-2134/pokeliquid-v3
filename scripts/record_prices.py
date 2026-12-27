#!/usr/bin/env python3
"""
Pokeliquid v3.5 — Real Price History Recorder.

Captures real live prices every 30 minutes from:
  1. Solana Mainnet `pl-vamm` + `pl-oracle` accounts (all 25 on-chain markets)
  2. TCGplayer `mp-search-api` (top ~500 Pokemon cards + ~100 sealed items, >= 1.1s spacing)

Stores compact rolling history at ~/.local/share/pokeliquid-v3/price-history.json:
  {
    "updated_at": <unix_sec>,
    "latest": { "<pam>": <usd_float>, ... },
    "change_24h": { "<pam>": <pct_float>, ... },
    "change_7d": { "<pam>": <pct_float>, ... },
    "series": { "<pam>": [[ts, price_usd], ...], ... }
  }
and publishes it to a public GitHub Gist so Vercel serverless reads it from GitHub CDN.
"""

import base64
import json
import os
import re
import struct
import subprocess
import time
import urllib.request

STATE_DIR = "/home/qwen/.local/share/pokeliquid-v3"
STATE_FILE = os.path.join(STATE_DIR, "price-history.json")
RAW_LOG_FILE = os.path.join(STATE_DIR, "ticks-raw.json")
GIST_ID_FILE = "/home/qwen/.config/pokeliquid-v3/price-history-gist.txt"
MANIFEST_FILE = "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json"
MARKETS_FILES = [
    "/home/qwen/src/poke-liquid/app/src/lib/markets.ts",
    "/home/qwen/src/poke-liquid/app/src/lib/markets-top.ts",
]
SELECTED_DEC4_FILE = "/home/qwen/builds/pokeliquid-tools/top1k/selected.json"
DEC4_TS = 1796342400  # 2026-12-04 00:00:00 UTC

SYM_TO_PAM = {
    "POKE-TOP8": "MODERN-CHASE",
    "ES-BOX": "ES-BOX",
    "151-BNDL": "151-BNDL",
    "PE-ETB": "ETB",
    "ZARD-151": "CHARIZARD-151",
    "MOONBREON": "UMBREON-VMAX-AA",
    "GREN-CR": "GRENINJA",
    "ZARD-PFL": "CHARIZARD-X",
    "GENG-AH": "GENGAR",
    "UMBR-PE": "UMBREON",
    "LATI-TU": "LATIAS-LATIOS-GX",
    "MEW-PF": "MEW",
    "PIKA-SS": "PIKACHU-SS",
    "GIRA-LO": "GIRATINA-V",
    "LUGIA-ST": "LUGIA-V-AA",
    "KARP-PE": "MAGIKARP-IR",
    "BLST-151": "BLASTOISE-EX-200/165-151",
    "VENU-151": "VENUSAUR-EX-198/165-151",
    "ZAPD-151": "ZAPDOS-EX-202/165-151",
    "SQRT-151": "SQUIRTLE-170/165-151",
    "CHRM-151": "CHARMANDER-168/165-151",
    "PIKA-151": "PIKACHU-IR-151",
    "DRAG-AH": "MEGA-DRAGONITE-SIR",
    "MEWT-CZ": "MEWTWO-VSTAR-GG44",
    "GIRA-CZ": "GIRATINA",
}


def load_pams_by_tid():
    pams_by_tid = {}
    for path in MARKETS_FILES:
        if not os.path.exists(path):
            continue
        txt = open(path).read()
        for blk in re.findall(r"\{[^{}]+\}", txt):
            tm = re.search(r'"?tcgplayerId"?\s*:\s*(\d+)', blk)
            pm = re.search(r'"?priceApiMarket"?\s*:\s*"([^"]+)"', blk)
            if tm and pm:
                pams_by_tid.setdefault(int(tm.group(1)), []).append(pm.group(1))
    return pams_by_tid


def fetch_onchain_vamm_prices():
    """Read live Solana mainnet pl-vamm mark prices for all 25 flagship markets."""
    if not os.path.exists(MANIFEST_FILE):
        return {}
    manifest = json.load(open(MANIFEST_FILE))
    pubkeys = [m["vamm_market_pda"] for m in manifest]
    out = {}
    for rpc_url in ["https://api.mainnet-beta.solana.com", "https://solana-rpc.publicnode.com"]:
        chunk = 10 if "publicnode" in rpc_url else 50
        ok = True
        vals = []
        for i in range(0, len(pubkeys), chunk):
            body = json.dumps({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "getMultipleAccounts",
                "params": [pubkeys[i:i + chunk], {"encoding": "base64", "commitment": "confirmed"}],
            }).encode()
            req = urllib.request.Request(rpc_url, data=body, headers={"Content-Type": "application/json"})
            try:
                with urllib.request.urlopen(req, timeout=15) as r:
                    j = json.loads(r.read())
                    v = j.get("result", {}).get("value")
                    if not isinstance(v, list):
                        ok = False
                        break
                    vals.extend(v)
            except Exception:
                ok = False
                break
        if ok and len(vals) == len(pubkeys):
            for m, acc in zip(manifest, vals):
                if not acc or not acc.get("data"):
                    continue
                raw = base64.b64decode(acc["data"][0])
                if len(raw) == 352 and raw[:8] == b"PLVAMM01":
                    x_lo, x_hi = struct.unpack_from("<QQ", raw, 184)
                    y_lo, y_hi = struct.unpack_from("<QQ", raw, 200)
                    x = x_lo + (x_hi << 64)
                    y = y_lo + (y_hi << 64)
                    if x > 0 and y > 0:
                        px = round(((y * 1_000_000) // x) / 1_000_000, 4)
                        pam = SYM_TO_PAM.get(m["symbol"])
                        if pam and px > 0:
                            out[pam] = px
            break
    return out


def fetch_tcgplayer_live(pams_by_tid):
    """Fetch top Pokemon cards & sealed market prices sequentially (>= 1.1s spacing)."""
    url = "https://mp-search-api.tcgplayer.com/v1/search/request?q=&isList=false&mpfev=2932"
    by_tid = {}
    queries = [
        ("Cards", 10),           # top 500 cards
        ("Sealed Products", 2),  # top 100 sealed
    ]
    n = 0
    for ptype, pages in queries:
        for page in range(pages):
            if n > 0:
                time.sleep(1.1)
            n += 1
            body = json.dumps({
                "algorithm": "sales_exp_fields",
                "from": page * 50,
                "size": 50,
                "filters": {
                    "term": {"productLineName": ["Pokemon"], "productTypeName": [ptype]},
                    "range": {},
                    "match": {},
                },
                "sort": {"field": "market-price", "order": "desc"},
            }).encode()
            req = urllib.request.Request(
                url,
                data=body,
                headers={"Content-Type": "application/json", "User-Agent": "Mozilla/5.0"},
            )
            try:
                with urllib.request.urlopen(req, timeout=15) as r:
                    j = json.loads(r.read())
                    rows = (j.get("results") or [{}])[0].get("results") or []
                    for row in rows:
                        pid = int(row.get("productId") or 0)
                        mp = float(row.get("marketPrice") or 0)
                        if pid > 0 and mp > 0:
                            by_tid[pid] = round(mp, 2)
            except Exception as e:
                print(f"[warn] tcg {ptype} p{page}: {e}")

    out = {}
    for tid, pams in pams_by_tid.items():
        if tid in by_tid:
            for pam in pams:
                out[pam] = by_tid[tid]
    return out


def seed_dec4_if_needed(raw_series, pams_by_tid):
    if raw_series or not os.path.exists(SELECTED_DEC4_FILE):
        return
    try:
        rows = json.load(open(SELECTED_DEC4_FILE))
        for r in rows:
            pid = int(r.get("productId") or 0)
            mp = float(r.get("marketPrice") or 0)
            if pid in pams_by_tid and mp > 0:
                for pam in pams_by_tid[pid]:
                    raw_series.setdefault(pam, []).append([DEC4_TS, round(mp, 2)])
    except Exception as e:
        print("[warn] dec4 seed:", e)


def prune_points(pts, now_ts):
    """Keep 30m ticks for 48h, daily ticks for 35d, and weekly ticks up to 370d."""
    pts = sorted(pts, key=lambda x: x[0])
    recent_cut = now_ts - 48 * 3600
    daily_cut = now_ts - 35 * 86400
    old_cut = now_ts - 370 * 86400
    by_week = {}
    by_day = {}
    recent = []
    for ts, px in pts:
        if ts < old_cut or px <= 0:
            continue
        if ts < daily_cut:
            wk = ts // (7 * 86400)
            by_week[wk] = [ts, px]
        elif ts < recent_cut:
            day = ts // 86400
            by_day[day] = [ts, px]
        else:
            if recent and ts - recent[-1][0] < 1500:
                recent[-1] = [ts, px]
            else:
                recent.append([ts, px])
    out = (
        [by_week[w] for w in sorted(by_week)]
        + [by_day[d] for d in sorted(by_day)]
        + recent
    )
    return out[-140:]


def main():
    os.makedirs(STATE_DIR, exist_ok=True)
    now_ts = int(time.time())
    pams_by_tid = load_pams_by_tid()

    if os.path.exists(RAW_LOG_FILE):
        raw_series = json.load(open(RAW_LOG_FILE))
    else:
        raw_series = {}
        seed_dec4_if_needed(raw_series, pams_by_tid)

    tcg_prices = fetch_tcgplayer_live(pams_by_tid)
    vamm_prices = fetch_onchain_vamm_prices()

    # Merge: on-chain pl-vamm prices take priority for the 25 live markets
    snap = dict(tcg_prices)
    snap.update(vamm_prices)

    for pam, px in snap.items():
        if px > 0:
            raw_series.setdefault(pam, []).append([now_ts, px])

    # Prune and compute honest 24h & 7d changes
    latest = {}
    change_24h = {}
    change_7d = {}
    compact_series = {}

    for pam, pts in raw_series.items():
        pruned = prune_points(pts, now_ts)
        if not pruned:
            continue
        raw_series[pam] = pruned
        last_ts, last_px = pruned[-1]
        latest[pam] = last_px

        # 24h (1-day) change: compare latest vs point closest to 24h ago (within 12h..48h window),
        # or earliest intraday point if we have multiple ticks inside the last 24h.
        target_24h = now_ts - 86400
        cand_24h = [p for p in pruned if now_ts - 48 * 3600 <= p[0] <= now_ts - 6 * 3600]
        if cand_24h:
            ref_24h = min(cand_24h, key=lambda p: abs(p[0] - target_24h))
            if ref_24h[1] > 0:
                ch24 = round(((last_px - ref_24h[1]) / ref_24h[1]) * 100, 2)
                if abs(ch24) > 0:
                    change_24h[pam] = ch24
        else:
            pts_24h = [p for p in pruned if p[0] >= target_24h]
            if len(pts_24h) >= 2 and pts_24h[0][1] > 0:
                ch24 = round(((last_px - pts_24h[0][1]) / pts_24h[0][1]) * 100, 2)
                if abs(ch24) > 0:
                    change_24h[pam] = ch24

        # 7d change: compare latest vs point closest to 7d ago (within 5d..10d window), else earliest in 7d
        target_7d = now_ts - 7 * 86400
        cand_7d = [p for p in pruned if now_ts - 10 * 86400 <= p[0] <= now_ts - 4 * 86400]
        if cand_7d:
            ref_7d = min(cand_7d, key=lambda p: abs(p[0] - target_7d))
            if ref_7d[1] > 0:
                ch7 = round(((last_px - ref_7d[1]) / ref_7d[1]) * 100, 2)
                if abs(ch7) > 0:
                    change_7d[pam] = ch7
        else:
            pts_7d = [p for p in pruned if p[0] >= target_7d]
            if len(pts_7d) >= 2 and pts_7d[0][1] > 0:
                ch7 = round(((last_px - pts_7d[0][1]) / pts_7d[0][1]) * 100, 2)
                if abs(ch7) > 0:
                    change_7d[pam] = ch7

        # Only include full series for markets with >= 2 points (keeps Gist tiny & fast!)
        if len(pruned) >= 2:
            compact_series[pam] = pruned

    with open(RAW_LOG_FILE, "w") as f:
        json.dump(raw_series, f, separators=(",", ":"))

    payload = {
        "updated_at": now_ts,
        "latest": latest,
        "change_24h": change_24h,
        "change_7d": change_7d,
        "series": compact_series,
    }
    with open(STATE_FILE, "w") as f:
        json.dump(payload, f, separators=(",", ":"))

    print(
        f"[price-recorder] ts={now_ts} vamm={len(vamm_prices)} tcg={len(tcg_prices)} "
        f"total_latest={len(latest)} ch24={len(change_24h)} ch7={len(change_7d)} series={len(compact_series)}"
    )

    # Publish to public GitHub Gist
    if os.path.exists(GIST_ID_FILE):
        gist_id = open(GIST_ID_FILE).read().strip()
        r = subprocess.run(
            ["gh", "gist", "edit", gist_id, "-f", "price-history.json", STATE_FILE],
            capture_output=True, text=True,
        )
        if r.returncode != 0:
            print("[warn] gh gist edit failed:", r.stderr.strip())
        else:
            print(f"[price-recorder] updated gist {gist_id}")
    else:
        r = subprocess.run(
            ["gh", "gist", "create", "--public", "-d", "Pokeliquid v3.5 live price history", STATE_FILE],
            capture_output=True, text=True,
        )
        if r.returncode != 0:
            print("[err] gh gist create failed:", r.stderr.strip())
            raise SystemExit(1)
        url = r.stdout.strip().splitlines()[-1].strip()
        gist_id = url.rstrip("/").split("/")[-1]
        with open(GIST_ID_FILE, "w") as f:
            f.write(gist_id + "\n")
        print(f"[price-recorder] created public gist: {gist_id} ({url})")


if __name__ == "__main__":
    main()
