//! Pokeliquid v3.5 — Live Solana Mainnet End-to-End Smoke Test (`mainnet_smoke`).
//!
//! Exercises ALL 4 deployed Solana Mainnet programs with real USDC:
//!   --phase core:
//!     1. pl-mm-vault Vault #0: Deposit $10 -> verify 10.000000 MM shares -> Withdraw $10 (0% fee, 0 dust).
//!     2. pl-vamm ZARD-151: OpenPosition ($10 margin, $20 2x Long) -> AddMargin (+$2) -> ClosePosition.
//!     3. pl-vamm ZARD-151: PlaceJitOrder ($5/$10 Long) -> FillJitOrder (0 curve move!) -> Close both
//!        + PlaceJitOrder ($5) -> CancelJitOrder (100% $5.000000 refund).
//!   --phase live-bot:
//!     4. Deposit $20 into Open MM Vault #0 + submit $2 LONG CommitDeposit on ZARD-151 PvP Pool,
//!        then watch live systemd daemons (`pokeliquid-v3-mmbot` + `pokeliquid-v3-cranker`)
//!        autonomously JIT-match the SHORT side and tick the oracle on mainnet!

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::wire::{
    decode_pool, derive_commit_pda, ix_apply_tick, ix_claim_deposit, ix_commit_deposit,
    ix_set_compute_unit_price, SYSTEM_PROG, TOKEN_PROG,
};
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_signer::Signer;
use std::env;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ATA_PROG_STR: &str = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";
const USDC_MINT_STR: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
const ORACLE_PROG_STR: &str = "UwSAmE9q5LYXvZ9fuPWL8KqgR2xsSrvxqHMYBNy66Yz";
const POOLS_PROG_STR: &str = "7KwF8TatzGgKNBLtGMRX1ceoFXGRmvjmbY5vHtadxbL";
const VAULT_PROG_STR: &str = "FkJodVZudvfkG4Ay9GGd7rguG1G1X3J5McainCt6cji3";
const VAMM_PROG_STR: &str = "2WFyY2Uer6jaxijMJd4LWTjujzcBhCTCP4d1e9u11n4K";

// Mainnet ZARD-151 live accounts
const ZARD_ORACLE_STR: &str = "9A7W9tj9txmqnQcqgDs5ehfng6QzJUWAx5Q8KLmjfMBX";
const ZARD_POOL_STR: &str = "E8DhfPU9hKbMzAgQMZXPgTxCmekUVFdkqcfuPyNzvDmw";
const ZARD_VAMM_STR: &str = "6PLqt7Lirx6eSA39FoUPPmaMKoxzZX6omHUNnakZKBx3";
const ZARD_VAMM_VAULT_STR: &str = "4Su1r2E8kfu5EysnQZ6JvijTqrsDWfS9D68Zmo4bM5i8";

// Mainnet Open MM Vault #0 live accounts
const VAULT_PDA_STR: &str = "41XaznYboQTgW6bW9uDSB9X73eSJ5E89hb33RfE9EUbW";
const VAULT_AUTH_STR: &str = "8bAxVX6CDFxk9y9GLqd58mr7casnztQvuzwHh1YvVXC2";
const VAULT_USDC_STR: &str = "7SS7AC2QqyDznfG69pbsfhrj5SPLvDUAfN2WqT62jtni";
const SHARE_MINT_STR: &str = "Dpxukcvtkv2JMqUYWvx47kDbUpe7QS2zqkVF1yEnoWeM";

fn r_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

fn r_u128(d: &[u8], o: usize) -> u128 {
    u128::from_le_bytes(d[o..o + 16].try_into().unwrap())
}

fn derive_ata(owner: &Address, mint: &Address) -> Address {
    let ata_prog = Address::from_str(ATA_PROG_STR).unwrap();
    Address::find_program_address(&[owner.as_ref(), TOKEN_PROG.as_ref(), mint.as_ref()], &ata_prog).0
}

