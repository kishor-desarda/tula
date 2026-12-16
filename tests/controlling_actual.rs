//! Controlling AST-B47 (the assets and controlling spec) with MAT-100: actual costing rolled up
//! through a production level. Company: `controlling_common` (local INR, group USD at 83 in
//! November). Every number is worked out by hand in the comments.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::materials_ext::actual::{self, ActualCosting, ActualRun, Level, MovingReceivers, UndeliveredOrders};
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use LineRole as L;

type Row3 = (LineRole, String, Decimal, Decimal, Decimal);

fn rows3(doc: &Document) -> Vec<Row3> {
    let mut a: Vec<Row3> = doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local, l.group)).collect();
    a.sort();
    a
}

fn row3(role: LineRole, acc: &str, doc: &str, local: &str, group: &str) -> Row3 {
    (role, s(acc), dec(doc), dec(local), dec(group))
}

fn sorted(mut v: Vec<Row3>) -> Vec<Row3> {
    v.sort();
    v
}

fn settle_run(date: Date, level: Level) -> Request {
    Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date, level })))
}

fn kernel_ac() -> Kernel {
    let mut c = cfg();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
        c.controlling.exempt_accounts.insert(s(no));
    }
    c.materials_options.actual_costing =
        Some(ActualCosting { offset_account: s("335700"), consumption_account: s("511800"), ..ActualCosting::default() });
    Kernel::new(c)
}

/// AST-B47: M-400 (standard 10) 100 received on 2 Nov at 11.50: stock 1,000 (12.05 USD),
/// price difference 150 (1,150 / 83 = 13.86 - 12.05 = 1.81). FG-5's standard from its released
/// cost estimate: 6,000. Production order PR-1 for 2 FG-5: 40 M-400 issued (400 / 4.82), 2
/// FG-5 received at 12,000 (144.58).
///
/// Single level: M-400 spreads 150 / 1.81 over 100: closing 60 takes 90 (1.81 x 60 / 100 =
/// 1.086 = 1.09), consumption (the 40 to the order) 60 / 0.72. Multi-level: that 60 / 0.72
/// goes up to FG-5 instead of consumption; FG-5's 2 are all in stock: stock +60 / 0.72,
/// periodic price 6,000 + 60 / 2 = 6,030.
#[test]
fn assets_b47_actual_costing_rolled_up_through_production() {
    let mut k = kernel_ac();
    let gr = Request::GoodsReceipt(GoodsReceipt {
        date: d(2026, 11, 2),
        po: s("PO-AC"),
        material: s("M-400"),
        plant: s(PLANT),
        quantity: dec("100"),
        unit_price: dec("11.50"),
        currency: s("INR"),
    });
    ok(&mut k, &gr);
    // The product's standard from its cost estimate: 2 x M-100 at 2,400 + 2 h x 600 = 6,000.
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 11, 1));
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        ok(&mut k, &ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: d(2026, 11, 1), action })));
    }
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PR-1"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("2"),
            date: d(2026, 11, 3),
            costing_sheet: None,
            profit_center: None,
            plan: vec![],
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PR-1"), d(2026, 11, 3));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PR-1"),
            date: d(2026, 11, 4),
            material: s("M-400"),
            plant: s(PLANT),
            quantity: dec("40"),
        })),
    );
    ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PR-1"), date: d(2026, 11, 5), quantity: dec("2") })));
    let single = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Single));
    assert_eq!(
        rows3(&single),
        sorted(vec![
            row3(L::Stock, "441400", "90", "90", "1.09"),
            row3(L::Offsetting, "511800", "60", "60", "0.72"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
        ])
    );
    let multi = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Multi));
    assert_eq!(rows3(&multi), sorted(vec![row3(L::Offsetting, "511800", "-60", "-60", "-0.72"), row3(L::Stock, "840900", "60", "60", "0.72")]));
    let fg = actual::periodic(&k.state, "FG-5", PLANT, 2026, 8).expect("FG-5 settled");
    assert_eq!((fg.rolled_in, fg.closing, fg.periodic_price), ((dec("60"), dec("0.72")), (dec("60"), dec("0.72")), dec("6030")));
    let b = k.state.stock_of("FG-5", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("2"), dec("12060"), dec("145.30")));
}

