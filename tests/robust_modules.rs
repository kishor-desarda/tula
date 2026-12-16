//! Property tests for the modules built on top of the ledger: assets,
//! controlling, project system, production planning, quality, revenue contracts, service,
//! foreign trade, controls, plus the group layer, consolidation and the statutory reports.
//!
//! Every request goes through `Harness` (tests/robust_common): it must be deterministic, a
//! refusal leaves the state untouched, a posted document balances in document, company and
//! group currency, passes the audit and reads back identical from JSON, and its reversal (when
//! allowed) mirrors it and restores the state it was posted on (documents aside). Hostile
//! variants of every recorded request (amounts at the decimal limits, dates off the calendar,
//! huge quantities) must be refused or posted balanced, never panic. Case counts are bounded:
//! the whole file runs in seconds.

// The tests' companies share helper modules (the sales helpers are part of several).
#![allow(clippy::duplicate_mod)]

mod robust_common;
mod robust_modules_scenarios;
mod tax_common;
mod trade_common;

use robust_common::*;
use robust_modules_scenarios::*;

fn assert_covered(h: &Harness, kinds: &[&str]) {
    for k in kinds {
        let key = format!("posted {k}");
        assert!(h.stats.get(&key).is_some_and(|n| *n > 0), "[{}] no accepted {k}: {:?}", h.area, h.stats);
    }
    assert!(h.stats.get("reversal restored").is_some_and(|n| *n > 0), "[{}] no reversal was checked: {:?}", h.area, h.stats);
}

fn hostile(h: &Harness, seed: u64, per_step: usize) {
    quiet_panics();
    let mut out = FuzzStats::default();
    fuzz_steps(&h.k.config, &h.steps, seed, per_step, &mut out);
    let _ = std::panic::take_hook();
    out.report(&format!("hostile requests [{}]", h.area));
    assert!(out.panics.is_empty(), "[{}] {} distinct panics on hostile requests (see output)", h.area, out.panics.len());
}

#[test]
fn robust_modules_assets() {
    let h = assets();
    h.print_stats();
    assert_covered(&h, &["Asset/Acquisition", "Asset/Run", "Asset/Transfer", "Asset/Change", "Asset/Retirement"]);
    hostile(&h, 1, 8);
}

#[test]
fn robust_modules_controlling() {
    let h = controlling();
    h.print_stats();
    assert_covered(
        &h,
        &[
            "Journal",
            "Controlling/Status",
            "Controlling/Allocate",
            "Controlling/Reposting",
            "Controlling/ActivityAllocation",
            "Controlling/ActivityPriceRevaluation",
            "Controlling/Settle",
        ],
    );
    hostile(&h, 2, 6);
}

#[test]
fn robust_modules_projects() {
    let h = projects();
    h.print_stats();
    assert_covered(
        &h,
        &[
            "Projects/Budget",
            "Projects/UserStatus",
            "Projects/Requisition",
            "Projects/Confirm",
            "Controlling/Status",
            "Logistics/PurchaseOrder",
            "Logistics/Receipt",
        ],
    );
    hostile(&h, 3, 5);
}

#[test]
fn robust_modules_planning() {
    let h = planning();
    h.print_stats();
    for k in ["Planning/Requirements", "Planning/Run", "Planning/OrderRequisitions", "Planning/PlannedOrder", "Sales/Order"] {
        assert!(h.stats.get(&format!("posted {k}")).is_some_and(|n| *n > 0), "no accepted {k}: {:?}", h.stats);
    }
    hostile(&h, 4, 5);
}

#[test]
fn robust_modules_quality() {
    let h = quality();
    h.print_stats();
    assert_covered(&h, &["Quality/Post", "Quality/Decide", "Logistics/Receipt", "Logistics/Invoice"]);
    hostile(&h, 5, 5);
}

#[test]
fn robust_modules_revenue() {
    let h = revenue();
    h.print_stats();
    assert_covered(&h, &["Revenue/Create", "Revenue/Fulfil", "Revenue/Run", "Sales/Billing"]);
    hostile(&h, 6, 5);
}

#[test]
fn robust_modules_service() {
    let h = service();
    h.print_stats();
    assert_covered(&h, &["Service/Provide", "Service/Order", "Service/Cost", "Service/Settle"]);
    hostile(&h, 7, 5);
}

#[test]
fn robust_modules_trade() {
    let h = trade();
    h.print_stats();
    assert_covered(&h, &["Trade/BillOfEntry", "Trade/ShippingBill", "Trade/IncentiveReceipt", "Trade/ScripSale", "Journal"]);
    hostile(&h, 8, 5);
}

