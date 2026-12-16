//! Hostile input never panics.
//!
//! * Every request of the area scenarios (tests/robust_scenarios) is replayed in hostile
//!   variants on the state it was posted on: amounts at the decimal limits, zero and negative
//!   quantities, dates off the calendar, unknown accounts and currencies, empty and huge
//!   lists, missing fields. Nothing may panic; whatever the engine accepts must balance and
//!   pass the audit.
//! * Hostile configurations (one to three changed fields) run against the recorded requests.
//! * Hand-picked edge cases at the limits, each with the rejection it must get.
//!
//! Default runs are a few thousand cases (seconds); `*_nightly_only` runs are much longer.
//! cargo-fuzz targets over the same input live in fuzz/ (outside the package).

mod robust_common;
mod robust_scenarios;

use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use robust_common::*;
use robust_scenarios::*;
use rust_decimal::Decimal;

fn scenarios() -> Vec<Harness> {
    vec![apar(), bank(), tax(), sales(), general_ledger(), logistics(), random(11, 120, false)]
}

fn fuzz_requests(seed: u64, per_step: usize) -> FuzzStats {
    let all = scenarios();
    quiet_panics();
    let mut out = FuzzStats::default();
    for (i, h) in all.into_iter().enumerate() {
        fuzz_steps(&h.k.config, &h.steps, seed.wrapping_add(i as u64), per_step, &mut out);
    }
    let _ = std::panic::take_hook();
    out
}

fn fuzz_configs(seed: u64, cases: usize) -> FuzzStats {
    let all = scenarios();
    quiet_panics();
    let mut out = FuzzStats::default();
    for (i, h) in all.into_iter().enumerate() {
        fuzz_config(&h.k.config, &h.steps, seed.wrapping_add(i as u64), cases, &mut out);
    }
    let _ = std::panic::take_hook();
    out
}

#[test]
fn robust_fuzz_requests_never_panic() {
    let out = fuzz_requests(1, 12);
    out.report("hostile requests");
    assert!(out.cases > 2000, "too few cases: {}", out.cases);
    assert!(out.panics.is_empty(), "{} distinct panics on hostile requests (see output)", out.panics.len());
}

#[test]
fn robust_fuzz_configs_never_panic() {
    let out = fuzz_configs(1, 300);
    out.report("hostile configurations");
    assert!(out.panics.is_empty(), "{} distinct panics on hostile configurations (see output)", out.panics.len());
}

#[test]
fn robust_fuzz_requests_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let mut total = FuzzStats::default();
    for seed in 100..110 {
        let out = fuzz_requests(seed, 40);
        total.cases += out.cases;
        total.unreadable += out.unreadable;
        total.rejected += out.rejected;
        total.accepted += out.accepted;
        for (k, v) in out.panics {
            total.panics.entry(k).or_insert(v);
        }
    }
    total.report("hostile requests (nightly)");
    assert!(total.panics.is_empty(), "{} distinct panics", total.panics.len());
}

#[test]
fn robust_fuzz_configs_nightly_only() {
    if std::env::var("TULA_NIGHTLY").as_deref() != Ok("1") {
        eprintln!("skipped: long nightly run; set TULA_NIGHTLY=1 to run it");
        return;
    }
    let out = fuzz_configs(1000, 5000);
    out.report("hostile configurations (nightly)");
    assert!(out.panics.is_empty(), "{} distinct panics", out.panics.len());
}

// ---------------------------------------------------------------- hand-picked limits

fn kernel() -> Kernel {
    Kernel::new(sample::config())
}

