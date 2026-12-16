//! Plant maintenance tests, part A (the maintenance spec): technical objects, maintenance
//! orders, components, confirmations, completion and settlement. Every amount is worked out by
//! hand in the comments (INR).

mod maintenance_common;

use ledger_kernel::assets::{AssetRequest, Share};
use ledger_kernel::controlling::*;
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use maintenance_common::*;
use rust_decimal::Decimal;

fn cc_rule(cc: &str) -> Vec<MaintRule> {
    vec![MaintRule::full(Receiver::CostCenter(s(cc)))]
}

/// Bearing sets in stock: 5 new at 1,00,000 each, 2 to be repaired at 10,000 each; 100 l oil
/// at 250 per litre; 2 hoist motors at 50,000 each.
fn stocked() -> Kernel {
    let mut k = kernel();
    stock_in(&mut k, "M-SPN-01", "P1#NEW", "5", "500000", d(2026, 4, 1));
    stock_in(&mut k, "M-SPN-01", "P1#REP", "2", "20000", d(2026, 4, 1));
    stock_in(&mut k, "M-OIL", PLANT, "100", "25000", d(2026, 4, 1));
    stock_in(&mut k, "M-MOT", PLANT, "2", "100000", d(2026, 4, 1));
    k
}

/// A released breakdown order on the boring mill at P1-MACH-01 (cost centre CC-MACH).
fn released(k: &mut Kernel, id: &str, date: Date) {
    if k.state.maint.location_on("EQ-HBM-01", date).is_none() {
        ok(k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    }
    create(k, new_order(id, "BREAKDOWN", "EQ-HBM-01", date));
    release(k, id, date);
}

// ---------------------------------------------------------------- A. technical objects

#[test]
fn maintenance_001_002_003_receivers_follow_the_installation() {
    let mut k = kernel();
    // MNT-003: installation is a record without ledger lines.
    let i = ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    assert!(i.lines.is_empty());
    // MNT-001: P1-MACH-01 has no cost centre of its own; its superior P1-MACH gives CC-MACH.
    create(&mut k, new_order("MO-1", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 10)));
    assert_eq!(order_of(&k, "MO-1").rules, cc_rule("CC-MACH"));
    assert_eq!(order_of(&k, "MO-1").master.cost_center.as_deref(), Some("CC-MACH"));
    assert_eq!(order_of(&k, "MO-1").master.profit_center.as_deref(), Some("PC-MFG"));
    assert_eq!(order_of(&k, "MO-1").master.kind, OrderKind::Maintenance);
    // Moved to the assembly bay from 1 July: later orders charge CC-ASSY, MO-1 keeps CC-MACH.
    ok(&mut k, &install("EQ-HBM-01", "P1-ASSY-02", d(2026, 7, 1)));
    create(&mut k, new_order("MO-2", "BREAKDOWN", "EQ-HBM-01", d(2026, 7, 5)));
    assert_eq!(order_of(&k, "MO-2").rules, cc_rule("CC-ASSY"));
    assert_eq!(order_of(&k, "MO-1").rules, cc_rule("CC-MACH"));
    // An order dated before the move still finds the old location.
    assert_eq!(k.state.maint.location_on("EQ-HBM-01", d(2026, 6, 30)), Some("P1-MACH-01"));
    // No history rewrite: a change dated before the latest one is refused.
    assert_eq!(reason(refused(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 6, 1)))), "a later installation change exists");
    // MNT-002: equipment with its own cost centre keeps it wherever it is installed.
    ok(&mut k, &install("EQ-CRANE-3", "P1-UTIL", d(2026, 4, 1)));
    create(&mut k, new_order("MO-3", "BREAKDOWN", "EQ-CRANE-3", d(2026, 7, 5)));
    assert_eq!(order_of(&k, "MO-3").rules, cc_rule("CC-ASSY"));
    // Dismantled equipment without a cost centre of its own has no default receiver.
    ok(&mut k, &mreq(MaintRequest::Dismantle(Dismantle { equipment: s("EQ-HBM-01"), date: d(2026, 8, 1) })));
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(new_order("MO-4", "BREAKDOWN", "EQ-HBM-01", d(2026, 8, 2))))));
    assert_eq!(reason(e), "the technical object has no cost centre");
    // Records are changed by new records, not reversed.
    assert!(matches!(refused(&mut k, &reverse(&i.number, d(2026, 8, 2))), Rejection::ReversalBlocked { .. }));
}

#[test]
fn maintenance_004_object_linked_to_an_asset_of_the_company() {
    let mut k = kernel();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    // The overhaul order takes the asset behind the machine as its receiver.
    let mut o = new_order("MO-OH", "OVERHAUL", "EQ-HBM-01", d(2026, 6, 1));
    o.activity = Activity::Overhaul;
    o.capitalise_reason = Some(s("Spindle rebuild extends life by 5 years"));
    create(&mut k, o);
    assert_eq!(order_of(&k, "MO-OH").rules, vec![MaintRule::full(Receiver::Asset(s("A-1001")))]);
    // An object whose asset is not in the register is refused, as is one of another company.
    let mut bad = k.config.maint.objects.get("EQ-GAUGE-1").cloned().unwrap_or_default();
    bad.asset = Some(s("A-9999"));
    k.config.maint.objects.insert(s("EQ-BAD"), bad.clone());
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(new_order("MO-B", "BREAKDOWN", "EQ-BAD", d(2026, 6, 1))))));
    assert_eq!(reason(e), "the asset of the technical object is not in the asset register");
    bad.asset = None;
    bad.company = Some(s("OTHER"));
    k.config.maint.objects.insert(s("EQ-BAD"), bad);
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(new_order("MO-B", "BREAKDOWN", "EQ-BAD", d(2026, 6, 1))))));
    assert_eq!(reason(e), "the technical object belongs to another company");
}

