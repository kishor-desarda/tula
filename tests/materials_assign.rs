//! materials, account assignment (the materials spec MAT-003, MAT-004, MAT-031, MAT-036, MAT-037):
//! goods issues charged to an internal order, a production order, a project element (also from
//! project stock) and a sales order item; receipt from a production order. The company is the
//! controlling test company (`controlling_common`): M-100 moving price, FG-5 standard price from its cost estimate.

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_assign::{AssignedMovement, Consumption};
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{SpecialAction, SpecialKind, SpecialMovement};
use ledger_kernel::stock_types::StockMovement;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn k() -> Kernel {
    let mut c = cfg();
    for (id, desc, kind) in [
        ("GI_PROJ", "Issue to project", MovementKind::Issue),
        ("GR_PROJ", "Return from project", MovementKind::Receipt),
        ("GI_SO", "Issue to sales order", MovementKind::Issue),
    ] {
        c.movement_types.insert(
            s(id),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("CONS")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    Kernel::new(c)
}

fn sm(mt: &str, date: Date, qty: &str) -> StockMovement {
    StockMovement {
        movement_type: s(mt),
        date,
        material: s("M-100"),
        plant: s(PLANT),
        quantity: dec(qty),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    }
}

fn assigned(mt: &str, date: Date, qty: &str, object: Consumption) -> Request {
    Request::Logistics(LogisticsRequest::Assigned(Box::new(AssignedMovement { movement: sm(mt, date, qty), object })))
}

fn order_of(doc: &Document, account: &str) -> Option<ControllingAssign> {
    doc.lines.iter().find(|l| l.account == account).and_then(|l| l.controlling.clone())
}

#[test]
fn materials_004_036_issue_and_return_to_an_internal_order() {
    let mut k = k();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 8, 1));
    // Unknown order and two real objects are refused.
    assert!(matches!(
        controlling_refusal(refused(&mut k, &assigned("GI_ORDER", d(2026, 8, 5), "3", Consumption::Order(s("IO-X"))))),
        ControllingRejection::Unknown { .. }
    ));
    let mut two = sm("GI_ORDER", d(2026, 8, 5), "3");
    two.cost_center = Some(s("CC-100"));
    let r = Request::Logistics(LogisticsRequest::Assigned(Box::new(AssignedMovement { movement: two, object: Consumption::Order(s("IO-1")) })));
    assert!(matches!(refused(&mut k, &r), Rejection::StockRule { .. }));
    // An order only takes costs once released.
    assert!(matches!(
        controlling_refusal(refused(&mut k, &assigned("GI_ORDER", d(2026, 8, 5), "3", Consumption::Order(s("IO-1"))))),
        ControllingRejection::StatusForbids { .. }
    ));
    release(&mut k, Obj::order("IO-1"), d(2026, 8, 1));
    // 3 plates at the moving price 2,400 = 7,200 to consumption on the order.
    let iss = ok(&mut k, &assigned("GI_ORDER", d(2026, 8, 5), "3", Consumption::Order(s("IO-1"))));
    assert_eq!(by_account(&iss), amounts(&[("510900", "7200"), ("441400", "-7200")]));
    assert_eq!(order_of(&iss, "510900"), Some(ControllingAssign::order("IO-1")));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("7200"));
    // Return of 1 plate (receipt at the moving price 16,800 / 7 = 2,400) credits the order.
    let back = ok(&mut k, &assigned("GR_ORDER", d(2026, 8, 6), "1", Consumption::Order(s("IO-1"))));
    assert_eq!(by_account(&back), amounts(&[("441400", "2400"), ("510900", "-2400")]));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("4800"));
    assert_eq!(k.state.stock_of("M-100", PLANT).local, dec("19200"));
    // Reversal of the issue takes the cost off the order again.
    ok(&mut k, &reverse(&iss.number, d(2026, 8, 7)));
    assert_eq!(obj_bal(&k, &Obj::order("IO-1")), dec("-2400"));
    assert_eq!(k.state.stock_of("M-100", PLANT).local, dec("26400"));
}

