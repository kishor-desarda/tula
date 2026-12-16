//! Production planning WP4-WP5 (the production planning spec sections E and F): production orders
//! built from planning master data on top of controlling (`controlling::production`): conversion of
//! planned orders (partial, collective), direct creation, reservations, release with the
//! missing-parts check, withdrawal and return against reservations, confirmations with activity
//! and backflush proposals and their rules, automatic receipt, cancellation, quantity change,
//! completion, co- and by-products, rework, external operations. Amounts in INR.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::*;
use ledger_kernel::planning::order::*;
use ledger_kernel::planning::*;
use ledger_kernel::planning::{Confirmation, Segment};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn mp(material: &str, procurement: Procurement) -> MaterialPlanning {
    MaterialPlanning { material: s(material), plant: s(PLANT), procurement, ..MaterialPlanning::default() }
}

fn bi(item: u32, component: &str, qty: &str) -> planning::BomItem {
    planning::BomItem { item, component: s(component), quantity: dec(qty), cost_pct: Decimal::ONE_HUNDRED, ..planning::BomItem::default() }
}

fn key(confirmation: Confirmation, external: bool, auto_receipt: bool) -> ControlKey {
    ControlKey { costing: true, confirmation, external, auto_receipt }
}

fn op(number: u32, ck: &str, values: &[&str]) -> planning::Operation {
    planning::Operation {
        number,
        work_center: Some(s("WC-1")),
        control_key: s(ck),
        base_quantity: Decimal::ONE,
        values: values.iter().map(|v| dec(v)).collect(),
        external: None,
        sequence: SequenceKind::Standard,
        rework: false,
        scrap_pct: Decimal::ZERO,
    }
}

/// The controlling test company plus planning master data:
///
/// ```text
/// FG-5 machine (standard 6,700), in-house 5 d, overdelivery tolerance 10 %
///   10 M-100 steel plate x 2   at operation 10 (moving price 2,400)
///   20 M-200 bearing x 4       at operation 20, backflushed (moving price 100)
/// routing: 10 WC-1 setup 1 h + 1.5 h per piece, confirmation required
///          20 WC-1 0.5 h per piece, milestone, automatic goods receipt
/// WC-1: cost centre CC-PROD, activity LAB at 600 per hour
/// plan per machine: 2 x 2,400 + 4 x 100 + 2.5 h x 600 (order of 2: 1 + 3 + 1 = 5 h) = 6,700
/// ```
fn cfg() -> Config {
    let mut c = common::cfg();
    if let Some(m) = c.materials.get_mut("FG-5") {
        m.standard_price = Some(dec("6700"));
    }
    let p = &mut c.planning;
    p.materials.push(MaterialPlanning { in_house_days: 5, over_tolerance_pct: dec("10"), ..mp("FG-5", Procurement::InHouse) });
    p.materials.push(mp("M-100", Procurement::External));
    p.materials.push(MaterialPlanning { backflush: planning::Backflush::Always, ..mp("M-200", Procurement::External) });
    p.boms.push(planning::Bom {
        material: s("FG-5"),
        plant: s(PLANT),
        base_quantity: Decimal::ONE,
        alternative: 1,
        items: vec![
            planning::BomItem { operation: Some(10), ..bi(10, "M-100", "2") },
            planning::BomItem { operation: Some(20), ..bi(20, "M-200", "4") },
        ],
        ..planning::Bom::default()
    });
    p.work_centers.insert(
        s("WC-1"),
        WorkCenter {
            plant: s(PLANT),
            cost_center: s("CC-PROD"),
            cost_center_changes: vec![],
            values: vec![
                StandardValue { name: s("setup"), activity: s("LAB"), per_lot: true },
                StandardValue { name: s("run"), activity: s("LAB"), per_lot: false },
            ],
            backflush: false,
        },
    );
    p.control_keys.insert(s("K-OPT"), key(Confirmation::Optional, false, false));
    p.control_keys.insert(s("K-REQ"), key(Confirmation::Required, false, false));
    p.control_keys.insert(s("K-MS"), key(Confirmation::Milestone, false, true));
    p.control_keys.insert(s("K-EXT"), key(Confirmation::Optional, true, false));
    p.routings.push(Routing {
        material: s("FG-5"),
        plant: s(PLANT),
        alternative: 1,
        operations: vec![op(10, "K-REQ", &["1", "1.5"]), op(20, "K-MS", &["0", "0.5"])],
        ..Routing::default()
    });
    p.missing_parts = MissingParts::Refuse;
    c
}

fn prod_req(r: ProductionRequest) -> Request {
    Request::Planning(PlanningRequest::Production(r))
}

fn planned(k: &mut Kernel, qty: &str, available: Date) -> String {
    let doc = ok(
        k,
        &Request::Planning(PlanningRequest::PlannedOrder(PlannedOrderChange {
            date: d(2026, 8, 1),
            change: PlannedChange::Create { material: s("FG-5"), plant: s(PLANT), segment: Segment::Plant, quantity: dec(qty), available },
        })),
    );
    doc.planning.as_deref().and_then(|r| r.planned.first()).map(|p| p.number.clone()).unwrap_or_default()
}

fn conv(items: &[(&str, &str, Option<&str>)], date: Date) -> Request {
    prod_req(ProductionRequest::Convert(ConvertPlanned {
        date,
        items: items.iter().map(|(p, o, q)| ConvertItem { planned_order: s(p), order: s(o), quantity: q.map(dec) }).collect(),
    }))
}

fn conf(order: &str, operation: u32, yield_q: &str, scrap: &str, date: Date) -> Request {
    prod_req(ProductionRequest::Confirm(ConfirmOperation {
        order: s(order),
        operation,
        date,
        yield_quantity: dec(yield_q),
        scrap: dec(scrap),
        final_confirmation: true,
        activities: None,
    }))
}

fn withdraw(order: &str, item: Option<u32>, material: Option<&str>, qty: &str, date: Date) -> Withdrawal {
    Withdrawal { order: s(order), date, item, material: material.map(s), quantity: dec(qty), final_issue: false }
}

fn od(order: &str, date: Date) -> OrderDate {
    OrderDate { order: s(order), date }
}

fn plan<'a>(k: &'a Kernel, order: &str) -> &'a OrderPlan {
    k.state.planning.orders.get(order).unwrap_or_else(|| panic!("no order {order}"))
}

fn res(k: &Kernel, order: &str) -> Vec<(u32, String, Decimal, Decimal, bool)> {
    plan(k, order).reservations.iter().map(|r| (r.item, r.material.clone(), r.quantity, r.withdrawn, r.backflush)).collect()
}

fn rule_reason(e: Rejection) -> String {
    match e {
        Rejection::Planning { reason, .. } => reason,
        other => panic!("not a planning rule: {other:?}"),
    }
}

fn vars(pairs: &[(VarianceCategory, &str)]) -> BTreeMap<VarianceCategory, Decimal> {
    pairs.iter().map(|(c, v)| (*c, dec(v))).collect()
}

#[test]
fn planning_080_081_085_086_090_091_092_094_095_096_097_production_order_worked_example() {
    let mut k = Kernel::new(cfg());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    // Only 5 bearings: the order of 2 needs 8.
    stock_in(&mut k, "M-200", "5", "500", d(2026, 4, 10));
    let pl1 = planned(&mut k, "3", d(2026, 8, 20));
    let pl2 = planned(&mut k, "2", d(2026, 8, 20));
    let start = k.state.planning.planned.get(&pl1).map(|p| p.start).unwrap_or_else(|| panic!("no planned order"));
    assert_eq!(start, d(2026, 8, 15));

    // PLN-080/PLN-081: 2 of the 3 into PO-10; the planned order keeps 1 open.
    let doc = ok(&mut k, &conv(&[(&pl1, "PO-10", Some("2"))], d(2026, 8, 3)));
    assert!(doc.lines.is_empty());
    assert_eq!(k.state.planning.planned.get(&pl1).map(|p| p.open()), Some(dec("1")));
    // PLN-085: reservations from the bill of material: steel 4 at operation 10, bearings 8 at
    // operation 20 (backflushed), both on the order's start date.
    assert_eq!(res(&k, "PO-10"), vec![(1, s("M-100"), dec("4"), Decimal::ZERO, false), (2, s("M-200"), dec("8"), Decimal::ZERO, true)]);
    assert!(plan(&k, "PO-10").reservations.iter().all(|r| r.date == start));
    // The cost plan per machine comes from the structure (controlling's production order).
    let po = &k.state.controlling.production["PO-10"].order;
    let plan_items: Vec<(Resource, Decimal, Decimal)> = po.plan.iter().map(|i| (i.resource.clone(), i.quantity, i.price)).collect();
    assert_eq!(
        plan_items,
        vec![
            (Resource::Material(s("M-100")), dec("2"), dec("2400")),
            (Resource::Material(s("M-200")), dec("4"), dec("100")),
            (Resource::Activity { cost_center: s("CC-PROD"), activity: s("LAB") }, dec("2.5"), dec("600")),
        ]
    );
    assert_eq!(po.standard, dec("6700"));
    // Collective conversion: the rest of PL1 and all of PL2; both planned orders consumed.
    ok(&mut k, &conv(&[(&pl1, "PO-11", None), (&pl2, "PO-12", None)], d(2026, 8, 3)));
    assert!(k.state.planning.planned.is_empty());
    assert_eq!((plan(&k, "PO-11").quantity, plan(&k, "PO-12").quantity), (dec("1"), dec("2")));
    let e = refused(&mut k, &conv(&[(&pl1, "PO-13", None)], d(2026, 8, 3)));
    assert_eq!(rule_reason(e), "unknown planned order");

    // PLN-086: release refused for 3 missing bearings; with the warning setting it is released.
    let e = refused(&mut k, &prod_req(ProductionRequest::Release(od("PO-10", d(2026, 8, 3)))));
    assert_eq!(rule_reason(e), "missing parts: M-200 3");
    k.config.planning.missing_parts = MissingParts::Warn;
    let (_, msgs) = ok_msgs(&mut k, &prod_req(ProductionRequest::Release(od("PO-10", d(2026, 8, 3)))));
    assert_eq!(msgs, vec![s("PLN-086 order PO-10 released with missing parts: M-200 3")]);
    stock_in(&mut k, "M-200", "15", "1500", d(2026, 8, 3));

    // PLN-090: 5 plates against reservation 1 (over-withdrawal allowed): 5 x 2,400.
    let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-10", Some(1), None, "5", d(2026, 8, 4)))));
    assert_eq!(by_account(&iss), amounts(&[("510900", "12000"), ("441400", "-12000")]));
    // PLN-091: one back against the reservation; more than withdrawn is refused.
    let back = ok(&mut k, &prod_req(ProductionRequest::Return(withdraw("PO-10", Some(1), None, "1", d(2026, 8, 5)))));
    assert_eq!(by_account(&back), amounts(&[("441400", "2400"), ("510900", "-2400")]));
    let e = refused(&mut k, &prod_req(ProductionRequest::Return(withdraw("PO-10", Some(1), None, "5", d(2026, 8, 5)))));
    assert_eq!(rule_reason(e), "return of 5 above the 4 withdrawn");
    // An unplanned issue names its material: one more plate (2,400), not on the reservation.
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-10", None, Some("M-100"), "1", d(2026, 8, 5)))));
    assert_eq!(res(&k, "PO-10")[0].3, dec("4"));
    assert_eq!(obj_bal(&k, &Obj::order("PO-10")), dec("12000"));

    // PLN-097: operation 10 must be confirmed before 20 (but 20 is a milestone: see PO-11).
    // PLN-094: operation 10 for 2 pieces: setup 1 h + 2 x 1.5 h = 4 h x 600 = 2,400, cost
    // accounting only.
    let c10 = ok(&mut k, &conf("PO-10", 10, "2", "0", d(2026, 8, 10)));
    assert!(c10.lines.is_empty());
    assert_eq!(obj_bal(&k, &Obj::order("PO-10")), dec("14400"));
    // PLN-097: 1 more at operation 10 is 3 > 2 + 10 % tolerance.
    let e = refused(&mut k, &conf("PO-10", 10, "1", "0", d(2026, 8, 10)));
    assert_eq!(rule_reason(e), "operation 10 confirmed 3 above the 2.2 expected");
    // PLN-092/PLN-095: operation 20: 2 x 0.5 h = 600; bearings 8 x 2/2 backflushed at 100 = 800;
    // the yield received automatically at the standard 6,700 x 2.
    let c20 = ok(&mut k, &conf("PO-10", 20, "2", "0", d(2026, 8, 20)));
    assert_eq!(by_account(&c20), amounts(&[("510900", "800"), ("441400", "-800"), ("840900", "13400"), ("976600", "-13400")]));
    assert_eq!(res(&k, "PO-10")[1].3, dec("8"));
    // Balance: 9,600 + 2,400 plates + 3,000 hours + 800 bearings - 13,400 = 2,400: the unplanned
    // plate is the quantity variance; settled to price differences.
    assert_eq!(obj_bal(&k, &Obj::order("PO-10")), dec("2400"));
    assert_eq!(
        controlling::production::variances(&k.config, &k.state, "PO-10").expect("variances"),
        vars(&[(VarianceCategory::InputQuantity, "2400")])
    );
    let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-10", d(2026, 8, 31)))));
    assert_eq!(by_account(&st), amounts(&[("333300", "2400"), ("976600", "-2400")]));

    // PLN-096: PO-11 (1 piece) confirmed at the milestone 20 confirms 10 with it: 1 h + 1.5 h +
    // 0.5 h = 3 h = 1,800; bearings 4 = 400; receipt 6,700.
    release(&mut k, Obj::order("PO-11"), d(2026, 8, 3));
    let m = ok(&mut k, &conf("PO-11", 20, "1", "0", d(2026, 8, 21)));
    assert_eq!(by_account(&m), amounts(&[("510900", "400"), ("441400", "-400"), ("840900", "6700"), ("976600", "-6700")]));
    assert_eq!(plan(&k, "PO-11").progress.keys().copied().collect::<Vec<_>>(), vec![10, 20]);
    assert_eq!(obj_bal(&k, &Obj::order("PO-11")), dec("-4500"));
    // PLN-094: cancellation is the exact reversal: hours, bearings, receipt and progress back.
    let fg_before = k.state.stock_of("FG-5", PLANT).quantity;
    ok(&mut k, &reverse(&m.number, d(2026, 8, 21)));
    assert_eq!(obj_bal(&k, &Obj::order("PO-11")), Decimal::ZERO);
    assert!(plan(&k, "PO-11").progress.is_empty());
    assert_eq!(res(&k, "PO-11")[1].3, Decimal::ZERO);
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, fg_before - Decimal::ONE);
    // Without the milestone, a required operation 10 blocks 20.
    if let Some(r) = k.config.planning.routings.first_mut() {
        if let Some(o) = r.operations.get_mut(1) {
            o.control_key = s("K-OPT");
        }
    }
    release(&mut k, Obj::order("PO-12"), d(2026, 8, 3));
    // The order keeps the operations it was created with: PO-12 still has the milestone.
    assert_eq!(plan(&k, "PO-12").operations[1].confirmation, Confirmation::Milestone);
}

#[test]
fn planning_086_093_097_098_104_103_014_012_rules_postprocessing_quantity_change_and_completion() {
    let mut k = Kernel::new(cfg());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "4", "400", d(2026, 4, 10));
    // PLN-086 (standard practice): without a setting the release warns about missing parts.
    k.config.planning.missing_parts = MissingParts::default();
    assert_eq!(k.config.planning.missing_parts, MissingParts::Warn);
    let create = |order: &str, qty: &str| {
        prod_req(ProductionRequest::Create(CreateOrder {
            order: s(order),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec(qty),
            date: d(2026, 8, 3),
            profit_center: None,
        }))
    };
    ok(&mut k, &create("PO-20", "2"));
    // PO-20 needs 2 x 4 = 8 bearings, 4 in stock: released with the warning, no ledger line.
    let (rel, msgs) = ok_msgs(&mut k, &prod_req(ProductionRequest::Release(od("PO-20", d(2026, 8, 3)))));
    assert!(rel.lines.is_empty());
    assert_eq!(msgs, vec![s("PLN-086 order PO-20 released with missing parts: M-200 4")]);
    // PLN-097: operation 20 before the required 10 is refused (operation 20 made optional).
    k.config.planning.control_keys.insert(s("K-MS"), key(Confirmation::Optional, false, true));
    ok(&mut k, &create("PO-21", "1"));
    release(&mut k, Obj::order("PO-21"), d(2026, 8, 3));
    let e = refused(&mut k, &conf("PO-21", 20, "1", "0", d(2026, 8, 10)));
    assert_eq!(rule_reason(e), "operation 10 must be confirmed before 20");
    // PLN-104: PO-20 down to 1: reservations 4 -> 2 plates, 8 -> 4 bearings (increases:
    // `pp_104_quantity_increase_recosts_the_order`).
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-20"), date: d(2026, 8, 4), quantity: dec("1") })));
    assert_eq!(res(&k, "PO-20"), vec![(1, s("M-100"), dec("2"), Decimal::ZERO, false), (2, s("M-200"), dec("4"), Decimal::ZERO, true)]);
    // PLN-098: 1 scrapped at operation 10 leaves nothing for operation 20.
    ok(&mut k, &conf("PO-20", 10, "0", "1", d(2026, 8, 10)));
    assert_eq!(plan(&k, "PO-20").expected_at(20), Decimal::ZERO);
    let e = refused(&mut k, &conf("PO-20", 20, "1", "0", d(2026, 8, 11)));
    assert_eq!(rule_reason(e), "operation 20 confirmed 1 above the 0 expected");
    // PLN-093 (standard practice): a backflush without stock does not stop the confirmation.
    // The 4 bearings are issued to PO-21 by hand first, so the backflush of 4 at operation 20
    // finds no stock: the confirmation posts 0.5 h x 600 = 300 and the automatic receipt of 1
    // machine at 6,700; the 4 bearings wait for postprocessing.
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-21", Some(2), None, "4", d(2026, 8, 11)))));
    ok(&mut k, &conf("PO-21", 10, "1", "0", d(2026, 8, 11)));
    let (cf, msgs) = ok_msgs(&mut k, &conf("PO-21", 20, "1", "0", d(2026, 8, 12)));
    assert_eq!(msgs, vec![s("PLN-093 order PO-21: backflush failed for M-200 4, kept for postprocessing")]);
    assert!(!cf.lines.iter().any(|l| l.material.as_deref() == Some("M-200")));
    assert_eq!(plan(&k, "PO-21").failed, [(2, dec("4"))].into_iter().collect());
    assert_eq!(
        rule_reason(refused(&mut k, &prod_req(ProductionRequest::Postprocess(od("PO-20", d(2026, 8, 13)))))),
        "no failed backflush to postprocess"
    );
    // Still no stock: the postprocessing is refused and the quantity stays.
    assert!(matches!(refused(&mut k, &prod_req(ProductionRequest::Postprocess(od("PO-21", d(2026, 8, 13))))), Rejection::InsufficientStock { .. }));
    // 4 bearings arrive at 100: the postprocessing issues 4 x 100 = 400 to the order.
    stock_in(&mut k, "M-200", "4", "400", d(2026, 8, 13));
    let pp93 = ok(&mut k, &prod_req(ProductionRequest::Postprocess(od("PO-21", d(2026, 8, 13)))));
    assert_eq!(by_account(&pp93), amounts(&[("510900", "400"), ("441400", "-400")]));
    assert!(plan(&k, "PO-21").failed.is_empty());
    assert_eq!(plan(&k, "PO-21").reservations[1].withdrawn, dec("8"));
    // The confirmation cannot be reversed while its failed backflush is postprocessed.
    assert!(matches!(refused(&mut k, &reverse(&cf.number, d(2026, 8, 13))), Rejection::ReversalBlocked { .. }));
    // Reversing the postprocessing puts the quantity back on the list.
    ok(&mut k, &reverse(&pp93.number, d(2026, 8, 13)));
    assert_eq!(plan(&k, "PO-21").failed, [(2, dec("4"))].into_iter().collect());
    assert_eq!(plan(&k, "PO-21").reservations[1].withdrawn, dec("4"));
    // PLN-014: receipt beyond the 10 % tolerance refused (1 piece: limit 1.1, the automatic
    // receipt took 1, 0.1 open).
    let rc =
        |q: &str| prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-21"), date: d(2026, 8, 12), material: None, quantity: dec(q) }));
    assert_eq!(rule_reason(refused(&mut k, &rc("1.2"))), "receipt of 1.2 above the open 0.1 (tolerance 10 %)");
    // PLN-103: technically complete: its reservations no longer demand.
    assert!(open_reservations(&k.state).iter().any(|(o, _)| *o == "PO-20"));
    ok(&mut k, &prod_req(ProductionRequest::Complete(od("PO-20", d(2026, 8, 31)))));
    assert!(plan(&k, "PO-20").completed);
    assert!(!open_reservations(&k.state).iter().any(|(o, _)| *o == "PO-20"));
    // PLN-012: a material blocked for production gets no order.
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "FG-5") {
        m.blocked.insert(Blocked::Production);
    }
    assert_eq!(rule_reason(refused(&mut k, &create("PO-22", "1"))), "material blocked for production orders");
}