#[test]
fn maintenance_005_serialised_spare_issued_from_stock() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-CRANE-3", "P1-ASSY-02", d(2026, 4, 1)));
    create(&mut k, new_order("MO-5", "BREAKDOWN", "EQ-CRANE-3", d(2026, 6, 1)));
    release(&mut k, "MO-5", d(2026, 6, 1));
    let mv = |qty: &str, ret: bool| {
        let m = ComponentMove {
            order: s("MO-5"),
            date: d(2026, 6, 2),
            material: s("M-MOT"),
            plant: s(PLANT),
            quantity: dec(qty),
            equipment: Some(s("EQ-MOT-7")),
        };
        mreq(if ret { MaintRequest::Return(m) } else { MaintRequest::Issue(m) })
    };
    assert_eq!(reason(refused(&mut k, &mv("2", false))), "a serialised spare moves one at a time");
    // Motor SN-7 at its moving price 50,000: Dr consumption (MO-5) / Cr stock.
    let i = ok(&mut k, &mv("1", false));
    assert_eq!(by_account(&i), amounts(&[("510900", "50000"), ("441400", "-50000")]));
    assert_eq!(k.state.maint.serials.get("EQ-MOT-7").map(String::as_str), Some("MO-5"));
    assert_eq!(obj_bal(&k, &Obj::order("MO-5")), dec("50000"));
    assert_eq!(reason(refused(&mut k, &mv("1", false))), "the serialised spare is not in stock");
    // Returned unused: back in stock at the current price, the order is relieved.
    ok(&mut k, &mv("1", true));
    assert!(!k.state.maint.serials.contains_key("EQ-MOT-7"));
    assert_eq!(obj_bal(&k, &Obj::order("MO-5")), zero());
}

// ---------------------------------------------------------------- B. orders

#[test]
fn maintenance_010_011_order_types_and_activity() {
    let mut k = kernel();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    // Breakdown: cost centre of the machine.
    create(&mut k, new_order("MO-BD", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1)));
    assert_eq!(order_of(&k, "MO-BD").kind, MaintKind::Breakdown);
    assert_eq!(order_of(&k, "MO-BD").rules, cc_rule("CC-MACH"));
    // Calibration of the bore gauge: the quality cost centre.
    create(&mut k, new_order("MO-CAL", "CALIBRATION", "EQ-GAUGE-1", d(2026, 6, 1)));
    assert_eq!(order_of(&k, "MO-CAL").rules, cc_rule("CC-QC"));
    // Refurbishment: the refurbished stock of the spare.
    let mut r = new_order("MO-RF", "REFURB", "EQ-HBM-01", d(2026, 6, 1));
    r.object = None;
    r.activity = Activity::Refurbishment;
    r.refurbishment = Some(Refurbishment { material: s("M-SPN-01"), plant: s(PLANT), issue_type: s("REP"), receipt_type: s("REF") });
    create(&mut k, r);
    assert_eq!(order_of(&k, "MO-RF").rules, vec![MaintRule::full(Receiver::Material { material: s("M-SPN-01"), plant: s("P1#REF") })]);
    // Overhaul: only with the activity overhaul or improvement.
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(new_order("MO-X", "OVERHAUL", "EQ-HBM-01", d(2026, 6, 1))))));
    assert_eq!(reason(e), "an overhaul order needs the activity overhaul or improvement");
    // MNT-011: a routine repair cannot be capitalised, whatever its rule says.
    let mut c = new_order("MO-Y", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    c.settlement = vec![MaintRule::full(Receiver::Asset(s("A-1001")))];
    c.capitalise_reason = Some(s("x"));
    assert_eq!(reason(refused(&mut k, &mreq(MaintRequest::Order(Box::new(c))))), "only overhaul and improvement orders are capitalised");
    // Order numbers are unique.
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(new_order("MO-BD", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1))))));
    assert_eq!(reason(e), "the order number exists");
}

#[test]
fn maintenance_012_release_needs_a_complete_rule() {
    let mut k = kernel();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    let mut o = new_order("MO-H", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    o.settlement = vec![MaintRule { share: SettleShare::Percent(dec("50")), ..MaintRule::full(Receiver::CostCenter(s("CC-MACH"))) }];
    create(&mut k, o);
    assert_eq!(reason(refused(&mut k, &status("MO-H", d(2026, 6, 1), StatusAction::Release))), "the settlement rule is incomplete: release refused");
    // The derived rule (100 % CC-MACH) releases.
    create(&mut k, new_order("MO-F", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1)));
    release(&mut k, "MO-F", d(2026, 6, 1));
    assert_eq!(k.state.controlling.status_of(&Obj::order("MO-F")).status, Status::Released);
}

#[test]
fn maintenance_013_080_status_gates_and_technical_completion() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    create(&mut k, new_order("MO-1", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1)));
    // Created: no actual costs, no purchase orders.
    assert!(matches!(
        refused(&mut k, &issue("MO-1", d(2026, 6, 2), "M-SPN-01", "P1#NEW", "1")),
        Rejection::Controlling(ControllingRejection::StatusForbids { .. })
    ));
    assert_eq!(
        reason(refused(&mut k, &po("PO-1", d(2026, 6, 2), vec![service_line(10, "MO-1", "1", "15000")]))),
        "the maintenance order is not released"
    );
    release(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &issue("MO-1", d(2026, 6, 2), "M-SPN-01", "P1#NEW", "1"));
    ok(&mut k, &po("PO-1", d(2026, 6, 2), vec![service_line(10, "MO-1", "1", "15000")]));
    ok(&mut k, &status("MO-1", d(2026, 6, 20), StatusAction::TechnicallyComplete));
    // Technically complete: no goods movements, confirmations or new purchase orders ...
    let gate = "the order is technically complete: no goods movements or confirmations";
    assert_eq!(reason(refused(&mut k, &issue("MO-1", d(2026, 6, 21), "M-SPN-01", "P1#NEW", "1"))), gate);
    assert_eq!(reason(refused(&mut k, &confirm("MO-1", d(2026, 6, 21), "CC-MAINT", "2", false))), gate);
    assert_eq!(
        reason(refused(&mut k, &po("PO-2", d(2026, 6, 21), vec![service_line(10, "MO-1", "1", "5000")]))),
        "no new purchase orders after technical completion"
    );
    // ... but the service of the earlier purchase order is still accepted and invoiced
    // (MNT-080): Dr services 15,000 (MO-1) / Cr GR/IR; invoice 15,000 clears GR/IR.
    let r = ok(&mut k, &gr(d(2026, 6, 22), "PO-1", 10, "1"));
    assert_eq!(by_account(&r), amounts(&[("531200", "15000"), ("270200", "-15000")]));
    ok(&mut k, &iv(d(2026, 6, 25), "PO-1", 10, "1", "15000"));
    // Actual 1,00,000 + 15,000.
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), dec("115000"));
}