#[test]
fn materials_003_031_036_production_order_issue_and_receipt() {
    let mut k = k();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 8, 1));
    // Standard cost estimate of the machine: 2 plates x 2,400 + 2 h x 600 = 6,000, released as
    // the standard price.
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        ok(&mut k, &ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: d(2026, 8, 1), action })));
    }
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PO-7"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("1"),
            date: d(2026, 8, 2),
            costing_sheet: None,
            profit_center: None,
            plan: vec![],
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PO-7"), d(2026, 8, 2));
    // Component issue to the production order: 2 x 2,400 = 4,800 on the order.
    let iss = ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-7"),
            date: d(2026, 8, 3),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("2"),
        })),
    );
    assert_eq!(by_account(&iss), amounts(&[("510900", "4800"), ("441400", "-4800")]));
    // The same movement through the account-assigned issue with the order as object.
    let iss2 = ok(&mut k, &assigned("GI_ORDER", d(2026, 8, 3), "1", Consumption::Order(s("PO-7"))));
    assert_eq!(by_account(&iss2), amounts(&[("510900", "2400"), ("441400", "-2400")]));
    assert_eq!(obj_bal(&k, &Obj::order("PO-7")), dec("7200"));
    // Receipt from the production order (movement indicator "production order"): the machine
    // enters stock at its standard 6,000, the order is credited by the factory output.
    let gr = ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PO-7"), date: d(2026, 8, 10), quantity: dec("1") })));
    assert_eq!(by_account(&gr), amounts(&[("840900", "6000"), ("976600", "-6000")]));
    assert_eq!(order_of(&gr, "976600"), Some(ControllingAssign::order("PO-7")));
    assert_eq!(
        k.state.stock_of("FG-5", PLANT),
        StockBalance { quantity: dec("1"), local: dec("6000"), group: k.state.stock_of("FG-5", PLANT).group }
    );
    // Order balance: 7,200 input less 6,000 output = 1,200 still on the order (variance).
    assert_eq!(obj_bal(&k, &Obj::order("PO-7")), dec("1200"));
}

#[test]
fn materials_037_issue_to_a_project_and_from_project_stock() {
    let mut k = k();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 8, 1));
    release(&mut k, Obj::wbs("P-1"), d(2026, 8, 1));
    // P-1 is not an account-assignment element.
    assert!(matches!(refused(&mut k, &assigned("GI_PROJ", d(2026, 8, 5), "1", Consumption::Wbs(s("P-1")))), Rejection::Controlling(_)));
    // 4 plates to P-1.2: 4 x 2,400 = 9,600 project cost.
    let iss = ok(&mut k, &assigned("GI_PROJ", d(2026, 8, 5), "4", Consumption::Wbs(s("P-1.2"))));
    assert_eq!(by_account(&iss), amounts(&[("510900", "9600"), ("441400", "-9600")]));
    assert_eq!(order_of(&iss, "510900"), Some(ControllingAssign::wbs("P-1.2")));
    assert_eq!(obj_bal(&k, &Obj::wbs("P-1.2")), dec("9600"));
    // 2 plates assigned to project stock of P-1.2 (valuated: 4,800 moves to the project's own
    // valuation record, same stock account), then consumed from it: the cost goes to P-1.2
    // without naming it again.
    let to = SpecialMovement {
        action: SpecialAction::ToSpecial,
        special: SpecialKind::Project,
        owner: s("P-1.2"),
        date: d(2026, 8, 6),
        material: s("M-100"),
        plant: s(PLANT),
        quantity: dec("2"),
        movement_type: None,
        storage_location: None,
        stock_type: StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    };
    ok(&mut k, &Request::Logistics(LogisticsRequest::Special(Box::new(to.clone()))));
    assert_eq!(k.state.stock_of("M-100", "P1|PRJ|P-1.2").local, dec("4800"));
    let out = SpecialMovement { action: SpecialAction::Issue, movement_type: Some(s("GI_PROJ")), date: d(2026, 8, 7), ..to };
    let iss = ok(&mut k, &Request::Logistics(LogisticsRequest::Special(Box::new(out))));
    assert_eq!(by_account(&iss), amounts(&[("510900", "4800"), ("441400", "-4800")]));
    assert_eq!(order_of(&iss, "510900"), Some(ControllingAssign::wbs("P-1.2")));
    assert_eq!(obj_bal(&k, &Obj::wbs("P-1.2")), dec("14400"));
    // Return of 1 plate from the project: 2,400 back to stock, project credited.
    let back = ok(&mut k, &assigned("GR_PROJ", d(2026, 8, 8), "1", Consumption::Wbs(s("P-1.2"))));
    assert_eq!(by_account(&back), amounts(&[("441400", "2400"), ("510900", "-2400")]));
    assert_eq!(obj_bal(&k, &Obj::wbs("P-1.2")), dec("12000"));
}