/// Pulp from steel: one order, outputs pulp (standard 3,050, equivalence 3), lignin
/// co-product 2 per ton (standard 200, equivalence 1) and bark by-product 1 per ton (moving
/// price 50); operation 10 1 h per ton, operation 20 external at 500 per ton, operation 30 a
/// rework operation (not planned). Plan per ton: 2,400 + 600 - 400 - 50 + 500 = 3,050.
fn pulp() -> Kernel {
    let mut c = cfg();
    for (m, desc, price) in [("PULP", "Pulp", Some("3050")), ("LIGNIN", "Lignin", Some("200")), ("BARK", "Bark", None)] {
        c.materials.insert(
            s(m),
            Material {
                description: s(desc),
                valuation_class: s("FINISHED"),
                price_control: if price.is_some() { PriceControl::Standard } else { PriceControl::Moving },
                standard_price: price.map(dec),
            },
        );
    }
    c.accounts.insert(s("532400"), Account::new("External processing", AccountKind::Gl, false));
    c.controlling.cost_elements.insert(s("532400"), CostElement { name: s("External processing"), category: ElementCategory::Primary });
    c.planning.external_account = Some(s("532400"));
    c.planning.materials.push(mp("PULP", Procurement::InHouse));
    c.planning.boms.push(planning::Bom {
        material: s("PULP"),
        plant: s(PLANT),
        base_quantity: Decimal::ONE,
        alternative: 1,
        items: vec![
            planning::BomItem { operation: Some(10), ..bi(10, "M-100", "1") },
            planning::BomItem { co_product: true, ..bi(20, "LIGNIN", "-2") },
            bi(30, "BARK", "-1"),
        ],
        apportionment: [(s("PULP"), dec("3")), (s("LIGNIN"), dec("1"))].into_iter().collect(),
        ..planning::Bom::default()
    });
    let mut ext = op(20, "K-EXT", &[]);
    ext.work_center = None;
    ext.external = Some(ExternalProcessing { vendor: s("V-9"), price: dec("500"), currency: s("INR"), delivery_days: 4 });
    let mut rework = op(30, "K-OPT", &["0", "2"]);
    rework.rework = true;
    c.planning.routings.push(Routing {
        material: s("PULP"),
        plant: s(PLANT),
        alternative: 1,
        operations: vec![op(10, "K-OPT", &["0", "1"]), ext, rework],
        ..Routing::default()
    });
    // Rework order: an internal order settled to the production order (PLN-102).
    let mut rw = order_master("Rework of pulp lot", OrderKind::Overhead);
    rw.settlement = vec![pct(Receiver::Order(s("PO-30")), "100")];
    c.controlling.orders.insert(s("RW-1"), rw);
    c.planning.missing_parts = MissingParts::Ignore;
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "BARK", "1", "50", d(2026, 4, 10));
    k
}

fn create_pulp(order: &str, segment: Segment) -> Request {
    prod_req(ProductionRequest::Create(CreateOrder {
        order: s(order),
        material: s("PULP"),
        plant: s(PLANT),
        segment,
        quantity: dec("2"),
        date: d(2026, 8, 3),
        profit_center: None,
    }))
}

fn receive_out(order: &str, material: &str, q: &str) -> Request {
    prod_req(ProductionRequest::Receive(ReceiveOutput { order: s(order), date: d(2026, 8, 20), material: Some(s(material)), quantity: dec(q) }))
}

#[test]
fn planning_027_045_047_083_084_099_100_101_102_co_products_joint_cost_by_product_external_and_rework() {
    let mut k = pulp();
    // PLN-084: a direct order for 2 t; PLN-027: the outputs come from the negative items.
    ok(&mut k, &create_pulp("PO-30", Segment::Plant));
    let outs: Vec<(String, Decimal, bool, Decimal)> =
        plan(&k, "PO-30").outputs.iter().map(|o| (o.material.clone(), o.quantity, o.co_product, o.equivalence)).collect();
    assert_eq!(outs, vec![(s("LIGNIN"), dec("4"), true, dec("1")), (s("BARK"), dec("2"), false, dec("1"))]);
    let po = &k.state.controlling.production["PO-30"].order;
    assert_eq!((po.standard, po.overhead), (dec("3050"), dec("500")));
    release(&mut k, Obj::order("PO-30"), d(2026, 8, 3));
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-30", Some(1), None, "2", d(2026, 8, 4)))));
    ok(&mut k, &conf("PO-30", 10, "2", "0", d(2026, 8, 10)));
    // PLN-045/PLN-083: the external operation is bought for the order: 2 t x 500, the receipt
    // charges the order (Dr external processing with the order, Cr GR/IR).
    ok(
        &mut k,
        &prod_req(ProductionRequest::External(OrderExternal {
            order: s("PO-30"),
            operation: 20,
            po: s("PO-EXT-1"),
            vendor_account: s("220900"),
            date: d(2026, 8, 5),
        })),
    );
    let line: ledger_kernel::po_receipt::ReceiptLine =
        serde_json::from_value(serde_json::json!({"po": "PO-EXT-1", "item": 10, "quantity": "2"})).expect("receipt line");
    let gr = ok(
        &mut k,
        &Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Receipt(Box::new(ledger_kernel::po_receipt::OrderReceipt {
            date: d(2026, 8, 12),
            delivery_note: None,
            bill_of_lading: None,
            text: None,
            lines: vec![line],
        }))),
    );
    assert_eq!(by_account(&gr), amounts(&[("532400", "1000"), ("270200", "-1000")]));
    assert!(gr.lines.iter().any(|l| l.account == "532400" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-30")));
    // A second purchase order for the same operation is refused; a confirmation of it too.
    let again = prod_req(ProductionRequest::External(OrderExternal {
        order: s("PO-30"),
        operation: 20,
        po: s("PO-EXT-2"),
        vendor_account: s("220900"),
        date: d(2026, 8, 5),
    }));
    assert_eq!(rule_reason(refused(&mut k, &again)), "operation 20 already ordered");
    // PLN-047: the rework operation 30, 1 hour on the same order (not planned).
    let rw = prod_req(ProductionRequest::Confirm(ConfirmOperation {
        order: s("PO-30"),
        operation: 30,
        date: d(2026, 8, 15),
        yield_quantity: Decimal::ZERO,
        scrap: Decimal::ZERO,
        final_confirmation: false,
        activities: Some(vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec("1") }]),
    }));
    ok(&mut k, &rw);
    // PLN-102: a rework order RW-1 (300 of material) settled to the production order.
    release(&mut k, Obj::order("RW-1"), d(2026, 8, 3));
    ok(&mut k, &journal(d(2026, 8, 16), vec![l("600500", "300").order("RW-1"), l("123600", "-300")]));
    ok(&mut k, &settle(Obj::order("RW-1"), d(2026, 8, 31), true));
    assert_eq!(obj_values(&k, &Obj::order("PO-30")).get("993300").copied(), Some(dec("300")));
    // PLN-100/PLN-101: pulp 2 at 3,050, lignin 4 at its standard 200, bark 2 at the planned 50:
    // each credits the order.
    let r1 = ok(
        &mut k,
        &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-30"), date: d(2026, 8, 20), material: None, quantity: dec("2") })),
    );
    assert_eq!(by_account(&r1), amounts(&[("840900", "6100"), ("976600", "-6100")]));
    let r2 = ok(&mut k, &receive_out("PO-30", "LIGNIN", "4"));
    assert_eq!(by_account(&r2), amounts(&[("840900", "800"), ("976600", "-800")]));
    let r3 = ok(&mut k, &receive_out("PO-30", "BARK", "2"));
    assert_eq!(by_account(&r3), amounts(&[("840900", "100"), ("976600", "-100")]));
    assert_eq!(rule_reason(refused(&mut k, &receive_out("PO-30", "M-200", "1"))), "not an output of the order");
    // Balance: 4,800 + 1,200 + 1,000 + 600 rework + 300 rework order - 6,100 - 800 - 100 = 900:
    // rework hour as quantity variance (600), the rework order as remaining input (300).
    assert_eq!(obj_bal(&k, &Obj::order("PO-30")), dec("900"));
    assert_eq!(
        controlling::production::variances(&k.config, &k.state, "PO-30").expect("variances"),
        vars(&[(VarianceCategory::InputQuantity, "600"), (VarianceCategory::RemainingInput, "300")])
    );
    // PLN-100 (standard practice, joint-cost apportionment): the joint cost 900 + 6,100 + 800 =
    // 7,800 is shared by the equivalence numbers pulp 3 : lignin 1 = 5,850 and 1,950; each
    // variance is its share less its receipts: pulp 5,850 - 6,100 = -250, lignin 1,950 - 800 =
    // 1,150 (together the order's 900).
    let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-30", d(2026, 8, 31)))));
    let pd: Vec<(String, Option<String>, Decimal)> =
        st.lines.iter().filter(|l| l.account == "333300").map(|l| (l.account.clone(), l.material.clone(), l.local)).collect();
    assert_eq!(pd, vec![(s("333300"), Some(s("PULP")), dec("-250")), (s("333300"), Some(s("LIGNIN")), dec("1150"))]);
    assert_eq!(obj_bal(&k, &Obj::order("PO-30")), Decimal::ZERO);
    // PLN-100, second period: 400 more cost in September. The joint cost to date is 400 + 6,900
    // receipts + 900 settled = 8,200; shares 6,150 / 2,050; less receipts and August's
    // variances: pulp 6,150 - 6,100 + 250 = 300, lignin 2,050 - 800 - 1,150 = 100.
    ok(&mut k, &journal(d(2026, 9, 5), vec![l("600500", "400").order("PO-30"), l("123600", "-400")]));
    let st2 = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-30", d(2026, 9, 30)))));
    let pd2: Vec<(Option<String>, Decimal)> = st2.lines.iter().filter(|l| l.account == "333300").map(|l| (l.material.clone(), l.local)).collect();
    assert_eq!(pd2, vec![(Some(s("PULP")), dec("300")), (Some(s("LIGNIN")), dec("100"))]);
    assert_eq!(plan(&k, "PO-30").apportioned.get("LIGNIN").map(|x| x.0), Some(dec("1250")));
    // A receipt reversed takes the output back from the order's record.
    let mut k2 = pulp();
    ok(&mut k2, &create_pulp("PO-30", Segment::Plant));
    release(&mut k2, Obj::order("PO-30"), d(2026, 8, 3));
    let r = ok(&mut k2, &receive_out("PO-30", "LIGNIN", "4"));
    ok(&mut k2, &reverse(&r.number, d(2026, 8, 20)));
    assert!(plan(&k2, "PO-30").received.is_empty());
    // PLN-099 (standard practice): an order for a sales-order item receives into the valuated
    // sales-order stock of that item: 1 t at the order's standard 3,050, Dr stock 3,050 / Cr
    // factory output 3,050 with the order; plant stock is not touched.
    let seg = Segment::SalesOrder { order: s("SO-1"), item: 10 };
    ok(&mut k2, &create_pulp("PO-31", seg.clone()));
    assert_eq!(plan(&k2, "PO-31").segment, seg);
    release(&mut k2, Obj::order("PO-31"), d(2026, 8, 3));
    let gr = ok(
        &mut k2,
        &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-31"), date: d(2026, 8, 20), material: None, quantity: dec("1") })),
    );
    assert_eq!(by_account(&gr), amounts(&[("840900", "3050"), ("976600", "-3050")]));
    assert!(gr.lines.iter().any(|l| l.account == "976600" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-31")));
    let key = ledger_kernel::valuation::object_key(PLANT, ledger_kernel::valuation::SALES_ORDER, "SO-1/10");
    let so_stock = k2.state.stock_of("PULP", &key);
    assert_eq!((so_stock.quantity, so_stock.local), (dec("1"), dec("3050")));
    assert_eq!(k2.state.stock_of("PULP", PLANT).quantity, Decimal::ZERO);
    assert_eq!(k2.state.controlling.production["PO-31"].delivered, dec("1"));
    // PROJ-035: an order for a project element receives into that element's project stock the same way.
    let wseg = Segment::Project { wbs: s("W-1") };
    ok(&mut k2, &create_pulp("PO-32", wseg));
    release(&mut k2, Obj::order("PO-32"), d(2026, 8, 3));
    ok(&mut k2, &receive_out("PO-32", "PULP", "2"));
    let key = ledger_kernel::valuation::object_key(PLANT, ledger_kernel::valuation::PROJECT, "W-1");
    assert_eq!(k2.state.stock_of("PULP", &key).local, dec("6100"));
    // PLN-100 with a zero total variance: steel 2 x 2,400 = 4,800 plus 2,100 other cost = 6,900,
    // received pulp 2 x 3,050 = 6,100 and lignin 4 x 200 = 800: the order is at zero. The joint
    // cost 6,900 still splits 3 : 1 = 5,175 / 1,725, so pulp -925 and lignin +925 are posted.
    ok(&mut k2, &create_pulp("PO-33", Segment::Plant));
    release(&mut k2, Obj::order("PO-33"), d(2026, 8, 3));
    ok(&mut k2, &prod_req(ProductionRequest::Issue(withdraw("PO-33", Some(1), None, "2", d(2026, 8, 4)))));
    ok(&mut k2, &journal(d(2026, 8, 16), vec![l("600500", "2100").order("PO-33"), l("123600", "-2100")]));
    ok(&mut k2, &receive_out("PO-33", "PULP", "2"));
    ok(&mut k2, &receive_out("PO-33", "LIGNIN", "4"));
    assert_eq!(obj_bal(&k2, &Obj::order("PO-33")), Decimal::ZERO);
    let z = ok(&mut k2, &prod_req(ProductionRequest::Settle(od("PO-33", d(2026, 8, 31)))));
    let zl: Vec<(String, Option<String>, Decimal)> = z.lines.iter().map(|l| (l.account.clone(), l.material.clone(), l.local)).collect();
    assert_eq!(zl, vec![(s("333300"), Some(s("PULP")), dec("-925")), (s("333300"), Some(s("LIGNIN")), dec("925"))]);
}

fn create_fg(order: &str, qty: &str, segment: Segment, date: Date) -> Request {
    prod_req(ProductionRequest::Create(CreateOrder {
        order: s(order),
        material: s("FG-5"),
        plant: s(PLANT),
        segment,
        quantity: dec(qty),
        date,
        profit_center: None,
    }))
}

fn receive_fg(order: &str, qty: &str, date: Date) -> Request {
    prod_req(ProductionRequest::Receive(ReceiveOutput { order: s(order), date, material: None, quantity: dec(qty) }))
}

/// (material, quantity, date) of the planned orders and requisitions a run created.
type Dated = Vec<(String, Decimal, Date)>;

fn proposals(doc: &Document) -> (Dated, Dated) {
    let r = doc.planning.as_deref().unwrap_or_else(|| panic!("no planning record"));
    (
        r.planned.iter().map(|p| (p.material.clone(), p.quantity, p.start)).collect(),
        r.requisitions.iter().map(|q| (q.material.clone(), q.quantity, q.available)).collect(),
    )
}

fn run_on(date: Date) -> Request {
    Request::Planning(PlanningRequest::Run(Run {
        date,
        plant: None,
        materials: vec![],
        segments: vec![],
        long_lead_only: false,
        master_schedule_only: false,
    }))
}

#[test]
fn planning_060_061_run_reads_production_order_reservations_and_open_quantities() {
    let mut k = Kernel::new(cfg());
    k.config.planning.missing_parts = MissingParts::Ignore;
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "5", "500", d(2026, 4, 10));
    // Production order PO-40 for 3 machines from 3 Aug: reservations 6 plates, 12 bearings on
    // 3 Aug; the 3 machines are available 3 Aug + 5 days in-house = 8 Aug.
    ok(&mut k, &create_fg("PO-40", "3", Segment::Plant, d(2026, 8, 3)));
    release(&mut k, Obj::order("PO-40"), d(2026, 8, 3));
    // Demand: 5 machines on 30 Sep.
    ok(
        &mut k,
        &Request::Planning(PlanningRequest::Requirements(planning::Requirements {
            date: d(2026, 8, 1),
            independent: vec![planning::IndependentReq {
                id: s("PIR-1"),
                material: s("FG-5"),
                plant: s(PLANT),
                segment: Segment::Plant,
                date: d(2026, 9, 30),
                quantity: dec("5"),
            }],
            schedules: vec![],
        })),
    );
    // FG-5: stock 0 + order 3 - 5 = -2: planned order 2 from 25 Sep (30 Sep - 5 days), needing
    // 4 plates and 8 bearings on 25 Sep.
    // M-100: 10 - 6 reserved - 4 = 0: nothing. M-200: 5 - 12 reserved = -7 on 3 Aug, then -8
    // on 25 Sep: requisitions 7 and 8 (delivery time 0).
    let doc = ok(&mut k, &run_on(d(2026, 8, 3)));
    let (planned, reqs) = proposals(&doc);
    assert_eq!(planned, vec![(s("FG-5"), dec("2"), d(2026, 9, 25))]);
    assert_eq!(reqs, vec![(s("M-200"), dec("7"), d(2026, 8, 3)), (s("M-200"), dec("8"), d(2026, 9, 25))]);
    // One machine received (Dr stock 6,700 at standard, Cr factory output) and 5 bearings issued
    // against the reservation: stock and open quantities move together, the proposals stay.
    let gr = ok(&mut k, &receive_fg("PO-40", "1", d(2026, 8, 8)));
    assert_eq!(by_account(&gr), amounts(&[("840900", "6700"), ("976600", "-6700")]));
    let gi = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-40", Some(2), None, "5", d(2026, 8, 8)))));
    assert_eq!(by_account(&gi), amounts(&[("510900", "500"), ("441400", "-500")]));
    let doc = ok(&mut k, &run_on(d(2026, 8, 3)));
    let (planned, reqs) = proposals(&doc);
    assert_eq!(planned, vec![(s("FG-5"), dec("2"), d(2026, 9, 25))]);
    assert_eq!(reqs, vec![(s("M-200"), dec("7"), d(2026, 8, 3)), (s("M-200"), dec("8"), d(2026, 9, 25))]);
    // Technically complete: neither the open 2 machines nor the open reservations count. FG-5:
    // 1 - 5 = -4: planned order 4 (8 plates, 16 bearings); M-100: 10 - 8 = 2, nothing; M-200:
    // 0 - 16: requisition 16.
    ok(&mut k, &prod_req(ProductionRequest::Complete(od("PO-40", d(2026, 8, 9)))));
    let doc = ok(&mut k, &run_on(d(2026, 8, 10)));
    let (planned, reqs) = proposals(&doc);
    assert_eq!(planned, vec![(s("FG-5"), dec("4"), d(2026, 9, 25))]);
    assert_eq!(reqs, vec![(s("M-200"), dec("16"), d(2026, 9, 25))]);
}