#[test]
fn maintenance_014_056_sub_order_settles_to_its_superior_first() {
    let mut k = kernel();
    released(&mut k, "MO-10", d(2026, 6, 1));
    let mut sub = new_order("MO-11", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    sub.superior = Some(s("MO-10"));
    create(&mut k, sub);
    assert_eq!(order_of(&k, "MO-11").rules, vec![MaintRule::full(Receiver::Order(s("MO-10")))]);
    release(&mut k, "MO-11", d(2026, 6, 1));
    // Electrical trade's cost 10,000 on the sub-order, mechanical 4,000 on the main order.
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "10000", Some("MO-11")), ("111400", "-10000", None)]));
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "4000", Some("MO-10")), ("111400", "-4000", None)]));
    // MNT-056: the superior order waits for its sub-order.
    assert_eq!(reason(refused(&mut k, &msettle("MO-10", d(2026, 6, 30), false))), "the sub-order is settled first");
    // Sub-order to superior: cost accounting only (no ledger lines).
    let s1 = ok(&mut k, &msettle("MO-11", d(2026, 6, 30), false));
    assert!(s1.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::order("MO-10")), amounts(&[("600500", "4000"), ("993300", "10000")]));
    // Superior to the cost centre: 14,000.
    ok(&mut k, &msettle("MO-10", d(2026, 6, 30), false));
    assert_eq!(obj_bal(&k, &Obj::order("MO-10")), zero());
    assert_eq!(obj_bal(&k, &Obj::order("MO-11")), zero());
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "14000")]));
}

