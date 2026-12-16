//! materials: production issue and receipt of FIFO materials (the materials spec MAT-179;
//! `materials_ext::layers`). Company: `controlling_common` (component M-100, class 3000: stock 441400,
//! consumption 510900; semi-finished SF-1 at moving price: stock 840900, factory output 976600).

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::materials_ext::layers::{layers_of, CostFlow, CostFlowSettings};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn kc() -> Kernel {
    let mut c = cfg();
    c.materials_options.cost_flow = Some(CostFlowSettings {
        materials: BTreeMap::from([(s("M-100"), CostFlow::Fifo), (s("SF-1"), CostFlow::Fifo)]),
        ..CostFlowSettings::default()
    });
    Kernel::new(c)
}

/// MAT-179: M-100 10 entered at 24,000 on 10 Apr (layer A), 10 at 26,000 on 2 Aug (layer B).
/// Production order PO-4 for 2 SF-1 (plan 1 M-100 at 2,400 a unit). 12 issued on 5 Aug take
/// A whole and 2 of B: 24,000 + 5,200 = 29,200 to the order (the moving average would give
/// 30,000). The receipt of 2 SF-1 at the planned 2,400 opens an SF-1 layer of 4,800. The
/// settlement moves the order's balance 29,200 - 4,800 = 24,400 to the SF-1 stock (both
/// units on hand): the layer is worth 29,200.
#[test]
fn materials_179_production_issue_and_receipt_by_layers() {
    let mut k = kc();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "M-100", "10", "26000", d(2026, 8, 2));
    let plan = vec![CostItem { resource: Resource::Material(s("M-100")), element: s("510900"), quantity: dec("1"), price: dec("2400") }];
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PO-4"),
            material: s("SF-1"),
            plant: s(PLANT),
            quantity: dec("2"),
            date: d(2026, 8, 3),
            costing_sheet: Some(s("CS1")),
            profit_center: None,
            plan,
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PO-4"), d(2026, 8, 3));
    let iss = ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-4"),
            date: d(2026, 8, 5),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("12"),
        })),
    );
    assert_eq!(by_account(&iss), amounts(&[("510900", "29200"), ("441400", "-29200")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-4")), dec("29200"));
    let m: Vec<_> = layers_of(&k.state, "M-100", PLANT).into_iter().map(|(_, l)| (l.quantity, l.local)).collect();
    assert_eq!(m, vec![(dec("8"), dec("20800"))]);
    let gr = ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PO-4"), date: d(2026, 8, 10), quantity: dec("2") })));
    assert_eq!(by_account(&gr), amounts(&[("840900", "4800"), ("976600", "-4800")]));
    let st = ok(&mut k, &settle(Obj::order("PO-4"), d(2026, 8, 31), true));
    assert_eq!(by_account(&st), amounts(&[("840900", "24400"), ("976600", "-24400")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-4")), Decimal::ZERO);
    let f: Vec<_> = layers_of(&k.state, "SF-1", PLANT).into_iter().map(|(_, l)| (l.quantity, l.local)).collect();
    assert_eq!(f, vec![(dec("2"), dec("29200"))]);
}

/// MAT-189: M-100 at the periodic weighted average. 10 entered at 24,000 on 10 Apr. Production
/// order PO-5 for 2 SF-1; 5 issued to it on 1 Aug at the moving average 2,400: 12,000. 10
/// entered at 26,000 on 2 Aug. Settlement of August: opening 10 at 24,000, receipts 10 at
/// 26,000, average 2,500: the issue takes 12,500, +500 to the order (consumption 510900 on
/// PO-5), stock -500 (15 at 37,500).
#[test]
fn materials_189_periodic_average_production_issue_trued_up_to_the_order() {
    use ledger_kernel::materials_ext::wavg::AverageRun;
    use ledger_kernel::materials_ext::MaterialsRequest;
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("M-100"), CostFlow::PeriodicAverage)]), ..CostFlowSettings::default() });
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    let plan = vec![CostItem { resource: Resource::Material(s("M-100")), element: s("510900"), quantity: dec("1"), price: dec("2400") }];
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PO-5"),
            material: s("SF-1"),
            plant: s(PLANT),
            quantity: dec("2"),
            date: d(2026, 7, 30),
            costing_sheet: Some(s("CS1")),
            profit_center: None,
            plan,
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PO-5"), d(2026, 7, 30));
    let iss = ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-5"),
            date: d(2026, 8, 1),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("5"),
        })),
    );
    assert_eq!(by_account(&iss), amounts(&[("510900", "12000"), ("441400", "-12000")]));
    stock_in(&mut k, "M-100", "10", "26000", d(2026, 8, 2));
    let run = Request::Materials(Box::new(MaterialsRequest::PeriodicAverage(AverageRun { date: d(2026, 8, 31), materials: vec![], plants: vec![] })));
    let t = ok(&mut k, &run);
    assert_eq!(by_account(&t), amounts(&[("510900", "500"), ("441400", "-500")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-5")), dec("12500"));
    assert_eq!(k.state.stock_of("M-100", PLANT).local, dec("37500"));
}
