//! Controlling WP9 (the assets and controlling spec part B): standard cost estimate and its release
//! as a standard price, production orders with component issue and return, confirmation with
//! activity prices, scrap and backflush, overhead, receipt at standard or planned cost, work in
//! process at period end and its cancellation, variances by category and their settlement to
//! price differences.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn estimate(action: EstimateAction, date: Date) -> Request {
    ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date, action }))
}

fn create(order: &str, material: &str, qty: &str, date: Date, plan: Vec<CostItem>) -> Request {
    ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
        order: s(order),
        material: s(material),
        plant: s(PLANT),
        quantity: dec(qty),
        date,
        costing_sheet: Some(s("CS1")),
        profit_center: None,
        plan,
        plan_overhead: Decimal::ZERO,
    })))
}

fn issue(order: &str, qty: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Issue(ComponentMovement { order: s(order), date, material: s("M-100"), plant: s(PLANT), quantity: dec(qty) }))
}

fn give_back(order: &str, qty: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Return(ComponentMovement { order: s(order), date, material: s("M-100"), plant: s(PLANT), quantity: dec(qty) }))
}

fn confirm(order: &str, hours: &str, yield_q: &str, scrap: &str, date: Date, backflush: Vec<Backflush>) -> Request {
    ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
        order: s(order),
        date,
        activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec(hours) }],
        yield_quantity: dec(yield_q),
        scrap: dec(scrap),
        final_confirmation: false,
        backflush,
    })))
}

fn receive(order: &str, qty: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s(order), date, quantity: dec(qty) }))
}

fn wip(order: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Wip(WipRun { order: s(order), date }))
}

fn vars(pairs: &[(VarianceCategory, &str)]) -> BTreeMap<VarianceCategory, Decimal> {
    pairs.iter().map(|(c, v)| (*c, dec(v))).collect()
}