fn ix_create_ata_idempotent(payer: Address, ata: Address, owner: Address, mint: Address) -> Instruction {
    let ata_prog = Address::from_str(ATA_PROG_STR).unwrap();
    Instruction {
        program_id: ata_prog,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new(ata, false),
            AccountMeta::new_readonly(owner, false),
            AccountMeta::new_readonly(mint, false),
            AccountMeta::new_readonly(SYSTEM_PROG, false),
            AccountMeta::new_readonly(TOKEN_PROG, false),
        ],
        data: vec![1u8], // CreateIdempotent
    }
}

fn token_bal(rpc: &RpcClient, ata: &Address) -> u64 {
    rpc.get_account_data(ata)
        .expect("rpc token")
        .map(|d| if d.len() >= 72 { r_u64(&d, 64) } else { 0 })
        .unwrap_or(0)
}

fn vamm_state(rpc: &RpcClient, mkt: &Address) -> (u128, u128, u64, u64, u64) {
    let d = rpc.get_account_data(mkt).expect("rpc vamm").expect("missing vamm");
    (r_u128(&d, 184), r_u128(&d, 200), r_u64(&d, 216), r_u64(&d, 224), r_u64(&d, 272))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let phase = args
        .windows(2)
        .find(|w| w[0] == "--phase")
        .map(|w| w[1].as_str())
        .unwrap_or("core");

    let rpc_url = env::var("PL_USDC_RPC").expect("PL_USDC_RPC env");
    let rpc = RpcClient::new(rpc_url);
    let kp = load_keypair_file("/home/qwen/.config/pokeliquid-v3/deployer.json").expect("load deployer");
    let user = kp.pubkey();

    let usdc_mint = Address::from_str(USDC_MINT_STR).unwrap();
    let pools_prog = Address::from_str(POOLS_PROG_STR).unwrap();
    let vault_prog = Address::from_str(VAULT_PROG_STR).unwrap();
    let vamm_prog = Address::from_str(VAMM_PROG_STR).unwrap();

    let vault_pda = Address::from_str(VAULT_PDA_STR).unwrap();
    let vault_auth = Address::from_str(VAULT_AUTH_STR).unwrap();
    let vault_usdc = Address::from_str(VAULT_USDC_STR).unwrap();
    let share_mint = Address::from_str(SHARE_MINT_STR).unwrap();

    let zard_oracle = Address::from_str(ZARD_ORACLE_STR).unwrap();
    let zard_pool = Address::from_str(ZARD_POOL_STR).unwrap();
    let zard_vamm = Address::from_str(ZARD_VAMM_STR).unwrap();
    let zard_vamm_vault = Address::from_str(ZARD_VAMM_VAULT_STR).unwrap();

    let user_usdc = derive_ata(&user, &usdc_mint);
    let user_mm_shares = derive_ata(&user, &share_mint);

    let start_usdc = token_bal(&rpc, &user_usdc);
    println!("=== MAINNET SMOKE ({phase}) | wallet={user} | start_usdc=${:.6} ===", start_usdc as f64 / 1e6);

    if phase == "core" {
        // -------------------------------------------------------------------
        // TEST 1: Open JIT MM Vault #0 Deposit $10 -> Instant Withdraw $10
        // -------------------------------------------------------------------
        let mut dep_data = vec![1u8];
        dep_data.extend_from_slice(&10_000_000u64.to_le_bytes());
        let sig_dep = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    ix_create_ata_idempotent(user, user_mm_shares, user, share_mint),
                    Instruction {
                        program_id: vault_prog,
                        accounts: vec![
                            AccountMeta::new_readonly(user, true),
                            AccountMeta::new(vault_pda, false),
                            AccountMeta::new_readonly(vault_auth, false),
                            AccountMeta::new(vault_usdc, false),
                            AccountMeta::new(share_mint, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(user_mm_shares, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: dep_data,
                    },
                ],
            )
            .expect("MM Vault Deposit failed");
        let sh_bal = token_bal(&rpc, &user_mm_shares);
        let v_bal = token_bal(&rpc, &vault_usdc);
        println!(
            "[1a] pl-mm-vault Deposit $10.00 OK | shares={} vault_usdc={} sig={}",
            sh_bal, v_bal, sig_dep
        );
        assert_eq!(sh_bal, 10_000_000);
        assert_eq!(v_bal, 10_000_000);

        let mut wd_data = vec![2u8];
        wd_data.extend_from_slice(&10_000_000u64.to_le_bytes());
        let sig_wd = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vault_prog,
                        accounts: vec![
                            AccountMeta::new_readonly(user, true),
                            AccountMeta::new(vault_pda, false),
                            AccountMeta::new_readonly(vault_auth, false),
                            AccountMeta::new(vault_usdc, false),
                            AccountMeta::new(share_mint, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(user_mm_shares, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: wd_data,
                    },
                ],
            )
            .expect("MM Vault Withdraw failed");
        let after_t1 = token_bal(&rpc, &user_usdc);
        println!(
            "[1b] pl-mm-vault Withdraw $10.00 OK | shares={} vault_usdc={} user_usdc=${:.6} (0% fee, 0 dust!) sig={}",
            token_bal(&rpc, &user_mm_shares),
            token_bal(&rpc, &vault_usdc),
            after_t1 as f64 / 1e6,
            sig_wd
        );
        assert_eq!(after_t1, start_usdc);

        // -------------------------------------------------------------------
        // TEST 2: pl-vamm ZARD-151 Open 2x Long ($10/$20) -> AddMargin (+$2) -> Close
        // -------------------------------------------------------------------
        let (x0, y0, _, _, _) = vamm_state(&rpc, &zard_vamm);
        let mark0 = (y0 * 1_000_000) / x0;
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let pos_id = ts;
        let (pos_pda, _) = Address::find_program_address(
            &[b"pl_vamm_pos", zard_vamm.as_ref(), user.as_ref(), &pos_id.to_le_bytes()],
            &vamm_prog,
        );
        let mut open_d = vec![2u8, 0u8]; // Tag 2, LONG
        open_d.extend_from_slice(&pos_id.to_le_bytes());
        open_d.extend_from_slice(&10_000_000u64.to_le_bytes()); // $10 margin
        open_d.extend_from_slice(&20_000_000u64.to_le_bytes()); // $20 notional (2x)
        let sig_open = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(pos_pda, false),
                            AccountMeta::new_readonly(SYSTEM_PROG, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: open_d,
                    },
                ],
            )
            .expect("vAMM OpenPosition failed");
        let (x1, y1, loi1, soi1, ins1) = vamm_state(&rpc, &zard_vamm);
        let mark1 = (y1 * 1_000_000) / x1;
        println!(
            "[2a] pl-vamm Open 2x LONG ($10/$20) OK | mark ${:.4} -> ${:.4} | long_oi={} short_oi={} ins=${:.4} sig={}",
            mark0 as f64 / 1e6,
            mark1 as f64 / 1e6,
            loi1,
            soi1,
            ins1 as f64 / 1e6,
            sig_open
        );
        assert!(mark1 > mark0 && loi1 > 0);

        let mut add_d = vec![4u8];
        add_d.extend_from_slice(&2_000_000u64.to_le_bytes()); // +$2 margin
        let sig_add = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(pos_pda, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: add_d,
                    },
                ],
            )
            .expect("vAMM AddMargin failed");
        println!("[2b] pl-vamm AddMargin +$2.00 OK | sig={}", sig_add);

        let sig_close = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(pos_pda, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: vec![3u8],
                    },
                ],
            )
            .expect("vAMM ClosePosition failed");
        let (x2, y2, loi2, _, ins2) = vamm_state(&rpc, &zard_vamm);
        let mark2 = (y2 * 1_000_000) / x2;
        let after_t2 = token_bal(&rpc, &user_usdc);
        println!(
            "[2c] pl-vamm ClosePosition OK | mark ${:.4} | long_oi={} | ins=${:.4} | user_usdc=${:.6} (fee=${:.6}) sig={}",
            mark2 as f64 / 1e6,
            loi2,
            ins2 as f64 / 1e6,
            after_t2 as f64 / 1e6,
            (after_t1 - after_t2) as f64 / 1e6,
            sig_close
        );
        assert_eq!(loi2, 0);

        // -------------------------------------------------------------------
        // TEST 3: pl-vamm Zero-Slippage JIT Auction (Fill + Close both + Cancel 100% refund)
        // -------------------------------------------------------------------
        let oid_fill = ts + 10;
        let (jit_fill_pda, _) = Address::find_program_address(
            &[b"pl_vamm_jit", zard_vamm.as_ref(), user.as_ref(), &oid_fill.to_le_bytes()],
            &vamm_prog,
        );
        let mut pj_d = vec![7u8, 0u8]; // LONG
        pj_d.extend_from_slice(&oid_fill.to_le_bytes());
        pj_d.extend_from_slice(&5_000_000u64.to_le_bytes()); // $5 collat
        pj_d.extend_from_slice(&10_000_000u64.to_le_bytes()); // $10 notional
        pj_d.extend_from_slice(&350_000_000u64.to_le_bytes()); // $350 limit
        pj_d.push(25u8); // 25-slot (~10s) TTL
        let sig_pj = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(jit_fill_pda, false),
                            AccountMeta::new_readonly(SYSTEM_PROG, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: pj_d,
                    },
                ],
            )
            .expect("PlaceJitOrder failed");

        let tpid = ts + 11;
        let mpid = ts + 12;
        let (tpos_pda, _) = Address::find_program_address(
            &[b"pl_vamm_pos", zard_vamm.as_ref(), user.as_ref(), &tpid.to_le_bytes()],
            &vamm_prog,
        );
        let (mpos_pda, _) = Address::find_program_address(
            &[b"pl_vamm_pos", zard_vamm.as_ref(), user.as_ref(), &mpid.to_le_bytes()],
            &vamm_prog,
        );
        let mut fj_d = vec![8u8, 0u8]; // mode=0 Fill
        fj_d.extend_from_slice(&tpid.to_le_bytes());
        fj_d.extend_from_slice(&mpid.to_le_bytes());
        fj_d.extend_from_slice(&(mark2 as u64).to_le_bytes());
        fj_d.extend_from_slice(&5_000_000u64.to_le_bytes()); // $5 maker collat
        let sig_fj = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(jit_fill_pda, false),
                            AccountMeta::new(user, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(tpos_pda, false),
                            AccountMeta::new(mpos_pda, false),
                            AccountMeta::new_readonly(SYSTEM_PROG, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: fj_d,
                    },
                ],
            )
            .expect("FillJitOrder failed");
        let (x3, y3, loi3, soi3, _) = vamm_state(&rpc, &zard_vamm);
        println!(
            "[3a] pl-vamm JIT Match ($10 L vs $10 S) OK | curve unchanged ({}=={} & {}=={}) | L_oi={} S_oi={} place={} fill={}",
            x2, x3, y2, y3, loi3, soi3, sig_pj, sig_fj
        );
        assert_eq!((x2, y2), (x3, y3));
        assert_eq!(loi3, soi3);

        // Close both matched JIT positions cleanly in one transaction!
        let sig_c2 = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(tpos_pda, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: vec![3u8],
                    },
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(mpos_pda, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: vec![3u8],
                    },
                ],
            )
            .expect("Close JIT positions failed");
        println!("[3b] pl-vamm Closed both JIT positions OK | sig={}", sig_c2);

        // PlaceJitOrder + CancelJitOrder (100% refund check)
        let before_cancel = token_bal(&rpc, &user_usdc);
        let oid_c = ts + 20;
        let (jit_c_pda, _) = Address::find_program_address(
            &[b"pl_vamm_jit", zard_vamm.as_ref(), user.as_ref(), &oid_c.to_le_bytes()],
            &vamm_prog,
        );
        let mut pjc_d = vec![7u8, 1u8]; // SHORT
        pjc_d.extend_from_slice(&oid_c.to_le_bytes());
        pjc_d.extend_from_slice(&5_000_000u64.to_le_bytes());
        pjc_d.extend_from_slice(&10_000_000u64.to_le_bytes());
        pjc_d.extend_from_slice(&280_000_000u64.to_le_bytes());
        pjc_d.push(15u8);
        let sig_pjc = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(jit_c_pda, false),
                            AccountMeta::new_readonly(SYSTEM_PROG, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: pjc_d,
                    },
                ],
            )
            .expect("PlaceJitOrder(cancel) failed");
        let sig_cj = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vamm_prog,
                        accounts: vec![
                            AccountMeta::new(user, true),
                            AccountMeta::new(zard_vamm, false),
                            AccountMeta::new(jit_c_pda, false),
                            AccountMeta::new(zard_vamm_vault, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: vec![8u8, 1u8], // mode=1 Cancel
                    },
                ],
            )
            .expect("CancelJitOrder failed");
        let after_cancel = token_bal(&rpc, &user_usdc);
        println!(
            "[3c] pl-vamm Place+Cancel JIT Order OK | 100% refund verified (${:.6}==${:.6}) place={} cancel={}",
            before_cancel as f64 / 1e6,
            after_cancel as f64 / 1e6,
            sig_pjc,
            sig_cj
        );
        assert_eq!(before_cancel, after_cancel);
        println!("=== CORE MAINNET SMOKE PASSED! final_usdc=${:.6} ===", after_cancel as f64 / 1e6);
    } else if phase == "live-bot" {
        // -------------------------------------------------------------------
        // TEST 4: Deposit $20 into Vault #0 + Submit $2 LONG Commit on ZARD-151 PvP Pool
        //         Watch live systemd daemons auto-match SHORT & tick oracle!
        // -------------------------------------------------------------------
        let mut dep_data = vec![1u8];
        dep_data.extend_from_slice(&20_000_000u64.to_le_bytes()); // $20 into Open MM Vault #0
        let sig_vdep = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    ix_create_ata_idempotent(user, user_mm_shares, user, share_mint),
                    Instruction {
                        program_id: vault_prog,
                        accounts: vec![
                            AccountMeta::new_readonly(user, true),
                            AccountMeta::new(vault_pda, false),
                            AccountMeta::new_readonly(vault_auth, false),
                            AccountMeta::new(vault_usdc, false),
                            AccountMeta::new(share_mint, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(user_mm_shares, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: dep_data,
                    },
                ],
            )
            .expect("Seed Vault #0 $20 failed");
        println!("[4a] Seeded Open MM Vault #0 with $20.00 USDC | sig={}", sig_vdep);

        let pbytes = rpc.get_account_data(&zard_pool).unwrap().unwrap();
        let pv = decode_pool(&pbytes).unwrap();
        let cid = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let commit_pda = derive_commit_pda(&pools_prog, &zard_pool, &user, cid);
        let user_long_ata = derive_ata(&user, &pv.long_mint);
        let sig_c = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    ix_create_ata_idempotent(user, user_long_ata, user, pv.long_mint),
                    ix_commit_deposit(
                        pools_prog,
                        user,
                        zard_pool,
                        zard_oracle,
                        user_usdc,
                        pv.vault_usdc,
                        commit_pda,
                        0, // SIDE_LONG
                        cid,
                        2_000_000, // $2.00 LONG
                    ),
                ],
            )
            .expect("CommitDeposit ZARD-151 failed");
        println!(
            "[4b] Submitted $2.00 LONG CommitDeposit on ZARD-151 PvP pool | commit={} sig={}",
            commit_pda, sig_c
        );
        println!("[4c] Waiting up to 90s for live pokeliquid-v3-mmbot + pokeliquid-v3-cranker daemons...");

        let mut claimed = false;
        let mut matched = false;
        for step in 0..18 {
            thread::sleep(Duration::from_secs(5));
            let pb = rpc.get_account_data(&zard_pool).unwrap().unwrap();
            let p = decode_pool(&pb).unwrap();
            if !claimed && p.last_seq > pv.last_seq {
                let sig_cl = rpc
                    .send_and_confirm(
                        &kp,
                        &[&kp],
                        &[
                            ix_set_compute_unit_price(30_000),
                            ix_claim_deposit(pools_prog, zard_pool, commit_pda, user, p.long_mint, user_long_ata),
                        ],
                    )
                    .expect("ClaimDeposit failed");
                println!("[4d] Claimed our $2.00 LONG shares! sig={}", sig_cl);
                claimed = true;
            }
            let pb2 = rpc.get_account_data(&zard_pool).unwrap().unwrap();
            let p2 = decode_pool(&pb2).unwrap();
            println!(
                "  [t={}s] ZARD-151 pool seq={} L=${:.2} S=${:.2} vault_free=${:.2}",
                (step + 1) * 5,
                p2.last_seq,
                p2.long_balance as f64 / 1e6,
                p2.short_balance as f64 / 1e6,
                token_bal(&rpc, &vault_usdc) as f64 / 1e6
            );
            if claimed && p2.long_balance > 0 && p2.short_balance > 0 {
                matched = true;
                break;
            }
        }
        assert!(matched, "Expected live mmbot + cranker to auto-match SHORT side!");
        println!("=== LIVE AUTONOMOUS MAINNET DAEMON LOOP VERIFIED! ===");
    } else if phase == "twap-recover" {
        // -------------------------------------------------------------------
        // TEST 5: Permissionless TWAP Sunset Recovery (0% fee, 0 dust!)
        //   SettleTwap -> ApplyTick -> TwapRedeem (user LONG) -> JitClaimOrExit mode=2 (Vault SHORT)
        // -------------------------------------------------------------------
        let oracle_prog = Address::from_str(ORACLE_PROG_STR).unwrap();
        let pb = rpc.get_account_data(&zard_pool).unwrap().unwrap();
        let pv = decode_pool(&pb).unwrap();

        let (lpos, _) = Address::find_program_address(
            &[b"pl_mm_pos", vault_pda.as_ref(), zard_pool.as_ref(), &[0u8]],
            &vault_prog,
        );
        let (spos, _) = Address::find_program_address(
            &[b"pl_mm_pos", vault_pda.as_ref(), zard_pool.as_ref(), &[1u8]],
            &vault_prog,
        );
        let user_long_ata = derive_ata(&user, &pv.long_mint);

        // 1. SettleTwap + ApplyTick
        let odata = rpc.get_account_data(&zard_oracle).unwrap().unwrap();
        if odata[168] == 0 {
            let sig_st = rpc
                .send_and_confirm(
                    &kp,
                    &[&kp],
                    &[
                        ix_set_compute_unit_price(30_000),
                        Instruction {
                            program_id: oracle_prog,
                            accounts: vec![AccountMeta::new(zard_oracle, false)],
                            data: vec![2u8], // Tag 2 SettleTwap
                        },
                        ix_apply_tick(pools_prog, zard_pool, zard_oracle),
                    ],
                )
                .expect("SettleTwap + ApplyTick failed");
            println!("[5a] SettleTwap + ApplyTick ZARD-151 OK | sig={}", sig_st);
        } else if !pv.settled {
            let sig_at = rpc
                .send_and_confirm(
                    &kp,
                    &[&kp],
                    &[
                        ix_set_compute_unit_price(30_000),
                        ix_apply_tick(pools_prog, zard_pool, zard_oracle),
                    ],
                )
                .expect("ApplyTick(settle) failed");
            println!("[5a] ApplyTick(settle) ZARD-151 OK | sig={}", sig_at);
        } else {
            println!("[5a] ZARD-151 already settled on-chain");
        }

        // 2. User TwapRedeem (LONG shares -> user USDC, 0% fee)
        let u_long_sh = token_bal(&rpc, &user_long_ata);
        if u_long_sh > 0 {
            let mut tr_d = vec![7u8, 0u8]; // Tag 7 TwapRedeem, SIDE_LONG
            tr_d.extend_from_slice(&u_long_sh.to_le_bytes());
            let sig_tr = rpc
                .send_and_confirm(
                    &kp,
                    &[&kp],
                    &[
                        ix_set_compute_unit_price(30_000),
                        Instruction {
                            program_id: pools_prog,
                            accounts: vec![
                                AccountMeta::new_readonly(user, true),
                                AccountMeta::new(zard_pool, false),
                                AccountMeta::new(pv.long_mint, false),
                                AccountMeta::new(user_long_ata, false),
                                AccountMeta::new(pv.vault_usdc, false),
                                AccountMeta::new(user_usdc, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: tr_d,
                        },
                    ],
                )
                .expect("User TwapRedeem failed");
            println!("[5b] User TwapRedeem LONG ({} sh) OK | sig={}", u_long_sh, sig_tr);
        }

        // 3. Open MM Vault #0 JitClaimOrExit mode=2 TwapRedeem (SHORT shares -> vault_usdc, 0% fee!)
        let v_short_sh = token_bal(&rpc, &spos);
        if v_short_sh > 0 {
            let mut mv_d = vec![7u8, 2u8, 1u8]; // Tag 7, mode=2 TwapRedeem, SIDE_SHORT
            mv_d.extend_from_slice(&v_short_sh.to_le_bytes());
            let sig_mv = rpc
                .send_and_confirm(
                    &kp,
                    &[&kp],
                    &[
                        ix_set_compute_unit_price(30_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new_readonly(vault_auth, false),
                                AccountMeta::new(zard_pool, false),
                                AccountMeta::new(pv.short_mint, false),
                                AccountMeta::new(spos, false),
                                AccountMeta::new(pv.vault_usdc, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new_readonly(lpos, false),
                                AccountMeta::new_readonly(spos, false),
                                AccountMeta::new_readonly(pools_prog, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: mv_d,
                        },
                    ],
                )
                .expect("Vault TwapRedeem failed");
            println!("[5c] Vault #0 TwapRedeem SHORT ({} sh) OK | sig={}", v_short_sh, sig_mv);
        }

        let pb_after = rpc.get_account_data(&zard_pool).unwrap().unwrap();
        let p_after = decode_pool(&pb_after).unwrap();
        let vb_after = rpc.get_account_data(&vault_pda).unwrap().unwrap();
        println!(
            "=== TWAP RECOVERY COMPLETE! ZARD-151 L=${:.6} S=${:.6} | Vault #0 free=${:.6} active_pools={} | Wallet USDC=${:.6} ===",
            p_after.long_balance as f64 / 1e6,
            p_after.short_balance as f64 / 1e6,
            token_bal(&rpc, &vault_usdc) as f64 / 1e6,
            vb_after[219],
            token_bal(&rpc, &user_usdc) as f64 / 1e6
        );
    } else if phase == "withdraw-old-vault" {
        let sh = token_bal(&rpc, &user_mm_shares);
        if sh > 0 {
            let mut wd_data = vec![2u8];
            wd_data.extend_from_slice(&sh.to_le_bytes());
            let sig = rpc
                .send_and_confirm(
                    &kp,
                    &[&kp],
                    &[
                        ix_set_compute_unit_price(30_000),
                        Instruction {
                            program_id: vault_prog,
                            accounts: vec![
                                AccountMeta::new_readonly(user, true),
                                AccountMeta::new(vault_pda, false),
                                AccountMeta::new_readonly(vault_auth, false),
                                AccountMeta::new(vault_usdc, false),
                                AccountMeta::new(share_mint, false),
                                AccountMeta::new(user_usdc, false),
                                AccountMeta::new(user_mm_shares, false),
                                AccountMeta::new_readonly(TOKEN_PROG, false),
                            ],
                            data: wd_data,
                        },
                    ],
                )
                .expect("Withdraw old vault failed");
            println!(
                "[withdraw-old-vault] burned {} shares -> vault_usdc={} wallet_usdc=${:.6} sig={}",
                sh,
                token_bal(&rpc, &vault_usdc),
                token_bal(&rpc, &user_usdc) as f64 / 1e6,
                sig
            );
        } else {
            println!("[withdraw-old-vault] 0 shares to withdraw");
        }
    } else if phase == "vamm-vault-smoke" {
        let v2_vault = Address::from_str("ECD3YSWZtrwq9tXtkzE1NWJbSKCiGbw5mD8M1zw5GFnn").unwrap();
        let v2_auth = Address::from_str("CzRQJWznY8bkKucEwa5usSZPF7DWScekKKkzDZaw2uTL").unwrap();
        let v2_usdc = Address::from_str("9Sggp5jF6T2byYhbN9mW3NmiLpBgJXWuo7Yxh4j2VFNq").unwrap();
        let v2_shares = Address::from_str("G1madqE73HgBARPqVt7x8w1SGo5dsgB9nBDtYaAsYWWB").unwrap();
        let user_v2_sh = derive_ata(&user, &v2_shares);

        let mut dep_d = vec![1u8];
        dep_d.extend_from_slice(&20_000_000u64.to_le_bytes()); // $20.00
        let sig_d = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    ix_create_ata_idempotent(user, user_v2_sh, user, v2_shares),
                    Instruction {
                        program_id: vault_prog,
                        accounts: vec![
                            AccountMeta::new_readonly(user, true),
                            AccountMeta::new(v2_vault, false),
                            AccountMeta::new_readonly(v2_auth, false),
                            AccountMeta::new(v2_usdc, false),
                            AccountMeta::new(v2_shares, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(user_v2_sh, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: dep_d,
                    },
                ],
            )
            .expect("v2 Deposit $20 failed");
        println!(
            "[v2-vault] Deposit $20.00 OK | shares={} vault_usdc={} sig={}",
            token_bal(&rpc, &user_v2_sh),
            token_bal(&rpc, &v2_usdc),
            sig_d
        );
        assert_eq!(token_bal(&rpc, &user_v2_sh), 20_000_000);

        let mut wd_d = vec![2u8];
        wd_d.extend_from_slice(&10_000_000u64.to_le_bytes()); // Withdraw $10.00 (leave $10 live!)
        let sig_w = rpc
            .send_and_confirm(
                &kp,
                &[&kp],
                &[
                    ix_set_compute_unit_price(30_000),
                    Instruction {
                        program_id: vault_prog,
                        accounts: vec![
                            AccountMeta::new_readonly(user, true),
                            AccountMeta::new(v2_vault, false),
                            AccountMeta::new_readonly(v2_auth, false),
                            AccountMeta::new(v2_usdc, false),
                            AccountMeta::new(v2_shares, false),
                            AccountMeta::new(user_usdc, false),
                            AccountMeta::new(user_v2_sh, false),
                            AccountMeta::new_readonly(TOKEN_PROG, false),
                        ],
                        data: wd_d,
                    },
                ],
            )
            .expect("v2 Withdraw $10 failed");
        println!(
            "[v2-vault] Withdraw $10.00 OK | shares={} vault_usdc=${:.2} wallet_usdc=${:.6} (0% fee!) sig={}",
            token_bal(&rpc, &user_v2_sh),
            token_bal(&rpc, &v2_usdc) as f64 / 1e6,
            token_bal(&rpc, &user_usdc) as f64 / 1e6,
            sig_w
        );
        assert_eq!(token_bal(&rpc, &v2_usdc), 10_000_000);
    }
}