#[test]
fn planning_104_quantity_increase_recosts_the_order() {
    let mut k = Kernel::new(cfg());
    k.config.planning.missing_parts = MissingParts::Ignore;
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-60", "2", Segment::Plant, d(2026, 8, 3)));
    release(&mut k, Obj::order("PO-60"), d(2026, 8, 3));
    // Order of 2: labour 1 h setup + 2 x 2 h = 5 h, 2.5 h per machine.
    let lab = |k: &Kernel| {
        k.state.controlling.production["PO-60"].order.plan.iter().find(|i| matches!(i.resource, Resource::Activity { .. })).map(|i| i.quantity)
    };
    assert_eq!(lab(&k), Some(dec("2.5")));
    // A receipt of 3 is above the order quantity.
    assert_eq!(rule_reason(refused(&mut k, &receive_fg("PO-60", "3", d(2026, 8, 10)))), "receipt of 3 above the open 2.2 (tolerance 10 %)");
    // Down to 1: reservations 2 plates, 4 bearings; labour 1 + 2 = 3 h per machine (plan
    // 4,800 + 400 + 3 x 600 = 7,000).
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-60"), date: d(2026, 8, 4), quantity: dec("1") })));
    assert_eq!(res(&k, "PO-60"), vec![(1, s("M-100"), dec("2"), Decimal::ZERO, false), (2, s("M-200"), dec("4"), Decimal::ZERO, true)]);
    assert_eq!(lab(&k), Some(dec("3")));
    assert_eq!(k.state.controlling.production["PO-60"].order.plan.iter().map(|i| i.value()).sum::<Decimal>(), dec("7000"));
    assert_eq!(k.state.controlling.production["PO-60"].order.quantity, dec("1"));
    // Up to 4: reservations 8 plates and 16 bearings; labour 1 + 4 x 2 = 9 h, 2.25 h per
    // machine (plan per machine 4,800 + 400 + 2.25 x 600 = 6,550); the standard stays 6,700.
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-60"), date: d(2026, 8, 4), quantity: dec("4") })));
    assert_eq!(res(&k, "PO-60"), vec![(1, s("M-100"), dec("8"), Decimal::ZERO, false), (2, s("M-200"), dec("16"), Decimal::ZERO, true)]);
    let co = &k.state.controlling.production["PO-60"].order;
    assert_eq!((co.quantity, co.standard), (dec("4"), dec("6700")));
    assert_eq!(lab(&k), Some(dec("2.25")));
    assert_eq!(co.plan.iter().map(|i| i.value()).sum::<Decimal>(), dec("6550"));
    // All 4 received: 4 x 6,700 = 26,800.
    let gr = ok(&mut k, &receive_fg("PO-60", "4", d(2026, 8, 10)));
    assert_eq!(by_account(&gr), amounts(&[("840900", "26800"), ("976600", "-26800")]));
    // Not below the quantity delivered.
    let e =
        refused(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-60"), date: d(2026, 8, 11), quantity: dec("3") })));
    assert_eq!(rule_reason(e), "quantity below the quantity delivered");
}

#[test]
fn planning_104_quantity_change_rescales_co_products() {
    let mut k = pulp();
    ok(&mut k, &create_pulp("PO-90", Segment::Plant));
    let outs = |k: &Kernel| plan(k, "PO-90").outputs.iter().map(|o| (o.material.clone(), o.quantity)).collect::<Vec<_>>();
    // Per ton: lignin -2 x 200 = -400, bark -1 x 50 = -50 (plan 2,400 + 600 - 400 - 50 + 500
    // external = 3,050) whatever the order quantity.
    let per_ton = |k: &Kernel| {
        let o = &k.state.controlling.production["PO-90"].order;
        let q = |m: &str| o.plan.iter().find(|i| i.resource == Resource::Material(s(m))).map(|i| i.quantity);
        (q("LIGNIN"), q("BARK"), o.plan.iter().map(|i| i.value()).sum::<Decimal>() + o.overhead)
    };
    assert_eq!(outs(&k), vec![(s("LIGNIN"), dec("4")), (s("BARK"), dec("2"))]);
    assert_eq!(per_ton(&k), (Some(dec("-2")), Some(dec("-1")), dec("3050")));
    // Up to 4 t: lignin 8, bark 4.
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-90"), date: d(2026, 8, 4), quantity: dec("4") })));
    assert_eq!(outs(&k), vec![(s("LIGNIN"), dec("8")), (s("BARK"), dec("4"))]);
    assert_eq!(per_ton(&k), (Some(dec("-2")), Some(dec("-1")), dec("3050")));
    // Down to 1 t: lignin 2, bark 1.
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-90"), date: d(2026, 8, 5), quantity: dec("1") })));
    assert_eq!(outs(&k), vec![(s("LIGNIN"), dec("2")), (s("BARK"), dec("1"))]);
    assert_eq!(per_ton(&k), (Some(dec("-2")), Some(dec("-1")), dec("3050")));
    // The receipt of 1 t posts at the standard 3,050.
    release(&mut k, Obj::order("PO-90"), d(2026, 8, 5));
    let r = ok(
        &mut k,
        &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-90"), date: d(2026, 8, 20), material: None, quantity: dec("1") })),
    );
    assert_eq!(by_account(&r), amounts(&[("840900", "3050"), ("976600", "-3050")]));
}

fn estimate(material: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s(material), plant: s(PLANT), date, action: EstimateAction::Mark }))
}

fn marked(k: &Kernel, material: &str) -> Estimate {
    k.state.controlling.estimates.get(&(s(material), s(PLANT))).and_then(|e| e.marked.clone()).unwrap_or_else(|| panic!("no estimate of {material}"))
}

fn src(material: &str, vendor: &str, price: &str) -> planning::Source {
    planning::Source {
        material: s(material),
        plant: s(PLANT),
        vendor: s(vendor),
        vendor_account: s("220900"),
        price: dec(price),
        currency: s("INR"),
        valid_from: None,
        valid_to: None,
        fixed: true,
        agreement: None,
        schedule_lines: false,
    }
}

/// FG-5 with a bulk item (bolts BLK x 10) and a customer-provided item (CUS x 1), neither
/// with a price, the bearings 50 % cost-relevant, a costing lot of 2 and overhead sheet CS1
/// (10 % on material 510900).
fn costing_cfg() -> Config {
    let mut c = cfg();
    for m in ["BLK", "CUS"] {
        c.materials
            .insert(s(m), Material { description: s(m), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None });
        c.planning.materials.push(mp(m, Procurement::External));
    }
    c.planning.costing_from_planning = Some(true);
    c.planning.costing_sheet = Some(s("CS1"));
    if let Some(m) = c.planning.materials.iter_mut().find(|m| m.material == "FG-5") {
        m.costing_lot = dec("2");
    }
    if let Some(b) = c.planning.boms.iter_mut().find(|b| b.material == "FG-5") {
        if let Some(i) = b.items.iter_mut().find(|i| i.component == "M-200") {
            i.cost_pct = dec("50");
        }
        b.items.push(planning::BomItem { bulk: true, ..bi(30, "BLK", "10") });
        b.items.push(planning::BomItem { provision: Provision::Customer, ..bi(40, "CUS", "1") });
    }
    c
}

#[test]
fn planning_001_003_012_029_cost_estimate_from_planning_data() {
    let mut k = Kernel::new(costing_cfg());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    // FG-5 from its bill of material and routing (not the typed structure, which says 2 plates
    // and 2 h = 6,000) for the costing lot of 2: plates 2 x 2,400 = 4,800; bearings 4 x 50 %
    // = 2 x 100 = 200; labour (1 + 2 x 2) / 2 = 2.5 h x 600 = 1,500; overhead 10 % x 5,000 =
    // 500; bolts and the provided part not costed: 7,000.
    ok(&mut k, &estimate("FG-5", d(2026, 8, 1)));
    let e = marked(&k, "FG-5");
    assert_eq!(e.price, dec("7000"));
    let comps: Vec<(String, Decimal)> = e.components.iter().map(|(c, v)| (c.clone(), *v)).collect();
    assert_eq!(comps, vec![(s("activity:LAB"), dec("1500")), (s("material"), dec("5000")), (s("overhead"), dec("500"))]);
    let items: Vec<(Resource, Decimal, Decimal)> = e.items.iter().map(|i| (i.resource.clone(), i.quantity, i.price)).collect();
    assert_eq!(
        items,
        vec![
            (Resource::Material(s("M-100")), dec("2"), dec("2400")),
            (Resource::Material(s("M-200")), dec("2"), dec("100")),
            (Resource::Activity { cost_center: s("CC-PROD"), activity: s("LAB") }, dec("2.5"), dec("600")),
        ]
    );
    // With the setting switched off (previous behaviour) the typed structure stays:
    // 2 x 2,400 + 2 h x 600 = 6,000.
    k.config.planning.costing_from_planning = Some(false);
    ok(&mut k, &estimate("FG-5", d(2026, 8, 1)));
    assert_eq!(marked(&k, "FG-5").price, dec("6000"));
    k.config.planning.costing_from_planning = None;
    // Without a planning overhead sheet, the product structure's sheet applies: again 7,000.
    k.config.planning.costing_sheet = None;
    if let Some(st) = k.config.controlling.structures.iter_mut().find(|x| x.material == "FG-5") {
        st.costing_sheet = Some(s("CS1"));
    }
    ok(&mut k, &estimate("FG-5", d(2026, 8, 1)));
    assert_eq!(marked(&k, "FG-5").price, dec("7000"));
    k.config.planning.costing_sheet = Some(s("CS1"));
    // PLN-001: the bought bearing is costed at its source price 120 (not its moving price 100),
    // without overhead (the parent's sheet carries it); the machine's estimate rolls it up:
    // 2 x 120 = 240, overhead 10 % x 5,040 = 504: 4,800 + 240 + 1,500 + 504 = 7,044.
    k.config.planning.sources.push(src("M-200", "V-2", "120"));
    ok(&mut k, &estimate("M-200", d(2026, 8, 1)));
    let e = marked(&k, "M-200");
    assert_eq!((e.price, e.overhead), (dec("120"), Decimal::ZERO));
    ok(&mut k, &estimate("FG-5", d(2026, 8, 2)));
    assert_eq!(marked(&k, "FG-5").price, dec("7044"));
    // PLN-003: SF-1 is produced in-house for planning (bill of material: 1 plate) but costed with
    // the subcontracting key: the plate 2,400 + the subcontractor's 300 per piece + overhead
    // 240 = 2,940. Planning still proposes a planned order.
    k.config
        .planning
        .special_procurement
        .insert(s("30"), SpecialProcurement { description: s("Subcontracting"), kind: planning::SpecialKind::Subcontracting });
    k.config.planning.materials.push(MaterialPlanning { costing_special: Some(s("30")), in_house_days: 2, ..mp("SF-1", Procurement::InHouse) });
    // The costing lot size is required where a structure is exploded.
    let sf = |k: &mut Kernel| refused(k, &estimate("SF-1", d(2026, 8, 1)));
    k.config.planning.boms.push(planning::Bom {
        material: s("SF-1"),
        plant: s(PLANT),
        base_quantity: Decimal::ONE,
        alternative: 1,
        items: vec![bi(10, "M-100", "1")],
        ..planning::Bom::default()
    });
    k.config.planning.sources.push(src("SF-1", "V-3", "300"));
    assert_eq!(rule_reason(sf(&mut k)), "costing lot size missing");
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "SF-1") {
        m.costing_lot = Decimal::ONE;
    }
    ok(&mut k, &estimate("SF-1", d(2026, 8, 1)));
    let e = marked(&k, "SF-1");
    assert_eq!(e.price, dec("2940"));
    assert_eq!(e.components.get("external").copied(), Some(dec("300")));
    let pir = Request::Planning(PlanningRequest::Requirements(planning::Requirements {
        date: d(2026, 8, 1),
        independent: vec![planning::IndependentReq {
            id: s("PIR-SF"),
            material: s("SF-1"),
            plant: s(PLANT),
            segment: Segment::Plant,
            date: d(2026, 9, 30),
            quantity: dec("1"),
        }],
        schedules: vec![],
    }));
    ok(&mut k, &pir);
    let (planned, _) = proposals(&ok(&mut k, &run_on(d(2026, 8, 3))));
    assert!(planned.contains(&(s("SF-1"), dec("1"), d(2026, 9, 28))));
    // PLN-012: a material blocked for costing gets no estimate.
    if let Some(m) = k.config.planning.materials.iter_mut().find(|m| m.material == "FG-5") {
        m.blocked.insert(Blocked::Costing);
    }
    assert_eq!(rule_reason(refused(&mut k, &estimate("FG-5", d(2026, 8, 3)))), "material blocked for costing");
}