#[test]
fn maintenance_016_no_customer_receiver() {
    let mut k = kernel();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    let mut o = new_order("MO-C", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    o.settlement = vec![MaintRule::full(Receiver::Market([(s("customer"), s("C-1"))].into_iter().collect()))];
    let e = refused(&mut k, &mreq(MaintRequest::Order(Box::new(o))));
    assert_eq!(reason(e), "a maintenance order is not settled to a customer or profitability segment");
}

// ---------------------------------------------------------------- C. planned costs

#[test]
fn maintenance_020_021_planned_and_estimated_costs() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    let mut o = new_order("MO-20", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    // Task list: 6 fitter hours x 800 = 4,800; 20 l oil x 250 = 5,000.
    o.task_list = Some(s("TL-HBM-Q"));
    // Plus 2 new bearing sets x 1,00,000 = 2,00,000; outside service 15,000; external
    // operation (re-grinding by a vendor) 8,000.
    o.components = vec![Component { material: s("M-SPN-01"), plant: s("P1#NEW"), quantity: dec("2") }];
    o.services = vec![
        Service { text: s("Alignment by vendor"), amount: dec("15000"), material: false, operation: false },
        Service { text: s("Re-grinding (external operation)"), amount: dec("8000"), material: false, operation: true },
    ];
    // MNT-021: estimate before detailed planning.
    o.estimated = [(ValueCategory::Labour, dec("5000")), (ValueCategory::Material, dec("200000"))].into_iter().collect();
    create(&mut k, o);
    let mo = order_of(&k, "MO-20");
    assert_eq!(
        mo.planned,
        [(ValueCategory::Labour, dec("4800")), (ValueCategory::Material, dec("205000")), (ValueCategory::Service, dec("23000"))]
            .into_iter()
            .collect()
    );
    let r = cost_report(&k.config, &k.state, "MO-20").unwrap_or_default();
    assert_eq!(r.estimated.get(&ValueCategory::Material).copied(), Some(dec("200000")));
    assert_eq!(r.planned.get(&ValueCategory::Labour).copied(), Some(dec("4800")));
    assert!(r.actual.is_empty());
}

// ---------------------------------------------------------------- D. actual costs

#[test]
fn maintenance_030_031_issue_and_return_of_spares() {
    let mut k = stocked();
    released(&mut k, "MO-1", d(2026, 6, 1));
    // Issue of 2 new bearing sets at 1,00,000: Dr consumption 2,00,000 (MO-1) / Cr stock.
    let i = ok(&mut k, &issue("MO-1", d(2026, 6, 10), "M-SPN-01", "P1#NEW", "2"));
    assert_eq!(by_account(&i), amounts(&[("510900", "200000"), ("441400", "-200000")]));
    assert!(i.lines.iter().filter(|l| l.account == "510900").all(|l| l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("MO-1")));
    assert_eq!(obj_values(&k, &Obj::order("MO-1")), amounts(&[("510900", "200000")]));
    // Never more back than was issued to this order.
    assert_eq!(reason(refused(&mut k, &ret("MO-1", d(2026, 6, 11), "M-SPN-01", "P1#NEW", "3"))), "more is returned than was issued to the order");
    // One unused set returned at the current price 1,00,000.
    let r = ok(&mut k, &ret("MO-1", d(2026, 6, 11), "M-SPN-01", "P1#NEW", "1"));
    assert_eq!(by_account(&r), amounts(&[("510900", "-100000"), ("441400", "100000")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), dec("100000"));
    assert_eq!(k.state.maint.issued_of("MO-1", "M-SPN-01"), dec("1"));
    assert_eq!(stock(&k, "M-SPN-01", "P1#NEW"), (dec("4"), dec("400000")));
}

#[test]
fn maintenance_035_036_confirmation_and_its_cancellation() {
    let mut k = kernel();
    released(&mut k, "MO-1", d(2026, 6, 1));
    // 12 fitter hours x 800 = 9,600: MO-1 debit, CC-MAINT credit; same profit centre, so no
    // ledger lines.
    let c = ok(&mut k, &confirm("MO-1", d(2026, 6, 10), "CC-MAINT", "12", false));
    assert!(c.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::order("MO-1")), amounts(&[("943000", "9600")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MAINT")), amounts(&[("943000", "-9600")]));
    assert_eq!(k.state.maint.hours.get("MO-1").copied(), Some(dec("12")));
    // Utility fitters (profit centre PC-UTL), 2 h x 700 = 1,400: reconciliation lines.
    let u = ok(&mut k, &confirm("MO-1", d(2026, 6, 10), "CC-UTIL", "2", false));
    assert_eq!(u.lines.iter().filter(|l| l.account == "972400").map(|l| l.local.abs()).sum::<Decimal>(), dec("2800"));
    // MNT-036: cancellation mirrors cost and hours.
    ok(&mut k, &reverse(&u.number, d(2026, 6, 11)));
    ok(&mut k, &reverse(&c.number, d(2026, 6, 11)));
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), zero());
    assert!(!k.state.maint.hours.contains_key("MO-1"));
    // Not after the order is closed.
    let c2 = ok(&mut k, &confirm("MO-1", d(2026, 6, 12), "CC-MAINT", "1", false));
    ok(&mut k, &msettle("MO-1", d(2026, 6, 30), true));
    ok(&mut k, &status("MO-1", d(2026, 6, 30), StatusAction::Close));
    assert!(matches!(refused(&mut k, &reverse(&c2.number, d(2026, 6, 30))), Rejection::Controlling(ControllingRejection::StatusForbids { .. })));
}

#[test]
fn maintenance_037_038_final_confirmation_with_components() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    let mut o = new_order("MO-Q", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    o.task_list = Some(s("TL-HBM-Q"));
    create(&mut k, o);
    release(&mut k, "MO-Q", d(2026, 6, 1));
    // Reserved oil: 20 l x 250 = 5,000.
    assert_eq!(commitment(&k.config, &k.state, "MO-Q"), dec("5000"));
    // Final confirmation: 6 h x 800 = 4,800 and 18 l oil x 250 = 4,500 reported used.
    let mut c = Confirm {
        order: s("MO-Q"),
        date: d(2026, 6, 15),
        cost_center: s("CC-MAINT"),
        activity: s("FIT"),
        hours: dec("6"),
        final_confirmation: true,
        components: vec![UsedComponent { material: s("M-OIL"), plant: s(PLANT), quantity: dec("18") }],
    };
    let doc = ok(&mut k, &mreq(MaintRequest::Confirm(Box::new(c.clone()))));
    assert_eq!(by_account(&doc), amounts(&[("510900", "4500"), ("441400", "-4500")]));
    assert_eq!(obj_values(&k, &Obj::order("MO-Q")), amounts(&[("510900", "4500"), ("943000", "4800")]));
    // The order is technically complete; the 2 l still reserved are no commitment any more.
    assert_eq!(k.state.controlling.status_of(&Obj::order("MO-Q")).status, Status::TechnicallyComplete);
    assert_eq!(commitment(&k.config, &k.state, "MO-Q"), zero());
    c.final_confirmation = false;
    assert_eq!(
        reason(refused(&mut k, &mreq(MaintRequest::Confirm(Box::new(c))))),
        "the order is technically complete: no goods movements or confirmations"
    );
}

#[test]
fn maintenance_039_direct_charge_by_journal() {
    let mut k = kernel();
    released(&mut k, "MO-1", d(2026, 6, 1));
    // A small purchase paid in cash charged straight to the order.
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "5000", Some("MO-1")), ("111400", "-5000", None)]));
    assert_eq!(obj_values(&k, &Obj::order("MO-1")), amounts(&[("600500", "5000")]));
    ok(&mut k, &msettle("MO-1", d(2026, 6, 30), true));
    ok(&mut k, &status("MO-1", d(2026, 6, 30), StatusAction::Close));
    let e = refused(&mut k, &journal(d(2026, 7, 5), vec![("600500", "100", Some("MO-1")), ("111400", "-100", None)]));
    assert!(matches!(e, Rejection::Controlling(ControllingRejection::StatusForbids { .. })));
}

#[test]
fn maintenance_040_overhead_on_maintenance_orders() {
    let mut k = stocked();
    released(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &issue("MO-1", d(2026, 6, 10), "M-SPN-01", "P1#NEW", "1"));
    // Overhead sheet CS-maintenance: 10 % on material 1,00,000 = 10,000, credit CC-OH.
    ok(&mut k, &Request::Controlling(ControllingRequest::Overhead(OverheadRun { object: Obj::order("MO-1"), date: d(2026, 6, 30) })));
    assert_eq!(obj_values(&k, &Obj::order("MO-1")), amounts(&[("510900", "100000"), ("941000", "10000")]));
    assert_eq!(obj_values(&k, &Obj::cc("CC-OH")), amounts(&[("941000", "-10000")]));
}

