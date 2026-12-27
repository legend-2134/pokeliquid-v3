//! Extracts the *verbatim* pure arithmetic functions from `programs/pl-oracle/src/lib.rs` and
//! `programs/pl-pools/src/lib.rs` so the differential harness executes the exact on-chain Rust code.
use std::{env, fs, path::Path};

fn src(rel: &str) -> String {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel);
    println!("cargo:rerun-if-changed={}", p.display());
    fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {}: {e}", p.display()))
}

fn item(s: &str, header: &str) -> String {
    let start = s
        .lines()
        .scan(0usize, |off, l| {
            let o = *off;
            *off += l.len() + 1;
            Some((o, l))
        })
        .find(|(_, l)| l.starts_with(header))
        .unwrap_or_else(|| panic!("item `{header}` not found"))
        .0;
    let open = start + s[start..].find('{').expect("no body");
    let mut depth = 0i32;
    for (i, c) in s[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return s[start..open + i + 1].to_string();
                }
            }
            _ => {}
        }
    }
    panic!("unbalanced braces in `{header}`");
}

fn lines(s: &str, prefix: &str) -> String {
    s.lines()
        .filter(|l| l.starts_with(prefix))
        .map(|l| format!("{l}\n"))
        .collect()
}

fn main() {
    let out = env::var("OUT_DIR").unwrap();

    let oracle = src("programs/pl-oracle/src/lib.rs");
    let mut o = String::new();
    o += &lines(&oracle, "pub const BPS:");
    o += &lines(&oracle, "pub const MIN_OBS_SLOTS_FLOOR:");
    o += &lines(&oracle, "pub const FEED_");
    o += &lines(&oracle, "pub const ERR_");
    for f in [
        "pub fn mul_div_floor_u64(",
        "pub fn validate_oracle_spec(",
        "pub fn effective_status(",
        "pub fn clamp_step(",
        "pub fn step_ewma(",
        "pub fn oracle_update_step(",
        "pub fn oracle_settle_twap_step(",
    ] {
        o += &item(&oracle, f);
        o += "\n";
    }
    fs::write(Path::new(&out).join("oracle_pure.rs"), o).unwrap();

    let pools = src("programs/pl-pools/src/lib.rs");
    let mut p = String::new();
    p += &lines(&pools, "pub const BPS:");
    p += &lines(&pools, "pub const MAX_LEVERAGE:");
    p += &lines(&pools, "pub const MAX_FEE_BPS:");
    p += &lines(&pools, "pub const MIN_FIRST_DEPOSIT_FLOOR:");
    p += &lines(&pools, "pub const FEED_");
    p += &lines(&pools, "pub const ERR_");
    for f in [
        "pub fn mul_div_floor_u64(",
        "pub fn mul_div_ceil_u64(",
        "pub fn validate_pool_config(",
        "pub fn compute_tick_transfer(",
        "pub fn compute_skew_funding(",
        "pub fn calc_mint_shares(",
        "pub fn calc_burn_shares(",
        "pub fn oracle_effective_status(",
    ] {
        p += &item(&pools, f);
        p += "\n";
    }
    fs::write(Path::new(&out).join("pools_pure.rs"), p).unwrap();
}
