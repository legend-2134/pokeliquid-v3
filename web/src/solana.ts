// Zero-dependency Solana primitives: Base58, sync SHA-256, Ed25519 PDA derivation,
// Legacy Transaction wire compiler, raw JSON-RPC client, and Wallet Standard / injected adapter.

export const SYSTEM_PROGRAM_ID = "11111111111111111111111111111111";
export const TOKEN_PROGRAM_ID = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
export const ASSOCIATED_TOKEN_PROGRAM_ID = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";

const B58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const B58_MAP = new Int16Array(128).fill(-1);
for (let i = 0; i < B58_ALPHABET.length; i++) {
  B58_MAP[B58_ALPHABET.charCodeAt(i)] = i;
}

export function base58Encode(bytes: Uint8Array): string {
  if (bytes.length === 0) return "";
  let zeros = 0;
  while (zeros < bytes.length && bytes[zeros] === 0) zeros++;
  const digits = [0];
  for (let i = zeros; i < bytes.length; i++) {
    let carry = bytes[i]!;
    for (let j = 0; j < digits.length; j++) {
      carry += digits[j]! << 8;
      digits[j] = carry % 58;
      carry = (carry / 58) | 0;
    }
    while (carry > 0) {
      digits.push(carry % 58);
      carry = (carry / 58) | 0;
    }
  }
  let out = "1".repeat(zeros);
  for (let i = digits.length - 1; i >= 0; i--) {
    if (out.length === zeros && digits[i] === 0 && i > 0) continue;
    if (zeros === bytes.length && i === 0 && digits[i] === 0) continue;
    out += B58_ALPHABET[digits[i]!]!;
  }
  return out;
}

export function base58Decode(str: string): Uint8Array {
  if (str.length === 0) return new Uint8Array(0);
  let zeros = 0;
  while (zeros < str.length && str[zeros] === "1") zeros++;
  const bytes = [0];
  for (let i = zeros; i < str.length; i++) {
    const c = str.charCodeAt(i);
    const val = c < 128 ? B58_MAP[c]! : -1;
    if (val < 0) throw new Error(`Invalid base58 character: ${str[i]}`);
    let carry = val;
    for (let j = 0; j < bytes.length; j++) {
      carry += bytes[j]! * 58;
      bytes[j] = carry & 0xff;
      carry >>= 8;
    }
    while (carry > 0) {
      bytes.push(carry & 0xff);
      carry >>= 8;
    }
  }
  // Trim high zero if non-empty payload
  while (bytes.length > 0 && bytes[bytes.length - 1] === 0) bytes.pop();
  const out = new Uint8Array(zeros + bytes.length);
  for (let i = 0; i < bytes.length; i++) {
    out[zeros + i] = bytes[bytes.length - 1 - i]!;
  }
  return out;
}

export function pubkeyBytes(addr: string): Uint8Array {
  const b = base58Decode(addr.trim());
  if (b.length !== 32) throw new Error(`Expected 32-byte pubkey, got ${b.length} bytes for ${addr}`);
  return b;
}

export function concatBytes(...parts: Uint8Array[]): Uint8Array {
  let len = 0;
  for (const p of parts) len += p.length;
  const out = new Uint8Array(len);
  let off = 0;
  for (const p of parts) {
    out.set(p, off);
    off += p.length;
  }
  return out;
}

