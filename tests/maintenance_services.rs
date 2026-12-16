//! maintenance, external services, direct purchases, budget, commitments and cost reports
//! (the maintenance spec MNT-022..MNT-024, MNT-032..MNT-034, MNT-084, MNT-087). Breakdown
//! orders on the boring mill EQ-HBM-01 settle to CC-MACH; new spindle bearing sets at
//! 1,00,000; fitter hours 800; outside services on 602000, non-stock material on 510900,
//! GR/IR 270200, vendor 220900. Budget settings B1: warning above 90 %, error above 110 %.

mod controlling_common;
mod maintenance_c_common;
use controlling_common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use maintenance_c_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn cats(pairs: &[(ValueCategory, &str)]) -> BTreeMap<ValueCategory, Decimal> {
    pairs.iter().map(|(c, v)| (*c, dec(v))).collect()
}

#[test]
fn maintenance_032_033_034_084_services_and_direct_material_on_order() {
    let mut k = maint_kernel();
    // MNT-034: the outside operation is planned on the order at the requisition price.
    let mut o = create("MO-1", "MB", Some("EQ-HBM-01"), d(2026, 6, 10));
    o.services = vec![outside("Spindle re-alignment by vendor", "15000")];
    new_order(&mut k, o);
    assert_eq!(k.state.maint.orders.get("MO-1").map(|x| x.planned.clone()), Some(cats(&[(ValueCategory::Service, "15000")])));
    // No purchase for an order that is not released.
    let lines = || vec![order_line(10, "510900", "MO-1", "4", "3000"), order_line(20, "602000", "MO-1", "1", "15000")];
    let e = refused(&mut k, &purchase("PO-N1", d(2026, 6, 11), lines()));
    assert_eq!(maint_refusal(e), (s("MO-1"), "the maintenance order is not released"));
    release(&mut k, Obj::order("MO-1"), d(2026, 6, 10));
    // MNT-032: 4 gaskets at 3,000 bought for the order; MNT-033: the vendor's service 15,000.
    ok(&mut k, &purchase("PO-N1", d(2026, 6, 11), lines()));
    assert_eq!(commitment(&k.config, &k.state, "MO-1"), dec("27000"));
    let g1 = ok(&mut k, &receive("PO-N1", 10, d(2026, 6, 14), "4"));
    assert_eq!(by_account(&g1), amounts(&[("270200", "-12000"), ("510900", "12000")]));
    assert_eq!(on_order(&g1, "MO-1"), amounts(&[("510900", "12000")]));
    // Acceptance of the service: cost of the job at acceptance, not at invoice.
    let g2 = ok(&mut k, &receive("PO-N1", 20, d(2026, 6, 15), "1"));
    assert_eq!(by_account(&g2), amounts(&[("270200", "-15000"), ("602000", "15000")]));
    assert_eq!(on_order(&g2, "MO-1"), amounts(&[("602000", "15000")]));
    // MNT-084: received, not invoiced: GR/IR carries 27,000, the order bears the cost.
    assert_eq!(bal(&k, "270200"), dec("-27000"));
    assert_eq!(order_bal(&k, "MO-1"), dec("27000"));
    assert_eq!(commitment(&k.config, &k.state, "MO-1"), dec("0"));
    // The invoice of the gaskets is 400 higher: the difference goes to the order.
    let v = ok(&mut k, &invoice("PO-N1", 10, d(2026, 6, 20), "4", "12400"));
    assert_eq!(by_account(&v), amounts(&[("220900", "-12400"), ("270200", "12000"), ("510900", "400")]));
    assert_eq!(on_order(&v, "MO-1"), amounts(&[("510900", "400")]));
    assert_eq!(order_bal(&k, "MO-1"), dec("27400"));
    assert_eq!(bal(&k, "270200"), dec("-15000"));
}

