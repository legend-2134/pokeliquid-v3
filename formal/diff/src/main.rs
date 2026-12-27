use std::{
    env,
    fs::File,
    io::{BufRead, BufReader},
};

#[allow(dead_code)]
mod oracle_pure {
    include!(concat!(env!("OUT_DIR"), "/oracle_pure.rs"));
}

#[allow(dead_code)]
mod pools_pure {
    include!(concat!(env!("OUT_DIR"), "/pools_pure.rs"));
}

fn p64(s: &str) -> u64 {
    s.parse().unwrap()
}

fn p128(s: &str) -> u128 {
    s.parse().unwrap()
}

fn main() {
    let path = env::args().nth(1).expect("usage: pokeliquid-formal-diff <vectors.txt>");
    let file = File::open(&path).expect("open vectors");
    let reader = BufReader::new(file);

    let mut total: u64 = 0;
    let mut mismatches: u64 = 0;

    for (idx, line) in reader.lines().enumerate() {
        let line = line.unwrap();
        let tok: Vec<&str> = line.split_whitespace().collect();
        if tok.is_empty() {
            continue;
        }
        total += 1;
        let ok = match tok[0] {
            "ORACLE_EWMA" => {
                let p = p64(tok[1]);
                let r = p64(tok[2]);
                let s = p64(tok[3]);
                let a = p64(tok[4]);
                let exp_cl = p64(tok[5]);
                let exp_ew = p64(tok[6]);
                let cl = oracle_pure::clamp_step(p, r, s).unwrap();
                let ew = oracle_pure::step_ewma(p, cl, a).unwrap();
                cl == exp_cl && ew == exp_ew
            }
            "ORACLE_UPD" => {
                let settled = p64(tok[1]) != 0;
                let sl = p64(tok[2]);
                let raw = p64(tok[3]);
                let res = oracle_pure::oracle_update_step(
                    settled, 1_000_000, 7, 100, 50_000_000, 50, 5, 1000, 3000, 100, sl, raw,
                );
                match (tok[4], res) {
                    ("ERR", Err(_)) => true,
                    ("OK", Ok((seq, ew, tn, td))) => {
                        seq == p64(tok[5])
                            && ew == p64(tok[6])
                            && tn == p128(tok[7])
                            && td == p64(tok[8])
                    }
                    _ => false,
                }
            }
            "ORACLE_TWAP" => {
                let settled = p64(tok[1]) != 0;
                let sl = p64(tok[2]);
                let res = oracle_pure::oracle_settle_twap_step(
                    settled, 7, 100, 50_000_077, 50, 100, sl,
                );
                match (tok[3], res) {
                    ("ERR", Err(_)) => true,
                    ("OK", Ok((seq, twap))) => seq == p64(tok[4]) && twap == p64(tok[5]),
                    _ => false,
                }
            }
            "POOL_TICK" => {
                let l = p64(tok[1]);
                let s = p64(tok[2]);
                let p0 = p64(tok[3]);
                let p1 = p64(tok[4]);
                let lev = p64(tok[5]);
                let cap = p64(tok[6]);
                let (nl, ns) = pools_pure::compute_tick_transfer(l, s, p0, p1, lev, cap).unwrap();
                nl == p64(tok[7]) && ns == p64(tok[8])
            }
            "POOL_FUND" => {
                let l = p64(tok[1]);
                let s = p64(tok[2]);
                let dt = p64(tok[3]);
                let sl = p64(tok[4]);
                let fc = p64(tok[5]);
                let (nl, ns) = pools_pure::compute_skew_funding(l, s, dt, sl, fc).unwrap();
                nl == p64(tok[6]) && ns == p64(tok[7])
            }
            "POOL_MINT" => {
                let dep = p64(tok[1]);
                let pb = p64(tok[2]);
                let ts = p64(tok[3]);
                let fee = p64(tok[4]);
                let mf = p64(tok[5]);
                let res = pools_pure::calc_mint_shares(dep, pb, ts, fee, mf);
                match (tok[6], res) {
                    ("ERR", Err(_)) => true,
                    ("OK", Ok((m, nb))) => m == p64(tok[7]) && nb == p64(tok[8]),
                    _ => false,
                }
            }
            "POOL_BURN" => {
                let br = p64(tok[1]);
                let pb = p64(tok[2]);
                let ts = p64(tok[3]);
                let fee = p64(tok[4]);
                let res = pools_pure::calc_burn_shares(br, pb, ts, fee);
                match (tok[5], res) {
                    ("ERR", Err(_)) => true,
                    ("OK", Ok((pay, nb))) => pay == p64(tok[6]) && nb == p64(tok[7]),
                    _ => false,
                }
            }
            other => panic!("unknown vector tag {other} on line {}", idx + 1),
        };
        if !ok {
            if mismatches < 10 {
                eprintln!("MISMATCH line {}: {}", idx + 1, line);
            }
            mismatches += 1;
        }
    }

    println!("DIFF TEST: {total} vectors compared, {mismatches} mismatches");
    assert_eq!(mismatches, 0, "Lean-vs-Rust differential mismatches found!");
}
