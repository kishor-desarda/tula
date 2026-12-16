//! quality, quality costs on orders (the quality spec QUA-003, QUA-053..QUA-055,
//! QUA-060..QUA-062). The controlling company of the controlling tests: FG-5 machine at standard 5,500
//! on finished goods 840900 (receipt from production Cr factory output 976600), M-100 at
//! 2,400 on 441400, consumption 510900, scrapping 516300 (a primary cost type here). The
//! quality-control cost centre CC-QC confirms inspection hours (activity INSP, 900 per hour).
//! Appraisal order QO-PLT, notification orders QO-N1 / QO-N2 and rework order RW-1 settle to
//! CC-100. The audit (quality and controlling re-derived) runs after every step.

mod controlling_common;
use controlling_common::*;
use ledger_kernel::controlling::alloc::ActivityAllocation;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::logistics::{StockType, TransferPosting};
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn kq() -> Kernel {
    let mut c = cfg();
    let mut a = Account::new("Recoveries from vendors", AccountKind::Gl, false);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("601000"), a);
    c.controlling.exempt_accounts.remove("516300");
    for (no, name) in [("516300", "Scrapping"), ("601000", "Recoveries from vendors")] {
        c.controlling.cost_elements.insert(s(no), CostElement { name: s(name), category: ElementCategory::Primary });
    }
    c.controlling.cost_centers.insert(s("CC-QC"), CostCenterLink { profit_center: Some(s("PC1")), segment: Some(s("SEG1")), lock_secondary: false });
    c.controlling.activity_types.insert(s("INSP"), ActivityType { description: s("Inspection hour"), element: s("943000") });
    c.controlling.activity_prices.push(ActivityPrice { cost_center: s("CC-QC"), activity: s("INSP"), fiscal_year: 2026, price: dec("900") });
    for (o, name) in [("QO-PLT", "Appraisal FG-5"), ("QO-N1", "Complaint QN-1"), ("QO-N2", "Internal problem QN-2"), ("RW-1", "Rework FG-5")] {
        let mut m = order_master(name, OrderKind::Overhead);
        m.settlement = vec![pct(Receiver::CostCenter(s("CC-100")), "100")];
        c.controlling.orders.insert(s(o), m);
    }
    c.quality.setup.push(InspectionSetup {
        material: s("FG-5"),
        plant: s(PLANT),
        origin: LotOrigin::Production,
        post_to_quality: true,
        skip: false,
        certificate: CertificateControl::None,
        cost_center: Some(s("CC-100")),
    });
    for (b, mt) in [(Bucket::Unrestricted, "TR_QI_FREE"), (Bucket::Blocked, "TR_QI_BLOCKED"), (Bucket::Scrap, "GI_SCRAP")] {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from: StockType::Quality, movement: s(mt) });
    }
    for (mt, desc, to) in [
        ("TR_QI_FREE", "Quality inspection to unrestricted", StockType::Unrestricted),
        ("TR_QI_BLOCKED", "Quality inspection to blocked", StockType::Blocked),
    ] {
        c.logistics.transfer_postings.insert(s(mt), TransferPosting { description: s(desc), from: Some(StockType::Quality), to: Some(to) });
    }
    c.quality.rework = Some(ReworkMovements { issue: s("GI_ORDER"), receipt: s("GR_ORDER") });
    c.quality.recovery_account = Some(s("601000"));
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn post(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str, order: Option<&str>) -> Request {
    q(QualityRequest::Post(LotPosting {
        date,
        lot: lot.clone(),
        bucket,
        quantity: dec(qty),
        cost_center: None,
        reason: Some(s("defect")),
        to_storage_location: None,
        to_material: None,
        order: order.map(s),
    }))
}

fn hours(date: Date, lot: &ItemRef, h: &str) -> Request {
    q(QualityRequest::Appraisal(Appraisal {
        date,
        lot: lot.clone(),
        order: s("QO-PLT"),
        cost_center: s("CC-QC"),
        activity: s("INSP"),
        hours: dec(h),
    }))
}