#[test]
fn maintenance_041_calibration_order() {
    let mut k = kernel();
    create(&mut k, new_order("MO-CAL", "CALIBRATION", "EQ-GAUGE-1", d(2026, 6, 1)));
    release(&mut k, "MO-CAL", d(2026, 6, 1));
    // 3 calibration hours x 1,000 = 3,000; outside calibration certificate 2,000.
    let mut c = Confirm {
        order: s("MO-CAL"),
        date: d(2026, 6, 5),
        cost_center: s("CC-QC"),
        activity: s("CAL"),
        hours: dec("3"),
        final_confirmation: false,
        components: vec![],
    };
    ok(&mut k, &mreq(MaintRequest::Confirm(Box::new(c.clone()))));
    ok(&mut k, &journal(d(2026, 6, 5), vec![("531200", "2000", Some("MO-CAL")), ("111400", "-2000", None)]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-CAL")), dec("5000"));
    // Settled to the quality cost centre (appraisal cost): 5,000.
    ok(&mut k, &msettle("MO-CAL", d(2026, 6, 30), true));
    assert_eq!(obj_values(&k, &Obj::cc("CC-QC")), amounts(&[("993300", "5000"), ("943000", "-3000")]));
    c.hours = Decimal::ZERO;
    assert!(matches!(refused(&mut k, &mreq(MaintRequest::Confirm(Box::new(c)))), Rejection::NotPositive(_)));
}

// ---------------------------------------------------------------- E. settlement

#[test]
fn maintenance_050_periodic_settlement_to_the_cost_centre() {
    let mut k = stocked();
    released(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &issue("MO-1", d(2026, 6, 10), "M-SPN-01", "P1#NEW", "1"));
    // Same profit centre: cost accounting only, 1,00,000 to CC-MACH.
    let s1 = ok(&mut k, &msettle("MO-1", d(2026, 6, 30), false));
    assert!(s1.lines.is_empty());
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "100000")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), zero());
    // A receiver in another profit centre: reconciliation lines of 50,000 each way.
    let mut o = new_order("MO-U", "BREAKDOWN", "EQ-HBM-01", d(2026, 7, 1));
    o.settlement = cc_rule("CC-UTIL");
    create(&mut k, o);
    release(&mut k, "MO-U", d(2026, 7, 1));
    ok(&mut k, &journal(d(2026, 7, 5), vec![("600500", "50000", Some("MO-U")), ("111400", "-50000", None)]));
    let s2 = ok(&mut k, &msettle("MO-U", d(2026, 7, 31), false));
    assert_eq!(s2.lines.iter().filter(|l| l.account == "972400").map(|l| l.local.abs()).sum::<Decimal>(), dec("100000"));
    assert_eq!(obj_values(&k, &Obj::cc("CC-UTIL")), amounts(&[("993300", "50000")]));
}

#[test]
fn maintenance_051_settlement_to_a_ledger_account() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    // Insured breakdown: the cost is a claim on the insurer.
    let mut o = new_order("MO-INS", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    o.settlement = vec![MaintRule::full(Receiver::Account(s("257600")))];
    create(&mut k, o);
    release(&mut k, "MO-INS", d(2026, 6, 1));
    ok(&mut k, &issue("MO-INS", d(2026, 6, 10), "M-SPN-01", "P1#NEW", "1"));
    let s1 = ok(&mut k, &msettle("MO-INS", d(2026, 6, 30), true));
    assert_eq!(by_account(&s1), amounts(&[("257600", "100000"), ("736600", "-100000")]));
    assert_eq!(bal(&k, "257600"), dec("100000"));
    assert_eq!(obj_bal(&k, &Obj::order("MO-INS")), zero());
}

fn overhaul(k: &mut Kernel, id: &str, rules: Vec<MaintRule>) {
    if k.state.maint.location_on("EQ-HBM-01", d(2026, 6, 1)).is_none() {
        ok(k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    }
    let mut o = new_order(id, "OVERHAUL", "EQ-HBM-01", d(2026, 6, 1));
    o.activity = Activity::Overhaul;
    o.settlement = rules;
    o.capitalise_reason = Some(s("Major overhaul: Ind AS 16 component, next overhaul in 5 years"));
    create(k, o);
    release(k, id, d(2026, 6, 1));
}

#[test]
fn maintenance_052_059_capital_order_settled_to_the_asset() {
    let mut k = stocked();
    ok(&mut k, &install("EQ-HBM-01", "P1-MACH-01", d(2026, 4, 1)));
    // MNT-059: no asset receiver without the documented reason.
    let mut o = new_order("MO-NR", "OVERHAUL", "EQ-HBM-01", d(2026, 6, 1));
    o.activity = Activity::Improvement;
    assert_eq!(reason(refused(&mut k, &mreq(MaintRequest::Order(Box::new(o))))), "an asset receiver needs the reason for capitalisation");
    overhaul(&mut k, "MO-IMP", vec![MaintRule::full(Receiver::Asset(s("A-1001-1")))]);
    ok(&mut k, &issue("MO-IMP", d(2026, 9, 10), "M-SPN-01", "P1#NEW", "1"));
    // Dr plant and machinery 1,00,000 (A-1001-1) / Cr settlement of orders 1,00,000 (MO-IMP).
    let s1 = ok(&mut k, &msettle("MO-IMP", d(2026, 9, 30), true));
    assert_eq!(by_account(&s1), amounts(&[("140710", "100000"), ("736600", "-100000")]));
    assert_eq!(book(&k, "A-1001-1").0, dec("100000"));
    let rec = s1.maint.as_deref().map(|r| r.events.clone()).unwrap_or_default();
    assert!(rec.iter().any(|e| matches!(e, MaintEvent::Capitalised { asset, amount, reason, .. }
        if asset == "A-1001-1" && *amount == dec("100000") && reason.starts_with("Major overhaul"))));
    assert_eq!(obj_bal(&k, &Obj::order("MO-IMP")), zero());
}

#[test]
fn maintenance_053_054_057_overhaul_split_and_derecognition() {
    let mut k = stocked();
    // Previous overhaul component: cost 4,00,000, accumulated depreciation 3,20,000.
    acquire(&mut k, "A-1001-2", d(2026, 4, 1), "400000", Some("320000"));
    let caps = [s("510900"), s("531200")].into_iter().collect();
    overhaul(
        &mut k,
        "MO-9",
        vec![MaintRule { elements: caps, ..MaintRule::full(Receiver::Asset(s("A-1001-1"))) }, MaintRule::full(Receiver::CostCenter(s("CC-MACH")))],
    );
    // Materials 5 x 1,00,000 = 5,00,000; outside work 3,00,000; own labour 125 h x 800 =
    // 1,00,000: actual 9,00,000.
    ok(&mut k, &issue("MO-9", d(2026, 9, 5), "M-SPN-01", "P1#NEW", "5"));
    ok(&mut k, &journal(d(2026, 9, 6), vec![("531200", "300000", Some("MO-9")), ("111400", "-300000", None)]));
    ok(&mut k, &confirm("MO-9", d(2026, 9, 7), "CC-MAINT", "125", false));
    assert_eq!(obj_bal(&k, &Obj::order("MO-9")), dec("900000"));
    let req = mreq(MaintRequest::Settle(MaintSettle {
        order: s("MO-9"),
        date: d(2026, 9, 30),
        full: true,
        derecognise: Some(Derecognise { asset: s("A-1001-2"), share: Share::Full }),
    }));
    let s1 = ok(&mut k, &req);
    // New component Dr 8,00,000; old component out: Dr accumulated depreciation 3,20,000,
    // Dr loss 80,000, Cr cost 4,00,000; MO-9 Cr 8,00,000 (ledger) and 1,00,000 to CC-MACH.
    assert_eq!(by_account(&s1), amounts(&[("140710", "400000"), ("141400", "320000"), ("841200", "80000"), ("736600", "-800000")]));
    assert_eq!(book(&k, "A-1001-1"), (dec("800000"), zero()));
    assert_eq!(book(&k, "A-1001-2"), (zero(), zero()));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "100000")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-9")), zero());
    // MNT-057: the reversal undoes all three together.
    ok(&mut k, &reverse(&s1.number, d(2026, 9, 30)));
    assert_eq!(book(&k, "A-1001-1"), (zero(), zero()));
    assert_eq!(book(&k, "A-1001-2"), (dec("400000"), dec("-320000")));
    assert_eq!(obj_bal(&k, &Obj::order("MO-9")), dec("900000"));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-MACH")), zero());
    // Only a capitalised overhaul derecognises.
    released(&mut k, "MO-R", d(2026, 9, 1));
    ok(&mut k, &issue("MO-R", d(2026, 9, 5), "M-OIL", PLANT, "1"));
    let bad = mreq(MaintRequest::Settle(MaintSettle {
        order: s("MO-R"),
        date: d(2026, 9, 30),
        full: true,
        derecognise: Some(Derecognise { asset: s("A-1001-2"), share: Share::Full }),
    }));
    assert_eq!(reason(refused(&mut k, &bad)), "only a capitalised overhaul derecognises a replaced component");
}