/// Components 10 x M-100 at 2,400; one machine FG-5 in stock at the old standard 5,500; the
/// estimate (2 x 2,400 + 2 h x 600 = 6,000) marked and released on 1 August; then 10 more
/// M-100 at 2,600 (moving average 2,500).
fn standard_set_up(k: &mut Kernel) {
    stock_in(k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(k, "FG-5", "1", "5500", d(2026, 4, 10));
    let marked = ok(k, &estimate(EstimateAction::Mark, d(2026, 8, 1)));
    assert!(marked.lines.is_empty());
    let es = k.state.controlling.estimates.get(&(s("FG-5"), s(PLANT))).and_then(|e| e.marked.clone()).expect("marked estimate");
    assert_eq!(es.price, dec("6000"));
    assert_eq!(es.components, amounts(&[("material", "4800"), ("activity:LAB", "1200")]));
    // Release: new standard price, the stock on hand revalued (B46).
    let rel = ok(k, &estimate(EstimateAction::Release, d(2026, 8, 1)));
    assert_eq!(by_account(&rel), amounts(&[("840900", "500"), ("336300", "-500")]));
    assert_eq!(controlling_refusal(refused(k, &estimate(EstimateAction::Release, d(2026, 8, 1)))), ControllingRejection::AlreadyReleased(s("FG-5")));
    stock_in(k, "M-100", "10", "26000", d(2026, 8, 2));
}

#[test]
fn co_wp9_production_order_worked_example() {
    let mut k = kernel();
    standard_set_up(&mut k);
    ok(&mut k, &create("PO-1", "FG-5", "1", d(2026, 8, 3), vec![]));
    let po = Obj::order("PO-1");
    // Not released: no goods movement to the order.
    assert!(matches!(controlling_refusal(refused(&mut k, &issue("PO-1", "2", d(2026, 8, 4)))), ControllingRejection::StatusForbids { .. }));
    release(&mut k, po.clone(), d(2026, 8, 3));
    // Components at the moving average 2,500 (B32).
    let iss = ok(&mut k, &issue("PO-1", "2", d(2026, 8, 4)));
    assert_eq!(by_account(&iss), amounts(&[("510900", "5000"), ("441400", "-5000")]));
    assert!(iss.lines.iter().any(|l| l.account == "510900" && l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some("PO-1")));
    // 2.5 hours at 600 (B34): cost accounting only.
    let conf = ok(&mut k, &confirm("PO-1", "2.5", "1", "0", d(2026, 8, 20), vec![]));
    assert!(conf.lines.is_empty());
    assert_eq!(obj_bal(&k, &Obj::cc("CC-PROD")), dec("-1500"));
    // Overhead 10 % on material (B37).
    ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: po.clone(), date: d(2026, 8, 31) })));
    assert_eq!(obj_bal(&k, &po), dec("7000"));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-500"));
    // Not delivered: no variance settlement yet.
    assert_eq!(controlling_refusal(refused(&mut k, &settle(po.clone(), d(2026, 8, 31), true))), ControllingRejection::NotDelivered(s("PO-1")));
    // Month end before delivery: work in process at actual cost (B38).
    let w = ok(&mut k, &wip("PO-1", d(2026, 8, 31)));
    assert_eq!(by_account(&w), amounts(&[("840600", "7000"), ("973000", "-7000")]));
    // Receipt at standard 6,000 credits the order (B35).
    let gr = ok(&mut k, &receive("PO-1", "1", d(2026, 9, 2)));
    assert_eq!(by_account(&gr), amounts(&[("840900", "6000"), ("976600", "-6000")]));
    assert_eq!(
        controlling_refusal(refused(&mut k, &receive("PO-1", "1", d(2026, 9, 2)))),
        ControllingRejection::OverDelivery { order: s("PO-1"), open: Decimal::ZERO }
    );
    // Delivered: the work in process is cancelled.
    let w = ok(&mut k, &wip("PO-1", d(2026, 9, 30)));
    assert_eq!(by_account(&w), amounts(&[("840600", "-7000"), ("973000", "7000")]));
    assert_eq!(bal(&k, "840600"), Decimal::ZERO);
    // Variances (B40): input price 200 (components at 2,500 instead of 2,400), input quantity
    // 300 (0.5 h more at 600), remaining input 500 (overhead not in the standard).
    let v = controlling::production::variances(&k.config, &k.state, "PO-1").expect("variances");
    assert_eq!(
        v,
        vars(&[(VarianceCategory::InputPrice, "200"), (VarianceCategory::InputQuantity, "300"), (VarianceCategory::RemainingInput, "500")])
    );
    // Settlement to price differences (B41): the order is balanced.
    let st = ok(&mut k, &settle(po.clone(), d(2026, 9, 30), true));
    assert_eq!(by_account(&st), amounts(&[("333300", "1000"), ("976600", "-1000")]));
    assert_eq!(obj_bal(&k, &po), Decimal::ZERO);
    assert_eq!(k.state.controlling.variances.get(&(s("PO-1"), VarianceCategory::InputPrice)).copied(), Some(dec("200")));
    // Reversal of the settlement and settling again.
    ok(&mut k, &reverse(&st.number, d(2026, 9, 30)));
    assert_eq!(obj_bal(&k, &po), dec("1000"));
    assert!(k.state.controlling.variances.is_empty());
    ok(&mut k, &settle(po.clone(), d(2026, 9, 30), true));
    ok(&mut k, &status(po.clone(), d(2026, 9, 30), StatusAction::Close));
    assert_eq!(bal(&k, "840900"), dec("12000"));
}

