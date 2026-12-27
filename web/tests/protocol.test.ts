import { describe, expect, test } from "bun:test";
import {
  SIDE_LONG,
  SIDE_SHORT,
  decodeCommit,
  decodeMmVault,
  decodeOracle,
  decodePool,
  decodeVammMarket,
  deriveCommitPda,
  deriveMmVaultAddrs,
  deriveOraclePda,
  derivePoolAddrs,
  deriveVammAddrs,
  deriveVammPosPda,
  effectiveLeverage,
  formatUsd6,
  ixApplyTick,
  ixCancelStaleCommit,
  ixClaimDeposit,
  ixClaimWithdraw,
  ixCommitDeposit,
  ixCommitWithdraw,
  ixCreatePool,
  ixMmDeposit,
  ixMmWithdraw,
  ixOracleSettleTwap,
  ixTwapRedeem,
  ixVammApplyFunding,
  ixVammClosePosition,
  ixVammOpenPosition,
  marketIdFromTcgplayer,
  oracleEffectiveStatus,
  parseUsd6,
  vammMarkPrice,
} from "../src/protocol";
import {
  SYSTEM_PROGRAM_ID,
  TOKEN_PROGRAM_ID,
  base58Decode,
  base58Encode,
  compileLegacyTransaction,
  deriveAssociatedTokenAddress,
  hexEncode,
  isOnEd25519Curve,
  pubkeyBytes,
  sha256,
  utf8,
} from "../src/solana";