fn notification(id: &str, kind: NotificationKind, vendor: Option<&str>, lot: Option<&ItemRef>, order: &str) -> Request {
    q(QualityRequest::Notification(Notification {
        id: s(id),
        date: d(2026, 9, 5),
        kind,
        vendor: vendor.map(s),
        lot: lot.cloned(),
        defect_quantity: dec("1"),
        text: s("defect"),
        order: Some(s(order)),
    }))
}

fn notification_hours(id: &str, h: &str) -> Request {
    q(QualityRequest::NotificationCost(NotificationCost {
        date: d(2026, 9, 6),
        notification: s(id),
        cost_center: s("CC-QC"),
        activity: s("INSP"),
        hours: dec(h),
    }))
}

fn rework(issue: bool, qty: &str) -> Request {
    let r = Rework { date: d(2026, 9, 8), order: s("RW-1"), material: s("FG-5"), plant: s(PLANT), quantity: dec(qty), storage_location: None };
    q(if issue { QualityRequest::ReworkIssue(r) } else { QualityRequest::ReworkReceipt(r) })
}

fn lot(k: &Kernel, id: &ItemRef) -> Lot {
    k.state.quality.lots.get(id).cloned().expect("lot")
}

fn of_type(k: &Kernel, t: StockType) -> Decimal {
    k.state.logistics.of_type(&k.state, "FG-5", PLANT, t)
}

/// Production order PRD-1 for 3 machines: 6 plates issued (Dr consumption 14,400 / Cr stock
/// 14,400 on the order); the receipt of 3 at standard 5,500 (Dr finished goods 16,500 / Cr
/// factory output 16,500) goes to quality stock with a lot of origin production. The quality
/// orders are released.
fn produce(k: &mut Kernel) -> ItemRef {
    stock_in(k, "M-100", "10", "24000", d(2026, 4, 10));
    let plan = vec![CostItem { resource: Resource::Material(s("M-100")), element: s("510900"), quantity: dec("2"), price: dec("2400") }];
    ok(
        k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PRD-1"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("3"),
            date: d(2026, 9, 1),
            costing_sheet: None,
            profit_center: None,
            plan,
            plan_overhead: Decimal::ZERO,
        }))),
    );
    for o in ["PRD-1", "QO-PLT", "QO-N1", "QO-N2", "RW-1"] {
        release(k, Obj::order(o), d(2026, 9, 1));
    }
    let iss = ok(
        k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PRD-1"),
            date: d(2026, 9, 2),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("6"),
        })),
    );
    assert_eq!(by_account(&iss), amounts(&[("510900", "14400"), ("441400", "-14400")]));
    let gr = ok(k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PRD-1"), date: d(2026, 9, 3), quantity: dec("3") })));
    assert_eq!(by_account(&gr), amounts(&[("840900", "16500"), ("976600", "-16500")]));
    ItemRef { document: gr.number.clone(), line: 1 }
}

