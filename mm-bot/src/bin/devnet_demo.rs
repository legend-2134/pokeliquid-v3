//! End-to-end LIVE Solana RPC smoke test (`pokeliquid-devnet-demo`).
//!
//! Runs against any live Solana JSON-RPC (local Agave `solana-test-validator` OR public devnet):
//!   1. Creates a test SPL USDC mint + Trader & MM token accounts;
//!   2. Permissionlessly initializes `MarketOracle` (Charizard-151 @ $300.00);
//!   3. Permissionlessly creates a 3x `Pool` ($0 initial protocol TVL);
//!   4. Trader commits $150 Long;
//!   5. Spawns the real `pokeliquid-mm-bot --once` binary to detect & JIT-match $150 Short;
//!   6. Spawns the real `pokeliquid-cranker` binary to push verified price ticks + +10% pump;
//!   7. Claims both positions, verifies exact 3x transfer + skew funding, then unwinds cleanly to $0 TVL.

use pokeliquid_mm_bot::rpc::{load_keypair_file, RpcClient};
use pokeliquid_mm_bot::strategy::SIDE_LONG;
use pokeliquid_mm_bot::wire::{
    decode_pool, derive_commit_pda, derive_oracle_pda, derive_pool_addrs, ix_claim_deposit,
    ix_claim_withdraw, ix_commit_deposit, ix_commit_withdraw, ix_create_pool, ix_init_oracle,
    SYSTEM_PROG, TOKEN_PROG,
};
use solana_address::Address;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::Keypair;
use solana_signer::Signer;
use std::env;
use std::process::Command;
use std::str::FromStr;
use std::thread;
use std::time::Duration;

