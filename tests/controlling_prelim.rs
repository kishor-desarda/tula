//! Preliminary settlement (AST-B66) and the settlement receivers network (AST-B67) and
//! general cost object (AST-B68).
//!
//! Test company: tests/controlling_common (company currency INR, group currency USD at 83 INR until
//! 30 November 2026; a journal in INR carries its USD amount at that rate). Profit centres:
//! CC-100 and CC-200 PC1 (segment SEG1), CC-300 PC2 (SEG2).

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::projects::Network;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn prelim(o: Obj, date: Date) -> Request {
    ctrl_req(ControllingRequest::Preliminary(Settle { sender: o, date, full: false }))
}

fn expense(date: Date, amount: &str, order: &str) -> Request {
    let neg = (-dec(amount)).to_string();
    journal(date, vec![l("600500", amount).order(order), l("111400", &neg)])
}

fn rule(receiver: Receiver, p: &str, kind: RuleKind) -> Distribution {
    Distribution { receiver, share: SettleShare::Percent(dec(p)), kind, from: None, to: None }
}

/// (account, profit centre, document, company INR, group USD) of each line.
fn rows(doc: &Document) -> Vec<(String, Option<String>, Decimal, Decimal, Decimal)> {
    doc.lines.iter().map(|x| (x.account.clone(), x.profit_center.clone(), x.doc, x.local, x.group)).collect()
}

fn row(account: &str, pc: Option<&str>, local: &str, group: &str) -> (String, Option<String>, Decimal, Decimal, Decimal) {
    (s(account), pc.map(s), dec(local), dec(local), dec(group))
}

fn group_bal(k: &Kernel, o: &Obj) -> Decimal {
    k.state.controlling.balance(o, None).group
}

/// Order IO-P (profit centre PC2): preliminary rule 100 % to cost centre CC-200 (PC1), periodic
/// rule 100 % to G/L account 255700.
fn prelim_cfg() -> Config {
    let mut c = cfg();
    let mut io = order_master("Machine trials", OrderKind::Overhead);
    io.profit_center = Some(s("PC2"));
    io.settlement = vec![rule(Receiver::CostCenter(s("CC-200")), "100", RuleKind::Preliminary), pct(Receiver::Account(s("255700")), "100")];
    c.controlling.orders.insert(s("IO-P"), io);
    let mut q = order_master("Trial asset", OrderKind::Overhead);
    q.settlement = vec![rule(Receiver::Asset(s("A-1")), "100", RuleKind::Preliminary)];
    c.controlling.orders.insert(s("IO-Q"), q);
    c
}