export function bytesEqual(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export function utf8(s: string): Uint8Array {
  return new TextEncoder().encode(s);
}

export function hexEncode(bytes: Uint8Array): string {
  let s = "";
  for (let i = 0; i < bytes.length; i++) s += bytes[i]!.toString(16).padStart(2, "0");
  return s;
}

export function hexDecode(hex: string): Uint8Array {
  const clean = hex.trim().replace(/^0x/i, "");
  if (clean.length % 2 !== 0) throw new Error("Odd hex length");
  const out = new Uint8Array(clean.length / 2);
  for (let i = 0; i < out.length; i++) {
    const v = parseInt(clean.slice(i * 2, i * 2 + 2), 16);
    if (Number.isNaN(v)) throw new Error("Invalid hex");
    out[i] = v;
  }
  return out;
}

// Synchronous FIPS 180-4 SHA-256 (works on http://, file://, IPFS gateways, Bun, Node)
const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

export function sha256(msg: Uint8Array): Uint8Array {
  const bitLen = BigInt(msg.length) * 8n;
  const padLen = ((msg.length + 9 + 63) >> 6) << 6;
  const buf = new Uint8Array(padLen);
  buf.set(msg);
  buf[msg.length] = 0x80;
  const dv = new DataView(buf.buffer);
  dv.setBigUint64(padLen - 8, bitLen, false);

  let h0 = 0x6a09e667;
  let h1 = 0xbb67ae85;
  let h2 = 0x3c6ef372;
  let h3 = 0xa54ff53a;
  let h4 = 0x510e527f;
  let h5 = 0x9b05688c;
  let h6 = 0x1f83d9ab;
  let h7 = 0x5be0cd19;

  const w = new Uint32Array(64);
  for (let off = 0; off < padLen; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = dv.getUint32(off + i * 4, false);
    for (let i = 16; i < 64; i++) {
      const s0 = ((w[i - 15]! >>> 7) | (w[i - 15]! << 25)) ^ ((w[i - 15]! >>> 18) | (w[i - 15]! << 14)) ^ (w[i - 15]! >>> 3);
      const s1 = ((w[i - 2]! >>> 17) | (w[i - 2]! << 15)) ^ ((w[i - 2]! >>> 19) | (w[i - 2]! << 13)) ^ (w[i - 2]! >>> 10);
      w[i] = (w[i - 16]! + s0 + w[i - 7]! + s1) >>> 0;
    }
    let a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (h + S1 + ch + SHA256_K[i]! + w[i]!) >>> 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      h = g; g = f; f = e; e = (d + t1) >>> 0;
      d = c; c = b; b = a; a = (t1 + t2) >>> 0;
    }
    h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0;
  }

  const out = new Uint8Array(32);
  const odv = new DataView(out.buffer);
  odv.setUint32(0, h0, false); odv.setUint32(4, h1, false);
  odv.setUint32(8, h2, false); odv.setUint32(12, h3, false);
  odv.setUint32(16, h4, false); odv.setUint32(20, h5, false);
  odv.setUint32(24, h6, false); odv.setUint32(28, h7, false);
  return out;
}

// Ed25519 curve check matching curve25519-dalek CompressedEdwardsY::decompress()
const ED25519_P = (1n << 255n) - 19n;
// d = -121665 / 121666 mod p
const ED25519_D = 37095705934669439343138083508754565189542113879843219016388785533085940283555n;
const ED25519_SQRT_M1 = 19681161376707505956807079304988542015446066515923890162744021073123829784752n;

function modP(x: bigint): bigint {
  const r = x % ED25519_P;
  return r >= 0n ? r : r + ED25519_P;
}

function powMod(base: bigint, exp: bigint, mod: bigint): bigint {
  let result = 1n;
  let b = modP(base);
  let e = exp;
  while (e > 0n) {
    if ((e & 1n) === 1n) result = (result * b) % mod;
    b = (b * b) % mod;
    e >>= 1n;
  }
  return result;
}

export function isOnEd25519Curve(point32: Uint8Array): boolean {
  if (point32.length !== 32) return false;
  let y = 0n;
  for (let i = 31; i >= 0; i--) {
    const byte = i === 31 ? (point32[i]! & 0x7f) : point32[i]!;
    y = (y << 8n) | BigInt(byte);
  }
  // curve25519-dalek reduces y mod p in from_bytes (accepts y >= p, matching Solana's bytes_are_curve_point!)
  const yMod = modP(y);
  const y2 = modP(yMod * yMod);
  const u = modP(y2 - 1n);
  const v = modP(ED25519_D * y2 + 1n);
  // Check if x^2 = u / v has a square root mod p using curve25519-dalek sqrt_ratio_i
  const v3 = modP(v * v * v);
  const v7 = modP(v3 * v3 * v);
  let r = modP(u * v3 * powMod(modP(u * v7), (ED25519_P - 5n) >> 3n, ED25519_P));
  const check = modP(v * modP(r * r));
  if (check === u) return true;
  if (check === modP(-u)) {
    r = modP(r * ED25519_SQRT_M1);
    return modP(v * modP(r * r)) === u;
  }
  return false;
}

const PDA_MARKER = utf8("ProgramDerivedAddress");

