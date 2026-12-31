//! Lightweight synchronous Solana JSON-RPC client (zero heavy SDK bloat, compiles in <1s).

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use solana_address::Address;
use solana_hash::Hash;
use solana_instruction::Instruction;
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::Transaction;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

#[derive(Clone)]
pub struct RpcClient {
    pub url: String,
}

impl RpcClient {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });
        let resp: Value = ureq::post(&self.url)
            .set("content-type", "application/json")
            .send_json(body)
            .map_err(|e| format!("rpc {method} http err: {e}"))?
            .into_json()
            .map_err(|e| format!("rpc {method} json err: {e}"))?;
        if let Some(err) = resp.get("error") {
            return Err(format!("rpc {method} error: {err}"));
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| format!("rpc {method} missing result"))
    }

    pub fn get_slot(&self) -> Result<u64, String> {
        self.call("getSlot", json!([{"commitment": "confirmed"}]))?
            .as_u64()
            .ok_or_else(|| "invalid slot".into())
    }

    pub fn get_latest_blockhash(&self) -> Result<Hash, String> {
        let res = self.call(
            "getLatestBlockhash",
            json!([{"commitment": "confirmed"}]),
        )?;
        let s = res["value"]["blockhash"]
            .as_str()
            .ok_or_else(|| "missing blockhash".to_string())?;
        Hash::from_str(s).map_err(|e| format!("bad blockhash: {e}"))
    }

    pub fn get_account_data(&self, pubkey: &Address) -> Result<Option<Vec<u8>>, String> {
        let res = self.call(
            "getAccountInfo",
            json!([pubkey.to_string(), {"encoding": "base64", "commitment": "confirmed"}]),
        )?;
        if res["value"].is_null() {
            return Ok(None);
        }
        let b64 = res["value"]["data"][0]
            .as_str()
            .ok_or_else(|| "missing base64 data".to_string())?;
        let bytes = B64.decode(b64).map_err(|e| format!("b64 decode: {e}"))?;
        Ok(Some(bytes))
    }

    pub fn get_token_balance(&self, ata: &Address) -> Result<u64, String> {
        let Some(data) = self.get_account_data(ata)? else {
            return Ok(0);
        };
        if data.len() < 72 {
            return Ok(0);
        }
        Ok(u64::from_le_bytes(data[64..72].try_into().unwrap()))
    }

    /// Lists all active `PLVPOS01` vAMM Position PDAs (`dataSize == 144`).
    pub fn get_vamm_positions(
        &self,
        vamm_prog: &Address,
    ) -> Result<Vec<(Address, Vec<u8>)>, String> {
        let disc_b58 = bs58::encode(b"PLVPOS01").into_string();
        let res = self.call(
            "getProgramAccounts",
            json!([
                vamm_prog.to_string(),
                {
                    "encoding": "base64",
                    "commitment": "confirmed",
                    "filters": [
                        { "dataSize": 144 },
                        { "memcmp": { "offset": 0, "bytes": disc_b58 } }
                    ]
                }
            ]),
        )?;
        let arr = res.as_array().ok_or_else(|| "expected array".to_string())?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let pk_s = item["pubkey"].as_str().ok_or("missing pubkey")?;
            let pk = Address::from_str(pk_s).map_err(|e| format!("bad pubkey: {e}"))?;
            let b64 = item["account"]["data"][0]
                .as_str()
                .ok_or("missing account data")?;
            let bytes = B64.decode(b64).map_err(|e| format!("b64: {e}"))?;
            out.push((pk, bytes));
        }
        Ok(out)
    }

    /// Lists all active `PLCMIT01` commit PDAs belonging to `pool`.
    pub fn get_pool_commits(
        &self,
        pools_prog: &Address,
        pool: &Address,
    ) -> Result<Vec<(Address, Vec<u8>)>, String> {
        let disc_b58 = bs58::encode(b"PLCMIT01").into_string();
        let res = self.call(
            "getProgramAccounts",
            json!([
                pools_prog.to_string(),
                {
                    "encoding": "base64",
                    "commitment": "confirmed",
                    "filters": [
                        { "dataSize": 104 },
                        { "memcmp": { "offset": 0, "bytes": disc_b58 } },
                        { "memcmp": { "offset": 8, "bytes": pool.to_string() } }
                    ]
                }
            ]),
        )?;
        let arr = res.as_array().ok_or_else(|| "expected array".to_string())?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let pk_s = item["pubkey"].as_str().ok_or("missing pubkey")?;
            let pk = Address::from_str(pk_s).map_err(|e| format!("bad pubkey: {e}"))?;
            let b64 = item["account"]["data"][0]
                .as_str()
                .ok_or("missing account data")?;
            let bytes = B64.decode(b64).map_err(|e| format!("b64: {e}"))?;
            out.push((pk, bytes));
        }
        Ok(out)
    }

    pub fn get_min_rent(&self, space: usize) -> Result<u64, String> {
        self.call("getMinimumBalanceForRentExemption", json!([space]))?
            .as_u64()
            .ok_or_else(|| "bad rent".into())
    }

    pub fn send_and_confirm(
        &self,
        payer: &Keypair,
        signers: &[&Keypair],
        ixs: &[Instruction],
    ) -> Result<String, String> {
        let bh = self.get_latest_blockhash()?;
        let tx = Transaction::new_signed_with_payer(ixs, Some(&payer.pubkey()), signers, bh);
        let raw = bincode::serialize(&tx).map_err(|e| format!("bincode tx: {e}"))?;
        let sig_val = self.call(
            "sendTransaction",
            json!([
                B64.encode(raw),
                {"encoding": "base64", "preflightCommitment": "confirmed"}
            ]),
        )?;
        let sig = sig_val
            .as_str()
            .ok_or_else(|| "missing sig".to_string())?
            .to_string();

        for _ in 0..60 {
            let st = self.call(
                "getSignatureStatuses",
                json!([[&sig], {"searchTransactionHistory": true}]),
            )?;
            if let Some(v) = st["value"][0].as_object() {
                if let Some(err) = v.get("err") {
                    if !err.is_null() {
                        return Err(format!("tx {sig} failed on-chain: {err}"));
                    }
                }
                if let Some(cs) = v.get("confirmationStatus").and_then(|x| x.as_str()) {
                    if cs == "confirmed" || cs == "finalized" {
                        return Ok(sig);
                    }
                }
            }
            thread::sleep(Duration::from_millis(300));
        }
        Err(format!("tx {sig} confirmation timeout"))
    }
}

pub fn load_keypair_file(path: &str) -> Result<Keypair, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read keypair {path}: {e}"))?;
    let bytes: Vec<u8> = serde_json::from_str(&text).map_err(|e| format!("parse keypair: {e}"))?;
    if bytes.len() != 64 {
        return Err(format!("expected 64-byte keypair JSON, got {}", bytes.len()));
    }
    Keypair::try_from(bytes.as_slice()).map_err(|e| format!("invalid keypair: {e}"))
}