#[test]
fn maintenance_054_second_periodic_settlement_takes_only_the_remainder() {
    let mut k = stocked();
    let caps = [s("510900"), s("531200")].into_iter().collect();
    overhaul(
        &mut k,
        "MO-S",
        vec![MaintRule { elements: caps, ..MaintRule::full(Receiver::Asset(s("A-1001-1"))) }, MaintRule::full(Receiver::CostCenter(s("CC-MACH")))],
    );
    // August: 2 sets 2,00,000 (to the component) and 50 h x 800 = 40,000 own labour (the rest,
    // to CC-MACH).
    ok(&mut k, &issue("MO-S", d(2026, 8, 5), "M-SPN-01", "P1#NEW", "2"));
    ok(&mut k, &confirm("MO-S", d(2026, 8, 6), "CC-MAINT", "50", false));
    let a = ok(&mut k, &msettle("MO-S", d(2026, 8, 31), false));
    assert_eq!(by_account(&a), amounts(&[("140710", "200000"), ("736600", "-200000")]));
    assert_eq!(book(&k, "A-1001-1"), (dec("200000"), zero()));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "40000")]));
    // September: 1 set 1,00,000 more. The element line has settled 2,00,000 of its 3,00,000
    // debit, so it takes 1,00,000; nothing is left for CC-MACH.
    ok(&mut k, &issue("MO-S", d(2026, 9, 5), "M-SPN-01", "P1#NEW", "1"));
    let b = ok(&mut k, &msettle("MO-S", d(2026, 9, 30), true));
    assert_eq!(by_account(&b), amounts(&[("140710", "100000"), ("736600", "-100000")]));
    assert_eq!(book(&k, "A-1001-1"), (dec("300000"), zero()));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "40000")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-S")), zero());
    // The cost report: 3,40,000 settled in two runs, nothing left.
    let rep = cost_report(&k.config, &k.state, "MO-S").unwrap_or_default();
    assert_eq!((rep.settled, rep.balance), (dec("340000"), zero()));
    assert_eq!(rep.actual.values().copied().sum::<Decimal>(), dec("340000"));
    // October: a late outside-work invoice of 50,000 after the full settlement is settled on
    // its own: 50,000 to the component.
    ok(&mut k, &journal(d(2026, 10, 3), vec![("531200", "50000", Some("MO-S")), ("111400", "-50000", None)]));
    let c = ok(&mut k, &msettle("MO-S", d(2026, 10, 31), true));
    assert_eq!(by_account(&c), amounts(&[("140710", "50000"), ("736600", "-50000")]));
    assert_eq!(book(&k, "A-1001-1"), (dec("350000"), zero()));
    assert_eq!(obj_bal(&k, &Obj::order("MO-S")), zero());
    // Reversing the October settlement gives the 50,000 back to the element line.
    ok(&mut k, &reverse(&c.number, d(2026, 10, 31)));
    assert_eq!(book(&k, "A-1001-1"), (dec("300000"), zero()));
    let c2 = ok(&mut k, &msettle("MO-S", d(2026, 10, 31), true));
    assert_eq!(by_account(&c2), amounts(&[("140710", "50000"), ("736600", "-50000")]));
}