#[test]
fn planning_028_bulk_and_provided_items_on_the_production_order() {
    let mut k = Kernel::new(costing_cfg());
    k.config.planning.missing_parts = MissingParts::Ignore;
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    stock_in(&mut k, "BLK", "100", "500", d(2026, 4, 10));
    // Order of 2: reservations only for the plates and bearings; the plan per machine has no
    // bolts and no customer part (plates 4,800, bearings 50 % = 200, labour 1,500).
    ok(&mut k, &create_fg("PO-70", "2", Segment::Plant, d(2026, 8, 3)));
    assert_eq!(res(&k, "PO-70"), vec![(1, s("M-100"), dec("4"), Decimal::ZERO, false), (2, s("M-200"), dec("8"), Decimal::ZERO, true)]);
    let po = &k.state.controlling.production["PO-70"].order;
    assert!(po.plan.iter().all(|i| !matches!(&i.resource, Resource::Material(m) if m == "BLK" || m == "CUS")));
    assert_eq!(po.plan.iter().map(|i| i.value()).sum::<Decimal>(), dec("6500"));
    // Bulk bolts are expensed to the producing cost centre when taken from stock: 100 bolts at
    // 5 = 500, Dr consumption 510900 on CC-PROD, Cr stock 441400.
    let gi = ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GI_CC"),
            date: d(2026, 8, 5),
            material: s("BLK"),
            plant: s(PLANT),
            quantity: dec("100"),
            value: None,
            cost_center: Some(s("CC-PROD")),
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    assert_eq!(by_account(&gi), amounts(&[("510900", "500"), ("441400", "-500")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), dec("500"));
    assert_eq!(obj_bal(&k, &Obj::order("PO-70")), Decimal::ZERO);
}

#[test]
fn planning_083_non_stock_item_bought_for_the_order() {
    let mut c = cfg();
    c.materials.insert(
        s("NSK"),
        Material { description: s("Special felt"), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None },
    );
    if let Some(b) = c.planning.boms.iter_mut().find(|b| b.material == "FG-5") {
        b.items.push(planning::BomItem { category: planning::ItemCategory::NonStock, ..bi(30, "NSK", "1") });
    }
    c.planning.sources.push(src("NSK", "V-4", "1500"));
    c.planning.missing_parts = MissingParts::Ignore;
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    // Order of 2: the felt is not reserved, it is planned at its source price 1,500 per
    // machine (plan 4,800 + 400 + 1,500 + 1,500 labour = 8,200).
    ok(&mut k, &create_fg("PO-80", "2", Segment::Plant, d(2026, 8, 3)));
    assert_eq!(res(&k, "PO-80").len(), 2);
    let po = &k.state.controlling.production["PO-80"].order;
    assert!(po.plan.iter().any(|i| i.resource == Resource::Material(s("NSK")) && i.quantity == dec("1") && i.price == dec("1500")));
    assert_eq!(po.plan.iter().map(|i| i.value()).sum::<Decimal>(), dec("8200"));
    release(&mut k, Obj::order("PO-80"), d(2026, 8, 3));
    // Purchase order from the source (V-4, 2 x 1,500), assigned to the order; its receipt
    // charges the order: Dr consumption 510900 on PO-80 3,000, Cr GR/IR 3,000.
    let buy =
        |po: &str| prod_req(ProductionRequest::Purchase(OrderPurchase { order: s("PO-80"), material: s("NSK"), po: s(po), date: d(2026, 8, 4) }));
    ok(&mut k, &buy("PO-NS-1"));
    let line: ledger_kernel::po_receipt::ReceiptLine =
        serde_json::from_value(serde_json::json!({"po": "PO-NS-1", "item": 10, "quantity": "2"})).expect("receipt line");
    let gr = ok(
        &mut k,
        &Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Receipt(Box::new(ledger_kernel::po_receipt::OrderReceipt {
            date: d(2026, 8, 12),
            delivery_note: None,
            bill_of_lading: None,
            text: None,
            lines: vec![line],
        }))),
    );
    assert_eq!(by_account(&gr), amounts(&[("510900", "3000"), ("270200", "-3000")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-80")), dec("3000"));
    assert_eq!(rule_reason(refused(&mut k, &buy("PO-NS-2"))), "non-stock item NSK already ordered");
    let other =
        prod_req(ProductionRequest::Purchase(OrderPurchase { order: s("PO-80"), material: s("M-100"), po: s("PO-NS-3"), date: d(2026, 8, 4) }));
    assert_eq!(rule_reason(refused(&mut k, &other)), "not a non-stock item of the order");
}

/// A material inspected on production receipt (QUA-003) goes into quality stock with an
/// inspection lot whether its order's output is received through controlling or through
/// production planning (a receipt, or the automatic receipt of the last confirmation).
#[test]
fn planning_receipt_bypasses_production_inspection_lot() {
    use ledger_kernel::logistics::{StockKey, StockType};
    use ledger_kernel::quality::{CertificateControl, InspectionSetup, LotOrigin};
    let mut c = cfg();
    c.quality.setup.push(InspectionSetup {
        material: s("FG-5"),
        plant: s(PLANT),
        origin: LotOrigin::Production,
        post_to_quality: true,
        skip: false,
        certificate: CertificateControl::None,
        cost_center: None,
    });
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "4", "400", d(2026, 4, 10));
    k.config.planning.missing_parts = MissingParts::Ignore;
    ok(
        &mut k,
        &prod_req(ProductionRequest::Create(CreateOrder {
            order: s("PO-40"),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("1"),
            date: d(2026, 8, 3),
            profit_center: None,
        })),
    );
    release(&mut k, Obj::order("PO-40"), d(2026, 8, 3));
    ok(&mut k, &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-40"), date: d(2026, 8, 12), material: None, quantity: dec("1") })));
    let quality = k.state.logistics.bucket(&k.state, &StockKey::new("FG-5", PLANT, "", StockType::Quality));
    assert_eq!(quality, dec("1"));
    let lots: Vec<_> = k.state.quality.lots.values().filter(|l| l.origin == LotOrigin::Production).collect();
    assert_eq!(lots.len(), 1);
    assert_eq!(lots.first().map(|l| (l.quantity, l.order.clone())), Some((dec("1"), Some(s("PO-40")))));
}

// ---------------------------------------------------------------- review fixes

/// Component prices (moving price): plates 2,400, bearings 100.
fn priced(k: &mut Kernel) {
    stock_in(k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(k, "M-200", "5", "500", d(2026, 4, 10));
}

/// Issue #142: a base quantity of zero on a bill of material or an operation (internal or
/// external) is refused instead of divided by; the configuration check names it.
#[test]
fn issue_142_zero_base_quantity_refused() {
    let create = |order: &str| {
        prod_req(ProductionRequest::Create(CreateOrder {
            order: s(order),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("2"),
            date: d(2026, 8, 3),
            profit_center: None,
        }))
    };
    // Scenario A: external operation 30 (500 INR per base quantity) with base quantity 0.
    let mut c = cfg();
    if let Some(r) = c.planning.routings.first_mut() {
        r.operations.push(planning::Operation {
            work_center: None,
            base_quantity: Decimal::ZERO,
            external: Some(ExternalProcessing { vendor: s("V-9"), price: dec("500"), currency: s("INR"), delivery_days: 2 }),
            ..op(30, "K-EXT", &[])
        });
    }
    assert_eq!(planning::check_config(&c), Err(s("routing FG-5 operation 30: base quantity must be positive")));
    let mut k = Kernel::new(c);
    priced(&mut k);
    assert_eq!(rule_reason(refused(&mut k, &create("PO-90"))), "base quantity must be positive");
    assert!(k.state.planning.orders.is_empty());

    // An internal operation (20: 0.5 h per piece) with base quantity 0.
    let mut c = cfg();
    if let Some(o) = c.planning.routings.first_mut().and_then(|r| r.operations.get_mut(1)) {
        o.base_quantity = Decimal::ZERO;
    }
    let mut k = Kernel::new(c);
    priced(&mut k);
    assert_eq!(rule_reason(refused(&mut k, &create("PO-91"))), "base quantity must be positive");

    // Scenario B: bill of material with base quantity 0, no planning run before: a manual
    // planned order and a production order are refused.
    let mut c = cfg();
    if let Some(b) = c.planning.boms.first_mut() {
        b.base_quantity = Decimal::ZERO;
    }
    assert_eq!(planning::check_config(&c), Err(s("bill of material FG-5: base quantity must be positive")));
    let mut k = Kernel::new(c);
    priced(&mut k);
    let pl = Request::Planning(PlanningRequest::PlannedOrder(PlannedOrderChange {
        date: d(2026, 8, 1),
        change: PlannedChange::Create {
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("2"),
            available: d(2026, 8, 20),
        },
    }));
    assert_eq!(rule_reason(refused(&mut k, &pl)), "base quantity must be positive");
    assert_eq!(rule_reason(refused(&mut k, &create("PO-92"))), "base quantity must be positive");
}

/// Issue #145: a quantity change re-explodes the bill of material: a fixed-quantity item
/// stays at its quantity per order and is backflushed in full.
#[test]
fn issue_145_quantity_change_keeps_fixed_quantity_items() {
    let mut c = cfg();
    // Bearing M-200 now 1 per order (fixed), backflushed at operation 20.
    if let Some(i) = c.planning.boms.first_mut().and_then(|b| b.items.get_mut(1)) {
        i.quantity = Decimal::ONE;
        i.fixed_quantity = true;
    }
    c.planning.missing_parts = MissingParts::Ignore;
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "5", "500", d(2026, 4, 10));
    ok(
        &mut k,
        &prod_req(ProductionRequest::Create(CreateOrder {
            order: s("PO-30"),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("2"),
            date: d(2026, 8, 3),
            profit_center: None,
        })),
    );
    assert_eq!(res(&k, "PO-30"), vec![(1, s("M-100"), dec("4"), Decimal::ZERO, false), (2, s("M-200"), dec("1"), Decimal::ZERO, true)]);
    // Down to 1: plates 2 x 1 = 2; the bearing stays 1 (not 1 x 1/2 = 0.5).
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PO-30"), date: d(2026, 8, 4), quantity: dec("1") })));
    assert_eq!(res(&k, "PO-30"), vec![(1, s("M-100"), dec("2"), Decimal::ZERO, false), (2, s("M-200"), dec("1"), Decimal::ZERO, true)]);
    // The milestone 20 for 1 piece backflushes the whole bearing: 1 x 100 = 100 INR; the yield
    // is received at the standard 6,700.
    release(&mut k, Obj::order("PO-30"), d(2026, 8, 4));
    let c20 = ok(&mut k, &conf("PO-30", 20, "1", "0", d(2026, 8, 20)));
    assert_eq!(by_account(&c20), amounts(&[("510900", "100"), ("441400", "-100"), ("840900", "6700"), ("976600", "-6700")]));
    assert_eq!(res(&k, "PO-30")[1].3, dec("1"));
}

/// Issue #148: the quantity expected at an operation is the order quantity less the scrap of
/// all earlier operations; a milestone records its scrap once.
#[test]
fn issue_148_cumulative_scrap_limits_later_operations() {
    let mut c = cfg();
    c.planning.missing_parts = MissingParts::Ignore;
    c.planning.control_keys.insert(s("K-AR"), key(Confirmation::Optional, false, true));
    if let Some(m) = c.planning.materials.iter_mut().find(|m| m.material == "FG-5") {
        m.over_tolerance_pct = Decimal::ZERO;
    }
    // No backflush in this example: components not assigned to operations.
    if let Some(b) = c.planning.boms.first_mut() {
        for i in &mut b.items {
            i.operation = None;
        }
    }
    if let Some(r) = c.planning.routings.first_mut() {
        r.operations = vec![op(10, "K-OPT", &["0", "1"]), op(20, "K-OPT", &["0", "1"]), op(30, "K-AR", &["0", "1"])];
    }
    let mut k = Kernel::new(c);
    priced(&mut k);
    let create = |order: &str| {
        prod_req(ProductionRequest::Create(CreateOrder {
            order: s(order),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("10"),
            date: d(2026, 8, 3),
            profit_center: None,
        }))
    };
    ok(&mut k, &create("PO-40"));
    release(&mut k, Obj::order("PO-40"), d(2026, 8, 3));
    // 10: 9 good, 1 scrap; 20: 8 good, 1 scrap of the 9 that arrived.
    ok(&mut k, &conf("PO-40", 10, "9", "1", d(2026, 8, 10)));
    ok(&mut k, &conf("PO-40", 20, "8", "1", d(2026, 8, 11)));
    // 10 - 1 - 1 = 8 reach operation 30.
    assert_eq!(plan(&k, "PO-40").expected_at(30), dec("8"));
    let e = refused(&mut k, &conf("PO-40", 30, "9", "0", d(2026, 8, 12)));
    assert_eq!(rule_reason(e), "operation 30 confirmed 9 above the 8 expected");
    // 8 confirmed and received at the standard: 8 x 6,700 = 53,600 INR.
    let c30 = ok(&mut k, &conf("PO-40", 30, "8", "0", d(2026, 8, 12)));
    assert_eq!(by_account(&c30), amounts(&[("840900", "53600"), ("976600", "-53600")]));

    // A milestone at 20 confirms 10 with it: the scrap is recorded at 20 only, so 9 reach 30.
    if let Some(o) = k.config.planning.routings.first_mut().and_then(|r| r.operations.get_mut(1)) {
        o.control_key = s("K-MS");
    }
    ok(&mut k, &create("PO-41"));
    release(&mut k, Obj::order("PO-41"), d(2026, 8, 3));
    ok(&mut k, &conf("PO-41", 20, "9", "1", d(2026, 8, 10)));
    let p = plan(&k, "PO-41");
    let pr = |n: u32| p.progress.get(&n).map(|x| (x.yield_quantity, x.scrap)).unwrap_or_default();
    assert_eq!(pr(10), (dec("10"), Decimal::ZERO));
    assert_eq!(pr(20), (dec("9"), dec("1")));
    assert_eq!(p.expected_at(30), dec("9"));
}

/// Issue #150: the missing-parts check at release counts only stock available to planning:
/// bearings in quality inspection are missing unless planning counts quality stock.
#[test]
fn issue_150_missing_parts_ignore_quality_stock() {
    use ledger_kernel::logistics::{LogisticsRequest, StockType, TransferPosting};
    let mut c = cfg();
    c.logistics.transfer_postings.insert(
        s("TR_FREE_QI"),
        TransferPosting { description: s("Unrestricted to quality inspection"), from: Some(StockType::Unrestricted), to: Some(StockType::Quality) },
    );
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    // All 10 bearings into quality inspection.
    let m = ledger_kernel::stock_types::StockMovement {
        movement_type: s("TR_FREE_QI"),
        date: d(2026, 4, 11),
        material: s("M-200"),
        plant: s(PLANT),
        quantity: dec("10"),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    };
    ok(&mut k, &Request::Logistics(LogisticsRequest::StockMovement(Box::new(m))));
    ok(
        &mut k,
        &prod_req(ProductionRequest::Create(CreateOrder {
            order: s("PO-50"),
            material: s("FG-5"),
            plant: s(PLANT),
            segment: Segment::Plant,
            quantity: dec("2"),
            date: d(2026, 8, 3),
            profit_center: None,
        })),
    );
    // The order needs 8 bearings; none is unrestricted.
    let e = refused(&mut k, &prod_req(ProductionRequest::Release(od("PO-50", d(2026, 8, 3)))));
    assert_eq!(rule_reason(e), "missing parts: M-200 8");
    // Where planning counts quality stock as available, the 10 cover the 8.
    k.config.planning.quality_available = true;
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-50", d(2026, 8, 3)))));
}

// ---------------------------------------------------------------- PLN-099, PLN-105, PLN-106

/// (account, document amount, INR, USD) per line, sorted.
fn postings(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn want(rows: &[(&str, &str, &str, &str)]) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = rows.iter().map(|(a, x, l, g)| (s(a), dec(x), dec(l), dec(g))).collect();
    v.sort();
    v
}

/// PLN-099: with non-valuated object stock, an order for a project element or a sales-order item
/// receives quantity only and settles its whole cost to the object. Steel 2 x 2,400 = 4,800
/// INR (57.83 USD at 83) is issued to each order; the receipt posts nothing; the settlement
/// moves the 4,800 from the order to W-1 (or to the sales-order item's profitability segment)
/// on the internal settlement element 993300.
#[test]
fn planning_099_receipt_into_non_valuated_object_stock_settles_to_the_object() {
    let mut c = cfg();
    c.inventory.non_valuated_object_stock = true;
    c.planning.object_settlement_element = Some(s("993300"));
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    let so = Obj::Market([(s("sales_order"), s("SO-1/10")), (s("product"), s("FG-5"))].into_iter().collect());
    for (order, seg, receiver) in
        [("PO-70", Segment::Project { wbs: s("W-1") }, Obj::wbs("W-1")), ("PO-71", Segment::SalesOrder { order: s("SO-1"), item: 10 }, so)]
    {
        ok(&mut k, &create_fg(order, "1", seg.clone(), d(2026, 8, 3)));
        ok(&mut k, &prod_req(ProductionRequest::Release(od(order, d(2026, 8, 3)))));
        let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw(order, Some(1), None, "2", d(2026, 8, 4)))));
        assert_eq!(postings(&iss), want(&[("510900", "4800", "4800", "57.83"), ("441400", "-4800", "-4800", "-57.83")]));
        let gr = ok(&mut k, &receive_fg(order, "1", d(2026, 8, 10)));
        assert!(gr.lines.is_empty(), "{order}: a non-valuated receipt posts no ledger line");
        assert_eq!(k.state.controlling.production[order].delivered, dec("1"));
        let owner = seg.owner();
        let held: Decimal = k.state.logistics.stock.iter().filter(|(x, _)| x.material == "FG-5" && x.owner == owner).map(|(_, q)| *q).sum();
        assert_eq!(held, dec("1"), "{order}: one machine in {owner}'s stock");
        assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, Decimal::ZERO);
        let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od(order, d(2026, 8, 31)))));
        assert!(st.lines.is_empty(), "{order}: settlement inside cost accounting");
        let co = st.controlling.as_ref().unwrap_or_else(|| panic!("no co record"));
        let entries: Vec<(Obj, String, Decimal, Decimal)> =
            co.entries.iter().map(|e| (e.object.clone(), e.element.clone(), e.local, e.group)).collect();
        assert_eq!(
            entries,
            vec![(receiver.clone(), s("993300"), dec("4800"), dec("57.83")), (Obj::order(order), s("993300"), dec("-4800"), dec("-57.83")),]
        );
        assert_eq!(k.state.controlling.balance(&Obj::order(order), None).local, Decimal::ZERO);
        assert_eq!(k.state.controlling.balance(&receiver, None).local, dec("4800"));
    }
    // Without a settlement element the settlement is refused.
    k.config.planning.object_settlement_element = None;
    ok(&mut k, &create_fg("PO-72", "1", Segment::Project { wbs: s("W-1") }, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-72", d(2026, 8, 3)))));
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-72", Some(1), None, "1", d(2026, 8, 4)))));
    ok(&mut k, &receive_fg("PO-72", "1", d(2026, 8, 10)));
    let e = refused(&mut k, &prod_req(ProductionRequest::Settle(od("PO-72", d(2026, 8, 31)))));
    assert_eq!(rule_reason(e), "no settlement element for orders of non-valuated object stock");
}

/// PLN-095 with PLN-099 (build decision 34): with non-valuated object stock the confirmation of
/// the last operation receives the yield automatically, quantity only. PO-73 for W-1, 1
/// machine: plates 2 x 2,400 = 4,800 (57.83 USD at 83) issued; the milestone 20 confirms 10
/// with it: 1 h + 1.5 h = 1,500 (18.07 USD) and 0.5 h = 300 (3.61 USD) in cost accounting;
/// bearings 4 x 100 = 400 (4.82 USD) backflushed; the machine goes into W-1's project stock
/// with no ledger line. The settlement moves 7,000 (84.33 USD) to W-1.
#[test]
fn planning_095_099_automatic_receipt_into_non_valuated_object_stock() {
    let mut c = cfg();
    c.inventory.non_valuated_object_stock = true;
    c.planning.object_settlement_element = Some(s("993300"));
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-73", "1", Segment::Project { wbs: s("W-1") }, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-73", d(2026, 8, 3)))));
    let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-73", Some(1), None, "2", d(2026, 8, 4)))));
    assert_eq!(postings(&iss), want(&[("510900", "4800", "4800", "57.83"), ("441400", "-4800", "-4800", "-57.83")]));
    let held =
        |k: &Kernel| -> Decimal { k.state.logistics.stock.iter().filter(|(x, _)| x.material == "FG-5" && x.owner == "W-1").map(|(_, q)| *q).sum() };
    let c20 = ok(&mut k, &conf("PO-73", 20, "1", "0", d(2026, 8, 20)));
    assert_eq!(postings(&c20), want(&[("510900", "400", "400", "4.82"), ("441400", "-400", "-400", "-4.82")]));
    assert_eq!(k.state.controlling.production["PO-73"].delivered, dec("1"));
    assert_eq!(held(&k), dec("1"));
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, Decimal::ZERO);
    assert_eq!(plan(&k, "PO-73").progress.keys().copied().collect::<Vec<_>>(), vec![10, 20]);
    let bal = k.state.controlling.balance(&Obj::order("PO-73"), None);
    assert_eq!((bal.local, bal.group), (dec("7000"), dec("84.33")));
    // Cancelled: the receipt goes back with the confirmation.
    ok(&mut k, &reverse(&c20.number, d(2026, 8, 20)));
    assert_eq!(k.state.controlling.production["PO-73"].delivered, Decimal::ZERO);
    assert_eq!(held(&k), Decimal::ZERO);
    assert!(plan(&k, "PO-73").progress.is_empty());
    ok(&mut k, &conf("PO-73", 20, "1", "0", d(2026, 8, 21)));
    assert_eq!(held(&k), dec("1"));
    let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-73", d(2026, 8, 31)))));
    assert!(st.lines.is_empty());
    let co = st.controlling.as_ref().unwrap_or_else(|| panic!("no co record"));
    let entries: Vec<(Obj, String, Decimal, Decimal)> = co.entries.iter().map(|e| (e.object.clone(), e.element.clone(), e.local, e.group)).collect();
    assert_eq!(
        entries,
        vec![(Obj::wbs("W-1"), s("993300"), dec("7000"), dec("84.33")), (Obj::order("PO-73"), s("993300"), dec("-7000"), dec("-84.33"))]
    );
    // An operation that is not the last one, or a zero yield, receives nothing.
    ok(&mut k, &create_fg("PO-74", "1", Segment::Project { wbs: s("W-1") }, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-74", d(2026, 8, 3)))));
    ok(&mut k, &conf("PO-74", 10, "1", "0", d(2026, 8, 10)));
    assert_eq!(k.state.controlling.production["PO-74"].delivered, Decimal::ZERO);
}

/// W-1 as a project of its own, keeping project stock valuated or not (PROJ-032).
fn project_w1(c: &mut Config, valuated: bool) {
    use ledger_kernel::projects::{Project, ProjectData, ProjectStockSettings};
    c.projects.projects.insert(
        s("W-1"),
        Project {
            description: s("Headbox rebuild"),
            availability: None,
            user_status_profile: None,
            teco_blocks_commitments: true,
            teco_refuses_orders: false,
            parent_first_release: true,
            settlement_rule_required: None,
            data: ProjectData::default(),
        },
    );
    c.projects.project_stock.insert(s("W-1"), ProjectStockSettings { valuated });
}

/// PROJ-035: the project's own choice of project stock decides how an order for its project element
/// receives, whatever the materials default says.
///
/// (1) Materials default valuated, project W-1 non-valuated: steel 2 x 2,400 = 4,800 INR
/// (24,000 INR / 83 = 289.16 USD for the 10 plates, 2/10 of it = 57.83 USD) is issued to
/// PO-75; the receipt of the machine posts nothing (1 in W-1's project stock, quantity only);
/// the settlement moves 4,800 INR / 57.83 USD from the order to W-1 on element 993300.
///
/// (2) Materials default non-valuated, project W-1 valuated: the order PO-76 receives into
/// W-1's valuation record at the machine's standard 6,700 INR (6,700 / 83 = 80.72 USD):
/// Dr finished goods 840900 6,700 / Cr factory output 976600 6,700 with the order. A sales
/// order item still follows the materials default (PO-77 receives quantity only).
#[test]
fn projects_035_production_order_receipt_follows_the_project_stock_choice() {
    let mut c = cfg();
    c.planning.object_settlement_element = Some(s("993300"));
    project_w1(&mut c, false);
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    let seg = Segment::Project { wbs: s("W-1") };
    ok(&mut k, &create_fg("PO-75", "1", seg.clone(), d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-75", d(2026, 8, 3)))));
    let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-75", Some(1), None, "2", d(2026, 8, 4)))));
    assert_eq!(postings(&iss), want(&[("510900", "4800", "4800", "57.83"), ("441400", "-4800", "-4800", "-57.83")]));
    let gr = ok(&mut k, &receive_fg("PO-75", "1", d(2026, 8, 10)));
    assert!(gr.lines.is_empty(), "a receipt into non-valuated project stock posts no ledger line");
    assert_eq!(ledger_kernel::projects::pstock::quantity(&k.config, &k.state, "W-1", "FG-5", PLANT), dec("1"));
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, Decimal::ZERO);
    let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-75", d(2026, 8, 31)))));
    assert!(st.lines.is_empty(), "settlement inside cost accounting");
    let co = st.controlling.as_ref().unwrap_or_else(|| panic!("no co record"));
    let entries: Vec<(Obj, String, Decimal, Decimal)> = co.entries.iter().map(|e| (e.object.clone(), e.element.clone(), e.local, e.group)).collect();
    assert_eq!(
        entries,
        vec![(Obj::wbs("W-1"), s("993300"), dec("4800"), dec("57.83")), (Obj::order("PO-75"), s("993300"), dec("-4800"), dec("-57.83"))]
    );
    assert_eq!(k.state.controlling.balance(&Obj::order("PO-75"), None).local, Decimal::ZERO);
    assert_eq!(k.state.controlling.balance(&Obj::wbs("W-1"), None).local, dec("4800"));

    let mut c = cfg();
    c.inventory.non_valuated_object_stock = true;
    c.planning.object_settlement_element = Some(s("993300"));
    project_w1(&mut c, true);
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-76", "1", seg, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-76", d(2026, 8, 3)))));
    let gr = ok(&mut k, &receive_fg("PO-76", "1", d(2026, 8, 10)));
    assert_eq!(postings(&gr), want(&[("840900", "6700", "6700", "80.72"), ("976600", "-6700", "-6700", "-80.72")]));
    assert!(gr.lines.iter().any(|l| l.account == "976600" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-76")));
    let key = ledger_kernel::valuation::object_key(PLANT, ledger_kernel::valuation::PROJECT, "W-1");
    let held = k.state.stock_of("FG-5", &key);
    assert_eq!((held.quantity, held.local, held.group), (dec("1"), dec("6700"), dec("80.72")));
    assert_eq!(k.state.controlling.production["PO-76"].delivered, dec("1"));
    // The sales-order item keeps the materials default: quantity only.
    ok(&mut k, &create_fg("PO-77", "1", Segment::SalesOrder { order: s("SO-1"), item: 10 }, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-77", d(2026, 8, 3)))));
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-77", Some(1), None, "2", d(2026, 8, 4)))));
    assert!(ok(&mut k, &receive_fg("PO-77", "1", d(2026, 8, 10))).lines.is_empty());
}

fn stock_at(k: &mut Kernel, material: &str, sloc: &str, qty: &str, value: &str) {
    let m = ledger_kernel::stock_types::StockMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 10),
        material: s(material),
        plant: s(PLANT),
        quantity: dec(qty),
        storage_location: Some(s(sloc)),
        stock_type: ledger_kernel::logistics::StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        reason: None,
    };
    ok(k, &Request::Logistics(ledger_kernel::logistics::LogisticsRequest::StockMovement(Box::new(m))));
}

fn stage(order: &str, item: u32, quantity: Option<&str>) -> Request {
    Request::Planning(PlanningRequest::Stage(staging::Stage { order: s(order), item, date: d(2026, 8, 3), quantity: quantity.map(dec) }))
}

/// PLN-105: order PO-80 for 2 machines reserves steel 4 (operation 10) and bearings 8
/// (operation 20); both operations run at WC-1, whose supply area is storage location PSA1.
/// Staging moves the open quantities from the warehouse 0001, quantity only.
#[test]
fn planning_105_staging_to_the_production_supply_area() {
    use ledger_kernel::logistics::{StockKey, StockType, TransferPosting};
    let mut c = cfg();
    c.logistics
        .transfer_postings
        .insert(s("TR_LOCATION"), TransferPosting { description: s("Storage location to storage location"), from: None, to: None });
    c.planning.staging = Some(staging::StagingSettings {
        movement_type: s("TR_LOCATION"),
        from: s("MAIN"),
        supply_areas: [(s("WC-1"), s("PSA1"))].into_iter().collect(),
    });
    let mut k = Kernel::new(c);
    stock_at(&mut k, "M-100", "MAIN", "10", "24000");
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-80", "2", Segment::Plant, d(2026, 8, 3)));
    let list = |k: &Kernel| -> Vec<(u32, String, String, String, Decimal)> {
        staging::pull_list(&k.config, &k.state, "PO-80")
            .unwrap_or_else(|e| panic!("{e:?}"))
            .into_iter()
            .map(|p| (p.item, p.material, p.from, p.to, p.quantity))
            .collect()
    };
    assert_eq!(list(&k), vec![(1, s("M-100"), s("MAIN"), s("PSA1"), dec("4")), (2, s("M-200"), s("MAIN"), s("PSA1"), dec("8"))]);
    // 3 of the 4 plates, then the rest: no ledger line; 0001 10 -> 6, PSA1 0 -> 4.
    let doc = ok(&mut k, &stage("PO-80", 1, Some("3")));
    assert!(doc.lines.is_empty());
    assert_eq!(list(&k)[0].4, dec("1"));
    ok(&mut k, &stage("PO-80", 1, None));
    let bucket = |k: &Kernel, sloc: &str| {
        k.state.logistics.stock.get(&StockKey::new("M-100", PLANT, sloc, StockType::Unrestricted)).copied().unwrap_or_default()
    };
    assert_eq!((bucket(&k, "MAIN"), bucket(&k, "PSA1")), (dec("6"), dec("4")));
    assert_eq!(k.state.planning.staged.get(&(s("PO-80"), 1)), Some(&dec("4")));
    assert_eq!(list(&k), vec![(2, s("M-200"), s("MAIN"), s("PSA1"), dec("8"))]);
    assert_eq!(rule_reason(refused(&mut k, &stage("PO-80", 2, Some("9")))), "staging 9 above the 8 on the pull list");
    assert_eq!(rule_reason(refused(&mut k, &stage("PO-80", 1, None))), "reservation item 1 has nothing to stage");
    // The plant's stock value is untouched.
    assert_eq!(k.state.stock_of("M-100", PLANT).local, dec("24000"));
}

fn batch_in(k: &mut Kernel, material: &str, batch: &str, qty: &str, value: &str) {
    ok(
        k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date: d(2026, 4, 10),
            material: s(material),
            plant: ledger_kernel::valuation::type_key(PLANT, batch),
            quantity: dec(qty),
            value: Some(dec(value)),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
}

fn batch_req(r: batch::BatchRequest) -> Request {
    Request::Planning(PlanningRequest::Batch(r))
}

/// PLN-106: steel and machines are batch-valued; steel at the standard price 2,500. Batch
/// B-01 holds 3, B-02 holds 5. Order PO-90 for 2 machines reserves 4 plates.
#[test]
fn planning_106_batches_at_issue_and_receipt() {
    use ledger_kernel::inventory_state::SplitValuation;
    let mut c = cfg();
    for m in ["M-100", "FG-5"] {
        c.inventory.split.insert(s(m), SplitValuation { types: BTreeMap::new(), batch: true });
    }
    c.planning.missing_parts = MissingParts::Ignore;
    if let Some(m) = c.materials.get_mut("M-100") {
        m.price_control = PriceControl::Standard;
        m.standard_price = Some(dec("2500"));
    }
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    batch_in(&mut k, "M-100", "B-01", "3", "7500");
    batch_in(&mut k, "M-100", "B-02", "5", "12500");
    ok(&mut k, &create_fg("PO-90", "2", Segment::Plant, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-90", d(2026, 8, 3)))));
    assert_eq!(batch::determine(&k.state, "M-100", PLANT, dec("4")), Some(s("B-02")));
    // Batch determination: B-01 (3) does not cover 4, B-02 does: 4 x 2,500 = 10,000 INR,
    // 120.48 USD.
    let iss = ok(
        &mut k,
        &batch_req(batch::BatchRequest::Issue(batch::BatchIssue {
            order: s("PO-90"),
            date: d(2026, 8, 4),
            item: 1,
            quantity: dec("4"),
            batch: None,
            final_issue: false,
        })),
    );
    assert_eq!(postings(&iss), want(&[("510900", "10000", "10000", "120.48"), ("441400", "-10000", "-10000", "-120.48")]));
    assert!(iss.lines.iter().any(|l| l.account == "441400" && l.plant.as_deref() == Some("P1#B-02")));
    assert_eq!(k.state.stock_of("M-100", "P1#B-02").quantity, dec("1"));
    assert_eq!(plan(&k, "PO-90").reservations[0].withdrawn, dec("4"));
    // 2 more: B-01 (3) is the first batch that covers 2: 5,000 INR, 60.24 USD.
    let more = batch::BatchIssue { order: s("PO-90"), date: d(2026, 8, 4), item: 1, quantity: dec("2"), batch: None, final_issue: false };
    let iss2 = ok(&mut k, &batch_req(batch::BatchRequest::Issue(more.clone())));
    assert_eq!(postings(&iss2), want(&[("510900", "5000", "5000", "60.24"), ("441400", "-5000", "-5000", "-60.24")]));
    let e = refused(&mut k, &batch_req(batch::BatchRequest::Issue(batch::BatchIssue { quantity: dec("3"), ..more })));
    assert_eq!(rule_reason(e), "no batch covers 3");
    // Receipt of the 2 machines into new batch FG-B1 at the standard 6,700: 13,400 INR,
    // 161.45 USD, crediting the order.
    let gr = ok(
        &mut k,
        &batch_req(batch::BatchRequest::Receive(batch::BatchReceipt {
            order: s("PO-90"),
            date: d(2026, 8, 10),
            quantity: dec("2"),
            batch: s("FG-B1"),
        })),
    );
    assert_eq!(postings(&gr), want(&[("840900", "13400", "13400", "161.45"), ("976600", "-13400", "-13400", "-161.45")]));
    assert!(gr.lines.iter().any(|l| l.account == "976600" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-90")));
    assert_eq!(k.state.stock_of("FG-5", "P1#FG-B1").quantity, dec("2"));
    assert_eq!(k.state.controlling.production["PO-90"].delivered, dec("2"));
    // The issue of B-02 is reversed exactly; the reservation gives the 4 back.
    ok(&mut k, &reverse(&iss.number, d(2026, 8, 12)));
    assert_eq!(plan(&k, "PO-90").reservations[0].withdrawn, dec("2"));
    assert_eq!(k.state.stock_of("M-100", "P1#B-02").quantity, dec("5"));
}

/// Batch-valued steel at moving price: no plant-level record, so the order is planned at the
/// plant's summary over its batches (B-01 3 x 2,400, B-02 5 x 2,600: 20,200 / 8 = 2,525). The
/// issue of 4 from B-02 costs 10,400 INR (125.30 USD, 4/5 of the batch's 156.63): input price
/// variance 10,400 - 4 x 2,525 = 300.
#[test]
fn planning_106_batch_valued_moving_price_component_is_planned_at_the_plant_summary() {
    use ledger_kernel::inventory_state::SplitValuation;
    let mut c = cfg();
    c.inventory.split.insert(s("M-100"), SplitValuation { types: BTreeMap::new(), batch: true });
    c.planning.missing_parts = MissingParts::Ignore;
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    batch_in(&mut k, "M-100", "B-01", "3", "7200");
    batch_in(&mut k, "M-100", "B-02", "5", "13000");
    assert_eq!(k.state.stock_of("M-100", PLANT).quantity, Decimal::ZERO);
    ok(&mut k, &create_fg("PO-91", "2", Segment::Plant, d(2026, 8, 3)));
    let price = k.state.controlling.production["PO-91"]
        .order
        .plan
        .iter()
        .find(|i| i.resource == Resource::Material(s("M-100")))
        .map(|i| (i.quantity, i.price));
    assert_eq!(price, Some((dec("2"), dec("2525"))));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-91", d(2026, 8, 3)))));
    let iss = ok(
        &mut k,
        &batch_req(batch::BatchRequest::Issue(batch::BatchIssue {
            order: s("PO-91"),
            date: d(2026, 8, 4),
            item: 1,
            quantity: dec("4"),
            batch: Some(s("B-02")),
            final_issue: false,
        })),
    );
    assert_eq!(postings(&iss), want(&[("510900", "10400", "10400", "125.30"), ("441400", "-10400", "-10400", "-125.30")]));
    let v = controlling::production::variances(&k.config, &k.state, "PO-91").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(v.get(&VarianceCategory::InputPrice), Some(&dec("300")));
}

/// MAT-197 (the materials spec, `materials_ext::layers`): specific identification by lot through
/// production. Steel M-100 and machines FG-5 are identified by lot (batch-valued, moving price).
/// B-01 holds 3 at 7,200 when order PO-93 for 2 machines is created, so the order is planned
/// at 2,400 a plate: 2 x 2,400 + 4 x 100 + 2.5 h x 600 = 6,700 a machine. Lot B-02 then
/// receives 5 at 13,000 (2,600 each) and 5 at 14,000 (2,800 each) on 3 Aug. The issue of 4
/// from B-02 costs the lot's oldest receipt: 4 x 2,600 = 10,400 INR (156.63 USD x 4/5 =
/// 125.30), where the lot's moving average would give 4 x 2,700 = 10,800. The receipt of the 2
/// machines into lot FG-B1 at the order's 6,700 a machine opens a layer of 13,400 INR (161.45
/// USD). The reversal of the issue gives B-02 its two receipts back exactly.
#[test]
fn materials_197_specific_lots_through_production_issue_and_receipt() {
    use ledger_kernel::inventory_state::SplitValuation;
    use ledger_kernel::materials_ext::layers::{layers_of, CostFlow, CostFlowSettings};
    let mut c = cfg();
    for m in ["M-100", "FG-5"] {
        c.inventory.split.insert(s(m), SplitValuation { types: BTreeMap::new(), batch: true });
    }
    c.materials_options.cost_flow = Some(CostFlowSettings {
        materials: BTreeMap::from([(s("M-100"), CostFlow::SpecificLot), (s("FG-5"), CostFlow::SpecificLot)]),
        ..CostFlowSettings::default()
    });
    c.planning.missing_parts = MissingParts::Ignore;
    if let Some(m) = c.materials.get_mut("FG-5") {
        m.price_control = PriceControl::Moving;
    }
    let mut k = Kernel::new(c);
    let lot_in = |k: &mut Kernel, batch: &str, qty: &str, value: &str, date: Date| {
        ok(
            k,
            &Request::GoodsMovement(GoodsMovement {
                movement_type: s("GR_INITIAL"),
                date,
                material: s("M-100"),
                plant: ledger_kernel::valuation::type_key(PLANT, batch),
                quantity: dec(qty),
                value: Some(dec(value)),
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            }),
        );
    };
    let lots = |k: &Kernel, mat: &str, batch: &str| {
        layers_of(&k.state, mat, &ledger_kernel::valuation::type_key(PLANT, batch))
            .into_iter()
            .map(|(_, l)| (l.quantity, l.local))
            .collect::<Vec<_>>()
    };
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    lot_in(&mut k, "B-01", "3", "7200", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-93", "2", Segment::Plant, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-93", d(2026, 8, 3)))));
    lot_in(&mut k, "B-02", "5", "13000", d(2026, 8, 3));
    lot_in(&mut k, "B-02", "5", "14000", d(2026, 8, 3));
    let iss = ok(
        &mut k,
        &batch_req(batch::BatchRequest::Issue(batch::BatchIssue {
            order: s("PO-93"),
            date: d(2026, 8, 4),
            item: 1,
            quantity: dec("4"),
            batch: Some(s("B-02")),
            final_issue: false,
        })),
    );
    assert_eq!(postings(&iss), want(&[("510900", "10400", "10400", "125.30"), ("441400", "-10400", "-10400", "-125.30")]));
    assert_eq!(lots(&k, "M-100", "B-02"), vec![(dec("1"), dec("2600")), (dec("5"), dec("14000"))]);
    assert_eq!(lots(&k, "M-100", "B-01"), vec![(dec("3"), dec("7200"))]);
    let gr = ok(
        &mut k,
        &batch_req(batch::BatchRequest::Receive(batch::BatchReceipt {
            order: s("PO-93"),
            date: d(2026, 8, 10),
            quantity: dec("2"),
            batch: s("FG-B1"),
        })),
    );
    assert_eq!(postings(&gr), want(&[("840900", "13400", "13400", "161.45"), ("976600", "-13400", "-13400", "-161.45")]));
    assert_eq!(lots(&k, "FG-5", "FG-B1"), vec![(dec("2"), dec("13400"))]);
    ok(&mut k, &reverse(&iss.number, d(2026, 8, 12)));
    assert_eq!(lots(&k, "M-100", "B-02"), vec![(dec("5"), dec("13000")), (dec("5"), dec("14000"))]);
}

/// AST-B40: lot-size and mixed-price variances (on by default; `co.variance_split =
/// Some(false)` switches them off). PO-92 for 2 machines,
/// standard price 6,900; plan per unit 6,700 (setup 1 h spread over 2: 2.5 h x 600). One
/// machine is made (steel 2 = 4,800 / 57.83 USD, 3 h = 1,800, bearings 4 = 400 / 4.82 USD,
/// receipt 6,900 / 83.13 USD) and the order completed: balance 100.
/// * with `Some(false)` (no split): input quantity 300 (3 h against 2.5 h), remaining -200;
/// * by default (split): lot size 300 (the setup hour less its half absorbed by one machine) and mixed
///   price (6,700 - 6,900) x 1 = -200.
///
/// The settlement posts the 100 (1.20 USD) to price differences either way.
#[test]
fn assets_b40_lot_size_and_mixed_price_variances() {
    let mut c = cfg();
    if let Some(m) = c.materials.get_mut("FG-5") {
        m.standard_price = Some(dec("6900"));
    }
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-92", "2", Segment::Plant, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-92", d(2026, 8, 3)))));
    let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-92", Some(1), None, "2", d(2026, 8, 4)))));
    assert_eq!(postings(&iss), want(&[("510900", "4800", "4800", "57.83"), ("441400", "-4800", "-4800", "-57.83")]));
    let c20 = ok(&mut k, &conf("PO-92", 20, "1", "0", d(2026, 8, 20)));
    assert_eq!(
        postings(&c20),
        want(&[
            ("510900", "400", "400", "4.82"),
            ("441400", "-400", "-400", "-4.82"),
            ("840900", "6900", "6900", "83.13"),
            ("976600", "-6900", "-6900", "-83.13"),
        ])
    );
    ok(&mut k, &prod_req(ProductionRequest::Complete(od("PO-92", d(2026, 8, 25)))));
    let v = |k: &Kernel| controlling::production::variances(&k.config, &k.state, "PO-92").unwrap_or_else(|e| panic!("{e:?}"));
    // Default (reference behaviour, owner rule 2026-12-14): the split is on.
    assert_eq!(v(&k), vars(&[(VarianceCategory::LotSize, "300"), (VarianceCategory::MixedPrice, "-200")]));
    // Previous behaviour, still available: no split.
    k.config.controlling.variance_split = Some(false);
    assert_eq!(v(&k), vars(&[(VarianceCategory::InputQuantity, "300"), (VarianceCategory::Remaining, "-200")]));
    k.config.controlling.variance_split = None;
    let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-92", d(2026, 8, 31)))));
    assert_eq!(postings(&st), want(&[("333300", "100", "100", "1.20"), ("976600", "-100", "-100", "-1.20")]));
    assert_eq!(k.state.controlling.variances.get(&(s("PO-92"), VarianceCategory::LotSize)), Some(&dec("300")));
    assert_eq!(k.state.controlling.variances.get(&(s("PO-92"), VarianceCategory::MixedPrice)), Some(&dec("-200")));
}