/// QUA-003, QUA-060, QUA-061, QUA-063: the production lot; 2 inspection hours at 900 on QO-PLT
/// (QO-PLT 1,800 / CC-QC -1,800, cost accounting only); 2 accepted, 1 scrapped charged to the
/// production order (Dr scrapping 5,500 on PRD-1 / Cr finished goods 5,500): PRD-1 carries
/// 14,400 - 16,500 + 5,500 = 3,400. QO-PLT settled to CC-100. Cost of quality: appraisal 1,800,
/// internal failure 5,500.
#[test]
fn quality_003_060_061_063_production_lot_appraisal_and_scrap_to_the_order() {
    let mut k = kq();
    let id = produce(&mut k);
    let l = lot(&k, &id);
    assert_eq!((l.origin, l.stock, l.quantity, l.order.as_deref()), (LotOrigin::Production, StockType::Quality, dec("3"), Some("PRD-1")));
    assert_eq!((of_type(&k, StockType::Quality), of_type(&k, StockType::Unrestricted)), (dec("3"), dec("0")));
    // QUA-060: inspection hours on the appraisal order.
    let ap = ok(&mut k, &hours(d(2026, 9, 4), &id, "2"));
    assert!(ap.lines.is_empty());
    assert_eq!(obj_bal(&k, &Obj::order("QO-PLT")), dec("1800"));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-QC")), dec("-1800"));
    assert_eq!(lot(&k, &id).appraisal, dec("1800"));
    assert!(matches!(
        refused(&mut k, &q(QualityRequest::Appraisal(Appraisal { order: s("QO-XX"), ..appraisal_of(&id) }))),
        Rejection::Quality { .. }
    ));
    // QUA-061: scrap charged to the production order of the lot.
    ok(&mut k, &post(d(2026, 9, 5), &id, Bucket::Unrestricted, "2", None));
    let x = ok(&mut k, &post(d(2026, 9, 5), &id, Bucket::Scrap, "1", None));
    assert_eq!(by_account(&x), amounts(&[("516300", "5500"), ("840900", "-5500")]));
    let sl = x.lines.iter().find(|l| l.account == "516300").expect("scrap line");
    assert_eq!((sl.cost_center.as_deref(), sl.controlling.as_ref().and_then(|c| c.order.as_deref())), (None, Some("PRD-1")));
    assert_eq!(obj_bal(&k, &Obj::order("PRD-1")), dec("3400"));
    // Appraisal order settled to the cost centre.
    ok(&mut k, &settle(Obj::order("QO-PLT"), d(2026, 9, 30), true));
    assert_eq!(obj_bal(&k, &Obj::order("QO-PLT")), Decimal::ZERO);
    // QUA-063.
    let rep = cost_report(&k.state, d(2026, 9, 1), d(2026, 9, 30));
    let v = |c: CostCategory, a: &str| QualityCost { category: c, material: Some(s("FG-5")), vendor: None, amount: dec(a) };
    assert_eq!(rep, vec![v(CostCategory::Appraisal, "1800"), v(CostCategory::InternalFailure, "5500")]);
    // Inspection hours reversed: the order and the lot lose them again.
    ok(&mut k, &reverse(&ap.number, d(2026, 9, 30)));
    assert_eq!(lot(&k, &id).appraisal, Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::order("QO-PLT")), dec("-1800"));
}

fn appraisal_of(id: &ItemRef) -> Appraisal {
    Appraisal { date: d(2026, 9, 4), lot: id.clone(), order: s("QO-PLT"), cost_center: s("CC-QC"), activity: s("INSP"), hours: dec("1") }
}

/// QUA-053: complaint QN-1 against V-1 collects 5 handling hours (4,500) on QO-N1; the
/// recovery claim of 3,000 (Dr vendor 3,000 / Cr recoveries 3,000) credits QO-N1, which keeps
/// 1,500 and settles it to CC-100. QUA-054: internal problem QN-2 on the production lot: 2 hours
/// (1,800) and the scrapped machine (5,500) are charged to QO-N2, the order of the cause.
/// QUA-062: the laboratory's invoice of 2,000 is charged to the appraisal order QO-PLT.
#[test]
fn quality_053_054_062_notification_orders_and_outside_tests() {
    let mut k = kq();
    let id = produce(&mut k);
    ok(&mut k, &notification("QN-1", NotificationKind::Vendor, Some("V-1"), None, "QO-N1"));
    let nh = ok(&mut k, &notification_hours("QN-1", "5"));
    assert!(nh.lines.is_empty());
    assert_eq!(obj_bal(&k, &Obj::order("QO-N1")), dec("4500"));
    let r = ok(
        &mut k,
        &q(QualityRequest::Recovery(Recovery { date: d(2026, 9, 7), notification: s("QN-1"), amount: dec("3000"), cost_center: s(""), text: None })),
    );
    assert_eq!(by_account(&r), amounts(&[("220900", "3000"), ("601000", "-3000")]));
    assert_eq!(obj_bal(&k, &Obj::order("QO-N1")), dec("1500"));
    let n1 = k.state.quality.notifications.get("QN-1").cloned().expect("QN-1");
    assert_eq!((n1.cost, n1.recovered), (dec("4500"), dec("3000")));
    ok(&mut k, &settle(Obj::order("QO-N1"), d(2026, 9, 30), true));
    assert_eq!(obj_bal(&k, &Obj::order("QO-N1")), Decimal::ZERO);
    // QUA-054.
    ok(&mut k, &notification("QN-2", NotificationKind::Internal, None, Some(&id), "QO-N2"));
    ok(&mut k, &notification_hours("QN-2", "2"));
    let x = ok(&mut k, &post(d(2026, 9, 8), &id, Bucket::Scrap, "1", Some("QO-N2")));
    assert_eq!(by_account(&x), amounts(&[("516300", "5500"), ("840900", "-5500")]));
    assert_eq!(obj_bal(&k, &Obj::order("QO-N2")), dec("7300"));
    assert_eq!(obj_bal(&k, &Obj::order("PRD-1")), dec("-2100"));
    // A notification without an order has nowhere to collect hours.
    ok(&mut k, &q(QualityRequest::Notification(Notification { order: None, ..notification_of("QN-3") })));
    assert!(matches!(refused(&mut k, &notification_hours("QN-3", "1")), Rejection::Quality { .. }));
    // QUA-062: outside testing on the appraisal order.
    let lab = ok(&mut k, &journal(d(2026, 9, 9), vec![l("600500", "2000").order("QO-PLT"), l("220900", "-2000").partner("V-1")]));
    assert_eq!(by_account(&lab), amounts(&[("600500", "2000"), ("220900", "-2000")]));
    assert_eq!(obj_bal(&k, &Obj::order("QO-PLT")), dec("2000"));
}