#[test]
fn maintenance_022_023_024_budget_commitments_and_cost_report() {
    let mut k = maint_kernel();
    entry(&mut k, d(2026, 6, 1), SPN, "NEW", "3", "300000");
    // Plan: 2 new sets (2,00,000), 10 fitter hours (8,000), vendor alignment 15,000; budget
    // 2,50,000 for 2026.
    let mut o = create("MO-2", "MB", Some("EQ-HBM-01"), d(2026, 7, 1));
    o.components = vec![component(SPN, "NEW", "2")];
    o.operations = vec![fitter("10")];
    o.services = vec![outside("Alignment by vendor", "15000")];
    o.budget = Some(Budget { annual: [(2026, dec("250000"))].into_iter().collect(), overall: None, profile: None });
    new_order(&mut k, o);
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("0"));
    // MNT-023: release turns the components into reservations: 2 x 1,00,000.
    release(&mut k, Obj::order("MO-2"), d(2026, 7, 1));
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("200000"));
    ok(&mut k, &purchase("PO-S2", d(2026, 7, 2), vec![order_line(10, "602000", "MO-2", "1", "15000")]));
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("215000"));
    // MNT-022: availability control sees commitments: 2,15,000 + 70,000 = 2,85,000 is 114 %
    // of 2,50,000, above the 110 % error tolerance.
    let e = refused(&mut k, &purchase("PO-S3", d(2026, 7, 2), vec![order_line(10, "602000", "MO-2", "1", "70000")]));
    assert_eq!(
        e,
        Rejection::Controlling(ControllingRejection::BudgetExceeded { object: Obj::order("MO-2"), budget: dec("250000"), assigned: dec("285000") })
    );
    // The issue of one set reduces the reservation by its value.
    let i = ok(&mut k, &issue("MO-2", d(2026, 7, 5), SPN, "NEW", "1"));
    assert_eq!(by_account(&i), amounts(&[("441400", "-100000"), ("510900", "100000")]));
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("115000"));
    // 12 h x 800 = 9,600; the accepted service clears its purchase commitment.
    ok(&mut k, &confirm("MO-2", d(2026, 7, 6), "12"));
    ok(&mut k, &receive("PO-S2", 10, d(2026, 7, 8), "1"));
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("100000"));
    // MNT-024: plan / actual / commitment by value category.
    let r = cost_report(&k.config, &k.state, "MO-2").unwrap_or_else(|| panic!("report"));
    assert_eq!(r.planned, cats(&[(ValueCategory::Labour, "8000"), (ValueCategory::Material, "200000"), (ValueCategory::Service, "15000")]));
    assert_eq!(r.actual, cats(&[(ValueCategory::Labour, "9600"), (ValueCategory::Material, "100000"), (ValueCategory::Service, "15000")]));
    assert_eq!(r.commitment, cats(&[(ValueCategory::Material, "100000")]));
    assert!(r.estimated.is_empty());
    assert_eq!((r.settled, r.balance), (dec("0"), dec("124600")));
    // MNT-023 (with MNT-080): technical completion releases the open reservation; no more goods movements or
    // purchase orders, but the invoice of the existing order is still posted.
    tech_complete(&mut k, "MO-2", d(2026, 7, 10));
    assert_eq!(commitment(&k.config, &k.state, "MO-2"), dec("0"));
    assert!(cost_report(&k.config, &k.state, "MO-2").is_some_and(|r| r.commitment.is_empty()));
    let e = refused(&mut k, &issue("MO-2", d(2026, 7, 11), SPN, "NEW", "1"));
    assert_eq!(maint_refusal(e), (s("MO-2"), "the order is technically complete: no goods movements or confirmations"));
    let e = refused(&mut k, &purchase("PO-S4", d(2026, 7, 11), vec![order_line(10, "602000", "MO-2", "1", "1000")]));
    assert_eq!(maint_refusal(e), (s("MO-2"), "no new purchase orders after technical completion"));
    let v = ok(&mut k, &invoice("PO-S2", 10, d(2026, 7, 12), "1", "15500"));
    assert_eq!(by_account(&v), amounts(&[("220900", "-15500"), ("270200", "15000"), ("602000", "500")]));
    assert_eq!(on_order(&v, "MO-2"), amounts(&[("602000", "500")]));
    assert_eq!(order_bal(&k, "MO-2"), dec("125100"));
}

#[test]
fn maintenance_087_cost_history_per_object() {
    let mut k = maint_kernel();
    entry(&mut k, d(2026, 6, 1), SPN, "NEW", "1", "100000");
    // MO-4: one new set and 5 fitter hours (1,04,000), settled to CC-MACH.
    new_order(&mut k, create("MO-4", "MB", Some("EQ-HBM-01"), d(2026, 7, 1)));
    release(&mut k, Obj::order("MO-4"), d(2026, 7, 1));
    ok(&mut k, &issue("MO-4", d(2026, 7, 2), SPN, "NEW", "1"));
    ok(&mut k, &confirm("MO-4", d(2026, 7, 3), "5"));
    let st = ok(&mut k, &maint_settle("MO-4", d(2026, 7, 31)));
    // Cost centre receiver inside profit centre PC1: no ledger lines.
    assert!(by_account(&st).is_empty());
    assert_eq!(obj_bal(&k, &Obj::cc("CC-MACH")), dec("104000"));
    // MO-5: 2 fitter hours (1,600), not yet settled.
    new_order(&mut k, create("MO-5", "MB", Some("EQ-HBM-01"), d(2026, 8, 1)));
    release(&mut k, Obj::order("MO-5"), d(2026, 8, 1));
    ok(&mut k, &confirm("MO-5", d(2026, 8, 2), "2"));
    // Refurbishment in the workshop is not machine history.
    let mut o = create("MR-9", "MR", Some("P1-WS"), d(2026, 8, 1));
    o.refurbishment = Some(refurb(SPN));
    new_order(&mut k, o);
    let h = object_history(&k.config, &k.state, "EQ-HBM-01");
    let expect: BTreeMap<String, (Decimal, Decimal, Decimal)> =
        [(s("MO-4"), (dec("104000"), dec("104000"), dec("0"))), (s("MO-5"), (dec("1600"), dec("0"), dec("0")))].into_iter().collect();
    assert_eq!(h.orders, expect);
    assert_eq!((h.actual, h.capitalised), (dec("105600"), dec("0")));
    assert!(object_history(&k.config, &k.state, "P1-WS").orders.contains_key("MR-9"));
}