// ---------------------------------------------------------------- PLN-108, PLN-107

/// Master recipe R-1 of FG-5 (the planning bill of material and routing removed): operation
/// 10 on resource WC-1 with phase 11 (setup 1 h, 1.5 h per piece, confirmation required) and
/// phase 12 (0.5 h per piece, milestone, automatic receipt); steel 2 at phase 11, bearings 4
/// at phase 12 (backflushed).
fn recipe_cfg() -> Config {
    use ledger_kernel::planning::process::{MasterRecipe, Phase, RecipeOperation};
    let mut c = cfg();
    c.planning.boms.clear();
    c.planning.routings.clear();
    c.planning.recipes.push(MasterRecipe {
        recipe: s("R-1"),
        material: s("FG-5"),
        plant: s(PLANT),
        base_quantity: Decimal::ONE,
        operations: vec![RecipeOperation {
            number: 10,
            resource: s("WC-1"),
            phases: vec![
                Phase { number: 11, control_key: s("K-REQ"), base_quantity: Decimal::ONE, values: vec![dec("1"), dec("1.5")] },
                Phase { number: 12, control_key: s("K-MS"), base_quantity: Decimal::ONE, values: vec![dec("0"), dec("0.5")] },
            ],
        }],
        materials: vec![
            planning::BomItem { operation: Some(11), ..bi(10, "M-100", "2") },
            planning::BomItem { operation: Some(12), ..bi(20, "M-200", "4") },
        ],
    });
    c
}

