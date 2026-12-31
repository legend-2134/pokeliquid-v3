//! Pokeliquid v3.5 — Open vAMM MM Vault Bot (`vamm_mm_bot`).
//!
//! Operates the non-custodial `pl-mm-vault` v2 (`PLVMVT01`) across all 10 flagship `pl-vamm` markets:
//!   - `--init`: initializes vAMM Open MM Vault #0 + funds 0-byte `vault_auth` with 0.015 SOL
//!     for recyclable `Position` PDA rent.
//!   - Continuous loop (low-RPC, default 45s poll):
//!     1. Closes active Vault #0 positions when profitable (>= +25 bps) or curve reverts to fair value.
//!     2. Arbs any `pl-vamm` curve skewed >= 50 bps from live `pl-oracle` fair value via
//!        `Tag 3 ArbOpenPosition` (respecting on-chain 25% per-market & 20% instant-reserve caps).

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{decode_oracle, ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG};
use serde::Deserialize;
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

const SIDE_LONG: u8 = 0;
const SIDE_SHORT: u8 = 1;

#[derive(Debug, Clone, Deserialize)]
struct VammFlagshipMarket {
    symbol: String,
    oracle_pda: String,
    vamm_market_pda: String,
    vamm_vault_usdc: String,
}

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn r_u128(d: &[u8], o: usize) -> u128 {
    u128::from_le_bytes(d[o..o + 16].try_into().unwrap())
}

fn r_addr(d: &[u8], o: usize) -> Address {
    Address::new_from_array(d[o..o + 32].try_into().unwrap())
}

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn derive_vault_pdas(
    vault_prog: &Address,
    vamm_prog: &Address,
    usdc_mint: &Address,
    vid: u8,
) -> (Address, Address, Address, Address) {
    let (vault, _) = Address::find_program_address(
        &[b"pl_vamm_mm", vamm_prog.as_ref(), usdc_mint.as_ref(), &[vid]],
        vault_prog,
    );
    let (auth, _) = Address::find_program_address(&[b"pl_vamm_auth", vault.as_ref()], vault_prog);
    let (vusdc, _) = Address::find_program_address(&[b"pl_vamm_usdc", vault.as_ref()], vault_prog);
    let (smint, _) = Address::find_program_address(&[b"pl_vamm_shares", vault.as_ref()], vault_prog);
    (vault, auth, vusdc, smint)
}