export function findProgramAddressSync(
  seeds: Uint8Array[],
  programId: string,
): [string, number] {
  const pid = pubkeyBytes(programId);
  for (let bump = 255; bump >= 0; bump--) {
    const hash = sha256(concatBytes(...seeds, new Uint8Array([bump]), pid, PDA_MARKER));
    if (!isOnEd25519Curve(hash)) {
      return [base58Encode(hash), bump];
    }
  }
  throw new Error("Unable to find viable PDA bump");
}

export function deriveAssociatedTokenAddress(owner: string, mint: string): string {
  const [ata] = findProgramAddressSync(
    [pubkeyBytes(owner), pubkeyBytes(TOKEN_PROGRAM_ID), pubkeyBytes(mint)],
    ASSOCIATED_TOKEN_PROGRAM_ID,
  );
  return ata;
}

// ---------------------------------------------------------------------------
// Solana Legacy Transaction Wire Compiler
// ---------------------------------------------------------------------------

export interface AccountMeta {
  pubkey: string;
  isSigner: boolean;
  isWritable: boolean;
}

export interface TransactionInstruction {
  programId: string;
  keys: AccountMeta[];
  data: Uint8Array;
}

function encodeCompactU16(val: number): Uint8Array {
  const out: number[] = [];
  let rem = val;
  while (true) {
    let elem = rem & 0x7f;
    rem >>= 7;
    if (rem === 0) {
      out.push(elem);
      break;
    }
    out.push(elem | 0x80);
  }
  return new Uint8Array(out);
}

export interface CompiledTransaction {
  messageBytes: Uint8Array;
  unsignedTxBytes: Uint8Array;
  // Compatibility shim for injected window.solana / Phantom / Solflare adapters
  serializeMessage(): Uint8Array;
  serialize(): Uint8Array;
}

export function compileLegacyTransaction(
  feePayer: string,
  recentBlockhash: string,
  instructions: TransactionInstruction[],
): CompiledTransaction {
  const metaMap = new Map<string, { isSigner: boolean; isWritable: boolean }>();
  metaMap.set(feePayer, { isSigner: true, isWritable: true });

  for (const ix of instructions) {
    for (const k of ix.keys) {
      const cur = metaMap.get(k.pubkey);
      if (!cur) {
        metaMap.set(k.pubkey, { isSigner: k.isSigner, isWritable: k.isWritable });
      } else {
        cur.isSigner = cur.isSigner || k.isSigner;
        cur.isWritable = cur.isWritable || k.isWritable;
      }
    }
    if (!metaMap.has(ix.programId)) {
      metaMap.set(ix.programId, { isSigner: false, isWritable: false });
    }
  }

  const keys = Array.from(metaMap.entries()).map(([pubkey, m]) => ({ pubkey, ...m }));
  keys.sort((a, b) => {
    if (a.pubkey === feePayer) return -1;
    if (b.pubkey === feePayer) return 1;
    if (a.isSigner !== b.isSigner) return a.isSigner ? -1 : 1;
    if (a.isWritable !== b.isWritable) return a.isWritable ? -1 : 1;
    return a.pubkey.localeCompare(b.pubkey);
  });

  let numRequiredSignatures = 0;
  let numReadonlySignedAccounts = 0;
  let numReadonlyUnsignedAccounts = 0;
  const indexMap = new Map<string, number>();

  keys.forEach((k, idx) => {
    indexMap.set(k.pubkey, idx);
    if (k.isSigner) {
      numRequiredSignatures++;
      if (!k.isWritable) numReadonlySignedAccounts++;
    } else if (!k.isWritable) {
      numReadonlyUnsignedAccounts++;
    }
  });

  const parts: Uint8Array[] = [
    new Uint8Array([numRequiredSignatures, numReadonlySignedAccounts, numReadonlyUnsignedAccounts]),
    encodeCompactU16(keys.length),
    ...keys.map((k) => pubkeyBytes(k.pubkey)),
    pubkeyBytes(recentBlockhash),
    encodeCompactU16(instructions.length),
  ];

  for (const ix of instructions) {
    parts.push(new Uint8Array([indexMap.get(ix.programId)!]));
    parts.push(encodeCompactU16(ix.keys.length));
    parts.push(new Uint8Array(ix.keys.map((k) => indexMap.get(k.pubkey)!)));
    parts.push(encodeCompactU16(ix.data.length));
    parts.push(ix.data);
  }

  const messageBytes = concatBytes(...parts);
  const sigHeader = encodeCompactU16(numRequiredSignatures);
  const emptySigs = new Uint8Array(64 * numRequiredSignatures);
  const unsignedTxBytes = concatBytes(sigHeader, emptySigs, messageBytes);

  return {
    messageBytes,
    unsignedTxBytes,
    serializeMessage: () => messageBytes,
    serialize: () => unsignedTxBytes,
  };
}