fn process_order(order: &str, recipe: &str, qty: &str) -> Request {
    Request::Planning(PlanningRequest::Process(ledger_kernel::planning::process::ProcessOrder {
        order: s(order),
        recipe: s(recipe),
        segment: Segment::Plant,
        quantity: dec(qty),
        date: d(2026, 8, 3),
        profit_center: None,
    }))
}

/// PLN-108: process order PR-1 from recipe R-1 posts as a production order. Created for 1 and
/// changed to 2 (the recipe is exploded again: steel 4 at phase 11, bearings 8 at phase 12);
/// standard 6,700 per machine (4,800 steel + 400 bearings + 2.5 h x 600). Steel 4 x 2,400 =
/// 9,600 (115.66 USD at 83) issued; phase 12 (milestone) confirms 11 with it: 5 h x 600 =
/// 3,000 in cost accounting; bearings 8 x 100 = 800 (9.64 USD) backflushed; the 2 machines
/// received at the standard 13,400 (161.45 USD).
#[test]
fn planning_108_process_order_from_a_master_recipe() {
    let mut k = Kernel::new(recipe_cfg());
    assert_eq!(planning::check_config(&k.config), Ok(()));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    assert_eq!(rule_reason(refused(&mut k, &process_order("PR-9", "R-9", "1"))), "unknown master recipe");
    ok(&mut k, &process_order("PR-1", "R-1", "1"));
    assert_eq!(
        plan(&k, "PR-1").operations.iter().map(|o| (o.number, o.work_center.clone())).collect::<Vec<_>>(),
        vec![(11, Some(s("WC-1"))), (12, Some(s("WC-1")))]
    );
    ok(&mut k, &prod_req(ProductionRequest::ChangeQuantity(ChangeQuantity { order: s("PR-1"), date: d(2026, 8, 3), quantity: dec("2") })));
    assert_eq!(res(&k, "PR-1"), vec![(1, s("M-100"), dec("4"), Decimal::ZERO, false), (2, s("M-200"), dec("8"), Decimal::ZERO, true)]);
    assert_eq!(plan(&k, "PR-1").reservations.iter().map(|r| r.operation).collect::<Vec<_>>(), vec![Some(11), Some(12)]);
    assert_eq!(k.state.controlling.production["PR-1"].order.standard, dec("6700"));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PR-1", d(2026, 8, 3)))));
    let iss = ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PR-1", Some(1), None, "4", d(2026, 8, 4)))));
    assert_eq!(postings(&iss), want(&[("510900", "9600", "9600", "115.66"), ("441400", "-9600", "-9600", "-115.66")]));
    let c12 = ok(&mut k, &conf("PR-1", 12, "2", "0", d(2026, 8, 20)));
    assert_eq!(
        postings(&c12),
        want(&[
            ("510900", "800", "800", "9.64"),
            ("441400", "-800", "-800", "-9.64"),
            ("840900", "13400", "13400", "161.45"),
            ("976600", "-13400", "-13400", "-161.45"),
        ])
    );
    assert_eq!(plan(&k, "PR-1").progress.keys().copied().collect::<Vec<_>>(), vec![11, 12]);
    let bal = k.state.controlling.balance(&Obj::order("PR-1"), None);
    // 9,600 + 3,000 + 800 - 13,400 = 0; group 115.66 + 28.92 + 7.23 (hours per phase) + 9.64
    // - 161.45 = 0.
    assert_eq!((bal.local, bal.group), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, dec("2"));
}

fn rem(r: ledger_kernel::planning::repetitive::RepetitiveRequest) -> Request {
    Request::Planning(PlanningRequest::Repetitive(r))
}

fn report(quantity: &str, point: Option<u32>, date: Date) -> Request {
    use ledger_kernel::planning::repetitive::*;
    rem(RepetitiveRequest::Backflush(RepetitiveBackflush {
        collector: s("PCC-1"),
        date,
        quantity: dec(quantity),
        scrap: Decimal::ZERO,
        reporting_point: point,
    }))
}

/// PLN-107, AST-B42: repetitive manufacturing of FG-5 on cost collector PCC-1 (planning lot
/// 10: setup 0.1 h + 1.5 h + 0.5 h = 2.1 h x 600 = 1,260 + 4,800 + 400 = 6,460 per unit;
/// the product keeps its standard price 6,700).
/// Operation 20 (milestone) is the reporting point; it covers operations 10 and 20.
/// * 3 reported at 20: steel 6 x 2,400 = 14,400 (173.50 USD: 6/10 of the stock's 289.16),
///   bearings 12 x 100 = 1,200
///   (14.46 USD), 6 h x 600 = 3,600 in cost accounting.
/// * final 3: nothing left to consume; receipt 3 x 6,700 = 20,100 (242.17 USD).
/// * final 1 without reporting at 20: the point is caught up (steel 4,800 / 57.83, bearings
///   400 / 4.82, 2 h = 1,200) and 6,700 (80.72 USD) received.
/// * period end: balance -1,200 (-14.45 USD) to price differences.
#[test]
fn planning_107_repetitive_manufacturing_with_a_cost_collector() {
    use ledger_kernel::planning::repetitive::*;
    let mut k = Kernel::new(cfg());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "20", "2000", d(2026, 4, 10));
    let create = rem(RepetitiveRequest::Collector(CreateCollector {
        collector: s("PCC-1"),
        material: s("FG-5"),
        plant: s(PLANT),
        date: d(2026, 8, 1),
        lot: Some(dec("10")),
        profit_center: None,
    }));
    let doc = ok(&mut k, &create);
    assert!(doc.lines.is_empty());
    // Planned 6,460 per unit; the standard-price product keeps its standard 6,700.
    let pcc = &k.state.controlling.production["PCC-1"].order;
    assert_eq!(pcc.plan.iter().map(|i| i.quantity * i.price).sum::<Decimal>(), dec("6460"));
    assert_eq!(pcc.standard, dec("6700"));
    assert_eq!(k.state.planning.collectors["PCC-1"].points, vec![20]);
    assert_eq!(rule_reason(refused(&mut k, &create)), "cost collector number missing or already used");
    assert_eq!(rule_reason(refused(&mut k, &report("1", Some(10), d(2026, 8, 10)))), "operation 10 is not a reporting point");

    let r20 = ok(&mut k, &report("3", Some(20), d(2026, 8, 10)));
    assert_eq!(
        postings(&r20),
        want(&[
            ("510900", "14400", "14400", "173.50"),
            ("441400", "-14400", "-14400", "-173.50"),
            ("510900", "1200", "1200", "14.46"),
            ("441400", "-1200", "-1200", "-14.46"),
        ])
    );
    let fin = ok(&mut k, &report("3", None, d(2026, 8, 11)));
    assert_eq!(postings(&fin), want(&[("840900", "20100", "20100", "242.17"), ("976600", "-20100", "-20100", "-242.17")]));
    let catch_up = ok(&mut k, &report("1", None, d(2026, 8, 12)));
    let expect_catch_up = want(&[
        ("510900", "4800", "4800", "57.83"),
        ("441400", "-4800", "-4800", "-57.83"),
        ("510900", "400", "400", "4.82"),
        ("441400", "-400", "-400", "-4.82"),
        ("840900", "6700", "6700", "80.72"),
        ("976600", "-6700", "-6700", "-80.72"),
    ]);
    assert_eq!(postings(&catch_up), expect_catch_up);
    let rep = |k: &Kernel, p: u32| k.state.planning.reported.get(&(s("PCC-1"), p)).copied().unwrap_or_default();
    assert_eq!((rep(&k, 20), rep(&k, u32::MAX)), (dec("4"), dec("4")));
    // The catch-up cancelled and posted again.
    ok(&mut k, &reverse(&catch_up.number, d(2026, 8, 12)));
    assert_eq!((rep(&k, 20), rep(&k, u32::MAX)), (dec("3"), dec("3")));
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, dec("3"));
    assert_eq!(postings(&ok(&mut k, &report("1", None, d(2026, 8, 12)))), expect_catch_up);
    assert_eq!(k.state.stock_of("FG-5", PLANT).quantity, dec("4"));
    assert_eq!(k.state.stock_of("M-100", PLANT).quantity, dec("2"));

    let bal = k.state.controlling.balance(&Obj::order("PCC-1"), None);
    assert_eq!((bal.local, bal.group), (dec("-1200"), dec("-14.45")));
    let st = ok(&mut k, &rem(RepetitiveRequest::Settle(CollectorSettle { collector: s("PCC-1"), date: d(2026, 8, 31) })));
    assert_eq!(postings(&st), want(&[("333300", "-1200", "-1200", "-14.45"), ("976600", "1200", "1200", "14.45")]));
    assert_eq!(k.state.controlling.balance(&Obj::order("PCC-1"), None).local, Decimal::ZERO);
    let e = refused(&mut k, &rem(RepetitiveRequest::Settle(CollectorSettle { collector: s("PCC-1"), date: d(2026, 8, 31) })));
    assert_eq!(rule_reason(e), "nothing to settle");
}

fn order_reqs(k: &Kernel, order: &str) -> Vec<Requisition> {
    k.state
        .planning
        .requisitions
        .values()
        .filter(|r| r.purchase.as_ref().and_then(|p| p.assignment.as_ref()).and_then(|a| a.object.as_deref()) == Some(order))
        .cloned()
        .collect()
}

fn receipt(po: &str, qty: &str, date: Date) -> Request {
    let line: ledger_kernel::po_receipt::ReceiptLine =
        serde_json::from_value(serde_json::json!({"po": po, "item": 10, "quantity": qty})).expect("receipt line");
    Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Receipt(Box::new(ledger_kernel::po_receipt::OrderReceipt {
        date,
        delivery_note: None,
        bill_of_lading: None,
        text: None,
        lines: vec![line],
    })))
}

fn invoice(po: &str, vendor: &str, qty: &str, amount: &str, date: Date) -> Request {
    let line: ledger_kernel::po_invoice::InvoiceLine =
        serde_json::from_value(serde_json::json!({"po": po, "item": 10, "quantity": qty, "amount": amount})).expect("invoice line");
    let inv: ledger_kernel::po_invoice::OrderInvoice = serde_json::from_value(serde_json::json!({
        "date": date, "vendor": vendor, "vendor_account": "220900", "currency": "INR", "lines": [line]
    }))
    .expect("invoice");
    Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Invoice(Box::new(inv)))
}

fn to_po(po: &str, requisition: &str, date: Date) -> Request {
    Request::Planning(PlanningRequest::OrderRequisitions(OrderRequisitions {
        po: s(po),
        date,
        vendor: None,
        items: vec![RequisitionItem { requisition: s(requisition), quantity: None }],
    }))
}

/// Ledger lines (account, document, company, group currency), sorted.
fn ledger3(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn rows_by_material(doc: &Document) -> Vec<(String, Option<String>, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.material.clone(), l.local, l.group)).collect();
    v.sort();
    v
}

fn l3(a: &str, d: &str, l: &str, g: &str) -> (String, Decimal, Decimal, Decimal) {
    (s(a), dec(d), dec(l), dec(g))
}