#[test]
fn maintenance_052_asset_receiver_with_an_automatic_only_settlement_account() {
    let mut k = stocked();
    if let Some(a) = k.config.accounts.get_mut("736600") {
        a.automatic_only = true;
    }
    overhaul(&mut k, "MO-AU", vec![MaintRule::full(Receiver::Asset(s("A-1001-1")))]);
    // 1 set 1,00,000 capitalised; the settlement credit stays on the automatic account.
    ok(&mut k, &issue("MO-AU", d(2026, 8, 5), "M-SPN-01", "P1#NEW", "1"));
    let a = ok(&mut k, &msettle("MO-AU", d(2026, 8, 31), true));
    assert_eq!(by_account(&a), amounts(&[("140710", "100000"), ("736600", "-100000")]));
    assert_eq!(book(&k, "A-1001-1"), (dec("100000"), zero()));
}

#[test]
fn maintenance_037_components_totalled_per_material_across_the_confirmation() {
    let mut k = stocked();
    released(&mut k, "MO-C", d(2026, 6, 1));
    let conf = |a: &str, b: &str| {
        mreq(MaintRequest::Confirm(Box::new(Confirm {
            order: s("MO-C"),
            date: d(2026, 6, 15),
            cost_center: s("CC-MAINT"),
            activity: s("FIT"),
            hours: dec("1"),
            final_confirmation: false,
            components: vec![
                UsedComponent { material: s("M-OIL"), plant: s(PLANT), quantity: dec(a) },
                UsedComponent { material: s("M-OIL"), plant: s(PLANT), quantity: dec(b) },
            ],
        })))
    };
    // 60 l + 50 l = 110 l against 100 l in stock: refused although each line alone fits.
    assert!(matches!(refused(&mut k, &conf("60", "50")), Rejection::InsufficientStock { .. }));
    assert_eq!(stock(&k, "M-OIL", PLANT), (dec("100"), dec("25000")));
    // 60 l + 40 l = 100 l x 250 = 25,000 in one movement; the stock is empty, not negative.
    let doc = ok(&mut k, &conf("60", "40"));
    assert_eq!(by_account(&doc), amounts(&[("510900", "25000"), ("441400", "-25000")]));
    assert_eq!(stock(&k, "M-OIL", PLANT), (zero(), zero()));
}

#[test]
fn maintenance_055_overhaul_through_construction_in_progress() {
    let mut k = stocked();
    overhaul(&mut k, "MO-W", vec![MaintRule::full(Receiver::Asset(s("CWIP-9")))]);
    // August: 2 sets 2,00,000 settled to construction in progress (no depreciation).
    ok(&mut k, &issue("MO-W", d(2026, 8, 5), "M-SPN-01", "P1#NEW", "2"));
    let a = ok(&mut k, &msettle("MO-W", d(2026, 8, 31), false));
    assert_eq!(by_account(&a), amounts(&[("148400", "200000"), ("736600", "-200000")]));
    // September: 1 set 1,00,000 more.
    ok(&mut k, &issue("MO-W", d(2026, 9, 5), "M-SPN-01", "P1#NEW", "1"));
    ok(&mut k, &msettle("MO-W", d(2026, 9, 30), true));
    assert_eq!(book(&k, "CWIP-9").0, dec("300000"));
    // At completion the register settles construction in progress to the component.
    let fin = ok(
        &mut k,
        &Request::Asset(AssetRequest::Settlement(ledger_kernel::assets::Settlement {
            cwip: s("CWIP-9"),
            date: d(2026, 9, 30),
            value_date: None,
            lines: vec![],
            rules: vec![ledger_kernel::assets::SettleRule {
                receiver: ledger_kernel::assets::Receiver::Asset(s("A-1001-1")),
                pct: Some(dec("100")),
                equivalence: None,
                amount: None,
            }],
            text: s("Overhaul complete"),
        })),
    );
    assert_eq!(by_account(&fin), amounts(&[("140710", "300000"), ("148400", "-300000")]));
    assert_eq!(book(&k, "A-1001-1").0, dec("300000"));
}

#[test]
fn maintenance_057_latest_first_and_period_lock() {
    let mut k = kernel();
    released(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "1000", Some("MO-1")), ("111400", "-1000", None)]));
    let jun = ok(&mut k, &msettle("MO-1", d(2026, 6, 30), false));
    ok(&mut k, &journal(d(2026, 7, 5), vec![("600500", "2000", Some("MO-1")), ("111400", "-2000", None)]));
    let jul = ok(&mut k, &msettle("MO-1", d(2026, 7, 31), false));
    assert!(matches!(refused(&mut k, &reverse(&jun.number, d(2026, 7, 31))), Rejection::Controlling(ControllingRejection::NotLatest(_))));
    ok(&mut k, &reverse(&jul.number, d(2026, 7, 31)));
    ok(&mut k, &reverse(&jun.number, d(2026, 7, 31)));
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), dec("3000"));
    // Settlement locked in July (period 4).
    k.config.controlling.period_locks.push(PeriodLock { fiscal_year: 2026, period: 4, kinds: [ControllingKind::Settlement].into_iter().collect() });
    assert!(matches!(refused(&mut k, &msettle("MO-1", d(2026, 7, 31), false)), Rejection::Controlling(ControllingRejection::PeriodLocked { .. })));
}

