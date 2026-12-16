//! Engine-only speed (no database): random requests incl. hashing of every document.

use ledger_kernel::sim::{random_request, Rng};
use ledger_kernel::{check, sample, Kernel};
use std::time::Instant;

fn main() {
    let n = 100_000;
    let mut k = Kernel::new(sample::config());
    let mut rng = Rng::new(7);
    let (mut ok, mut rejected) = (0u32, 0u32);
    let mut engine = std::time::Duration::ZERO;
    let mut by_kind: std::collections::BTreeMap<String, (u32, std::time::Duration)> = Default::default();
    for _ in 0..n {
        // Generating the request (which scans open items) is not timed; posting is.
        let r = random_request(&mut rng, &k.state);
        let t = Instant::now();
        let res = k.execute(&r);
        let el = t.elapsed();
        engine += el;
        let kind = format!("{r:?}").split(['(', ' ']).next().unwrap_or("").to_string();
        let e = by_kind.entry(kind).or_default();
        e.0 += 1;
        e.1 += el;
        match res {
            Ok(_) => ok += 1,
            Err(_) => rejected += 1,
        }
    }
    let secs = engine.as_secs_f64();
    println!(
        "{n} requests, engine time {secs:.2}s = {:.0} requests/s ({ok} posted, {rejected} rejected), single thread, in memory",
        f64::from(n) / secs
    );
    let fx = by_kind.get("FxValuation").copied().unwrap_or_default();
    let rest = engine.saturating_sub(fx.1).as_secs_f64();
    println!(
        "without period-end valuation runs: {:.0} requests/s; valuation runs (each over all open items of an account): {} in {:.2}s",
        f64::from(n - fx.0) / rest,
        fx.0,
        fx.1.as_secs_f64()
    );
    for (kind, (count, time)) in &by_kind {
        println!("  {kind:<16} {count:>6} requests {:>8.3}s  {:>10.1} us each", time.as_secs_f64(), time.as_secs_f64() * 1e6 / f64::from(*count));
    }
    let t = Instant::now();
    let res = check::audit(&k.config, &k.state);
    println!("full audit of {} documents: {:?} in {:.2}s", k.state.order.len(), res.map(|_| "ok"), t.elapsed().as_secs_f64());
}