#[test]
fn co_b33_b39_return_scrap_and_backflush() {
    let mut k = kernel();
    standard_set_up(&mut k);
    ok(&mut k, &create("PO-2", "FG-5", "2", d(2026, 8, 3), vec![]));
    release(&mut k, Obj::order("PO-2"), d(2026, 8, 3));
    ok(&mut k, &issue("PO-2", "5", d(2026, 8, 4)));
    // One component back to stock at the moving average (B33).
    let back = ok(&mut k, &give_back("PO-2", "1", d(2026, 8, 5)));
    assert_eq!(by_account(&back), amounts(&[("441400", "2500"), ("510900", "-2500")]));
    // 4 hours, 1 good piece, 1 scrapped (B39).
    ok(&mut k, &confirm("PO-2", "4", "1", "1", d(2026, 8, 20), vec![]));
    ok(&mut k, &receive("PO-2", "1", d(2026, 8, 21)));
    ok(&mut k, &status(Obj::order("PO-2"), d(2026, 8, 31), StatusAction::TechnicallyComplete));
    // Overhead none (not run). Target for inputs is 2 pieces (good + scrap): components 4 at
    // 2,400 planned, 2,500 actual -> price 400; scrap 1 x 6,000.
    let v = controlling::production::variances(&k.config, &k.state, "PO-2").expect("variances");
    assert_eq!(v, vars(&[(VarianceCategory::InputPrice, "400"), (VarianceCategory::Scrap, "6000")]));
    let st = ok(&mut k, &settle(Obj::order("PO-2"), d(2026, 8, 31), true));
    assert_eq!(by_account(&st), amounts(&[("333300", "6400"), ("976600", "-6400")]));
    // Backflush: components issued with the confirmation.
    ok(&mut k, &create("PO-3", "FG-5", "1", d(2026, 8, 3), vec![]));
    release(&mut k, Obj::order("PO-3"), d(2026, 8, 3));
    let conf =
        ok(&mut k, &confirm("PO-3", "2", "1", "0", d(2026, 8, 22), vec![Backflush { material: s("M-100"), plant: s(PLANT), quantity: dec("2") }]));
    assert_eq!(by_account(&conf), amounts(&[("510900", "5000"), ("441400", "-5000")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-3")), dec("6200"));
}

#[test]
fn co_b36_b46_moving_price_product_and_estimate_rules() {
    let mut k = kernel();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    // Without a released estimate and without a plan the order cannot be costed.
    assert_eq!(
        controlling_refusal(refused(&mut k, &create("PO-4", "SF-1", "1", d(2026, 8, 3), vec![]))),
        ControllingRejection::NoCostEstimate(s("SF-1"))
    );
    // Only a standard-price product is released.
    assert_eq!(
        controlling_refusal(refused(
            &mut k,
            &ctrl_req(ControllingRequest::CostEstimate(CostEstimate {
                material: s("SF-1"),
                plant: s(PLANT),
                date: d(2026, 8, 1),
                action: EstimateAction::Release
            }))
        )),
        ControllingRejection::NotStandardPrice(s("SF-1"))
    );
    let plan = vec![
        CostItem { resource: Resource::Material(s("M-100")), element: s("510900"), quantity: dec("1"), price: dec("2400") },
        CostItem {
            resource: Resource::Activity { cost_center: s("CC-PROD"), activity: s("LAB") },
            element: s("943000"),
            quantity: dec("1"),
            price: dec("600"),
        },
    ];
    ok(&mut k, &create("PO-4", "SF-1", "1", d(2026, 8, 3), plan));
    release(&mut k, Obj::order("PO-4"), d(2026, 8, 3));
    // Moving-price product: received at the planned cost per unit (B36).
    let gr = ok(&mut k, &receive("PO-4", "1", d(2026, 8, 10)));
    assert_eq!(by_account(&gr), amounts(&[("840900", "3000"), ("976600", "-3000")]));
    assert_eq!(k.state.stock_of("SF-1", PLANT).local, dec("3000"));
}

fn lines3(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn line3(acc: &str, doc: &str, local: &str, group: &str) -> (String, Decimal, Decimal, Decimal) {
    (s(acc), dec(doc), dec(local), dec(group))
}

/// #321 (MAT-109): the variance of a moving-price product goes to its stock by coverage.
/// M-100 10 @ 2,400 (24,000 INR / 24,000 / 83 = 289.17 USD). PO-4 for 2 SF-1 (moving price),
/// plan 1 M-100 @ 2,400 a unit. 3 M-100 issued: 7,200 INR / 3/10 x 289.17 = 86.75 USD.
/// Receipt of 2 at the planned 2,400: 4,800 INR / 4,800 / 83 = 57.83 USD. Order balance
/// 2,400 / 28.92. Both units are on hand (coverage 2 of 2): Dr SF-1 stock 2,400 / 28.92, Cr
/// factory output 2,400 / 28.92, nothing to price differences. SF-1 stock 2 / 7,200 / 86.75,
/// moving price 3,600 (before the fix: Dr price differences 2,400, stock 2 / 4,800).
#[test]
fn issue_321_moving_price_product_variance_to_stock_by_coverage() {
    let mut k = kernel();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    let plan = vec![CostItem { resource: Resource::Material(s("M-100")), element: s("510900"), quantity: dec("1"), price: dec("2400") }];
    ok(&mut k, &create("PO-4", "SF-1", "2", d(2026, 8, 3), plan));
    release(&mut k, Obj::order("PO-4"), d(2026, 8, 3));
    ok(&mut k, &issue("PO-4", "3", d(2026, 8, 5)));
    let gr = ok(&mut k, &receive("PO-4", "2", d(2026, 8, 10)));
    assert_eq!(lines3(&gr), vec![line3("840900", "4800", "4800", "57.83"), line3("976600", "-4800", "-4800", "-57.83")]);
    let st = ok(&mut k, &settle(Obj::order("PO-4"), d(2026, 8, 31), true));
    assert_eq!(lines3(&st), vec![line3("840900", "2400", "2400", "28.92"), line3("976600", "-2400", "-2400", "-28.92")]);
    assert_eq!(obj_bal(&k, &Obj::order("PO-4")), Decimal::ZERO);
    let b = k.state.stock_of("SF-1", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("2"), dec("7200"), dec("86.75")));
    assert_eq!(bal(&k, "333300"), Decimal::ZERO);
}