fn ix_system_transfer(from: Address, to: Address, lamports: u64) -> Instruction {
    let mut d = Vec::with_capacity(12);
    d.extend_from_slice(&2u32.to_le_bytes()); // SystemInstruction::Transfer
    d.extend_from_slice(&lamports.to_le_bytes());
    Instruction {
        program_id: SYSTEM_PROG,
        accounts: vec![AccountMeta::new(from, true), AccountMeta::new(to, false)],
        data: d,
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc")
        .or_else(|| env::var("PL_USDC_RPC").ok())
        .unwrap_or_else(|| "https://api.mainnet-beta.solana.com".to_string());
    let bot_path = arg_val(&args, "--bot")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/deployer.json".to_string());
    let vault_prog = Address::from_str(
        &arg_val(&args, "--vault-program")
            .unwrap_or_else(|| "FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3".to_string()),
    )
    .unwrap();
    let vamm_prog = Address::from_str(
        &arg_val(&args, "--vamm-program")
            .unwrap_or_else(|| "8F6GENmgf8xe4WQctcZD6AgYZsYFCMreom7h5kEjjVi1".to_string()),
    )
    .unwrap();
    let usdc_mint = Address::from_str(
        &arg_val(&args, "--usdc-mint")
            .unwrap_or_else(|| "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v".to_string()),
    )
    .unwrap();
    let manifest_path = arg_val(&args, "--manifest")
        .unwrap_or_else(|| "/home/qwen/.config/pokeliquid-v3/vamm-flagship-mainnet.json".to_string());
    let poll_secs: u64 = arg_val(&args, "--poll-secs")
        .map(|s| s.parse().unwrap())
        .unwrap_or(45);
    let arb_threshold_bps: u64 = arg_val(&args, "--arb-bps")
        .map(|s| s.parse().unwrap())
        .unwrap_or(50);
    let init_mode = has_flag(&args, "--init");
    let once = has_flag(&args, "--once");

    let rpc = RpcClient::new(rpc_url);
    let bot = load_keypair_file(&bot_path).expect("load bot");
    let (vault_pda, vault_auth, vault_usdc, share_mint) =
        derive_vault_pdas(&vault_prog, &vamm_prog, &usdc_mint, 0);

    if init_mode {
        if rpc.get_account_data(&vault_pda).expect("rpc vault").is_none() {
            let mut d = vec![0u8];
            d.extend_from_slice(vamm_prog.as_ref());
            d.extend_from_slice(bot.pubkey().as_ref());
            d.push(0u8); // vault_id = 0
            d.extend_from_slice(&1_000_000u64.to_le_bytes()); // $1 min first
            d.extend_from_slice(&2500u64.to_le_bytes()); // 25% max/market
            d.extend_from_slice(&2000u64.to_le_bytes()); // 20% instant reserve
            d.extend_from_slice(&4500u64.to_le_bytes()); // ~30m permissionless unwind timeout
            let sig = rpc
                .send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        ix_system_transfer(bot.pubkey(), vault_auth, 15_000_000), // 0.015 SOL recyclable rent
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(bot.pubkey(), true),
                                AccountMeta::new_readonly(usdc_mint, false),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new_readonly(vault_auth, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new(share_mint, false),
                                AccountMeta::new_readonly(SYSTEM_PROG, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: d,
                        },
                    ],
                )
                .expect("InitVault v2 failed");
            println!(
                "[vamm-mm-bot] InitVault v2 vault={} auth={} usdc={} shares={} sig={}",
                vault_pda, vault_auth, vault_usdc, share_mint, sig
            );
        } else {
            println!("[vamm-mm-bot] Vault v2 already exists: {}", vault_pda);
        }
        if once {
            return;
        }
    }

    let mut last_count = 0usize;

    loop {
        // Reload manifest each poll so newly spun-up markets immediately receive Vault #0 curve arb!
        let markets: Vec<VammFlagshipMarket> = match std::fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            Some(m) => m,
            None => {
                thread::sleep(Duration::from_secs(poll_secs));
                continue;
            }
        };
        if markets.len() != last_count {
            println!(
                "[vamm-mm-bot] watching {} vAMM markets for vault={} (poll={}s, arb={}bps)",
                markets.len(),
                vault_pda,
                poll_secs,
                arb_threshold_bps
            );
            last_count = markets.len();
        }
        let Ok(Some(vb)) = rpc.get_account_data(&vault_pda) else {
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        };
        if vb.len() != 1008 || &vb[0..8] != b"PLVMVT01" {
            thread::sleep(Duration::from_secs(poll_secs));
            continue;
        }
        let free_usdc = rpc
            .get_account_data(&vault_usdc)
            .ok()
            .flatten()
            .map(|d| if d.len() >= 72 { r_u64(&d, 64) } else { 0 })
            .unwrap_or(0);
        let active_n = (vb[227] as usize).min(12);
        let mut active_pairs: Vec<(Address, Address)> = Vec::with_capacity(active_n);
        for i in 0..active_n {
            let off = 240 + i * 64;
            active_pairs.push((r_addr(&vb, off), r_addr(&vb, off + 32)));
        }
        let next_pos_id = r_u64(&vb, 216);

        // 1. Check active positions for take-profit / mean-reversion close
        let mut closed_any = false;
        for (idx, (mkt_pk, pos_pk)) in active_pairs.iter().enumerate() {
            let Some(m) = markets.iter().find(|x| Address::from_str(&x.vamm_market_pda).ok() == Some(*mkt_pk)) else {
                continue;
            };
            let (Ok(Some(mb)), Ok(Some(ob)), Ok(Some(pb))) = (
                rpc.get_account_data(mkt_pk),
                rpc.get_account_data(&Address::from_str(&m.oracle_pda).unwrap()),
                rpc.get_account_data(pos_pk),
            ) else {
                continue;
            };
            let Some(ov) = decode_oracle(&ob) else { continue; };
            let mark = (r_u128(&mb, 200) * 1_000_000) / r_u128(&mb, 184);
            let side = pb[120];
            // Close Short once mark <= oracle, or Long once mark >= oracle
            let should_close = (side == SIDE_SHORT && mark <= ov.ewma as u128)
                || (side == SIDE_LONG && mark >= ov.ewma as u128);
            if should_close {
                let mv_pk = Address::from_str(&m.vamm_vault_usdc).unwrap();
                match rpc.send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new_readonly(bot.pubkey(), true),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new(vault_auth, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new(*mkt_pk, false),
                                AccountMeta::new(*pos_pk, false),
                                AccountMeta::new(mv_pk, false),
                                AccountMeta::new_readonly(vamm_prog, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: vec![4u8, idx as u8],
                        },
                    ],
                ) {
                    Ok(sig) => {
                        println!("[vamm-mm-bot] {} ArbClosePosition slot={} sig={}", m.symbol, idx, sig);
                        closed_any = true;
                        break;
                    }
                    Err(e) => eprintln!("[vamm-mm-bot] {} close err: {e}", m.symbol),
                }
            }
        }
        if closed_any {
            if once {
                break;
            }
            thread::sleep(Duration::from_secs(5));
            continue;
        }

        // 2. Scan markets for >= arb_threshold_bps curve skew to arb back to oracle fair value
        // Cap at 9 simultaneous active slots so legacy tx size stays <= 1,232 bytes (10 base + 18 remaining accounts).
        if free_usdc >= 5_000_000 && active_n < 9 {
            for m in &markets {
                thread::sleep(Duration::from_millis(800));
                let mkt_pk = Address::from_str(&m.vamm_market_pda).unwrap();
                if active_pairs.iter().any(|(mp, _)| mp == &mkt_pk) {
                    continue;
                }
                let oracle_pk = Address::from_str(&m.oracle_pda).unwrap();
                let (Ok(Some(mb)), Ok(Some(ob))) = (
                    rpc.get_account_data(&mkt_pk),
                    rpc.get_account_data(&oracle_pk),
                ) else {
                    continue;
                };
                let Some(ov) = decode_oracle(&ob) else { continue; };
                if ov.settled || ov.ewma == 0 {
                    continue;
                }
                let mark = (r_u128(&mb, 200) * 1_000_000) / r_u128(&mb, 184);
                let oracle = ov.ewma as u128;
                let diff = if mark >= oracle { mark - oracle } else { oracle - mark };
                let skew_bps = (diff * 10_000 / oracle) as u64;
                if skew_bps < arb_threshold_bps {
                    continue;
                }

                // Short if mark > oracle, Long if mark < oracle; deploy up to 20% of free USDC (1x conservative arb)
                let side = if mark > oracle { SIDE_SHORT } else { SIDE_LONG };
                let collat = (free_usdc / 5).max(1_000_000);
                let notional = collat;
                let (new_pos, _) = Address::find_program_address(
                    &[b"pl_vamm_pos", mkt_pk.as_ref(), vault_auth.as_ref(), &next_pos_id.to_le_bytes()],
                    &vamm_prog,
                );
                let mv_pk = Address::from_str(&m.vamm_vault_usdc).unwrap();

                let mut d = vec![3u8, side];
                d.extend_from_slice(&collat.to_le_bytes());
                d.extend_from_slice(&notional.to_le_bytes());

                let mut accts = vec![
                    AccountMeta::new_readonly(bot.pubkey(), true),
                    AccountMeta::new(vault_pda, false),
                    AccountMeta::new(vault_auth, false),
                    AccountMeta::new(vault_usdc, false),
                    AccountMeta::new(mkt_pk, false),
                    AccountMeta::new(mv_pk, false),
                    AccountMeta::new(new_pos, false),
                    AccountMeta::new_readonly(vamm_prog, false),
                    AccountMeta::new_readonly(SYSTEM_PROG, false),
                    AccountMeta::new_readonly(TOKEN_PROG, false),
                ];
                for (am, ap) in &active_pairs {
                    accts.push(AccountMeta::new_readonly(*am, false));
                    accts.push(AccountMeta::new_readonly(*ap, false));
                }

                match rpc.send_and_confirm(
                    &bot,
                    &[&bot],
                    &[
                        ix_set_compute_unit_price(25_000),
                        Instruction { program_id: vault_prog, accounts: accts, data: d },
                    ],
                ) {
                    Ok(sig) => {
                        println!(
                            "[vamm-mm-bot] {} ArbOpen side={} skew={}bps collat=${:.2} sig={}",
                            m.symbol,
                            side,
                            skew_bps,
                            collat as f64 / 1e6,
                            sig
                        );
                        break;
                    }
                    Err(e) => eprintln!("[vamm-mm-bot] {} arb open err: {e}", m.symbol),
                }
            }
        }

        if once {
            break;
        }
        thread::sleep(Duration::from_secs(poll_secs));
    }
}