/// PLN-083, external operation (standard practice): releasing pulp order PO-31 (2 t)
/// creates requisition for operation 20 assigned to the order: 2 x 500 at vendor V-9 on the
/// external-processing account 532400, a commitment of 1,000 on the order. The requisition
/// becomes purchase order PO-EXT-31 at that price; the order knows the operation as ordered (a
/// direct purchase order for it is refused). Receipt of 2 (12 Aug, USD at 83): Dr 532400 on
/// PO-31 1,000 (USD 12.05) / Cr GR/IR 270200; the commitment is gone. Invoice of 1,000: Dr
/// 270200 / Cr vendor 220900.
#[test]
fn planning_083_external_operation_requisition_from_release_to_invoice() {
    let mut k = pulp();
    let v1 = k.config.partners.get("V-1").cloned().expect("V-1");
    k.config.partners.insert(s("V-9"), v1);
    ok(&mut k, &create_pulp("PO-31", Segment::Plant));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-31", d(2026, 8, 3)))));
    let reqs = order_reqs(&k, "PO-31");
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    let p = r.purchase.as_deref().expect("purchase");
    assert_eq!((r.material.as_str(), r.quantity, r.vendor.as_deref(), p.price, p.operation), ("", dec("2"), Some("V-9"), Some(dec("500")), Some(20)));
    assert_eq!(p.assignment.as_ref().and_then(|a| a.account.as_deref()), Some("532400"));
    let io = Obj::order("PO-31");
    let commit = |k: &Kernel| ledger_kernel::controlling::order_commit::commitment_of(&k.config, &k.state, &io, None, &Default::default());
    assert_eq!(commit(&k), dec("1000"));
    // Requesting again finds nothing left.
    assert_eq!(
        rule_reason(refused(&mut k, &prod_req(ProductionRequest::Requisitions(od("PO-31", d(2026, 8, 4)))))),
        "no external operation or non-stock item left to request"
    );
    ok(&mut k, &to_po("PO-EXT-31", &r.number, d(2026, 8, 5)));
    assert_eq!(plan(&k, "PO-31").external_orders.get(&20).map(String::as_str), Some("PO-EXT-31"));
    assert_eq!(commit(&k), dec("1000"));
    let direct = prod_req(ProductionRequest::External(OrderExternal {
        order: s("PO-31"),
        operation: 20,
        po: s("PO-EXT-32"),
        vendor_account: s("220900"),
        date: d(2026, 8, 5),
    }));
    assert_eq!(rule_reason(refused(&mut k, &direct)), "operation 20 already ordered");
    let gr = ok(&mut k, &receipt("PO-EXT-31", "2", d(2026, 8, 12)));
    assert_eq!(ledger3(&gr), vec![l3("270200", "-1000", "-1000", "-12.05"), l3("532400", "1000", "1000", "12.05")]);
    assert!(gr.lines.iter().any(|l| l.account == "532400" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-31")));
    assert_eq!(commit(&k), Decimal::ZERO);
    let iv = ok(&mut k, &invoice("PO-EXT-31", "V-9", "2", "1000", d(2026, 8, 14)));
    assert_eq!(by_account(&iv), amounts(&[("270200", "1000"), ("220900", "-1000")]));
}

/// PLN-083, non-stock item: releasing order PO-81 (2 machines) creates the requisition for the
/// felt NSK, 2 at its source price 1,500 from V-4, on consumption element 510900 for the
/// order (commitment 3,000). Converted into PO-NS-81 (2 x 1,500); the direct purchase is then
/// refused. Receipt of 2: Dr 510900 on PO-81 3,000 (USD 36.14 at 83) / Cr GR/IR 270200.
/// With `order_requisitions_by_request` the release creates none and the request does.
#[test]
fn planning_083_non_stock_requisition_from_release_to_receipt() {
    let mut c = cfg();
    c.materials.insert(
        s("NSK"),
        Material { description: s("Special felt"), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None },
    );
    if let Some(b) = c.planning.boms.iter_mut().find(|b| b.material == "FG-5") {
        b.items.push(planning::BomItem { category: planning::ItemCategory::NonStock, ..bi(30, "NSK", "1") });
    }
    c.planning.sources.push(src("NSK", "V-4", "1500"));
    c.planning.missing_parts = MissingParts::Ignore;
    let mut k = Kernel::new(c.clone());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-81", "2", Segment::Plant, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-81", d(2026, 8, 3)))));
    let reqs: Vec<Requisition> = order_reqs(&k, "PO-81").into_iter().filter(|r| r.material == "NSK").collect();
    assert_eq!(reqs.len(), 1);
    let r = reqs[0].clone();
    let p = r.purchase.as_deref().expect("purchase");
    assert_eq!((r.quantity, r.vendor.as_deref(), p.price), (dec("2"), Some("V-4"), Some(dec("1500"))));
    assert_eq!(p.assignment.as_ref().and_then(|a| a.account.as_deref()), Some("510900"));
    let io = Obj::order("PO-81");
    let commit = |k: &Kernel| ledger_kernel::controlling::order_commit::commitment_of(&k.config, &k.state, &io, None, &Default::default());
    assert_eq!(commit(&k), dec("3000"));
    ok(&mut k, &to_po("PO-NS-81", &r.number, d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-NS-81"].lines[0];
    assert_eq!((line.material.as_deref(), line.price, line.quantity), (Some("NSK"), dec("1500"), dec("2")));
    let buy = prod_req(ProductionRequest::Purchase(OrderPurchase { order: s("PO-81"), material: s("NSK"), po: s("PO-NS-82"), date: d(2026, 8, 4) }));
    assert_eq!(rule_reason(refused(&mut k, &buy)), "non-stock item NSK already ordered");
    let gr = ok(&mut k, &receipt("PO-NS-81", "2", d(2026, 8, 12)));
    assert_eq!(ledger3(&gr), vec![l3("270200", "-3000", "-3000", "-36.14"), l3("510900", "3000", "3000", "36.14")]);
    assert_eq!(obj_bal(&k, &io), dec("3000"));
    assert_eq!(commit(&k), Decimal::ZERO);

    // The earlier behaviour: nothing at release, the requisitions by request.
    c.planning.order_requisitions_by_request = true;
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    ok(&mut k, &create_fg("PO-83", "2", Segment::Plant, d(2026, 8, 3)));
    ok(&mut k, &prod_req(ProductionRequest::Release(od("PO-83", d(2026, 8, 3)))));
    assert!(order_reqs(&k, "PO-83").is_empty());
    ok(&mut k, &prod_req(ProductionRequest::Requisitions(od("PO-83", d(2026, 8, 4)))));
    assert_eq!(order_reqs(&k, "PO-83").iter().filter(|r| r.material == "NSK").count(), 1);
}

/// PLN-083 by a controlling status change: releasing pulp order PO-34 (2 t) with the status
/// change, not through planning, creates the same requisition for external operation 20: 2 x
/// 500 at V-9, delivered 7 Aug (3 Aug + 4 days), a commitment of 1,000 on the order. With
/// `order_requisitions_by_request` the status change creates none.
#[test]
fn planning_083_release_by_status_change_creates_requisitions() {
    let mut k = pulp();
    ok(&mut k, &create_pulp("PO-34", Segment::Plant));
    release(&mut k, Obj::order("PO-34"), d(2026, 8, 3));
    let reqs = order_reqs(&k, "PO-34");
    assert_eq!(reqs.len(), 1);
    let r = &reqs[0];
    let p = r.purchase.as_deref().expect("purchase");
    assert_eq!(
        (r.quantity, r.vendor.as_deref(), p.price, p.operation, r.delivery),
        (dec("2"), Some("V-9"), Some(dec("500")), Some(20), d(2026, 8, 7))
    );
    let io = Obj::order("PO-34");
    assert_eq!(ledger_kernel::controlling::order_commit::commitment_of(&k.config, &k.state, &io, Some(2026), &Default::default()), dec("1000"));

    let mut k = pulp();
    k.config.planning.order_requisitions_by_request = true;
    ok(&mut k, &create_pulp("PO-34", Segment::Plant));
    release(&mut k, Obj::order("PO-34"), d(2026, 8, 3));
    assert!(order_reqs(&k, "PO-34").is_empty());
}

/// A requisition entered by hand for vendor V-1 (3 Aug, delivery 10 Aug).
fn special_rq(number: &str, material: &str, plant: &str, qty: &str, price: Option<&str>, kind: RequisitionKind, segment: Segment) -> Request {
    let components = match &kind {
        RequisitionKind::Subcontracting => vec![DependentReq {
            material: s("M-200"),
            plant: s(PLANT),
            segment: Segment::Vendor { vendor: s("V-1") },
            quantity: dec("4"),
            date: d(2026, 8, 3),
        }],
        _ => vec![],
    };
    Request::Planning(PlanningRequest::Requisition(Box::new(planning::convert::ManualRequisition {
        number: s(number),
        date: d(2026, 8, 3),
        material: Some(s(material)),
        plant: s(plant),
        quantity: dec(qty),
        delivery: d(2026, 8, 10),
        vendor: Some(s("V-1")),
        purchase: RequisitionPurchase { price: price.map(dec), ..RequisitionPurchase::default() },
        kind,
        segment,
        components,
    })))
}

fn special_move(action: ledger_kernel::special_stock::SpecialAction, material: &str, qty: &str, date: Date) -> Request {
    Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Special(Box::new(ledger_kernel::special_stock::SpecialMovement {
        action,
        special: ledger_kernel::special_stock::SpecialKind::AtVendor,
        owner: s("V-1"),
        date,
        material: s(material),
        plant: s(PLANT),
        quantity: dec(qty),
        movement_type: None,
        storage_location: None,
        stock_type: ledger_kernel::logistics::StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    })))
}

