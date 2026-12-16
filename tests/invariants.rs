//! Random operations, including deliberately bad ones, must never break an invariant.

use ledger_kernel::sim::{random_request, Rng};
use ledger_kernel::{check, sample, Kernel};
use std::collections::BTreeMap;

fn run(seed: u64, steps: usize) -> (Kernel, BTreeMap<String, usize>) {
    run_with(sample::config(), seed, steps)
}

fn run_with(cfg: ledger_kernel::Config, seed: u64, steps: usize) -> (Kernel, BTreeMap<String, usize>) {
    let mut k = Kernel::new(cfg);
    let mut rng = Rng::new(seed);
    let mut stats: BTreeMap<String, usize> = BTreeMap::new();
    for i in 0..steps {
        let req = random_request(&mut rng, &k.state);
        let before = if i < 300 { Some(k.state.clone()) } else { None };
        match k.execute(&req) {
            Ok(d) => {
                check::document(&d).unwrap_or_else(|e| panic!("seed {seed} step {i}: {e}"));
                *stats.entry(format!("posted {}", d.doc_type)).or_default() += 1;
            }
            Err(e) => {
                let name = format!("{e:?}");
                let short = name.split(['(', ' ', '{']).next().unwrap_or("").to_string();
                *stats.entry(format!("rejected {short}")).or_default() += 1;
                if let Some(b) = before {
                    assert_eq!(k.state, b, "seed {seed} step {i}: rejection changed state");
                }
            }
        }
        check::totals(&k.state).unwrap_or_else(|e| panic!("seed {seed} step {i}: {e}"));
        if i % 250 == 0 {
            check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("seed {seed} step {i}: {e}"));
        }
    }
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("seed {seed} end: {e}"));
    (k, stats)
}

#[test]
fn random_operations_never_break_invariants() {
    let mut total: BTreeMap<String, usize> = BTreeMap::new();
    let seeds = 30;
    let steps = 3000;
    for seed in 1..=seeds {
        let (_, s) = run(seed, steps);
        for (k, v) in s {
            *total.entry(k).or_default() += v;
        }
    }
    println!("\n{seeds} runs x {steps} random requests = {}", seeds as usize * steps);
    for (k, v) in &total {
        println!("  {k:<32} {v:>7}");
    }
    let posted: usize = total.iter().filter(|(k, _)| k.starts_with("posted")).map(|(_, v)| v).sum();
    assert!(posted > 30_000, "too few postings to be meaningful: {posted}");
}

#[test]
fn replay_is_deterministic() {
    let (a, _) = run(42, 2000);
    let (b, _) = run(42, 2000);
    assert_eq!(a.state, b.state);
}

/// Company rules given as JSON, as a customer would configure them: fill a cost center on
/// office expenses, require one on expense accounts (51xxxx-69xxxx) for journals, refuse revenue on doc type JE in
/// JPY, warn on large bank lines. Invariants must still hold.
const RULES: &str = r#"{
  "substitutions": [{"name": "CC", "point": "Line", "steps": [{
      "when": {"Like": {"field": "LineAccount", "pattern": "60*"}},
      "set": [{"target": "LineCostCenter", "value": {"Const": "CC-ADMIN"}}]}]}],
  "validations": [
    {"name": "NEED-CC", "point": "Line", "steps": [{
      "when": {"All": [{"Between": {"field": "LineAccount", "low": "510000", "high": "699999"}},
                       {"Cmp": {"field": "Transaction", "op": "Eq", "value": "Journal"}}]},
      "check": {"Filled": "LineCostCenter"},
      "message": "Account {line.account} needs a cost center"}]},
    {"name": "NO-JPY-REVENUE", "point": "Document", "steps": [{
      "when": {"Cmp": {"field": "Currency", "op": "Eq", "value": "JPY"}},
      "check": {"EveryLine": {"Not": {"Cmp": {"field": "LineAccount", "op": "Eq", "value": "860500"}}}},
      "message": "No revenue in JPY"}]},
    {"name": "BIG-BANK", "point": "Line", "steps": [{
      "when": {"Cmp": {"field": "LineAccount", "op": "Eq", "value": "111400"}},
      "check": {"Between": {"field": "LineLocal", "low": "-100000", "high": "111400"}},
      "severity": "Warning", "message": "large bank line {line.local}"}]}
  ]
}"#;

#[test]
fn random_operations_with_company_rules() {
    let mut cfg = sample::config();
    cfg.rules = serde_json::from_str(RULES).unwrap_or_else(|e| panic!("rules: {e}"));
    assert!(ledger_kernel::rules::problems(&cfg).is_empty());
    let mut total: BTreeMap<String, usize> = BTreeMap::new();
    for seed in 1..=10 {
        let (_, s) = run_with(cfg.clone(), seed, 3000);
        for (k, v) in s {
            *total.entry(k).or_default() += v;
        }
    }
    println!("\nwith company rules, 10 x 3000:");
    for (k, v) in &total {
        println!("  {k:<32} {v:>7}");
    }
    assert!(total.get("rejected Validation").copied().unwrap_or(0) > 0, "rules never fired");
}
