//! Times the JS solver on a player file: full player vs. preprocessed player.
//!     solve_bench PLAYER.js
use std::time::Instant;
fn main() {
    let js = std::fs::read_to_string(std::env::args().nth(1).expect("solve_bench PLAYER.js")).unwrap();
    let n = vec!["Z-5nSquIeAP_2Y".to_string()];
    let t0 = Instant::now();
    let (s, pre) = ytm::jsc::solve_player(&js, &n, &[]).unwrap();
    println!("full player:         {:>6} ms  n -> {:?}  (preprocessed: {} KiB)", t0.elapsed().as_millis(), s.n, pre.len() / 1024);
    let t0 = Instant::now();
    let s = ytm::jsc::solve_preprocessed(&pre, &n, &[]).unwrap();
    println!("preprocessed player: {:>6} ms  n -> {:?}", t0.elapsed().as_millis(), s.n);
}