// ---------------------------------------------------------------------------
// Direct Solana JSON-RPC Client (Zero Backend)
// ---------------------------------------------------------------------------

export function base64Decode(b64: string): Uint8Array {
  if (typeof atob === "function") {
    const bin = atob(b64);
    const out = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
    return out;
  }
  return new Uint8Array(Buffer.from(b64, "base64"));
}

export function base64Encode(bytes: Uint8Array): string {
  if (typeof btoa === "function") {
    let s = "";
    for (let i = 0; i < bytes.length; i++) s += String.fromCharCode(bytes[i]!);
    return btoa(s);
  }
  return Buffer.from(bytes).toString("base64");
}

export class SolanaRpc {
  constructor(public endpoint: string) {}

  async call<T>(method: string, params: unknown[]): Promise<T> {
    const res = await fetch(this.endpoint, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
    });
    if (!res.ok) throw new Error(`RPC HTTP ${res.status}`);
    const json = (await res.json()) as { result?: T; error?: { message?: string; code?: number } };
    if (json.error) {
      throw new Error(`RPC error (${json.error.code ?? "?"}): ${json.error.message ?? JSON.stringify(json.error)}`);
    }
    return json.result as T;
  }

  async getSlot(): Promise<bigint> {
    const n = await this.call<number>("getSlot", [{ commitment: "confirmed" }]);
    return BigInt(n);
  }

  async getLatestBlockhash(): Promise<string> {
    const r = await this.call<{ value: { blockhash: string } }>("getLatestBlockhash", [
      { commitment: "confirmed" },
    ]);
    return r.value.blockhash;
  }

  async getAccountBytes(pubkey: string): Promise<Uint8Array | null> {
    const r = await this.call<{ value: { data: [string, string] } | null }>("getAccountInfo", [
      pubkey,
      { encoding: "base64", commitment: "confirmed" },
    ]);
    if (!r.value) return null;
    return base64Decode(r.value.data[0]);
  }

  async getMultipleAccounts(pubkeys: string[]): Promise<Array<Uint8Array | null>> {
    if (pubkeys.length === 0) return [];
    // Chunk into batches of <= 10 so public browser-CORS RPCs (e.g. PublicNode) always return 200 OK.
    const CHUNK = 10;
    const chunks: string[][] = [];
    for (let i = 0; i < pubkeys.length; i += CHUNK) {
      chunks.push(pubkeys.slice(i, i + CHUNK));
    }
    const results = await Promise.all(
      chunks.map((batch) =>
        this.call<{ value: Array<{ data: [string, string] } | null> }>("getMultipleAccounts", [
          batch,
          { encoding: "base64", commitment: "confirmed" },
        ]),
      ),
    );
    const out: Array<Uint8Array | null> = [];
    for (const r of results) {
      for (const acc of r.value) {
        out.push(acc ? base64Decode(acc.data[0]) : null);
      }
    }
    return out;
  }

  async getProgramAccounts(
    programId: string,
    dataSize: number,
    memcmp?: { offset: number; bytes: string },
  ): Promise<Array<{ pubkey: string; data: Uint8Array }>> {
    const filters: unknown[] = [{ dataSize }];
    if (memcmp) filters.push({ memcmp });
    const list = await this.call<Array<{ pubkey: string; account: { data: [string, string] } }>>(
      "getProgramAccounts",
      [programId, { encoding: "base64", commitment: "confirmed", filters }],
    );
    return list.map((it) => ({ pubkey: it.pubkey, data: base64Decode(it.account.data[0]) }));
  }

  async getTokenAmountRaw(ata: string): Promise<bigint> {
    try {
      const r = await this.call<{ value: { amount: string } }>("getTokenAccountBalance", [
        ata,
        { commitment: "confirmed" },
      ]);
      return BigInt(r.value.amount);
    } catch {
      return 0n;
    }
  }

  async sendRawTransaction(txBytes: Uint8Array): Promise<string> {
    return this.call<string>("sendTransaction", [
      base64Encode(txBytes),
      { encoding: "base64", preflightCommitment: "confirmed" },
    ]);
  }
}