/// PLN-082 special requisitions into the order lines purchasing has for them (steel M-100
/// 10 x 2,400 = 24,000 INR = USD 289.16 at 83; bearings M-200 10 x 100 = 1,000 INR = USD
/// 12.05; vendor V-1):
/// - Subcontracting RQ-SC: 2 sub-assemblies SF-1 at a service price of 300, 4 bearings to
///   provide: PO-SC gets a subcontract line, 2 bearings per piece. The 4 bearings go to V-1
///   (no posting); the receipt of 2 (12 Aug): Dr SF-1 stock 840900 1,000 (USD 12.05) / Cr
///   bearing stock 441400 400 (4 x 100; USD 4/10 x 12.05 = 4.82) / Cr GR/IR 270200 600 (USD
///   7.23).
/// - Stock transfer RQ-ST: 3 steel plates for P2 from P1: PO-ST gets a stock transport line
///   without price. Issue of 3 (5 Aug): Cr P1 stock / Dr P2 stock 441400, 3 x 2,400 = 7,200
///   (USD 3/10 x 289.16 = 86.75); the receipt (6 Aug) posts nothing, P2 holds 3.
/// - Consignment RQ-CN: 5 bearings: PO-CN gets a consignment line without price; the receipt
///   (6 Aug) posts nothing and puts 5 into V-1's consignment stock; an invoice is refused.
/// - Sales-order stock RQ-SO: 2 plates for SO-1 item 10 at 2,500 (valuated sales-order stock):
///   PO-SO's line is for the order's valuation record P1|SO|SO-1/10; the receipt of 2 (8 Aug):
///   Dr stock 441400 5,000 (USD 60.24) / Cr GR/IR 270200.
#[test]
fn planning_082_special_requisitions_into_purchase_orders() {
    use ledger_kernel::logistics::{ItemCategory as Category, StockKey, StockType};
    use ledger_kernel::special_stock::SpecialAction;
    let mut k = Kernel::new(cfg());
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    let plant = Segment::Plant;

    ok(&mut k, &special_rq("RQ-SC", "SF-1", PLANT, "2", Some("300"), RequisitionKind::Subcontracting, plant.clone()));
    ok(&mut k, &to_po("PO-SC", "RQ-SC", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-SC"].lines[0];
    assert_eq!((line.category, line.quantity, line.price), (Category::Subcontracting, dec("2"), dec("300")));
    assert_eq!(line.components, vec![ledger_kernel::special_stock::Component { material: s("M-200"), quantity: dec("2"), plant: Some(s(PLANT)) }]);
    let p = ok(&mut k, &special_move(SpecialAction::ToSpecial, "M-200", "4", d(2026, 8, 5)));
    assert!(p.lines.is_empty());
    let gr = ok(&mut k, &receipt("PO-SC", "2", d(2026, 8, 12)));
    assert_eq!(
        ledger3(&gr),
        vec![l3("270200", "-600", "-600", "-7.23"), l3("441400", "-400", "-400", "-4.82"), l3("840900", "1000", "1000", "12.05")]
    );

    ok(&mut k, &special_rq("RQ-ST", "M-100", "P2", "3", None, RequisitionKind::StockTransfer { from_plant: s(PLANT) }, plant.clone()));
    ok(&mut k, &to_po("PO-ST", "RQ-ST", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-ST"].lines[0];
    assert_eq!(
        (line.category, line.plant.as_str(), line.supplying_plant.as_deref(), line.price),
        (Category::StockTransport, "P2", Some(PLANT), Decimal::ZERO)
    );
    let issue = ok(
        &mut k,
        &Request::Logistics(ledger_kernel::logistics::LogisticsRequest::TransportIssue(Box::new(ledger_kernel::stock_transfer::TransportIssue {
            date: d(2026, 8, 5),
            po: s("PO-ST"),
            item: 10,
            quantity: dec("3"),
            storage_location: None,
            stock_type: StockType::Unrestricted,
            one_step: false,
        }))),
    );
    assert_eq!(ledger3(&issue), vec![l3("441400", "-7200", "-7200", "-86.75"), l3("441400", "7200", "7200", "86.75")]);
    let gr = ok(&mut k, &receipt("PO-ST", "3", d(2026, 8, 6)));
    assert!(gr.lines.is_empty());
    assert_eq!(k.state.stock_of("M-100", "P2").quantity, dec("3"));

    ok(&mut k, &special_rq("RQ-CN", "M-200", PLANT, "5", None, RequisitionKind::Consignment, plant.clone()));
    ok(&mut k, &to_po("PO-CN", "RQ-CN", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-CN"].lines[0];
    assert_eq!((line.category, line.price), (Category::Consignment, Decimal::ZERO));
    let gr = ok(&mut k, &receipt("PO-CN", "5", d(2026, 8, 6)));
    assert!(gr.lines.is_empty());
    let cons = StockKey { special: s("consignment"), owner: s("V-1"), ..StockKey::new("M-200", PLANT, "", StockType::Unrestricted) };
    assert_eq!(k.state.logistics.bucket(&k.state, &cons), dec("5"));
    assert_eq!(
        refused(&mut k, &invoice("PO-CN", "V-1", "5", "500", d(2026, 8, 7))),
        Rejection::OrderLineRule { key: s("PO-CN/10"), reason: "a consignment line is settled by its withdrawals, not invoiced" }
    );

    let so = Segment::SalesOrder { order: s("SO-1"), item: 10 };
    ok(&mut k, &special_rq("RQ-SO", "M-100", PLANT, "2", Some("2500"), RequisitionKind::Standard, so));
    ok(&mut k, &to_po("PO-SO", "RQ-SO", d(2026, 8, 4)));
    assert_eq!(k.state.logistics.orders["PO-SO"].lines[0].plant, "P1|SO|SO-1/10");
    let gr = ok(&mut k, &receipt("PO-SO", "2", d(2026, 8, 8)));
    assert_eq!(ledger3(&gr), vec![l3("270200", "-5000", "-5000", "-60.24"), l3("441400", "5000", "5000", "60.24")]);
    assert_eq!(k.state.stock_of("M-100", "P1|SO|SO-1/10").quantity, dec("2"));
}

/// PLN-082 and PROJ-080, non-valuated project stock: W-1 keeps its project stock non-valuated.
/// Requisition RQ-PJ for 2 plates M-100 at 2,500 for W-1's stock commits 5,000 on W-1. PO-PJ
/// orders them account-assigned to W-1 on the consumption element 510900: the commitment moves
/// to the order line (still 5,000, the requisition is ordered). The receipt of 2 (12 Aug): Dr
/// 510900 on W-1 5,000 (USD 60.24 at 83) / Cr GR/IR 270200; no commitment left.
#[test]
fn planning_082_ps_080_requisition_for_non_valuated_project_stock() {
    let mut c = cfg();
    project_w1(&mut c, false);
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    let commit = |k: &Kernel| ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, "W-1", None);
    let seg = Segment::Project { wbs: s("W-1") };
    ok(&mut k, &special_rq("RQ-PJ", "M-100", PLANT, "2", Some("2500"), RequisitionKind::Standard, seg));
    assert_eq!(commit(&k), dec("5000"));
    ok(&mut k, &to_po("PO-PJ", "RQ-PJ", d(2026, 8, 4)));
    let aa = k.state.logistics.orders["PO-PJ"].lines[0].account_assignment.clone().expect("account assignment");
    assert_eq!((aa.account.as_deref(), aa.object.as_deref()), (Some("510900"), Some("W-1")));
    assert_eq!(k.state.planning.requisitions["RQ-PJ"].open(), Decimal::ZERO);
    assert_eq!(commit(&k), dec("5000"));
    let gr = ok(&mut k, &receipt("PO-PJ", "2", d(2026, 8, 12)));
    assert_eq!(ledger3(&gr), vec![l3("270200", "-5000", "-5000", "-60.24"), l3("510900", "5000", "5000", "60.24")]);
    assert_eq!(commit(&k), Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::wbs("W-1")), dec("5000"));
}

/// PLN-082 special procurement into sales-order and project stock (valuated): the order line
/// is for the object's valuation record.
/// - Subcontracting RQ-SCS: 2 sub-assemblies SF-1 for SO-1 item 10 at a service price of 300,
///   4 bearings to provide from plant stock: PO-SCS gets a subcontract line for P1|SO|SO-1/10.
///   Receipt of 2 (12 Aug): Dr SF-1 stock 840900 1,000 (USD 12.05) into the sales-order stock
///   / Cr bearing stock 441400 400 (USD 4.82) / Cr GR/IR 270200 600 (USD 7.23), as for plant
///   stock.
/// - Stock transfer RQ-STP: 3 plates for W-1's project stock in P2 from P1: PO-STP's stock
///   transport line is for P2|PRJ|W-1; the issue of 3 (5 Aug): Cr P1 stock / Dr W-1's stock
///   441400, 7,200 (USD 86.75); the receipt posts nothing, W-1's stock in P2 holds 3.
/// - Consignment RQ-CNS: 5 bearings M-200 for SO-1 item 10 (consignment price 120): PO-CNS's
///   consignment line is for P1|SO|SO-1/10. The receipt (8 Aug) withdraws the goods into the
///   sales-order stock: Dr stock 441400 600 (5 x 120; USD 600 / 83 = 7.23, moving price) / Cr
///   consignment liability 274200 600 (USD 7.23); the sales-order stock holds 5.
#[test]
fn planning_082_special_procurement_into_object_stock() {
    use ledger_kernel::logistics::{ItemCategory as Category, StockType};
    use ledger_kernel::special_stock::SpecialAction;
    let mut c = cfg();
    project_w1(&mut c, true);
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    let so = Segment::SalesOrder { order: s("SO-1"), item: 10 };

    ok(&mut k, &special_rq("RQ-SCS", "SF-1", PLANT, "2", Some("300"), RequisitionKind::Subcontracting, so.clone()));
    ok(&mut k, &to_po("PO-SCS", "RQ-SCS", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-SCS"].lines[0];
    assert_eq!((line.category, line.plant.as_str(), line.price), (Category::Subcontracting, "P1|SO|SO-1/10", dec("300")));
    assert_eq!(line.components, vec![ledger_kernel::special_stock::Component { material: s("M-200"), quantity: dec("2"), plant: Some(s(PLANT)) }]);
    ok(&mut k, &special_move(SpecialAction::ToSpecial, "M-200", "4", d(2026, 8, 5)));
    let gr = ok(&mut k, &receipt("PO-SCS", "2", d(2026, 8, 12)));
    assert_eq!(
        ledger3(&gr),
        vec![l3("270200", "-600", "-600", "-7.23"), l3("441400", "-400", "-400", "-4.82"), l3("840900", "1000", "1000", "12.05")]
    );
    assert_eq!(k.state.stock_of("SF-1", "P1|SO|SO-1/10").quantity, dec("2"));
    assert_eq!(k.state.stock_of("SF-1", PLANT).quantity, Decimal::ZERO);

    let prj = Segment::Project { wbs: s("W-1") };
    ok(&mut k, &special_rq("RQ-STP", "M-100", "P2", "3", None, RequisitionKind::StockTransfer { from_plant: s(PLANT) }, prj.clone()));
    ok(&mut k, &to_po("PO-STP", "RQ-STP", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-STP"].lines[0];
    assert_eq!((line.category, line.plant.as_str(), line.supplying_plant.as_deref()), (Category::StockTransport, "P2|PRJ|W-1", Some(PLANT)));
    let issue = ok(
        &mut k,
        &Request::Logistics(ledger_kernel::logistics::LogisticsRequest::TransportIssue(Box::new(ledger_kernel::stock_transfer::TransportIssue {
            date: d(2026, 8, 5),
            po: s("PO-STP"),
            item: 10,
            quantity: dec("3"),
            storage_location: None,
            stock_type: StockType::Unrestricted,
            one_step: false,
        }))),
    );
    assert_eq!(ledger3(&issue), vec![l3("441400", "-7200", "-7200", "-86.75"), l3("441400", "7200", "7200", "86.75")]);
    let gr = ok(&mut k, &receipt("PO-STP", "3", d(2026, 8, 6)));
    assert!(gr.lines.is_empty());
    assert_eq!(k.state.stock_of("M-100", "P2|PRJ|W-1").quantity, dec("3"));

    consignment_setup(&mut k.config);
    ok(&mut k, &special_rq("RQ-CNS", "M-200", PLANT, "5", None, RequisitionKind::Consignment, so));
    ok(&mut k, &to_po("PO-CNS", "RQ-CNS", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-CNS"].lines[0];
    assert_eq!((line.category, line.plant.as_str(), line.price), (Category::Consignment, "P1|SO|SO-1/10", Decimal::ZERO));
    let gr = ok(&mut k, &receipt("PO-CNS", "5", d(2026, 8, 8)));
    assert_eq!(ledger3(&gr), vec![l3("274200", "-600", "-600", "-7.23"), l3("441400", "600", "600", "7.23")]);
    assert_eq!(k.state.stock_of("M-200", "P1|SO|SO-1/10").quantity, dec("5"));
    assert_eq!(k.state.logistics.inventory.withdrawals.len(), 1);
}

/// Consignment price 120 for bearings M-200 of vendor V-1 and the consignment liability 274200.
fn consignment_setup(c: &mut Config) {
    c.accounts.insert(s("274200"), Account::new("Consignment liability", AccountKind::Gl, true));
    c.inventory.consignment_liability_account = Some(s("274200"));
    c.inventory.special_prices.push(ledger_kernel::inventory_state::SpecialPrice {
        vendor: s("V-1"),
        material: s("M-200"),
        plant: None,
        price: dec("120"),
        currency: None,
        valid_from: d(2026, 4, 1),
        pipeline: false,
    });
}

fn transport_issue(po: &str, qty: &str, date: Date, one_step: bool) -> Request {
    Request::Logistics(ledger_kernel::logistics::LogisticsRequest::TransportIssue(Box::new(ledger_kernel::stock_transfer::TransportIssue {
        date,
        po: s(po),
        item: 10,
        quantity: dec(qty),
        storage_location: None,
        stock_type: ledger_kernel::logistics::StockType::Unrestricted,
        one_step,
    })))
}

/// PLN-082 special procurement into non-valuated sales-order and project stock (build decision
/// 39): the order lines are account-assigned to the object on the consumption element 510900;
/// the object takes the cost when the material reaches it. Steel M-100 10 x 2,400 = 24,000 INR
/// (USD 289.16 at 83), bearings M-200 10 x 100 = 1,000 INR (USD 12.05), vendor V-1.
/// - Subcontracting RQ-SCN: 2 sub-assemblies SF-1 for SO-1 item 10, fee 300 each, 4 bearings
///   provided. Receipt of 2 (12 Aug): Dr 510900 for SO-1/10 1,000 (fee 600 = USD 7.23 plus the
///   bearings 400 = USD 4/10 x 12.05 = 4.82: USD 12.05), charged to the item's profitability
///   segment / Cr bearings 441400 400 (USD 4.82) / Cr GR/IR 270200 600 (USD 7.23); no stock.
/// - Stock transfer RQ-STN: 3 plates for W-1 (non-valuated project stock) in P2 from P1. Issue
///   of 3 (5 Aug): Cr P1 441400 7,200 / Dr P2 441400 7,200 (USD 3/10 x 289.16 = 86.75). Receipt
///   (6 Aug): Cr P2 441400 7,200 (USD 86.75) / Dr 510900 on W-1 7,200 (USD 86.75); P2 holds
///   nothing.
/// - One-step stock transfer RQ-ST1: 2 plates for W-1. P1 holds 7 at 16,800 (USD 202.41):
///   2/7 = 4,800 (USD 57.83). Issue (7 Aug): Cr P1 441400 / Dr P2 441400 4,800, and at once
///   Cr P2 441400 / Dr 510900 on W-1 4,800 (USD 57.83). W-1 carries 12,000.
/// - Consignment RQ-CNN: 5 bearings for SO-1 item 10 at the consignment price 120. Receipt (8
///   Aug): Dr 510900 for SO-1/10 600 (USD 7.23) / Cr consignment liability 274200 600. The
///   settlement with V-1 (13 Aug): Dr 274200 600 / Cr vendor 220900 600 (USD 7.23).
#[test]
fn planning_082_special_procurement_into_non_valuated_object_stock() {
    use ledger_kernel::logistics::ItemCategory as Category;
    use ledger_kernel::special_stock::SpecialAction;
    let mut c = cfg();
    c.inventory.non_valuated_object_stock = true;
    project_w1(&mut c, false);
    consignment_setup(&mut c);
    let mut k = Kernel::new(c);
    release(&mut k, Obj::wbs("W-1"), d(2026, 8, 1));
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-200", "10", "1000", d(2026, 4, 10));
    let so = Segment::SalesOrder { order: s("SO-1"), item: 10 };
    let prj = Segment::Project { wbs: s("W-1") };
    let market = |l: &ledger_kernel::model::Line| l.controlling.as_ref().and_then(|c| c.market.get("sales_order").cloned());

    ok(&mut k, &special_rq("RQ-SCN", "SF-1", PLANT, "2", Some("300"), RequisitionKind::Subcontracting, so.clone()));
    ok(&mut k, &to_po("PO-SCN", "RQ-SCN", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-SCN"].lines[0];
    let aa = line.account_assignment.clone().expect("account assignment");
    assert_eq!(
        (line.category, line.plant.as_str(), aa.account.as_deref(), aa.object.as_deref()),
        (Category::Subcontracting, PLANT, Some("510900"), Some("SO-1/10"))
    );
    ok(&mut k, &special_move(SpecialAction::ToSpecial, "M-200", "4", d(2026, 8, 5)));
    let gr = ok(&mut k, &receipt("PO-SCN", "2", d(2026, 8, 12)));
    assert_eq!(
        ledger3(&gr),
        vec![l3("270200", "-600", "-600", "-7.23"), l3("441400", "-400", "-400", "-4.82"), l3("510900", "1000", "1000", "12.05")]
    );
    let cons = gr.lines.iter().find(|l| l.account == "510900").expect("consumption line");
    assert_eq!((cons.assignment.as_deref(), market(cons).as_deref()), (Some("SO-1/10"), Some("SO-1/10")));
    assert_eq!(k.state.stock_of("SF-1", PLANT).quantity, Decimal::ZERO);
    assert_eq!(k.state.stock_of("SF-1", "P1|SO|SO-1/10").quantity, Decimal::ZERO);

    ok(&mut k, &special_rq("RQ-STN", "M-100", "P2", "3", None, RequisitionKind::StockTransfer { from_plant: s(PLANT) }, prj.clone()));
    ok(&mut k, &to_po("PO-STN", "RQ-STN", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-STN"].lines[0];
    let aa = line.account_assignment.clone().expect("account assignment");
    assert_eq!(
        (line.category, line.plant.as_str(), aa.account.as_deref(), aa.object.as_deref()),
        (Category::StockTransport, "P2", Some("510900"), Some("W-1"))
    );
    let issue = ok(&mut k, &transport_issue("PO-STN", "3", d(2026, 8, 5), false));
    assert_eq!(ledger3(&issue), vec![l3("441400", "-7200", "-7200", "-86.75"), l3("441400", "7200", "7200", "86.75")]);
    let gr = ok(&mut k, &receipt("PO-STN", "3", d(2026, 8, 6)));
    assert_eq!(ledger3(&gr), vec![l3("441400", "-7200", "-7200", "-86.75"), l3("510900", "7200", "7200", "86.75")]);
    assert_eq!(k.state.stock_of("M-100", "P2").quantity, Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::wbs("W-1")), dec("7200"));

    ok(&mut k, &special_rq("RQ-ST1", "M-100", "P2", "2", None, RequisitionKind::StockTransfer { from_plant: s(PLANT) }, prj));
    ok(&mut k, &to_po("PO-ST1", "RQ-ST1", d(2026, 8, 4)));
    let issue = ok(&mut k, &transport_issue("PO-ST1", "2", d(2026, 8, 7), true));
    assert_eq!(
        ledger3(&issue),
        vec![
            l3("441400", "-4800", "-4800", "-57.83"),
            l3("441400", "-4800", "-4800", "-57.83"),
            l3("441400", "4800", "4800", "57.83"),
            l3("510900", "4800", "4800", "57.83")
        ]
    );
    assert_eq!(k.state.stock_of("M-100", "P2").quantity, Decimal::ZERO);
    assert_eq!(k.state.stock_of("M-100", PLANT).quantity, dec("5"));
    assert_eq!(obj_bal(&k, &Obj::wbs("W-1")), dec("12000"));

    ok(&mut k, &special_rq("RQ-CNN", "M-200", PLANT, "5", None, RequisitionKind::Consignment, so));
    ok(&mut k, &to_po("PO-CNN", "RQ-CNN", d(2026, 8, 4)));
    let line = &k.state.logistics.orders["PO-CNN"].lines[0];
    assert_eq!((line.category, line.account_assignment.as_ref().and_then(|a| a.object.as_deref())), (Category::Consignment, Some("SO-1/10")));
    let gr = ok(&mut k, &receipt("PO-CNN", "5", d(2026, 8, 8)));
    assert_eq!(ledger3(&gr), vec![l3("274200", "-600", "-600", "-7.23"), l3("510900", "600", "600", "7.23")]);
    let cons = gr.lines.iter().find(|l| l.account == "510900").expect("consumption line");
    assert_eq!(market(cons).as_deref(), Some("SO-1/10"));
    let settle = Request::Logistics(ledger_kernel::logistics::LogisticsRequest::SpecialSettlement(Box::new(
        ledger_kernel::special_stock::SpecialSettlement {
            date: d(2026, 8, 13),
            vendor: s("V-1"),
            vendor_account: s("220900"),
            up_to: None,
            kind: None,
            invoice_amount: None,
            reference: None,
            terms: None,
        },
    )));
    let st = ok(&mut k, &settle);
    assert_eq!(ledger3(&st), vec![l3("220900", "-600", "-600", "-7.23"), l3("274200", "600", "600", "7.23")]);
    assert!(k.state.logistics.inventory.withdrawals.is_empty());
}

/// PLN-082, non-valuated sales-order stock: RQ-NS for 2 plates M-100 at 2,500 for SO-1 item 10
/// without an account assignment of its own. PO-NS's line is account-assigned to the item
/// (SO-1/10) on the consumption element 510900. The receipt of 2 (12 Aug): Dr 510900 for
/// SO-1/10 5,000 (USD 60.24 at 83), charged to the item's profitability segment / Cr GR/IR
/// 270200; no stock.
#[test]
fn planning_082_requisition_for_non_valuated_sales_order_stock() {
    let mut c = cfg();
    c.inventory.non_valuated_object_stock = true;
    let mut k = Kernel::new(c);
    let so = Segment::SalesOrder { order: s("SO-1"), item: 10 };
    ok(&mut k, &special_rq("RQ-NS", "M-100", PLANT, "2", Some("2500"), RequisitionKind::Standard, so));
    ok(&mut k, &to_po("PO-NS", "RQ-NS", d(2026, 8, 4)));
    let aa = k.state.logistics.orders["PO-NS"].lines[0].account_assignment.clone().expect("account assignment");
    assert_eq!((aa.account.as_deref(), aa.object.as_deref()), (Some("510900"), Some("SO-1/10")));
    let gr = ok(&mut k, &receipt("PO-NS", "2", d(2026, 8, 12)));
    assert_eq!(ledger3(&gr), vec![l3("270200", "-5000", "-5000", "-60.24"), l3("510900", "5000", "5000", "60.24")]);
    let cons = gr.lines.iter().find(|l| l.account == "510900").expect("consumption line");
    assert_eq!(cons.assignment.as_deref(), Some("SO-1/10"));
    // The cost is charged to the sales-order item's profitability segment.
    let market = cons.controlling.as_ref().map(|c| c.market.clone()).unwrap_or_default();
    assert_eq!(market.get("sales_order").map(String::as_str), Some("SO-1/10"));
    assert_eq!(k.state.stock_of("M-100", "P1|SO|SO-1/10").quantity, Decimal::ZERO);
}

fn rm(acc: &str, mat: Option<&str>, local: &str, group: &str) -> (String, Option<String>, Decimal, Decimal) {
    (s(acc), mat.map(s), dec(local), dec(group))
}

/// PLN-100 with a moving-price co-product (MAT-109, #321): LIGNIN is kept at moving price (1 on
/// hand at 200 / 2.41 USD). PO-41 for 2 t pulp: 2 M-100 withdrawn (4,800 / 57.83 = 289.16 x 2
/// / 10), pulp 2 received at standard (6,100 / 73.49), lignin 4 at its planned 200 (800 /
/// 9.64); 2 lignin issued (400 / 4.82 = 12.05 x 2 / 5), 3 left. Order balance 4,800 - 6,900 =
/// -2,100 (57.83 - 83.13 = -25.30). Joint cost 4,800 / 57.83 split 3 : 1: pulp 3,600 - 6,100
/// = -2,500 (43.37 - 73.49 = -30.12), lignin the rest 400 / 4.82. Lignin's stock covers 3 of
/// the 4 received: 300 / 3.62 (4.82 x 3 / 4) to stock, 100 / 1.20 to price differences.
/// With `co_product_variance_to_price_differences` all 400 / 4.82 go to price differences.
#[test]
fn planning_100_moving_price_co_product_variance_to_stock_by_coverage() {
    let run = |to_pd: bool| -> (Kernel, Document) {
        let mut k = pulp();
        if let Some(m) = k.config.materials.get_mut("LIGNIN") {
            m.price_control = PriceControl::Moving;
            m.standard_price = None;
        }
        k.config.planning.co_product_variance_to_price_differences = to_pd;
        stock_in(&mut k, "LIGNIN", "1", "200", d(2026, 8, 1));
        ok(&mut k, &create_pulp("PO-41", Segment::Plant));
        release(&mut k, Obj::order("PO-41"), d(2026, 8, 3));
        ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-41", Some(1), None, "2", d(2026, 8, 4)))));
        ok(
            &mut k,
            &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-41"), date: d(2026, 8, 20), material: None, quantity: dec("2") })),
        );
        let r = ok(&mut k, &receive_out("PO-41", "LIGNIN", "4"));
        assert_eq!(by_account(&r), amounts(&[("840900", "800"), ("976600", "-800")]));
        let gi = Request::GoodsMovement(GoodsMovement {
            movement_type: s("GI_CC"),
            date: d(2026, 8, 21),
            material: s("LIGNIN"),
            plant: s(PLANT),
            quantity: dec("2"),
            value: None,
            cost_center: Some(s("CC-PROD")),
            account: None,
            to_plant: None,
            reason: None,
        });
        ok(&mut k, &gi);
        let st = ok(&mut k, &prod_req(ProductionRequest::Settle(od("PO-41", d(2026, 8, 31)))));
        (k, st)
    };
    let (k, st) = run(false);
    assert_eq!(
        rows_by_material(&st),
        vec![
            rm("333300", Some("LIGNIN"), "100", "1.20"),
            rm("333300", Some("PULP"), "-2500", "-30.12"),
            rm("840900", Some("LIGNIN"), "300", "3.62"),
            rm("976600", None, "2100", "25.30"),
        ]
    );
    let b = k.state.stock_of("LIGNIN", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("3"), dec("900"), dec("10.85")));
    let (_, st) = run(true);
    assert_eq!(
        rows_by_material(&st),
        vec![rm("333300", Some("LIGNIN"), "400", "4.82"), rm("333300", Some("PULP"), "-2500", "-30.12"), rm("976600", None, "2100", "25.30")]
    );
}

/// MAT-100 / AST-B47 multi-level with a co-product loop: lignin (standard 200) is a co-product
/// of PO-40 and also goes into it. 10 lignin bought at 230 on 4 Aug (2,000 / 24.10 USD, price
/// difference 300 / 3.61 = 2,300 / 83 - 24.10); 4 withdrawn into PO-40 (800 / 9.64), 4
/// received from it (800 / 9.64) and 2 t pulp (standard 3,050: 6,100 / 73.49); the order is
/// delivered. Lignin's issue share goes to the order's outputs by the equivalence numbers,
/// pulp 3 : lignin 1, so a quarter comes back to lignin.
///
/// Fixed point: lignin spreads 300 + x over 14 (10 bought + 4 from the order); its 4 issued
/// take 4 / 14, a quarter of that returns: x = (300 + x) / 14, x = 300 / 13 = 23.08. Lignin:
/// 323.08 / 3.89 (3.61 + 0.28), closing 10 takes 230.77 / 2.78 (3.89 x 10 / 14 = 2.779),
/// consumption 92.31 / 1.11 all into PO-40: pulp 92.31 x 3 / 4 = 69.23 / 0.83 (1.11 x 3 / 4 =
/// 0.8325), lignin 23.08 / 0.28. Pulp's 2 are on hand: stock +69.23 / 0.83. Posted: lignin
/// stock 230.77 / 2.78, pulp stock 69.23 / 0.83, offset -300 / -3.61; reached on pass 5
/// (21.43, 22.96, 23.07, 23.08, unchanged).
#[test]
fn planning_100_mm_100_co_product_loop_solved_by_iteration() {
    let mut k = pulp();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        k.config.accounts.insert(s(no), a);
        k.config.controlling.exempt_accounts.insert(s(no));
    }
    k.config.materials_options.actual_costing = Some(ledger_kernel::materials_ext::actual::ActualCosting {
        offset_account: s("335700"),
        consumption_account: s("511800"),
        ..Default::default()
    });
    ok(&mut k, &create_pulp("PO-40", Segment::Plant));
    release(&mut k, Obj::order("PO-40"), d(2026, 8, 3));
    let gr = Request::GoodsReceipt(GoodsReceipt {
        date: d(2026, 8, 4),
        po: s("PO-LG"),
        material: s("LIGNIN"),
        plant: s(PLANT),
        quantity: dec("10"),
        unit_price: dec("230"),
        currency: s("INR"),
    });
    ok(&mut k, &gr);
    ok(&mut k, &prod_req(ProductionRequest::Issue(withdraw("PO-40", None, Some("LIGNIN"), "4", d(2026, 8, 5)))));
    ok(&mut k, &receive_out("PO-40", "LIGNIN", "4"));
    ok(&mut k, &prod_req(ProductionRequest::Receive(ReceiveOutput { order: s("PO-40"), date: d(2026, 8, 20), material: None, quantity: dec("2") })));
    let b = k.state.stock_of("LIGNIN", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("10"), dec("2000"), dec("24.10")));
    let req = Request::Materials(Box::new(ledger_kernel::materials_ext::MaterialsRequest::Actual(ledger_kernel::materials_ext::actual::ActualRun {
        date: d(2026, 8, 31),
        level: ledger_kernel::materials_ext::actual::Level::Multi,
    })));
    let run = ok(&mut k, &req);
    assert_eq!(
        rows_by_material(&run),
        vec![
            rm("335700", Some("LIGNIN"), "-300", "-3.61"),
            rm("840900", Some("LIGNIN"), "230.77", "2.78"),
            rm("840900", Some("PULP"), "69.23", "0.83")
        ]
    );
    let rec = run.materials.as_deref().and_then(|m| m.actual.clone()).expect("record");
    assert_eq!(rec.iterations, 5);
    let l = ledger_kernel::materials_ext::actual::periodic(&k.state, "LIGNIN", PLANT, 2026, 5).expect("lignin");
    assert_eq!((l.rolled_in, l.rolled_out, l.periodic_price), ((dec("23.08"), dec("0.28")), (dec("92.31"), dec("1.11")), dec("223.08")));
}