describe("Solana primitives", () => {
  test("Base58 roundtrip on canonical Solana IDs", () => {
    for (const id of [
      SYSTEM_PROGRAM_ID,
      TOKEN_PROGRAM_ID,
      "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v",
      "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv",
    ]) {
      const b = base58Decode(id);
      expect(b.length).toBe(32);
      expect(base58Encode(b)).toBe(id);
    }
    expect(Array.from(pubkeyBytes(SYSTEM_PROGRAM_ID))).toEqual(new Array(32).fill(0));
  });

  test("SHA-256 matches NIST FIPS 180-4 test vectors", () => {
    expect(hexEncode(sha256(utf8("")))).toBe(
      "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    );
    expect(hexEncode(sha256(utf8("abc")))).toBe(
      "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    );
  });

  test("Ed25519 curve check & ATA derivation matches mainnet USDC ATA for agar wallet", () => {
    // Verified mainnet on-chain ATA for agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv + mainnet USDC!
    const agar = "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv";
    const usdc = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const expectedAta = "DFMNhvEJnizxgFcP8Re2CSWMWSspesNPxbhw1JPJCJhG";
    expect(isOnEd25519Curve(pubkeyBytes(agar))).toBe(true);
    const ata = deriveAssociatedTokenAddress(agar, usdc);
    expect(ata).toBe(expectedAta);
    expect(isOnEd25519Curve(pubkeyBytes(ata))).toBe(false);
  });

  test("Legacy transaction compiler produces valid Solana wire bytes", () => {
    const payer = "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv";
    const bh = "11111111111111111111111111111111";
    const ix = ixOracleSettleTwap(TOKEN_PROGRAM_ID, payer);
    const tx = compileLegacyTransaction(payer, bh, [ix]);
    // 1 signature (1 + 64 = 65 bytes) + message header [1, 0, 1]
    expect(tx.unsignedTxBytes[0]).toBe(1);
    expect(tx.messageBytes[0]).toBe(1); // numRequiredSignatures
    expect(tx.messageBytes[1]).toBe(0); // numReadonlySigned
    expect(tx.messageBytes[2]).toBe(1); // numReadonlyUnsigned (programId)
    expect(tx.unsignedTxBytes.length).toBe(65 + tx.messageBytes.length);
  });
});

describe("Protocol binary decoders & instruction builders", () => {
  test("Oracle 184-byte binary decoder + status transitions", () => {
    const buf = new Uint8Array(184);
    buf.set(utf8("PLORCL01"), 0);
    const dv = new DataView(buf.buffer);
    dv.setBigUint64(72, 5n, true); // minObsSlots
    dv.setBigUint64(80, 1000n, true); // maxStepBps
    dv.setBigUint64(88, 5000n, true); // ewmaAlphaBps
    dv.setBigUint64(96, 50n, true); // staleSlots
    dv.setBigUint64(104, 100n, true); // twapSettleSlots
    dv.setBigUint64(112, 7n, true); // seq
    dv.setBigUint64(120, 295_000_000n, true); // ewma ($295.00)
    dv.setBigUint64(128, 1000n, true); // lastObsSlot
    buf[168] = 0; // settled
    buf[169] = 0; // verifierMode Groth16

    const o = decodeOracle(buf)!;
    expect(o).not.toBeNull();
    expect(o.seq).toBe(7n);
    expect(o.ewma).toBe(295_000_000n);
    expect(oracleEffectiveStatus(o, 1049n)).toBe("Active");
    expect(oracleEffectiveStatus(o, 1050n)).toBe("StaleReduceOnly");
    expect(oracleEffectiveStatus(o, 1100n)).toBe("SettledTwap");
  });

  test("Pool 416-byte decoder + effective leverage + commit 104-byte decoder", () => {
    const pbuf = new Uint8Array(416);
    pbuf.set(utf8("PLPOOL01"), 0);
    const dv = new DataView(pbuf.buffer);
    dv.setBigUint64(296, 2n, true); // leverageX
    dv.setBigUint64(344, 600_000_000n, true); // L = $600
    dv.setBigUint64(352, 600_000_000n, true);
    dv.setBigUint64(360, 300_000_000n, true); // S = $300
    dv.setBigUint64(368, 300_000_000n, true);
    dv.setBigUint64(376, 4n, true); // lastSeq

    const pool = decodePool(pbuf)!;
    expect(pool).not.toBeNull();
    expect(pool.lastSeq).toBe(4n);
    const lev = effectiveLeverage(pool);
    expect(lev.longEff).toBeCloseTo(1.0, 6);
    expect(lev.shortEff).toBeCloseTo(2.0, 6);

    const cbuf = new Uint8Array(104);
    cbuf.set(utf8("PLCMIT01"), 0);
    const cdv = new DataView(cbuf.buffer);
    cdv.setBigUint64(72, 99n, true);
    cdv.setBigUint64(80, 250_000_000n, true);
    cdv.setBigUint64(88, 5n, true);
    cbuf[96] = SIDE_SHORT;
    cbuf[97] = 1;
    const c = decodeCommit(cbuf)!;
    expect(c.commitId).toBe(99n);
    expect(c.amount).toBe(250_000_000n);
    expect(c.targetSeq).toBe(5n);
    expect(c.side).toBe(SIDE_SHORT);
    expect(c.isDeposit).toBe(true);
  });

  test("All pl-pools tags 0..7 match exact instruction byte lengths", () => {
    const oracleProg = base58Encode(new Uint8Array(32).fill(0xa1));
    const poolsProg = base58Encode(new Uint8Array(32).fill(0xb2));
    const user = "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv";
    const usdc = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const mid = marketIdFromTcgplayer(517045, "Foil");
    const oraclePda = deriveOraclePda(oracleProg, mid);
    const pa = derivePoolAddrs(poolsProg, oraclePda, 2);
    const commitPda = deriveCommitPda(poolsProg, pa.pool, user, 1n);

    expect(
      ixCreatePool(poolsProg, oracleProg, user, oraclePda, usdc, pa, {
        leverageX: 2n,
        maxTickMoveBps: 1000n,
        maxFundingBps: 100n,
        fundingSlope: 5n,
        feeBps: 20n,
        minFirstDeposit: 1_000_000n,
      }).data.length,
    ).toBe(81);
    expect(ixApplyTick(poolsProg, pa.pool, oraclePda).data).toEqual(new Uint8Array([1]));
    expect(
      ixCommitDeposit(poolsProg, user, pa.pool, oraclePda, user, pa.vault, commitPda, SIDE_LONG, 1n, 50_000_000n)
        .data.length,
    ).toBe(18);
    expect(ixClaimDeposit(poolsProg, pa.pool, commitPda, user, pa.longMint, user).data).toEqual(new Uint8Array([3]));
    expect(ixCancelStaleCommit(poolsProg, pa.pool, oraclePda, commitPda, user, pa.vault, user).data).toEqual(
      new Uint8Array([4]),
    );
    expect(
      ixCommitWithdraw(poolsProg, user, pa.pool, oraclePda, user, pa.longEscrow, commitPda, SIDE_LONG, 2n, 50_000_000n)
        .data.length,
    ).toBe(18);
    expect(
      ixClaimWithdraw(poolsProg, pa.pool, commitPda, user, pa.longMint, pa.longEscrow, pa.vault, user).data,
    ).toEqual(new Uint8Array([6]));
    expect(
      ixTwapRedeem(poolsProg, user, pa.pool, pa.longMint, user, pa.vault, user, SIDE_LONG, 50_000_000n).data.length,
    ).toBe(10);
    expect(formatUsd6(parseUsd6("123.45"))).toBe("$123.45");
  });

  test("Open vAMM MM Vault v2 1008-byte decoder, PDAs & Deposit/Withdraw instructions", () => {
    const vaultProg = "FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3";
    const vammProg = "2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K";
    const usdc = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
    const user = "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv";
    const addrs = deriveMmVaultAddrs(vaultProg, vammProg, usdc, 0);
    expect(isOnEd25519Curve(pubkeyBytes(addrs.vault))).toBe(false);
    expect(isOnEd25519Curve(pubkeyBytes(addrs.auth))).toBe(false);
    expect(isOnEd25519Curve(pubkeyBytes(addrs.vaultUsdc))).toBe(false);
    expect(isOnEd25519Curve(pubkeyBytes(addrs.shareMint))).toBe(false);

    const vbuf = new Uint8Array(1008);
    vbuf.set(utf8("PLVMVT01"), 0);
    vbuf.set(pubkeyBytes(vammProg), 8);
    vbuf.set(pubkeyBytes(usdc), 40);
    vbuf.set(pubkeyBytes(addrs.vaultUsdc), 72);
    vbuf.set(pubkeyBytes(addrs.shareMint), 104);
    vbuf.set(pubkeyBytes(user), 136);
    const dv = new DataView(vbuf.buffer);
    dv.setBigUint64(168, 1_000_000n, true);
    dv.setBigUint64(176, 2500n, true);
    dv.setBigUint64(184, 2000n, true);
    dv.setBigUint64(192, 4500n, true);
    dv.setBigUint64(200, 100_000_000n, true);
    dv.setBigUint64(208, 485_000_000n, true);
    dv.setBigUint64(216, 2n, true);
    vbuf[224] = 0;
    vbuf[227] = 1; // active_count = 1
    const sampleMkt = "9T9A46tYtnxKQcgWr3W69yq5ocwyLJ3NZanUykT8yh5Z";
    const samplePos = deriveVammPosPda(vammProg, sampleMkt, addrs.auth, 1n);
    vbuf.set(pubkeyBytes(sampleMkt), 240);
    vbuf.set(pubkeyBytes(samplePos), 272);

    const mv = decodeMmVault(vbuf)!;
    expect(mv).not.toBeNull();
    expect(mv.vammProgram).toBe(vammProg);
    expect(mv.totalShares).toBe(100_000_000n);
    expect(mv.maxMarketBps).toBe(2500n);
    expect(mv.active.length).toBe(1);
    expect(mv.active[0]!.market).toBe(sampleMkt);
    expect(mv.active[0]!.posPda).toBe(samplePos);

    const depIx = ixMmDeposit(vaultProg, user, addrs, user, user, 50_000_000n, mv.active);
    const wdIx = ixMmWithdraw(vaultProg, user, addrs, user, user, 25_000_000n, mv.active);
    expect(depIx.data[0]).toBe(1);
    expect(depIx.data.length).toBe(9);
    expect(depIx.keys.length).toBe(8 + 2);
    expect(wdIx.data[0]).toBe(2);
    expect(wdIx.data.length).toBe(9);
    expect(wdIx.keys.length).toBe(8 + 2);
  });

  test("Zero-seed vAMM 352-byte decoder, PDAs & Open/Close/Funding instructions", () => {
    const vammProg = "2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K";
    const oraclePda = "9A7W9tj9txmqnQcqgDs5ehfng6QzJUWAx5Q8KLmjfMBX";
    const user = "agarCpvC7ec7DArTU7aYeroUG57siQ7kbakDTbHxhMv";
    const addrs = deriveVammAddrs(vammProg, oraclePda, 0);
    expect(addrs.market).toBe("6PLqt7Lirx6eSA39FoUPPmaMKoxzZX6omHUNnakZKBx3");
    expect(addrs.vaultUsdc).toBe("4Su1r2E8kfu5EysnQZ6JvijTqrsDWfS9D68Zmo4bM5i8");

    const mbuf = new Uint8Array(352);
    mbuf.set(utf8("PLVAMM01"), 0);
    const dv = new DataView(mbuf.buffer);
    dv.setBigUint64(136, 3n, true); // maxLeverage
    dv.setBigUint64(144, 1000n, true);
    dv.setBigUint64(152, 15n, true);
    dv.setBigUint64(160, 2n, true);
    dv.setBigUint64(168, 9000n, true);
    dv.setBigUint64(176, 500n, true);
    dv.setBigUint64(184, 166_666_666n, true); // X lo
    dv.setBigUint64(200, 50_000_000_000n, true); // Y lo ($50,000)

    const vm = decodeVammMarket(mbuf)!;
    expect(vm).not.toBeNull();
    expect(vm.maxLeverage).toBe(3n);
    expect(vm.maxFundingBps).toBe(2n);
    expect(vammMarkPrice(vm)).toBe(300_000_001n);

    const posPda = deriveVammPosPda(vammProg, addrs.market, user, 1n);
    expect(ixVammApplyFunding(vammProg, addrs.market, oraclePda).data).toEqual(new Uint8Array([1]));
    expect(
      ixVammOpenPosition(vammProg, user, addrs.market, user, addrs.vaultUsdc, posPda, SIDE_LONG, 1n, 25_000_000n, 50_000_000n)
        .data.length,
    ).toBe(26);
    expect(
      ixVammClosePosition(vammProg, user, addrs.market, posPda, addrs.vaultUsdc, user).data,
    ).toEqual(new Uint8Array([3]));
  });
});