#[test]
fn materials_004_issue_to_a_sales_order_item() {
    let mut k = k();
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 8, 1));
    // 1 plate for sales order 7001 item 10: 2,400 consumption on that item's profitability
    // segment.
    let iss = ok(&mut k, &assigned("GI_SO", d(2026, 8, 5), "1", Consumption::SalesOrder(s("7001/10"))));
    assert_eq!(by_account(&iss), amounts(&[("510900", "2400"), ("441400", "-2400")]));
    let seg = order_of(&iss, "510900").expect("segment");
    assert_eq!(seg.market.get("sales_order").map(String::as_str), Some("7001/10"));
    assert_eq!(obj_bal(&k, &Obj::Market(seg.market.clone())), dec("2400"));
    // Cost centre as the object: the plain consumption posting.
    let cc = ok(&mut k, &assigned("GI_PROJ", d(2026, 8, 5), "1", Consumption::CostCenter(s("CC-200"))));
    assert_eq!(cc.lines.iter().find(|l| l.account == "510900").and_then(|l| l.cost_center.clone()), Some(s("CC-200")));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-200")), dec("2400"));
    // A transfer carries no object.
    assert!(matches!(
        refused(&mut k, &assigned("TR_PLANT", d(2026, 8, 5), "1", Consumption::CostCenter(s("CC-200")))),
        Rejection::StockRule { .. } | Rejection::UnknownMovementType(_)
    ));
}

/// MAT-006 in production: plant P1 in valuation group G1 has its own stock accounts (300100
/// raw materials, 792100 finished goods); issue, receipt and variance settlement of a
/// production order use them and the audit reconciles them.
#[test]
fn materials_006_grouped_plant_production_order() {
    let mut c = cfg();
    for (no, name) in [("300100", "Raw materials (group G1)"), ("792100", "Finished goods (group G1)")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
    }
    for (class, acc) in [("RAW@G1", "300100"), ("FINISHED@G1", "792100")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Stock,
            valuation_class: Some(s(class)),
            account: s(acc),
            credit_account: None,
            modifier: None,
        });
    }
    c.inventory.valuation_groups.insert(s(PLANT), s("G1"));
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 8, 1));
    assert_eq!(bal(&k, "300100"), dec("24000"));
    for action in [EstimateAction::Mark, EstimateAction::Release] {
        ok(&mut k, &ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date: d(2026, 8, 1), action })));
    }
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PO-8"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("1"),
            date: d(2026, 8, 2),
            costing_sheet: None,
            profit_center: None,
            plan: vec![],
            plan_overhead: Decimal::ZERO,
        }))),
    );
    release(&mut k, Obj::order("PO-8"), d(2026, 8, 2));
    // 3 plates x 2,400 = 7,200 out of 300100.
    let iss = ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-8"),
            date: d(2026, 8, 3),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("3"),
        })),
    );
    assert_eq!(by_account(&iss), amounts(&[("510900", "7200"), ("300100", "-7200")]));
    // Receipt at the standard 6,000 into 792100.
    let gr = ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PO-8"), date: d(2026, 8, 10), quantity: dec("1") })));
    assert_eq!(by_account(&gr), amounts(&[("792100", "6000"), ("976600", "-6000")]));
    // Variance 7,200 - 6,000 = 1,200 settled; the order is empty.
    ok(&mut k, &status(Obj::order("PO-8"), d(2026, 8, 31), StatusAction::TechnicallyComplete));
    ok(&mut k, &settle(Obj::order("PO-8"), d(2026, 8, 31), true));
    assert_eq!(obj_bal(&k, &Obj::order("PO-8")), Decimal::ZERO);
    assert_eq!(bal(&k, "300100"), dec("16800"));
    assert_eq!(bal(&k, "792100"), dec("6000"));
    assert_eq!(bal(&k, "441400"), Decimal::ZERO);
    assert_eq!(bal(&k, "840900"), Decimal::ZERO);
}