#[test]
fn robust_modules_controls() {
    let h = controls();
    h.print_stats();
    assert_covered(&h, &["Gl/Park", "Gl/ChangeParked", "Gl/PostParked", "Controls/Approve", "Controls/Reject", "Controls/Revoke", "Journal"]);
    hostile(&h, 9, 5);
}

#[test]
fn robust_modules_group() {
    let h = group();
    println!("{:?}", h.stats);
    for k in ["group posted CrossCompany", "group posted StockTransfer", "group posted IcBilling", "reversal restored"] {
        assert!(h.stats.get(k).is_some_and(|n| *n > 0), "no {k}: {:?}", h.stats);
    }
    quiet_panics();
    let mut out = FuzzStats::default();
    fuzz_group(&h, 10, 8, &mut out);
    let _ = std::panic::take_hook();
    out.report("hostile group requests");
    assert!(out.panics.is_empty(), "{} distinct panics on hostile group requests (see output)", out.panics.len());
}

#[test]
fn robust_modules_consolidation() {
    let (companies, cfg) = consolidation_world();
    assert_eq!(
        consolidation_checked(&cfg, &companies, ledger_kernel::Date::new(2027, 3, 31)),
        Ok(true),
        "the base consolidation must run and balance"
    );
    quiet_panics();
    let mut out = FuzzStats::default();
    fuzz_consolidation(11, 400, &mut out);
    let _ = std::panic::take_hook();
    out.report("hostile consolidations");
    assert!(out.panics.is_empty(), "{} distinct panics or broken invariants on hostile consolidations (see output)", out.panics.len());
}

/// Statutory reports and their arithmetic (interest, fees, due dates) on hostile amounts and
/// dates at the edges of the calendar: no panic, no overflow.
#[test]
fn robust_modules_statutory_reports() {
    use ledger_kernel::statutory::{caro, einv, gst, msme, sch3, tds};
    use ledger_kernel::Date;
    use rust_decimal::Decimal;
    let dates: Vec<Date> = DATES
        .iter()
        .map(|(y, m, d)| Date::new(i32::try_from(*y).unwrap_or(i32::MAX), u32::try_from(*m).unwrap_or(0), u32::try_from(*d).unwrap_or(0)))
        .chain([Date::new(2026, 4, 30), Date::new(2026, 11, 30)])
        .collect();
    let amounts: Vec<Decimal> = DECIMALS.iter().filter_map(|x| x.parse().ok()).collect();
    let numbers: Vec<i32> = NUMBERS.iter().map(|n| i32::try_from(*n).unwrap_or(if *n < 0 { i32::MIN } else { i32::MAX })).collect();
    let scenarios = [trade(), service(), controls()];
    quiet_panics();
    let mut out = FuzzStats::default();
    let mut case = |what: &str, f: &dyn Fn()| {
        out.cases += 1;
        if let Err(p) = no_panic(f) {
            out.record_panic(p, what);
        }
    };
    for a in &dates {
        for b in &dates {
            for x in &amounts {
                for r in [Decimal::new(18, 0), *x] {
                    case(&format!("gst::interest({x}, {a:?}, {b:?}, {r})"), &|| {
                        gst::interest(*x, *a, *b, r);
                    });
                    case(&format!("msme::msmed_interest({x}, {a:?}, {b:?}, {r})"), &|| {
                        let _ = msme::msmed_interest(*x, *a, *b, r);
                    });
                }
                case(&format!("gst::late_fee({a:?}, {b:?}, {x})"), &|| {
                    gst::late_fee(*a, *b, false, Some(*x));
                });
                case(&format!("tds::late_fee({x}, {a:?}, {b:?})"), &|| {
                    tds::late_fee(*x, *a, *b);
                });
            }
        }
    }
    for fy in &numbers {
        for q in [0, 1, 2, 3, 4, 5, u32::MAX] {
            case(&format!("tds::return_due({fy}, {q})"), &|| {
                tds::return_due(*fy, q);
                tds::certificate_due(*fy, q);
            });
        }
    }
    for h in &scenarios {
        let (cfg, st) = (&h.k.config, &h.k.state);
        for a in &dates {
            case(&format!("[{}] key-date reports at {a:?}", h.area), &|| {
                tds::deposit_due(cfg, *a);
                caro::dues_overdue(cfg, st, *a);
                caro::dues_43b(cfg, st, *a, *a);
                tds::interest(cfg, st, *a);
                tds::defects(cfg, st, *a);
                tds::disallowance(cfg, st, *a, *a);
                msme::section_43bh(cfg, st, *a, *a);
                let _ = msme::msmed_disclosure(cfg, st, *a);
                msme::msme1(cfg, st, *a);
                sch3::receivables_ageing(cfg, st, *a);
                sch3::payables_ageing(cfg, st, *a);
                gst::itc_reconciliation(cfg, st, *a);
            });
            for b in &dates {
                case(&format!("[{}] period reports {a:?}..{b:?}", h.area), &|| {
                    let p = gst::Period { registration: None, from: *a, to: *b };
                    gst::outward(cfg, st, &p);
                    gst::summary(cfg, st, &p);
                    gst::reconcile(cfg, st, &p);
                    caro::party_register(cfg, st, *a, *b);
                    einv::einvoice_gaps(cfg, st, *a, *b);
                    einv::eway_gaps(cfg, st, *a, *b, *b);
                });
            }
        }
    }
    let _ = std::panic::take_hook();
    out.report("hostile statutory reports");
    assert!(out.panics.is_empty(), "{} distinct panics in statutory reports (see output)", out.panics.len());
}