/// Expenses on IO-P: 10,000 INR on 10 June (USD 10,000 / 83 = 120.48), 5,000 on 20 June
/// (60.24).
/// - Preliminary settlement on 15 June: 10,000 to CC-200 (cost accounting); IO-P (PC2) and
///   CC-200 (PC1) differ in profit centre, so the flow reaches the ledger on reconciliation
///   account 972400: PC1 +10,000 / PC2 -10,000 (USD 120.48).
/// - Periodic settlement on 30 June reverses it in its own document (972400 PC1 -10,000, PC2
///   +10,000; CC-200 back to 0) and settles the whole balance 15,000 (USD 180.72) by the
///   periodic rule: 255700 +15,000, settlement account 736600 -15,000.
/// - The replaced preliminary settlement cannot be reversed alone; reversing the periodic
///   settlement brings it back (CC-200 10,000, IO-P 5,000).
#[test]
fn assets_b66_preliminary_settlement_replaced_by_the_period_end_settlement() {
    let mut k = Kernel::new(prelim_cfg());
    let io = Obj::order("IO-P");
    release(&mut k, io.clone(), d(2026, 6, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "10000", "IO-P"));
    let pre = ok(&mut k, &prelim(io.clone(), d(2026, 6, 15)));
    assert_eq!(rows(&pre), vec![row("972400", Some("PC1"), "10000", "120.48"), row("972400", Some("PC2"), "-10000", "-120.48")]);
    assert_eq!(pre.controlling.as_deref().map(|r| r.preliminary), Some(true));
    assert_eq!((obj_bal(&k, &Obj::cc("CC-200")), group_bal(&k, &Obj::cc("CC-200"))), (dec("10000"), dec("120.48")));
    assert_eq!(obj_bal(&k, &io), Decimal::ZERO);

    ok(&mut k, &expense(d(2026, 6, 20), "5000", "IO-P"));
    let fin = ok(&mut k, &settle(io.clone(), d(2026, 6, 30), false));
    let mut got = rows(&fin);
    // The ledger lines of the settlement proper carry whatever profit centre the order
    // derives; compare their amounts.
    for r in got.iter_mut().skip(2) {
        r.1 = None;
    }
    assert_eq!(
        got,
        vec![
            row("972400", Some("PC1"), "-10000", "-120.48"),
            row("972400", Some("PC2"), "10000", "120.48"),
            row("255700", None, "15000", "180.72"),
            row("736600", None, "-15000", "-180.72"),
        ]
    );
    assert_eq!(obj_bal(&k, &Obj::cc("CC-200")), Decimal::ZERO);
    assert_eq!(group_bal(&k, &Obj::cc("CC-200")), Decimal::ZERO);
    assert_eq!((obj_bal(&k, &io), group_bal(&k, &io)), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(bal(&k, "255700"), dec("15000"));
    assert_eq!(bal(&k, "972400"), Decimal::ZERO);

    assert_eq!(controlling_refusal(refused(&mut k, &reverse(&pre.number, d(2026, 6, 30)))), ControllingRejection::NotLatest(io.clone()));
    ok(&mut k, &reverse(&fin.number, d(2026, 6, 30)));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-200")), dec("10000"));
    assert_eq!(obj_bal(&k, &io), dec("5000"));
    assert_eq!(bal(&k, "255700"), Decimal::ZERO);
}

/// Assets and materials are no receivers of a preliminary settlement; an order without a
/// preliminary rule has nothing to settle preliminarily.
#[test]
fn assets_b66_preliminary_receivers_and_rules() {
    let mut k = Kernel::new(prelim_cfg());
    release(&mut k, Obj::order("IO-Q"), d(2026, 6, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "1000", "IO-Q"));
    assert!(matches!(controlling_refusal(refused(&mut k, &prelim(Obj::order("IO-Q"), d(2026, 6, 15)))), ControllingRejection::Invalid(_)));
    release(&mut k, Obj::order("IO-5"), d(2026, 6, 1));
    ok(&mut k, &expense(d(2026, 6, 10), "1000", "IO-5"));
    assert_eq!(
        controlling_refusal(refused(&mut k, &prelim(Obj::order("IO-5"), d(2026, 6, 15)))),
        ControllingRejection::NoSettlementRule(Obj::order("IO-5"))
    );
}

// ---------------------------------------------------------------- production order

fn create(order: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
        order: s(order),
        material: s("FG-5"),
        plant: s(PLANT),
        quantity: dec("1"),
        date,
        costing_sheet: Some(s("CS1")),
        profit_center: None,
        plan: vec![],
        plan_overhead: Decimal::ZERO,
    })))
}

/// The production order of the controlling worked example (controlling_production): standard
/// 6,000 released; 2 components at the moving average 2,500 (5,000); 2.5 hours at 600 (1,500);
/// overhead 10 % of material (500); receipt at standard 6,000; variance 1,000. With
/// `preliminary`, the costs so far (5,000 + 1,500 = 6,500) are settled preliminarily to CC-100
/// on 25 August.
fn production_run(preliminary: bool) -> (Kernel, Document) {
    let mut c = cfg();
    c.controlling
        .preliminary_rules
        .insert(s("PO-1"), PreliminaryRule { profile: s("SP"), rules: vec![pct(Receiver::CostCenter(s("CC-100")), "100")] });
    let mut k = Kernel::new(c);
    stock_in(&mut k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(&mut k, "FG-5", "1", "5500", d(2026, 4, 10));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::CostEstimate(CostEstimate {
            material: s("FG-5"),
            plant: s(PLANT),
            date: d(2026, 8, 1),
            action: EstimateAction::Mark,
        })),
    );
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::CostEstimate(CostEstimate {
            material: s("FG-5"),
            plant: s(PLANT),
            date: d(2026, 8, 1),
            action: EstimateAction::Release,
        })),
    );
    stock_in(&mut k, "M-100", "10", "26000", d(2026, 8, 2));
    ok(&mut k, &create("PO-1", d(2026, 8, 3)));
    let po = Obj::order("PO-1");
    release(&mut k, po.clone(), d(2026, 8, 3));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-1"),
            date: d(2026, 8, 4),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("2"),
        })),
    );
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
            order: s("PO-1"),
            date: d(2026, 8, 20),
            activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec("2.5") }],
            yield_quantity: dec("1"),
            scrap: Decimal::ZERO,
            final_confirmation: false,
            backflush: vec![],
        }))),
    );
    if preliminary {
        let pre = ok(&mut k, &prelim(po.clone(), d(2026, 8, 25)));
        assert!(pre.lines.is_empty(), "no profit centre crossed: cost accounting only");
        assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), dec("6500"));
        assert_eq!(obj_bal(&k, &po), Decimal::ZERO);
    }
    ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: po.clone(), date: d(2026, 8, 31) })));
    ok(&mut k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PO-1"), date: d(2026, 9, 2), quantity: dec("1") })));
    let fin = ok(&mut k, &settle(po.clone(), d(2026, 9, 30), true));
    (k, fin)
}