fn kernel_with(f: impl FnOnce(&mut ActualCosting)) -> Kernel {
    let mut k = kernel_ac();
    let mut a = Account::new("Work in process at actual", AccountKind::Gl, true);
    a.pl_type = None;
    k.config.accounts.insert(s("843300"), a);
    if let Some(ac) = k.config.materials_options.actual_costing.as_mut() {
        f(ac);
    }
    k
}

fn create_order(k: &mut Kernel, order: &str, material: &str, plan: Vec<CostItem>) {
    ok(
        k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s(order),
            material: s(material),
            plant: s(PLANT),
            quantity: dec("2"),
            date: d(2026, 11, 3),
            costing_sheet: None,
            profit_center: None,
            plan,
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(k, Obj::order(order), d(2026, 11, 3));
}

fn issue_to(k: &mut Kernel, order: &str, q: &str) {
    ok(
        k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s(order),
            date: d(2026, 11, 4),
            material: s("M-400"),
            plant: s(PLANT),
            quantity: dec(q),
        })),
    );
}

fn receipt_m400(k: &mut Kernel) {
    let gr = Request::GoodsReceipt(GoodsReceipt {
        date: d(2026, 11, 2),
        po: s("PO-AC"),
        material: s("M-400"),
        plant: s(PLANT),
        quantity: dec("100"),
        unit_price: dec("11.50"),
        currency: s("INR"),
    });
    ok(k, &gr);
}

/// November of the AST-B47 example with PR-1 not delivered: M-400 (standard 10) 100 received
/// at 11.50 (1,000 / 12.05 USD, price difference 150 / 1.81); FG-5 (standard 6,000 from its
/// estimate) order PR-1 for 2: 40 M-400 issued (400 / 4.82), only 1 FG-5 received on 5 Nov
/// (6,000 / 6,000 / 83 = 72.29).
fn undelivered(k: &mut Kernel) {
    receipt_m400(k);
    stock_in(k, "M-100", "10", "24000", d(2026, 11, 1));
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        ok(k, &ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: d(2026, 11, 1), action })));
    }
    create_order(k, "PR-1", "FG-5", vec![]);
    issue_to(k, "PR-1", "40");
    ok(k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PR-1"), date: d(2026, 11, 5), quantity: dec("1") })));
}

/// AST-B47 / MAT-100, work in process at actual (reference default): M-400 spreads 150 /
/// 1.81 over 100: closing 60 takes 90 / 1.09 (1.81 x 60 / 100 = 1.086), the 40 issued to
/// PR-1 take 60 / 0.72. PR-1 has delivered 1 of 2, so the 60 / 0.72 stay in work in process
/// at actual: Dr WIP 843300 60 / 0.72; nothing reaches FG-5 or consumption.
///
/// December: the second FG-5 is received on 3 Dec (6,000 / 6,000 / 84 = 71.43); PR-1 is
/// delivered, so the run passes the 60 / 0.72 kept in WIP on to FG-5: Cr WIP 60 / 0.72. FG-5
/// spreads them over beginning stock 1 + receipt 1 = 2, both on hand: stock +60 / 0.72
/// (840900), periodic price 6,000 + 60 / 2 = 6,030.
///
/// With `undelivered_orders: Product` (the earlier behaviour) November passes the 60 / 0.72
/// to FG-5 at once: its 1 unit takes it all (stock +60 / 0.72).
#[test]
fn assets_b47_undelivered_order_keeps_differences_in_wip_at_actual() {
    let mut k = kernel_with(|a| a.wip_account = Some(s("843300")));
    undelivered(&mut k);
    let nov = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Multi));
    assert_eq!(
        rows3(&nov),
        sorted(vec![
            row3(L::Stock, "441400", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
            row3(L::Offsetting, "843300", "60", "60", "0.72"),
        ])
    );
    let rec = nov.materials.as_deref().and_then(|m| m.actual.clone()).expect("record");
    assert_eq!(rec.wip.len(), 1);
    assert_eq!((rec.wip[0].order.as_str(), rec.wip[0].added, rec.wip[0].kept), ("PR-1", (dec("60"), dec("0.72")), (dec("60"), dec("0.72"))));
    assert_eq!(k.state.balance("843300").local, dec("60"));
    ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PR-1"), date: d(2026, 12, 3), quantity: dec("1") })));
    let dec_run = ok(&mut k, &settle_run(d(2026, 12, 31), Level::Multi));
    assert_eq!(rows3(&dec_run), sorted(vec![row3(L::Stock, "840900", "60", "60", "0.72"), row3(L::Offsetting, "843300", "-60", "-60", "-0.72")]));
    let fg = actual::periodic(&k.state, "FG-5", PLANT, 2026, 9).expect("FG-5 settled");
    assert_eq!((fg.rolled_in, fg.periodic_price), ((dec("60"), dec("0.72")), dec("6030")));
    assert_eq!(k.state.balance("843300").local, Decimal::ZERO);
    let b = k.state.stock_of("FG-5", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("2"), dec("12060"), dec("144.44")));

    let mut k = kernel_with(|a| a.undelivered_orders = UndeliveredOrders::Product);
    undelivered(&mut k);
    let nov = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Multi));
    assert_eq!(
        rows3(&nov),
        sorted(vec![
            row3(L::Stock, "441400", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
            row3(L::Stock, "840900", "60", "60", "0.72"),
        ])
    );
}