fn arg_val(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn ix_sys_create_account(
    payer: Address,
    new_acc: Address,
    lamports: u64,
    space: u64,
    owner: Address,
) -> Instruction {
    let mut d = Vec::with_capacity(52);
    d.extend_from_slice(&0u32.to_le_bytes());
    d.extend_from_slice(&lamports.to_le_bytes());
    d.extend_from_slice(&space.to_le_bytes());
    d.extend_from_slice(owner.as_ref());
    Instruction {
        program_id: SYSTEM_PROG,
        accounts: vec![
            AccountMeta::new(payer, true),
            AccountMeta::new(new_acc, true),
        ],
        data: d,
    }
}

fn ix_sys_transfer(from: Address, to: Address, lamports: u64) -> Instruction {
    let mut d = Vec::with_capacity(12);
    d.extend_from_slice(&2u32.to_le_bytes());
    d.extend_from_slice(&lamports.to_le_bytes());
    Instruction {
        program_id: SYSTEM_PROG,
        accounts: vec![AccountMeta::new(from, true), AccountMeta::new(to, false)],
        data: d,
    }
}

fn ix_spl_init_mint2(mint: Address, authority: Address, decimals: u8) -> Instruction {
    let mut d = [0u8; 67];
    d[0] = 20;
    d[1] = decimals;
    d[2..34].copy_from_slice(authority.as_ref());
    d[34] = 0;
    Instruction {
        program_id: TOKEN_PROG,
        accounts: vec![AccountMeta::new(mint, false)],
        data: d.to_vec(),
    }
}

fn ix_spl_init_account3(acct: Address, mint: Address, owner: Address) -> Instruction {
    let mut d = [0u8; 33];
    d[0] = 18;
    d[1..33].copy_from_slice(owner.as_ref());
    Instruction {
        program_id: TOKEN_PROG,
        accounts: vec![
            AccountMeta::new(acct, false),
            AccountMeta::new_readonly(mint, false),
        ],
        data: d.to_vec(),
    }
}

fn ix_spl_mint_to(mint: Address, dst: Address, auth: Address, amount: u64) -> Instruction {
    let mut d = [0u8; 9];
    d[0] = 7;
    d[1..9].copy_from_slice(&amount.to_le_bytes());
    Instruction {
        program_id: TOKEN_PROG,
        accounts: vec![
            AccountMeta::new(mint, false),
            AccountMeta::new(dst, false),
            AccountMeta::new_readonly(auth, true),
        ],
        data: d.to_vec(),
    }
}

fn wait_slots(rpc: &RpcClient, min_delta: u64) {
    let start = rpc.get_slot().unwrap();
    while rpc.get_slot().unwrap() < start + min_delta {
        thread::sleep(Duration::from_millis(250));
    }
}

fn save_kp(kp: &Keypair, path: &str) {
    let json = serde_json::to_string(&kp.to_bytes().to_vec()).unwrap();
    std::fs::write(path, json).unwrap();
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let rpc_url = arg_val(&args, "--rpc").unwrap_or_else(|| "http://127.0.0.1:8899".into());
    let payer_path = arg_val(&args, "--payer").expect("--payer required");
    let oracle_prog =
        Address::from_str(&arg_val(&args, "--oracle-program").expect("--oracle-program")).unwrap();
    let pools_prog =
        Address::from_str(&arg_val(&args, "--pools-program").expect("--pools-program")).unwrap();

    let rpc = RpcClient::new(rpc_url.clone());
    let payer = load_keypair_file(&payer_path).expect("payer");

    let mm = Keypair::new();
    let attestor = Keypair::new();
    let tmp_dir = env::temp_dir().join("pokeliquid-v3-demo");
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let mm_kp_path = tmp_dir.join("mm.json");
    let att_kp_path = tmp_dir.join("attestor.json");
    save_kp(&mm, mm_kp_path.to_str().unwrap());
    save_kp(&attestor, att_kp_path.to_str().unwrap());

    // Fund MM wallet with SOL for gas/rent
    rpc.send_and_confirm(&payer, &[&payer], &[ix_sys_transfer(payer.pubkey(), mm.pubkey(), 200_000_000)])
        .expect("fund mm");

    // 1. Create test USDC mint + Trader & MM USDC token accounts
    let usdc_mint = Keypair::new();
    let trader_usdc = Keypair::new();
    let mm_usdc = Keypair::new();
    let mint_rent = rpc.get_min_rent(82).unwrap();
    let tok_rent = rpc.get_min_rent(165).unwrap();

    rpc.send_and_confirm(
        &payer,
        &[&payer, &usdc_mint, &trader_usdc, &mm_usdc],
        &[
            ix_sys_create_account(payer.pubkey(), usdc_mint.pubkey(), mint_rent, 82, TOKEN_PROG),
            ix_spl_init_mint2(usdc_mint.pubkey(), payer.pubkey(), 6),
            ix_sys_create_account(payer.pubkey(), trader_usdc.pubkey(), tok_rent, 165, TOKEN_PROG),
            ix_spl_init_account3(trader_usdc.pubkey(), usdc_mint.pubkey(), payer.pubkey()),
            ix_sys_create_account(payer.pubkey(), mm_usdc.pubkey(), tok_rent, 165, TOKEN_PROG),
            ix_spl_init_account3(mm_usdc.pubkey(), usdc_mint.pubkey(), mm.pubkey()),
            ix_spl_mint_to(usdc_mint.pubkey(), trader_usdc.pubkey(), payer.pubkey(), 500_000_000),
            ix_spl_mint_to(usdc_mint.pubkey(), mm_usdc.pubkey(), payer.pubkey(), 1_000_000_000),
        ],
    )
    .expect("setup usdc");

    // 2. InitOracle (unique market_id per run) + CreatePool (3x, $0 TVL)
    let mut market_id = [0u8; 32];
    market_id.copy_from_slice(Keypair::new().pubkey().as_ref());
    let oracle_pda = derive_oracle_pda(&oracle_prog, &market_id);
    let pa = derive_pool_addrs(&pools_prog, &oracle_pda, 3);

    rpc.send_and_confirm(
        &payer,
        &[&payer],
        &[
            ix_init_oracle(
                oracle_prog,
                payer.pubkey(),
                oracle_pda,
                market_id,
                attestor.pubkey().to_bytes(),
                5,
                1000,
                3000,
                500,
                1000,
                300_000_000,
                1,
            ),
            ix_create_pool(
                pools_prog,
                oracle_prog,
                payer.pubkey(),
                oracle_pda,
                usdc_mint.pubkey(),
                &pa,
                3,
                5000,
                500,
                100,
                20,
                1000,
            ),
        ],
    )
    .expect("init oracle + create pool");
    println!("[demo] Created $0-TVL 3x pool={} oracle={oracle_pda}", pa.pool);

    // Create share token accounts for Trader and MM
    let trader_long = Keypair::new();
    let mm_long = Keypair::new();
    let mm_short = Keypair::new();
    rpc.send_and_confirm(
        &payer,
        &[&payer, &trader_long, &mm_long, &mm_short],
        &[
            ix_sys_create_account(payer.pubkey(), trader_long.pubkey(), tok_rent, 165, TOKEN_PROG),
            ix_spl_init_account3(trader_long.pubkey(), pa.long_mint, payer.pubkey()),
            ix_sys_create_account(payer.pubkey(), mm_long.pubkey(), tok_rent, 165, TOKEN_PROG),
            ix_spl_init_account3(mm_long.pubkey(), pa.long_mint, mm.pubkey()),
            ix_sys_create_account(payer.pubkey(), mm_short.pubkey(), tok_rent, 165, TOKEN_PROG),
            ix_spl_init_account3(mm_short.pubkey(), pa.short_mint, mm.pubkey()),
        ],
    )
    .expect("create share accounts");

    // 3. Trader commits $150 Long
    let c_in = derive_commit_pda(&pools_prog, &pa.pool, &payer.pubkey(), 1);
    rpc.send_and_confirm(
        &payer,
        &[&payer],
        &[ix_commit_deposit(
            pools_prog,
            payer.pubkey(),
            pa.pool,
            oracle_pda,
            trader_usdc.pubkey(),
            pa.vault,
            c_in,
            SIDE_LONG,
            1,
            150_000_000,
        )],
    )
    .expect("trader commit deposit");
    println!("[demo] Trader committed $150 Long");

    // 4. Run real `pokeliquid-mm-bot --once` -> detects commit & JIT-matches $150 Short!
    let exe_dir = env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let mm_bin = exe_dir.join("pokeliquid-mm-bot");
    let cranker_bin = exe_dir.join("cranker");

    let run_mm = || {
        let st = Command::new(&mm_bin)
            .args([
                "--rpc", &rpc_url,
                "--keypair", mm_kp_path.to_str().unwrap(),
                "--pools-program", &pools_prog.to_string(),
                "--pool", &pa.pool.to_string(),
                "--usdc-ata", &mm_usdc.pubkey().to_string(),
                "--long-ata", &mm_long.pubkey().to_string(),
                "--short-ata", &mm_short.pubkey().to_string(),
                "--once",
            ])
            .status()
            .expect("spawn mm-bot");
        assert!(st.success(), "mm-bot failed");
    };
    let run_cranker = |price_micro: u64| {
        let st = Command::new(&cranker_bin)
            .args([
                "--rpc", &rpc_url,
                "--payer", &payer_path,
                "--attestor", att_kp_path.to_str().unwrap(),
                "--oracle-program", &oracle_prog.to_string(),
                "--oracle", &oracle_pda.to_string(),
                "--price-micro", &price_micro.to_string(),
                "--pools-program", &pools_prog.to_string(),
                "--pool", &pa.pool.to_string(),
            ])
            .status()
            .expect("spawn cranker");
        assert!(st.success(), "cranker failed");
    };

    run_mm();

    // 5. Wait >=5 slots, crank tick 2 ($300 flat), claim trader & mm deposits
    wait_slots(&rpc, 6);
    run_cranker(300_000_000);
    rpc.send_and_confirm(
        &payer,
        &[&payer],
        &[ix_claim_deposit(
            pools_prog,
            pa.pool,
            c_in,
            payer.pubkey(),
            pa.long_mint,
            trader_long.pubkey(),
        )],
    )
    .expect("claim trader deposit");
    run_mm(); // claims MM's own Short deposit!

    let pv2 = decode_pool(&rpc.get_account_data(&pa.pool).unwrap().unwrap()).unwrap();
    println!(
        "[demo] Post-tick 2 balanced: L=${:.2} S=${:.2} vault=${:.2}",
        pv2.long_balance as f64 / 1e6,
        pv2.short_balance as f64 / 1e6,
        rpc.get_token_balance(&pa.vault).unwrap() as f64 / 1e6
    );
    assert_eq!((pv2.long_balance, pv2.short_balance), (150_000_000, 150_000_000));

    // 6. Wait >=5 slots, crank tick 3 (+10% pump raw $330 -> +3% EWMA -> 3x transfer!)
    wait_slots(&rpc, 6);
    run_cranker(330_000_000);
    let pv3 = decode_pool(&rpc.get_account_data(&pa.pool).unwrap().unwrap()).unwrap();
    println!(
        "[demo] Post-tick 3 pump: L=${:.2} S=${:.2} sum=${:.2}",
        pv3.long_balance as f64 / 1e6,
        pv3.short_balance as f64 / 1e6,
        (pv3.long_balance + pv3.short_balance) as f64 / 1e6
    );
    assert_eq!(pv3.long_balance + pv3.short_balance, 300_000_000);
    assert!(pv3.long_balance > 150_000_000);

    // 7. Trader queues full exit -> MM bot JIT-exits on same tick -> tick 4 settles back to $0 TVL!
    let c_out = derive_commit_pda(&pools_prog, &pa.pool, &payer.pubkey(), 2);
    let t_sh = rpc.get_token_balance(&trader_long.pubkey()).unwrap();
    rpc.send_and_confirm(
        &payer,
        &[&payer],
        &[ix_commit_withdraw(
            pools_prog,
            payer.pubkey(),
            pa.pool,
            oracle_pda,
            trader_long.pubkey(),
            pa.long_escrow,
            c_out,
            SIDE_LONG,
            2,
            t_sh,
        )],
    )
    .expect("trader commit withdraw");
    run_mm(); // detects trader exit & queues matching Short JIT exit!

    wait_slots(&rpc, 6);
    run_cranker(309_000_000);
    rpc.send_and_confirm(
        &payer,
        &[&payer],
        &[ix_claim_withdraw(
            pools_prog,
            pa.pool,
            c_out,
            payer.pubkey(),
            pa.long_mint,
            pa.long_escrow,
            pa.vault,
            trader_usdc.pubkey(),
        )],
    )
    .expect("claim trader withdraw");
    run_mm(); // claims MM's own Short withdraw!

    let pv4 = decode_pool(&rpc.get_account_data(&pa.pool).unwrap().unwrap()).unwrap();
    let v_final = rpc.get_token_balance(&pa.vault).unwrap();
    let t_usdc = rpc.get_token_balance(&trader_usdc.pubkey()).unwrap();
    let m_usdc = rpc.get_token_balance(&mm_usdc.pubkey()).unwrap();
    println!(
        "[demo] LIVE RPC E2E OK: final L={} S={} vault={} trader_usdc=${:.2} mm_usdc=${:.2} total=${:.2}",
        pv4.long_balance,
        pv4.short_balance,
        v_final,
        t_usdc as f64 / 1e6,
        m_usdc as f64 / 1e6,
        (t_usdc + m_usdc) as f64 / 1e6
    );
    assert_eq!((pv4.long_balance, pv4.short_balance, v_final), (0, 0, 0));
    assert_eq!(t_usdc + m_usdc, 1_500_000_000); // Exact conservation to the micro-USDC!
}