/// Production order PO-1 settled preliminarily on 25 August (6,500 to CC-100). Before the
/// full settlement on 30 September the order's balance is 5,000 + 1,500 - 6,500 + 500 - 6,000
/// = -5,500; the settlement takes the preliminary 6,500 back (CC-100 to 0) and settles
/// -5,500 + 6,500 = 1,000 to price differences 333300 against the order credit 976600: the
/// same lines, in company and group currency, as the run without a preliminary settlement.
#[test]
fn assets_b66_preliminary_settlement_of_a_production_order() {
    let (plain, without) = production_run(false);
    let (k, with) = production_run(true);
    let lines = |doc: &Document| doc.lines.iter().map(|x| (x.account.clone(), x.doc, x.local, x.group)).collect::<Vec<_>>();
    assert_eq!(by_account(&with), amounts(&[("333300", "1000"), ("976600", "-1000")]));
    assert_eq!(lines(&with), lines(&without));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-100")), Decimal::ZERO);
    assert_eq!(group_bal(&k, &Obj::cc("CC-100")), Decimal::ZERO);
    assert_eq!(obj_bal(&k, &Obj::order("PO-1")), Decimal::ZERO);
    assert_eq!(k.state.controlling.variances, plain.state.controlling.variances);
}

// ---------------------------------------------------------------- receivers

/// Network NW-1 (header account assignment, an order in controlling) and general cost object
/// GCO-1 as receivers. Order IO-N collects 3,000 INR (USD 3,000 / 83 = 36.14) and settles 50 %
/// to each: 1,500 INR (USD 18.07) each, cost accounting only (no profit centre crossed, no
/// ledger lines). GCO-1 is posted to and settled like an order: 1,000 INR more (USD 12.05)
/// posted directly, then its 2,500 (USD 30.12) settled 100 % to CC-100.
#[test]
fn assets_b67_b68_network_and_general_cost_object_receivers() {
    let mut c = cfg();
    c.projects.networks.insert(
        s("NW-1"),
        Network { description: s("Erection"), element: s("P-1.2"), activities: BTreeMap::new(), milestones: BTreeMap::new(), header_assigned: true },
    );
    c.controlling.orders.insert(s("NW-1"), order_master("Network Erection", OrderKind::Overhead));
    c.projects.networks.insert(
        s("NW-2"),
        Network {
            description: s("Activity-assigned"),
            element: s("P-1.2"),
            activities: BTreeMap::new(),
            milestones: BTreeMap::new(),
            header_assigned: false,
        },
    );
    let mut g = order_master("Product development cost object", OrderKind::Overhead);
    g.settlement = vec![pct(Receiver::CostCenter(s("CC-100")), "100")];
    c.controlling.cost_objects.insert(s("GCO-1"), g);
    let mut io = order_master("Shared engineering", OrderKind::Overhead);
    io.settlement = vec![pct(Receiver::Network(s("NW-1")), "50"), pct(Receiver::CostObject(s("GCO-1")), "50")];
    c.controlling.orders.insert(s("IO-N"), io);
    let mut bad = order_master("Wrong network", OrderKind::Overhead);
    bad.settlement = vec![pct(Receiver::Network(s("NW-2")), "100")];
    c.controlling.orders.insert(s("IO-X"), bad);
    let mut k = Kernel::new(c);
    for o in ["IO-N", "NW-1", "GCO-1", "IO-X"] {
        release(&mut k, Obj::order(o), d(2026, 6, 1));
    }
    ok(&mut k, &expense(d(2026, 6, 10), "3000", "IO-N"));
    let doc = ok(&mut k, &settle(Obj::order("IO-N"), d(2026, 6, 30), false));
    assert!(doc.lines.is_empty());
    assert_eq!((obj_bal(&k, &Obj::order("NW-1")), group_bal(&k, &Obj::order("NW-1"))), (dec("1500"), dec("18.07")));
    assert_eq!((obj_bal(&k, &Obj::order("GCO-1")), group_bal(&k, &Obj::order("GCO-1"))), (dec("1500"), dec("18.07")));
    assert_eq!(obj_bal(&k, &Obj::order("IO-N")), Decimal::ZERO);

    ok(&mut k, &expense(d(2026, 6, 12), "1000", "GCO-1"));
    ok(&mut k, &settle(Obj::order("GCO-1"), d(2026, 6, 30), false));
    assert_eq!((obj_bal(&k, &Obj::cc("CC-100")), group_bal(&k, &Obj::cc("CC-100"))), (dec("2500"), dec("30.12")));
    assert_eq!(obj_bal(&k, &Obj::order("GCO-1")), Decimal::ZERO);

    // A network whose costs go to its activities' elements is not a receiver.
    ok(&mut k, &expense(d(2026, 6, 10), "100", "IO-X"));
    assert!(matches!(controlling_refusal(refused(&mut k, &settle(Obj::order("IO-X"), d(2026, 6, 30), false))), ControllingRejection::Invalid(_)));
}