/// MAT-100 with a moving-price product (`moving_price_receivers: Coverage`, #321's rule through
/// `valuation::variance_to_stock`): SF-1 (moving price) order PR-2 for 2, planned 1 M-400 at
/// 10 per unit; 40 M-400 issued (400 / 4.82), both SF-1 received at the planned 10 (20 /
/// 20 / 83 = 0.24), one issued again (10 / 0.12). M-400's 40 issued take 60 / 0.72 (as above);
/// they reach SF-1, which has 1 of the 2 delivered units on hand: half to its stock 30 / 0.36,
/// the rest 30 / 0.36 to its price differences (333300). By default (reference) a moving-price
/// record receives nothing: the 60 / 0.72 stay in M-400's consumption (511800).
#[test]
fn materials_100_moving_price_product_takes_differences_by_coverage() {
    let setup = |k: &mut Kernel| {
        receipt_m400(k);
        let plan = vec![CostItem { resource: Resource::Material(s("M-400")), element: s("510900"), quantity: dec("1"), price: dec("10") }];
        create_order(k, "PR-2", "SF-1", plan);
        issue_to(k, "PR-2", "40");
        ok(k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PR-2"), date: d(2026, 11, 5), quantity: dec("2") })));
        ok(
            k,
            &Request::GoodsMovement(GoodsMovement {
                movement_type: s("GI_CC"),
                date: d(2026, 11, 6),
                material: s("SF-1"),
                plant: s(PLANT),
                quantity: dec("1"),
                value: None,
                cost_center: Some(s("CC-PROD")),
                account: None,
                to_plant: None,
                reason: None,
            }),
        );
    };
    let mut k = kernel_with(|a| a.moving_price_receivers = MovingReceivers::Coverage);
    setup(&mut k);
    let run = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Multi));
    assert_eq!(
        rows3(&run),
        sorted(vec![
            row3(L::Stock, "441400", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
            row3(L::Stock, "840900", "30", "30", "0.36"),
            row3(L::PriceDifference, "333300", "30", "30", "0.36"),
        ])
    );
    let b = k.state.stock_of("SF-1", PLANT);
    assert_eq!((b.quantity, b.local, b.group), (dec("1"), dec("40"), dec("0.48")));

    let mut k = kernel_with(|_| {});
    setup(&mut k);
    let run = ok(&mut k, &settle_run(d(2026, 11, 30), Level::Multi));
    assert_eq!(
        rows3(&run),
        sorted(vec![
            row3(L::Stock, "441400", "90", "90", "1.09"),
            row3(L::Offsetting, "511800", "60", "60", "0.72"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
        ])
    );
}