fn journal(cur: &str, date: Date, lines: &[(&str, Option<&str>, Decimal)]) -> Request {
    Request::Journal(Journal {
        doc_type: s("JE"),
        date,
        currency: s(cur),
        text: String::new(),
        lines: lines.iter().map(|(a, p, x)| JournalLine { account: s(a), partner: p.map(s), amount: *x, ..Default::default() }).collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Post and require a rejection without a panic; the state must not change.
fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    quiet_panics();
    let before = k.state.clone();
    let res = no_panic(|| k.execute(r));
    let _ = std::panic::take_hook();
    match res {
        Err(p) => panic!("panic on {r:?}: {p}"),
        Ok(Ok(d)) => panic!("expected a rejection, got {}: {r:?}", d.number),
        Ok(Err(e)) => {
            assert_eq!(k.state, before);
            e
        }
    }
}

const JUN1: Date = Date::new(2026, 6, 1);

#[test]
fn robust_limits_amounts_at_the_decimal_limit() {
    let mut k = kernel();
    let max = Decimal::MAX;
    // Two lines that balance but whose amounts are at the limit: translation overflows.
    for cur in ["INR", "USD", "JPY"] {
        refused(&mut k, &journal(cur, JUN1, &[("600500", None, max), ("111400", None, -max)]));
    }
    // Sum overflows before the balance check.
    refused(&mut k, &journal("INR", JUN1, &[("600500", None, max), ("600500", None, max), ("111400", None, -max)]));
    // Smallest step and more decimals than the currency has.
    refused(&mut k, &journal("INR", JUN1, &[("600500", None, dec("0.0000000000000000000000000001")), ("111400", None, Decimal::ZERO)]));
    // A goods receipt whose value overflows.
    refused(
        &mut k,
        &Request::GoodsReceipt(GoodsReceipt {
            date: JUN1,
            po: s("PO1"),
            material: s("M-100"),
            plant: s("P1"),
            quantity: max,
            unit_price: max,
            currency: s("USD"),
        }),
    );
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn robust_limits_quantities_zero_and_negative() {
    let mut k = kernel();
    for q in [Decimal::ZERO, dec("-1"), dec("-0.001")] {
        refused(
            &mut k,
            &Request::GoodsReceipt(GoodsReceipt {
                date: JUN1,
                po: s("PO1"),
                material: s("M-100"),
                plant: s("P1"),
                quantity: q,
                unit_price: dec("10"),
                currency: s("USD"),
            }),
        );
        refused(&mut k, &Request::GoodsIssue(GoodsIssue { date: JUN1, material: s("M-100"), plant: s("P1"), quantity: q, cost_center: s("CC-100") }));
    }
}

#[test]
fn robust_limits_dates_off_the_calendar() {
    let mut k = kernel();
    let lines = [("600500", None, dec("100")), ("111400", None, dec("-100"))];
    for date in [
        Date::new(2026, 2, 29),
        Date::new(2026, 0, 1),
        Date::new(2026, 13, 1),
        Date::new(2026, 4, 0),
        Date::new(2026, 4, 31),
        Date::new(i32::MIN, 1, 1),
        Date::new(i32::MAX, 12, 31),
        Date::new(-1, 6, 1),
    ] {
        refused(&mut k, &journal("INR", date, &lines));
        refused(&mut k, &Request::Reversal(Reversal { date, document: s("NOPE"), reason: s("01") }));
    }
}

#[test]
fn robust_limits_unknown_names_and_empty_lists() {
    let mut k = kernel();
    let x = dec("100");
    refused(&mut k, &journal("XXX", JUN1, &[("600500", None, x), ("111400", None, -x)]));
    refused(&mut k, &journal("", JUN1, &[("600500", None, x), ("111400", None, -x)]));
    refused(&mut k, &journal("INR", JUN1, &[("", None, x), ("111400", None, -x)]));
    refused(&mut k, &journal("INR", JUN1, &[]));
    refused(&mut k, &journal("INR", JUN1, &[("600500", None, Decimal::ZERO), ("111400", None, Decimal::ZERO)]));
}

#[test]
fn robust_limits_huge_line_count() {
    let mut k = kernel();
    let mut lines = vec![("600500", None, dec("1")); 50_000];
    lines.push(("111400", None, dec("-50000")));
    assert_eq!(refused(&mut k, &journal("INR", JUN1, &lines)), Rejection::TooManyLines { max: 999 });
}

/// Configuration values out of range refuse the posting instead of panicking (found by the
/// hostile-configuration fuzzing).
#[test]
fn robust_limits_configuration_out_of_range() {
    let lines = [("600500", None, dec("100")), ("111400", None, dec("-100"))];
    // More decimals than a decimal number can carry.
    for dp in [29, 10_000, u32::MAX] {
        let mut cfg = sample::config();
        cfg.currency_decimals.insert(s("INR"), dp);
        let mut k = Kernel::new(cfg);
        assert!(matches!(refused(&mut k, &journal("INR", JUN1, &lines)), Rejection::Internal(_)));
    }
    // A fiscal year that starts in a month that does not exist.
    for month in [0, 13, 60, u32::MAX] {
        let mut cfg = sample::config();
        cfg.fiscal_year_start_month = month;
        assert!(matches!(engine::fiscal(&cfg, JUN1), Err(Rejection::Internal(_))));
        let mut k = Kernel::new(cfg);
        refused(&mut k, &journal("INR", JUN1, &lines));
        refused(
            &mut k,
            &Request::FxValuation(FxValuation {
                method: s("INDAS"),
                key_date: Date::new(2026, 12, 31),
                posting_date: None,
                reversal_date: None,
                account: s("111400"),
                currency: s("INR"),
            }),
        );
    }
    // A number range wider than any document number.
    for digits in [engine::MAX_NUMBER_DIGITS + 1, u32::try_from(i32::MAX).unwrap_or(u32::MAX), u32::MAX] {
        let mut cfg = sample::config();
        for range in cfg.series.values_mut() {
            range.digits = digits;
        }
        let mut k = Kernel::new(cfg);
        assert!(matches!(refused(&mut k, &journal("INR", JUN1, &lines)), Rejection::Internal(_)));
    }
    // A cheque lot printed wider than any document number: every cheque request of the bank
    // scenario is answered without a panic, and the cheques it would number are refused.
    let h = bank();
    let cheques: Vec<&Step> = h.steps.iter().filter(|st| matches!(st.request, Request::Cheque(_))).collect();
    assert!(!cheques.is_empty());
    for digits in [engine::MAX_NUMBER_DIGITS as usize + 1, usize::MAX] {
        let mut cfg = h.k.config.clone();
        for lot in &mut cfg.banking.cheque_lots {
            lot.digits = digits;
        }
        let mut refused_lot = 0;
        for st in &cheques {
            let r = no_panic(|| engine::post_with(&cfg, &st.state, &st.request, &st.ctx)).unwrap_or_else(|p| panic!("digits {digits}: {p}"));
            if matches!(r, Err(Rejection::Cheque { .. })) {
                refused_lot += 1;
            }
        }
        assert!(refused_lot > 0);
    }
    // Years at the ends of the integer range have no fiscal year before or after them.
    let cfg = sample::config();
    for date in [Date::new(i32::MIN, 1, 1), Date::new(i32::MIN, 6, 1), Date::new(i32::MAX, 12, 31)] {
        assert_eq!(engine::fiscal(&cfg, date), Err(Rejection::BadDate(date)));
    }
}