/// Regression (no panics or overflows on hostile amounts): MSMED interest on a principal or
/// bank rate at the decimal limit used to overflow (panic); it is now refused with `Overflow`.
#[test]
fn robust_no_overflow_on_hostile_amounts_msmed_interest() {
    use ledger_kernel::statutory::msme::msmed_interest;
    use ledger_kernel::{Date, Rejection};
    use rust_decimal::Decimal;
    let (from, to) = (Date::new(2026, 4, 1), Date::new(2027, 3, 31));
    assert_eq!(msmed_interest(Decimal::new(100_000, 0), from, to, Decimal::MAX), Err(Rejection::Overflow));
    assert_eq!(msmed_interest(Decimal::MAX, from, to, Decimal::new(65, 1)), Err(Rejection::Overflow));
    assert_eq!(msmed_interest(Decimal::MAX, from, to, Decimal::MAX), Err(Rejection::Overflow));
    assert!(msmed_interest(Decimal::new(100_000, 0), from, to, Decimal::new(65, 1)).is_ok_and(|i| i > Decimal::ZERO));
}

/// Regression (no panics or overflows on hostile dates): the return due date of the last
/// quarters of fiscal year i32::MAX used to overflow the year.
#[test]
fn robust_no_overflow_on_hostile_dates_tds_return_due() {
    use ledger_kernel::statutory::tds::{certificate_due, return_due};
    assert_eq!(return_due(i32::MAX, 3).y, i32::MAX);
    assert_eq!(return_due(i32::MAX, 4).y, i32::MAX);
    certificate_due(i32::MAX, 4);
    assert_eq!(return_due(2026, 4), ledger_kernel::Date::new(2027, 5, 31));
}

/// Regression (no panics or overflows on hostile dates): a consolidation at a key date in year
/// `i32::MIN` used to overflow computing the start of the fiscal year.
#[test]
fn robust_no_overflow_on_hostile_dates_consolidation_key() {
    let (companies, cfg) = consolidation_world();
    for key in [ledger_kernel::Date::new(i32::MIN, 1, 1), ledger_kernel::Date::new(i32::MIN, 0, 1), ledger_kernel::Date::new(i32::MAX, 12, 31)] {
        assert!(consolidation_checked(&cfg, &companies, key).is_ok(), "{key:?}");
    }
}

/// Regressions (no panics or overflows on hostile quantities): each used to panic with a
/// decimal multiplication overflow; each is now refused with `Overflow`.
#[test]
fn robust_no_overflow_on_hostile_quantities_refused() {
    use ledger_kernel::Rejection;
    assert_eq!(activity_allocation_at_limit().err(), Some(Rejection::Overflow));
    assert_eq!(service_labour_at_limit().err(), Some(Rejection::Overflow));
    assert_eq!(planning_requirement_at_limit().err(), Some(Rejection::Overflow));
}

/// Asset amounts beyond the line limit used to panic when the asset totals were added up;
/// they are now refused with `Overflow` before anything is accumulated.
#[test]
fn robust_no_overflow_on_hostile_amounts_asset_values() {
    use ledger_kernel::Rejection;
    for r in asset_amounts_at_limit() {
        assert_eq!(r.err(), Some(Rejection::Overflow));
    }
}

/// Stored documents read back identical: the reversal of an asset document whose register
/// value is zero carried a negative zero, which does not survive being stored.
#[test]
fn robust_stored_documents_read_back_identical_asset_reversal() {
    let rev = asset_run_reversal_with_zero_value().unwrap_or_else(|e| panic!("{e:?}"));
    document_checked(&rev).unwrap_or_else(|e| panic!("{e}"));
    let zero_value = rev.assets.as_ref().is_some_and(|a| a.values.iter().any(|v| v.amount.is_zero()));
    assert!(zero_value, "the run posts a zero register value");
}