#[test]
fn maintenance_058_081_082_full_settlement_close_and_reopen() {
    let mut k = kernel();
    released(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "7000", Some("MO-1")), ("111400", "-7000", None)]));
    ok(&mut k, &po("PO-7", d(2026, 6, 6), vec![service_line(10, "MO-1", "1", "3000")]));
    ok(&mut k, &status("MO-1", d(2026, 6, 20), StatusAction::TechnicallyComplete));
    // MNT-081: not closed with a balance, nor with an open purchase-order commitment.
    assert!(matches!(
        refused(&mut k, &status("MO-1", d(2026, 6, 30), StatusAction::Close)),
        Rejection::Controlling(ControllingRejection::BalanceNotZero(_))
    ));
    // MNT-058: full settlement at technical completion: 7,000 to CC-MACH.
    ok(&mut k, &msettle("MO-1", d(2026, 6, 30), true));
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), zero());
    assert_eq!(reason(refused(&mut k, &status("MO-1", d(2026, 6, 30), StatusAction::Close))), "the order still has open purchase-order commitments");
    // The service arrives (3,000), is settled, then the order closes.
    ok(&mut k, &gr(d(2026, 7, 2), "PO-7", 10, "1"));
    ok(&mut k, &msettle("MO-1", d(2026, 7, 31), true));
    ok(&mut k, &status("MO-1", d(2026, 7, 31), StatusAction::Close));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "10000")]));
    // MNT-082: a late invoice above the receipt (3,200): reopen, post, settle 200, close again.
    let late = iv(d(2026, 8, 3), "PO-7", 10, "1", "3200");
    assert!(matches!(refused(&mut k, &late), Rejection::Controlling(ControllingRejection::StatusForbids { .. })));
    ok(&mut k, &status("MO-1", d(2026, 8, 3), StatusAction::RevokeClose));
    ok(&mut k, &late);
    assert_eq!(obj_bal(&k, &Obj::order("MO-1")), dec("200"));
    ok(&mut k, &msettle("MO-1", d(2026, 8, 31), true));
    ok(&mut k, &status("MO-1", d(2026, 8, 31), StatusAction::Close));
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "10200")]));
}

#[test]
fn maintenance_083_collective_settlement_run() {
    let mut k = kernel();
    released(&mut k, "MO-A", d(2026, 6, 1));
    released(&mut k, "MO-B", d(2026, 6, 1));
    let mut sub = new_order("MO-C", "BREAKDOWN", "EQ-HBM-01", d(2026, 6, 1));
    sub.superior = Some(s("MO-A"));
    create(&mut k, sub);
    release(&mut k, "MO-C", d(2026, 6, 1));
    // MO-A 1,000, MO-C (sub-order of MO-A) 500, MO-B nothing.
    ok(&mut k, &journal(d(2026, 6, 5), vec![("600500", "1000", Some("MO-A")), ("600500", "500", Some("MO-C")), ("111400", "-1500", None)]));
    let run = ok(&mut k, &mreq(MaintRequest::SettleRun(SettleRun { date: d(2026, 6, 30) })));
    // One document: MO-C to MO-A first, then MO-A's 1,500 to CC-MACH; MO-B skipped.
    let settled: Vec<Obj> = run
        .controlling
        .as_deref()
        .map(|r| r.events.iter().filter_map(|e| if let ControllingEvent::Settled { object, .. } = e { Some(object.clone()) } else { None }).collect())
        .unwrap_or_default();
    assert_eq!(settled, vec![Obj::order("MO-C"), Obj::order("MO-A")]);
    assert_eq!(obj_values(&k, &Obj::cc("CC-MACH")), amounts(&[("993300", "1500")]));
    for o in ["MO-A", "MO-B", "MO-C"] {
        assert_eq!(obj_bal(&k, &Obj::order(o)), zero());
    }
    // Nothing left: the next run has nothing to post.
    assert!(matches!(
        refused(&mut k, &mreq(MaintRequest::SettleRun(SettleRun { date: d(2026, 6, 30) }))),
        Rejection::Controlling(ControllingRejection::NothingToPost)
    ));
}

#[test]
fn maintenance_086_vendor_warranty_claim() {
    let mut k = kernel();
    ok(&mut k, &install("EQ-CRANE-3", "P1-ASSY-02", d(2026, 4, 1)));
    create(&mut k, new_order("MO-W", "BREAKDOWN", "EQ-CRANE-3", d(2026, 6, 1)));
    release(&mut k, "MO-W", d(2026, 6, 1));
    ok(&mut k, &journal(d(2026, 6, 5), vec![("531200", "20000", Some("MO-W")), ("111400", "-20000", None)]));
    // The crane is under V-1's warranty until 31 Mar 2027: Dr V-1 20,000 / Cr 531200 (MO-W).
    let claim = |date: Date| mreq(MaintRequest::WarrantyClaim(WarrantyClaim { order: s("MO-W"), date, amount: dec("20000"), account: s("531200") }));
    let c = ok(&mut k, &claim(d(2026, 6, 20)));
    assert_eq!(by_account(&c), amounts(&[("220900", "20000"), ("531200", "-20000")]));
    assert_eq!(obj_bal(&k, &Obj::order("MO-W")), zero());
    k.config.maint.objects.entry(s("EQ-CRANE-3")).and_modify(|o| o.warranty = Some(Warranty { vendor: s("V-1"), until: d(2026, 6, 1) }));
    assert_eq!(reason(refused(&mut k, &claim(d(2026, 6, 21)))), "the vendor warranty has expired");
}

#[test]
fn maintenance_088_audit_rederives_the_maintenance_state() {
    let mut k = stocked();
    released(&mut k, "MO-1", d(2026, 6, 1));
    ok(&mut k, &issue("MO-1", d(2026, 6, 10), "M-SPN-01", "P1#NEW", "1"));
    ok(&mut k, &confirm("MO-1", d(2026, 6, 10), "CC-MAINT", "2", false));
    assert!(ledger_kernel::maint::audit(&k.config, &k.state).is_ok());
    let mut bad = k.state.clone();
    bad.maint.hours.insert(s("MO-1"), dec("3"));
    assert_eq!(ledger_kernel::maint::audit(&k.config, &bad), Err(s("maintenance state differs from the documents")));
    let mut bad = k.state.clone();
    bad.controlling.status.insert(Obj::order("MO-1"), ObjStatus { status: Status::Closed, locked: false });
    assert_eq!(ledger_kernel::maint::audit(&k.config, &bad), Err(s("closed maintenance order MO-1 has a balance")));
}