fn notification_of(id: &str) -> Notification {
    Notification {
        id: s(id),
        date: d(2026, 9, 5),
        kind: NotificationKind::Vendor,
        vendor: Some(s("V-1")),
        lot: None,
        defect_quantity: dec("1"),
        text: s("defect"),
        order: None,
    }
}

/// QUA-055: one machine of the lot to blocked stock, issued to rework order RW-1 (Dr
/// consumption 5,500 on RW-1 / Cr finished goods 5,500), 1.5 rework hours at 600 (900), the
/// machine received back at its standard (Dr finished goods 5,500 / Cr consumption 5,500 on
/// RW-1): RW-1 keeps the rework cost of 900, settled to CC-100 (expensed, decision QUA-D18).
#[test]
fn quality_055_rework_of_blocked_stock() {
    let mut k = kq();
    let id = produce(&mut k);
    ok(&mut k, &post(d(2026, 9, 5), &id, Bucket::Blocked, "1", None));
    ok(&mut k, &post(d(2026, 9, 5), &id, Bucket::Unrestricted, "2", None));
    assert_eq!(of_type(&k, StockType::Blocked), dec("1"));
    let i = ok(&mut k, &rework(true, "1"));
    assert_eq!(by_account(&i), amounts(&[("510900", "5500"), ("840900", "-5500")]));
    assert!(i.lines.iter().any(|l| l.account == "510900" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("RW-1")));
    assert_eq!(of_type(&k, StockType::Blocked), dec("0"));
    // Only blocked stock goes to rework.
    assert!(matches!(refused(&mut k, &rework(true, "1")), Rejection::InsufficientStock { .. }));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ActivityAllocation(ActivityAllocation {
            date: d(2026, 9, 8),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: Obj::order("RW-1"),
            quantity: dec("1.5"),
        })),
    );
    let g = ok(&mut k, &rework(false, "1"));
    assert_eq!(by_account(&g), amounts(&[("840900", "5500"), ("510900", "-5500")]));
    assert_eq!(of_type(&k, StockType::Unrestricted), dec("3"));
    assert_eq!(obj_bal(&k, &Obj::order("RW-1")), dec("900"));
    ok(&mut k, &settle(Obj::order("RW-1"), d(2026, 9, 30), true));
    assert_eq!(obj_bal(&k, &Obj::order("RW-1")), Decimal::ZERO);
    assert_eq!(k.state.stock_of("FG-5", PLANT).local, dec("16500"));
}
