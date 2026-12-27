// Browser Solana wallet connector: Wallet Standard (Phantom/Solflare/Backpack) + legacy window.solana.
import {
  type CompiledTransaction,
  SolanaRpc,
  type TransactionInstruction,
  base58Encode,
  compileLegacyTransaction,
} from "./solana";

export interface ConnectedWallet {
  name: string;
  pubkey: string;
  sendTransaction(rpc: SolanaRpc, instructions: TransactionInstruction[]): Promise<string>;
}

interface StandardWalletAccount {
  address: string;
  publicKey: Uint8Array;
}

interface StandardWallet {
  name: string;
  accounts: readonly StandardWalletAccount[];
  features: Record<string, unknown>;
}

interface LegacySolanaProvider {
  isPhantom?: boolean;
  isSolflare?: boolean;
  publicKey?: { toBase58(): string; toBytes?(): Uint8Array };
  connect(): Promise<{ publicKey?: { toBase58(): string } }>;
  signTransaction?(tx: CompiledTransaction): Promise<{ serialize(): Uint8Array }>;
  signAndSendTransaction?(tx: CompiledTransaction): Promise<{ signature: string } | string>;
}

const standardWallets: StandardWallet[] = [];

export function initWalletDiscovery(): void {
  if (typeof window === "undefined") return;
  const register = (w: StandardWallet) => {
    if (w?.features && ("solana:signAndSendTransaction" in w.features || "solana:signTransaction" in w.features)) {
      if (!standardWallets.some((x) => x.name === w.name)) standardWallets.push(w);
    }
  };
  window.addEventListener("wallet-standard:register-wallet", (ev: Event) => {
    const cb = (ev as CustomEvent).detail;
    if (typeof cb === "function") cb({ register });
  });
  window.dispatchEvent(new CustomEvent("wallet-standard:app-ready", { detail: { register } }));
}

export async function connectWallet(): Promise<ConnectedWallet> {
  // 1. Prefer Wallet Standard (accepts raw Uint8Array transaction bytes cleanly without web3.js)
  for (const w of standardWallets) {
    const connectFeature = w.features["standard:connect"] as
      | { connect(): Promise<{ accounts: readonly StandardWalletAccount[] }> }
      | undefined;
    if (!connectFeature) continue;
    const res = await connectFeature.connect();
    const acc = res.accounts[0] ?? w.accounts[0];
    if (!acc) continue;
    const pubkey = acc.address || base58Encode(acc.publicKey);
    return {
      name: w.name,
      pubkey,
      async sendTransaction(rpc: SolanaRpc, instructions: TransactionInstruction[]): Promise<string> {
        const blockhash = await rpc.getLatestBlockhash();
        const tx = compileLegacyTransaction(pubkey, blockhash, instructions);
        const signAndSend = w.features["solana:signAndSendTransaction"] as
          | {
              signAndSendTransaction(
                ...inputs: Array<{ transaction: Uint8Array; account: StandardWalletAccount; chain: string }>
              ): Promise<Array<{ signature: Uint8Array }>>;
            }
          | undefined;
        if (signAndSend) {
          const chain = rpc.endpoint.includes("devnet")
            ? "solana:devnet"
            : rpc.endpoint.includes("127.0.0.1") || rpc.endpoint.includes("localhost")
              ? "solana:devnet"
              : "solana:mainnet";
          const [out] = await signAndSend.signAndSendTransaction({
            transaction: tx.unsignedTxBytes,
            account: acc,
            chain,
          });
          return base58Encode(out!.signature);
        }
        const signOnly = w.features["solana:signTransaction"] as
          | {
              signTransaction(
                ...inputs: Array<{ transaction: Uint8Array; account: StandardWalletAccount }>
              ): Promise<Array<{ signedTransaction: Uint8Array }>>;
            }
          | undefined;
        if (!signOnly) throw new Error(`${w.name} supports neither signAndSendTransaction nor signTransaction`);
        const [signed] = await signOnly.signTransaction({ transaction: tx.unsignedTxBytes, account: acc });
        return rpc.sendRawTransaction(signed!.signedTransaction);
      },
    };
  }

  // 2. Fallback to legacy injected provider (window.phantom?.solana / window.solana / window.solflare)
  const win = window as unknown as {
    phantom?: { solana?: LegacySolanaProvider };
    solana?: LegacySolanaProvider;
    solflare?: LegacySolanaProvider;
  };
  const provider = win.phantom?.solana ?? win.solana ?? win.solflare;
  if (!provider) {
    throw new Error("No Solana wallet detected. Install Phantom, Solflare, or Backpack.");
  }
  const resp = await provider.connect();
  const pk = resp?.publicKey?.toBase58() ?? provider.publicKey?.toBase58();
  if (!pk) throw new Error("Wallet connected without returning a public key.");
  const name = provider.isPhantom ? "Phantom" : provider.isSolflare ? "Solflare" : "Solana Wallet";

  return {
    name,
    pubkey: pk,
    async sendTransaction(rpc: SolanaRpc, instructions: TransactionInstruction[]): Promise<string> {
      const blockhash = await rpc.getLatestBlockhash();
      const tx = compileLegacyTransaction(pk, blockhash, instructions);
      if (provider.signAndSendTransaction) {
        const res = await provider.signAndSendTransaction(tx);
        return typeof res === "string" ? res : res.signature;
      }
      if (provider.signTransaction) {
        const signed = await provider.signTransaction(tx);
        return rpc.sendRawTransaction(signed.serialize());
      }
      throw new Error("Injected wallet cannot sign transactions.");
    },
  };
}
