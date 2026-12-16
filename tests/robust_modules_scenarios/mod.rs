//! Scenarios of the robustness tests for the modules built on top of the ledger (assets,
//! controlling, projects, planning, quality, revenue, service, trade, controls): every request
//! through `Harness` with the reversal-restores-state check switched on. The companies are the
//! area tests' companies (tests/*_common), so the requests are the ones those tests show
//! to be valid; each scenario also mixes in requests that must be refused.
#![allow(dead_code)]

#[path = "../assets_support/mod.rs"]
mod aaco;
#[path = "../cons_common/mod.rs"]
mod cons_common;
#[path = "../controlling_common/mod.rs"]
mod controlling_common;
#[path = "../ctl_common/mod.rs"]
mod ctl_common;
#[path = "../group_common/mod.rs"]
mod group_common;
#[path = "../materials_common/mod.rs"]
mod materials_common;
#[path = "../planning_common/mod.rs"]
mod planning_common;
#[path = "../projects_common/mod.rs"]
mod projects_common;
#[path = "../revenue_common/mod.rs"]
mod revenue_common;

use crate::robust_common::{balanced_three_ways, document_round_trip, mutate, no_panic, restored, s, FuzzStats, Harness};
use ledger_kernel::group::{self as grp, CrossCompany, Group, GroupRejection, IcBilling, IcItem, StockTransfer};
use ledger_kernel::sample::dec;
use ledger_kernel::sim::Rng;
use ledger_kernel::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn harness(area: &'static str, cfg: Config) -> Harness {
    let mut h = Harness::new(area, cfg);
    h.restore_checks = true;
    h
}

// ---------------------------------------------------------------- assets

pub fn assets() -> Harness {
    use aaco::*;
    let mut c = ax::config();
    for (id, m) in [("A1", ax::machine("M1")), ("A2", ax::machine("M2")), ("B1", ax::asset_of("BLD", "Shed"))] {
        c.assets.assets.insert(s(id), m);
    }
    let mut h = harness("assets", c);
    let a = |r: AssetRequest| Request::Asset(r);
    h.ok(&a(acq("A1", d(2026, 8, 15), "1200000")));
    h.ok(&a(acq("A2", d(2026, 8, 15), "100000")));
    // Credit memo larger than the cost, unknown asset, zero and hostile amounts.
    h.refused(&a(acq("A1", d(2026, 8, 20), "-15000000")));
    h.refused(&a(acq("NOPE", d(2026, 8, 20), "100")));
    h.refused(&a(acq("A1", d(2026, 8, 20), "79228162514264337593543950335")));
    h.ok(&a(acq("A1", d(2026, 8, 20), "-10000")));
    for p in 1..=6 {
        h.ok(&a(AssetRequest::Run(ax::run(2026, p))));
    }
    // Out of sequence.
    h.refused(&a(AssetRequest::Run(ax::run(2026, 9))));
    h.refused(&a(AssetRequest::Run(ax::run(2026, 13))));
    let t = Transfer {
        from: s("A2"),
        to: s("B1"),
        share: Share::Percent(dec("40")),
        date: d(2026, 10, 10),
        value_date: None,
        ttype: None,
        area: None,
        reason: None,
        text: String::new(),
    };
    h.ok(&a(AssetRequest::Transfer(t.clone())));
    h.refused(&a(AssetRequest::Transfer(Transfer { share: Share::Percent(dec("400")), ..t.clone() })));
    h.refused(&a(AssetRequest::Transfer(Transfer { share: Share::Percent(dec("-1")), ..t })));
    let ch = ValueChange {
        asset: s("A1"),
        date: d(2026, 10, 25),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Unplanned,
        amount: dec("5000"),
        areas: vec![],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    h.ok(&a(AssetRequest::Change(ch.clone())));
    h.refused(&a(AssetRequest::Change(ValueChange { amount: dec("79228162514264337593543950335"), ..ch })));
    h.ok(&a(AssetRequest::Run(ax::run(2026, 7))));
    let mut scrap = ax::sale("A2", d(2026, 11, 30), "0");
    scrap.proceeds = Proceeds::Scrap;
    h.ok(&a(AssetRequest::Retirement(scrap)));
    h.ok(&a(AssetRequest::Retirement(ax::sale("A1", d(2026, 11, 30), "1000000"))));
    // A retired asset takes no more postings.
    h.refused(&a(AssetRequest::Retirement(ax::sale("A1", d(2026, 12, 1), "1"))));
    h
}

// ---------------------------------------------------------------- controlling

/// Expense of `amount` on 600500 (cost objects set by `f`) against the bank.
fn expense(date: Date, amount: &str, f: impl Fn(controlling_common::L) -> controlling_common::L) -> Request {
    let neg = (-dec(amount)).to_string();
    controlling_common::journal(date, vec![f(controlling_common::l("600500", amount)), controlling_common::l("111400", &neg)])
}

pub fn controlling() -> Harness {
    use controlling_common::*;
    use ledger_kernel::controlling::*;
    let mut c = controlling_common::cfg();
    c.controlling.cycles.insert(
        s("ASSESS"),
        Cycle {
            kind: AllocKind::Assessment,
            segments: vec![Segment {
                name: s("Overheads"),
                senders: vec![s("CC-OH")],
                elements: Default::default(),
                percent: dec("100"),
                assessment_element: Some(s("942000")),
                receivers: ["CC-100", "CC-300"].iter().map(|r| AllocReceiver { object: Obj::cc(r) }).collect(),
                tracing: Tracing::Portions(vec![dec("2"), dec("1")]),
            }],
        },
    );
    let mut h = harness("controlling", c);
    // Statuses: created orders take no postings.
    h.refused(&expense(d(2026, 5, 5), "5000", |x| x.order("IO-1")));
    h.refused(&expense(d(2026, 5, 5), "1000", |x| x));
    h.refused(&expense(d(2026, 5, 5), "1000", |x| x.cc("CC-100").order("IO-1")));
    h.ok(&status(Obj::order("IO-1"), d(2026, 5, 1), StatusAction::Release));
    h.ok(&status(Obj::order("IO-S"), d(2026, 5, 1), StatusAction::Release));
    h.ok(&status(Obj::wbs("P-1"), d(2026, 5, 1), StatusAction::Release));
    h.ok(&expense(d(2026, 5, 5), "1000", |x| x.cc("CC-100").order("IO-S")));
    h.ok(&expense(d(2026, 5, 6), "40000", |x| x.order("IO-1")));
    h.ok(&expense(d(2026, 5, 6), "-500", |x| x.order("IO-1")));
    // Budget: far above the order's budget.
    h.refused(&expense(d(2026, 5, 6), "9000000", |x| x.order("IO-1")));
    h.refused(&expense(d(2026, 5, 6), "79228162514264337593543950335", |x| x.order("IO-1")));
    h.ok(&expense(d(2026, 5, 7), "60000", |x| x.wbs("P-1.1")));
    h.refused(&expense(d(2026, 5, 7), "1000", |x| x.wbs("P-1")));
    h.ok(&journal(d(2026, 5, 8), vec![l("111400", "5000"), l("860500", "-5000").cc("CC-100")]));
    h.ok(&journal(d(2026, 5, 9), vec![l("255700", "2000").order("IO-1"), l("111400", "-2000")]));
    // Allocations, repostings, activity allocation and price revaluation.
    h.ok(&expense(d(2026, 5, 10), "4500", |x| x.cc("CC-OH")));
    h.ok(&ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s("ASSESS"), date: d(2026, 5, 31) })));
    h.refused(&ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s("ASSESS"), date: d(2026, 5, 31) })));
    h.refused(&ctrl_req(ControllingRequest::Allocate(Allocate { cycle: s("NOPE"), date: d(2026, 5, 31) })));
    let rp = |to: &str, el: &str, amount: &str| {
        ctrl_req(ControllingRequest::Reposting(alloc::Reposting {
            date: d(2026, 5, 15),
            from: Obj::cc("CC-100"),
            to: Obj::cc(to),
            element: s(el),
            amount: dec(amount),
        }))
    };
    h.ok(&expense(d(2026, 5, 10), "2500", |x| x.cc("CC-100")));
    h.ok(&rp("CC-200", "600500", "1000"));
    h.ok(&rp("CC-300", "600500", "1000"));
    h.refused(&rp("CC-200", "942000", "1000"));
    h.step(&rp("CC-300", "600500", "-79228162514264337593543950335")).ok();
    let alloc = |receiver: Obj, qty: &str| {
        ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 20),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver,
            quantity: dec(qty),
        }))
    };
    h.ok(&alloc(Obj::cc("CC-100"), "10"));
    h.ok(&alloc(Obj::order("IO-1"), "2.5"));
    h.step(&alloc(Obj::order("IO-1"), "79228162514264337593543950335")).ok();
    h.step(&alloc(Obj::order("IO-1"), "-3")).ok();
    h.ok(&expense(d(2026, 5, 25), "9000", |x| x.cc("CC-PROD")));
    h.ok(&ctrl_req(ControllingRequest::ActivityPriceRevaluation(alloc::PriceRevaluation {
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        date: d(2026, 5, 31),
    })));
    // Settlement, close and the closed status.
    h.ok(&settle(Obj::order("IO-1"), d(2026, 5, 31), false));
    h.ok(&settle(Obj::wbs("P-1.1"), d(2026, 5, 31), false));
    h.ok(&status(Obj::order("IO-1"), d(2026, 6, 1), StatusAction::Lock));
    h.refused(&expense(d(2026, 6, 2), "100", |x| x.order("IO-1")));
    h.ok(&status(Obj::order("IO-1"), d(2026, 6, 2), StatusAction::Unlock));
    h.ok(&status(Obj::order("IO-1"), d(2026, 6, 3), StatusAction::TechnicallyComplete));
    h.refused(&status(Obj::order("IO-1"), d(2026, 6, 3), StatusAction::Release));
    h
}

// ---------------------------------------------------------------- project system

pub fn projects() -> Harness {
    use ledger_kernel::controlling::{Obj, StatusAction};
    use ledger_kernel::projects::*;
    use projects_common::*;
    let mut h = harness("projects", projects_common::cfg());
    let confirm = |activity: &str, hours: &str, fin: bool, date: Date| {
        proj_req(ProjectsRequest::Confirm(ActivityConfirmation {
            date,
            network: s("N1"),
            activity: s(activity),
            hours: dec(hours),
            final_confirmation: fin,
        }))
    };
    // Nothing before the project is released.
    h.refused(&confirm("A10", "40", false, d(2026, 5, 2)));
    if h.k.config.projects.projects.get("PM7").is_some_and(|p| p.user_status_profile.is_some()) {
        h.ok(&user_status("PM7", "CONTRACT", true, d(2026, 5, 1)));
    }
    h.ok(&status(Obj::Wbs(s("PM7")), d(2026, 5, 1), StatusAction::Release));
    h.ok(&budget(BudgetKind::Original, d(2026, 5, 1), &[("PM7", None, "10000000"), ("PM7.1", None, "2000000"), ("PM7.2", None, "7000000")]));
    h.refused(&budget(BudgetKind::Original, d(2026, 5, 2), &[("PM7.3", None, "1500000")]));
    h.refused(&budget(BudgetKind::Original, d(2026, 5, 2), &[("PM7.3", None, "79228162514264337593543950335")]));
    h.ok(&cost(d(2026, 5, 3), "600500", "1900000", "PM7.1"));
    h.refused(&budget(BudgetKind::Return, d(2026, 5, 4), &[("PM7.1", None, "500000")]));
    h.ok(&budget(BudgetKind::Supplement, d(2026, 5, 4), &[("PM7.1", None, "500000")]));
    h.refused(&budget(BudgetKind::Transfer, d(2026, 5, 5), &[("PM7.2", None, "-1000000"), ("PM7.3", None, "900000")]));
    h.ok(&budget(BudgetKind::Transfer, d(2026, 5, 5), &[("PM7.2", None, "-1000000"), ("PM7.3", None, "1000000")]));
    h.refused(&budget(BudgetKind::Release, d(2026, 5, 6), &[("PM7.1", None, "3000000")]));
    h.ok(&budget(BudgetKind::Release, d(2026, 5, 6), &[("PM7.1", None, "2000000")]));
    // Commitments: purchase order, receipt, invoice, requisition, hold status.
    h.ok(&po_wbs("PO-1", d(2026, 5, 2), "PM7.2", "10", "12000", false));
    h.ok(&matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-1", 10, "4")]));
    h.ok(&matfx::iv(d(2026, 5, 12), vec![matfx::il("PO-1", 10, "4", "48000")]));
    h.ok(&user_status("PM7", "HOLD", true, d(2026, 5, 13)));
    h.refused(&po_wbs("PO-2", d(2026, 5, 13), "PM7.3", "1", "5000", false));
    h.ok(&user_status("PM7", "HOLD", false, d(2026, 5, 14)));
    h.ok(&requisition("PR-1", d(2026, 5, 14), "PM7.3", "25000"));
    h.refused(&requisition("PR-1", d(2026, 5, 15), "PM7.2", "25000"));
    h.step(&requisition("PR-2", d(2026, 5, 15), "PM7.3", "-79228162514264337593543950335")).ok();
    // Confirmations.
    h.ok(&confirm("A10", "40", false, d(2026, 5, 2)));
    h.ok(&confirm("A20", "10", true, d(2026, 5, 3)));
    h.refused(&confirm("A20", "2", false, d(2026, 5, 4)));
    h.refused(&confirm("A30", "1", false, d(2026, 5, 4)));
    h.step(&confirm("A10", "79228162514264337593543950335", false, d(2026, 5, 4))).ok();
    h.step(&confirm("A10", "-40", false, d(2026, 5, 4))).ok();
    // Progress and the project's period runs.
    h.step(&proj_req(ProjectsRequest::Progress(ProgressEntry { element: s("PM7.1"), date: d(2026, 5, 31), percent: dec("40") }))).ok();
    h.step(&proj_req(ProjectsRequest::Progress(ProgressEntry { element: s("PM7.1"), date: d(2026, 5, 31), percent: dec("400") }))).ok();
    h.step(&proj_req(ProjectsRequest::Interest(InterestRun { project: s("PM7"), from: d(2026, 5, 1), to: d(2026, 5, 31) }))).ok();
    h.step(&proj_req(ProjectsRequest::Interest(InterestRun { project: s("PM7"), from: d(2026, 5, 31), to: d(2026, 5, 1) }))).ok();
    h.step(&proj_req(ProjectsRequest::Settle(ProjectSettlement { project: s("PM7"), date: d(2026, 5, 31), full: false }))).ok();
    h.ok(&status(Obj::Wbs(s("PM7.3")), d(2026, 6, 1), StatusAction::TechnicallyComplete));
    h
}

// ---------------------------------------------------------------- production planning

pub fn planning() -> Harness {
    use ledger_kernel::planning::*;
    use planning_common::*;
    let mut h = harness("planning", planning_common::cfg());
    let p = Request::Planning;
    h.ok(&Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 1),
        material: s("STL"),
        plant: s(PLANT),
        quantity: dec("50"),
        value: Some(dec("4500")),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }));
    let o = h.ok(&salesc::order_req(salesc::so(d(2026, 11, 2), "C-1", vec![salesc::item(10, "FG-1", "2", "STD")])));
    let sched = Requirements {
        date: d(2026, 11, 2),
        independent: vec![],
        schedules: vec![SalesSchedule { order: o.number.clone(), item: 10, date: d(2027, 2, 1) }],
    };
    h.ok(&p(PlanningRequest::Requirements(sched)));
    let pir =
        |q: &str, date: Date| IndependentReq { id: s("PIR-1"), material: s("BLT"), plant: s(PLANT), segment: Segment::Plant, date, quantity: dec(q) };
    h.ok(&p(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 2), independent: vec![pir("100", d(2027, 3, 1))], schedules: vec![] })));
    h.step(&p(PlanningRequest::Requirements(Requirements {
        date: d(2026, 11, 2),
        independent: vec![pir("79228162514264337593543950335", d(2027, 3, 1))],
        schedules: vec![],
    })))
    .ok();
    h.step(&p(PlanningRequest::Requirements(Requirements {
        date: d(2026, 11, 2),
        independent: vec![pir("-5", d(9999, 12, 31))],
        schedules: vec![],
    })))
    .ok();
    h.ok(&p(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 2), independent: vec![pir("100", d(2027, 3, 1))], schedules: vec![] })));
    let first = h.ok(&run_req(d(2026, 11, 3)));
    let convert = |po: &str, date: Date, items: Vec<(String, Option<&str>)>| {
        p(PlanningRequest::OrderRequisitions(OrderRequisitions {
            po: s(po),
            date,
            vendor: None,
            items: items.into_iter().map(|(r, q)| RequisitionItem { requisition: r, quantity: q.map(dec) }).collect(),
        }))
    };
    let reqs: Vec<(String, String)> =
        first.planning.as_deref().map(|r| r.requisitions.iter().map(|q| (q.number.clone(), q.material.clone())).collect()).unwrap_or_default();
    for (i, (number, _)) in reqs.iter().enumerate() {
        // Some convert (a source exists), others are refused; hostile quantities are refused.
        h.step(&convert(&format!("PO-R{i}"), d(2026, 11, 4), vec![(number.clone(), None)])).ok();
        h.step(&convert(&format!("PO-X{i}"), d(2026, 11, 4), vec![(number.clone(), Some("79228162514264337593543950335"))])).ok();
        h.step(&convert(&format!("PO-Y{i}"), d(2026, 11, 4), vec![(number.clone(), Some("-1"))])).ok();
    }
    h.refused(&convert("PO-Z", d(2026, 11, 4), vec![(s("NOPE"), None)]));
    h.ok(&run_req(d(2026, 11, 5)));
    let create = |material: &str, q: &str| {
        p(PlanningRequest::PlannedOrder(PlannedOrderChange {
            date: d(2026, 11, 6),
            change: PlannedChange::Create {
                material: s(material),
                plant: s(PLANT),
                segment: Segment::Plant,
                quantity: dec(q),
                available: d(2026, 12, 20),
            },
        }))
    };
    let manual = h.step(&create("SL-1", "10")).ok();
    h.refused(&create("BLT", "1"));
    h.step(&create("SL-1", "79228162514264337593543950335")).ok();
    h.step(&create("SL-1", "0")).ok();
    if let Some(doc) = manual {
        let numbers: Vec<String> = doc.planning.as_deref().map(|r| r.planned.iter().map(|x| x.number.clone()).collect()).unwrap_or_default();
        for n in numbers {
            let ch = |change| p(PlanningRequest::PlannedOrder(PlannedOrderChange { date: d(2026, 11, 7), change }));
            h.step(&ch(PlannedChange::Firm { number: n.clone() })).ok();
            h.step(&ch(PlannedChange::Delete { number: n.clone() })).ok();
            h.step(&ch(PlannedChange::Delete { number: n })).ok();
        }
    }
    h.ok(&run_req(d(2026, 11, 8)));
    h
}

// ---------------------------------------------------------------- quality

pub fn quality() -> Harness {
    use ledger_kernel::logistics::StockType;
    use ledger_kernel::quality::*;
    use materials_common::{gr, il, iv, ol, po, rl};
    let mut c = materials_common::cfg();
    let su = InspectionSetup {
        material: s("M-100"),
        plant: s("P1"),
        origin: LotOrigin::PurchaseReceipt,
        post_to_quality: true,
        skip: false,
        certificate: CertificateControl::None,
        cost_center: Some(s("CC-100")),
    };
    c.quality.setup.push(InspectionSetup { origin: LotOrigin::OtherReceipt, ..su.clone() });
    c.quality.setup.push(su);
    for (b, from, mt) in [
        (Bucket::Unrestricted, StockType::Quality, "TR_QI_FREE"),
        (Bucket::Blocked, StockType::Quality, "TR_QI_BLOCKED"),
        (Bucket::Scrap, StockType::Quality, "GI_SCRAP"),
        (Bucket::Sample, StockType::Quality, "GI_SAMPLE"),
        (Bucket::Reserves, StockType::Quality, "TR_QI_FREE"),
        (Bucket::Scrap, StockType::Unrestricted, "GI_SCRAP"),
        (Bucket::Sample, StockType::Unrestricted, "GI_SAMPLE"),
    ] {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from, movement: s(mt) });
    }
    c.quality.recurring_movement = Some(s("TR_FREE_QI"));
    c.quality.recovery_account = Some(s("601000"));
    let mut a = Account::new("Recoveries from suppliers", AccountKind::Gl, false);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("601000"), a);
    let mut h = harness("quality", c);
    let q = |r: QualityRequest| Request::Quality(Box::new(r));
    let post = |date: Date, lot: &ItemRef, bucket: Bucket, qty: &str| {
        q(QualityRequest::Post(LotPosting {
            date,
            lot: lot.clone(),
            bucket,
            quantity: dec(qty),
            cost_center: None,
            reason: Some(s("rejected")),
            to_storage_location: None,
            to_material: None,
            order: None,
        }))
    };
    let decide = |date: Date, lot: &ItemRef, code: &str, v: Valuation, change: bool| {
        q(QualityRequest::Decide(Decision { date, lot: lot.clone(), code: s(code), valuation: v, change }))
    };
    let nov = |day: u32| d(2026, 11, day);
    h.ok(&po("PO-700", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = h.ok(&gr(nov(2), vec![rl("PO-700", 10, "10")]));
    let id = ItemRef { document: g.number.clone(), line: 1 };
    h.ok(&iv(nov(3), vec![il("PO-700", 10, "10", "12000")]));
    h.ok(&post(nov(4), &id, Bucket::Unrestricted, "5"));
    h.ok(&post(nov(4), &id, Bucket::Blocked, "1"));
    h.ok(&post(nov(4), &id, Bucket::Sample, "1"));
    h.ok(&post(nov(4), &id, Bucket::Scrap, "1"));
    h.refused(&post(nov(4), &id, Bucket::Scrap, "79228162514264337593543950335"));
    h.refused(&post(nov(4), &id, Bucket::Scrap, "-1"));
    h.refused(&post(nov(4), &id, Bucket::Other1, "1"));
    h.refused(&post(nov(4), &ItemRef { document: s("NOPE"), line: 1 }, Bucket::Scrap, "1"));
    h.ok(&post(nov(5), &id, Bucket::Return, "2"));
    h.refused(&post(nov(5), &id, Bucket::Scrap, "1"));
    for r in release_proposals(&h.k.config, &h.k.state, nov(6), "clerk") {
        h.ok(&r);
    }
    h.ok(&decide(nov(6), &id, "A2", Valuation::Accepted, false));
    h.refused(&decide(nov(6), &id, "R1", Valuation::Rejected, false));
    h.ok(&decide(nov(7), &id, "R1", Valuation::Rejected, true));
    // A second lot, partly decided and the receipt of a third one.
    h.ok(&po("PO-701", nov(8), vec![ol(10, "M-100", "1000", "1200")]));
    let g2 = h.ok(&gr(nov(9), vec![rl("PO-701", 10, "999")]));
    let id2 = ItemRef { document: g2.number.clone(), line: 1 };
    h.ok(&post(nov(10), &id2, Bucket::Scrap, "333"));
    h.ok(&post(nov(10), &id2, Bucket::Unrestricted, "0.5"));
    h.step(&post(nov(10), &id2, Bucket::Sample, "0.0000000000000000000000000001")).ok();
    h
}

// ---------------------------------------------------------------- revenue contracts

pub fn revenue() -> Harness {
    use ledger_kernel::revenue::*;
    use revenue_common::*;
    let mut h = harness("revenue", rcfg());
    let o1 = h.ok(&order_req(prj(d(2026, 7, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "8000000"), "G18")])));
    let o2 = h.ok(&order_req(prj(
        d(2026, 7, 1),
        "C-4",
        vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1500000"), manual(item(20, "SV-1", "1", "SRV"), "PRICE", "500000")],
    )));
    let mut e = with_items(ob("E", "1500000", Method::Progress, "867000"), &[(&o2, 10)]);
    e.expected_end = Some(d(2026, 11, 30));
    let c = contract(
        "K1",
        "C-4",
        d(2026, 7, 1),
        vec![
            with_items(ob("M", "9000000", at("delivery"), "860500"), &[(&o1, 10)]),
            e,
            with_items(ob("T", "1500000", Method::Time { start: d(2026, 10, 1), months: 2 }, "867500"), &[(&o2, 20)]),
        ],
    );
    h.refused(&rev(RevenueRequest::Create(Box::new(contract("K0", "C-4", d(2026, 7, 1), vec![ob("X", "-1", at("delivery"), "860500")])))));
    h.step(&rev(RevenueRequest::Create(Box::new(contract(
        "K9",
        "C-4",
        d(2026, 7, 1),
        vec![ob("X", "79228162514264337593543950335", at("delivery"), "860500"), ob("Y", "79228162514264337593543950335", at("delivery"), "860500")],
    )))))
    .ok();
    h.ok(&rev(RevenueRequest::Create(Box::new(c.clone()))));
    h.refused(&rev(RevenueRequest::Create(Box::new(c))));
    h.ok(&bill_req(billing("INV", d(2026, 8, 1), vec![of_order(&o1)])));
    h.ok(&run_of(d(2026, 8, 31)));
    h.ok(&fulfil_req("K1", "M", d(2026, 9, 15), event("delivery")));
    h.ok(&fulfil_req("K1", "E", d(2026, 9, 30), pct("40")));
    h.refused(&fulfil_req("K1", "E", d(2026, 9, 30), pct("400")));
    h.refused(&fulfil_req("K1", "E", d(2026, 9, 30), pct("-1")));
    h.refused(&fulfil_req("K1", "NOPE", d(2026, 9, 30), pct("10")));
    h.refused(&fulfil_req("NOPE", "E", d(2026, 9, 30), pct("10")));
    h.ok(&run_of(d(2026, 9, 30)));
    h.ok(&bill_req(billing("INV", d(2026, 10, 1), vec![of_order(&o2)])));
    h.ok(&fulfil_req("K1", "E", d(2026, 10, 31), pct("70")));
    h.ok(&run_of(d(2026, 10, 31)));
    let mut m = modification("K1", d(2026, 11, 1), ModKind::Prospective);
    m.price = Some(dec("10500000"));
    h.step(&rev(RevenueRequest::Modify(Box::new(m.clone())))).ok();
    m.price = Some(dec("-79228162514264337593543950335"));
    h.step(&rev(RevenueRequest::Modify(Box::new(m)))).ok();
    h.ok(&run_of(d(2026, 11, 30)));
    h.step(&run_of(d(9999, 12, 31))).ok();
    h
}

// ---------------------------------------------------------------- service and warranty

/// The service company of tests/service_warranty.rs.
fn service_config() -> Config {
    use ledger_kernel::service::*;
    use revenue_common::*;
    let mut c = rcfg();
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    let auto = |name: &str| Account::new(name, AccountKind::Gl, true);
    for (no, a) in [
        ("498100", auto("Provision for warranty claims")),
        ("844200", auto("Service work in process")),
        ("713300", pl("Warranty expense")),
        ("716600", pl("Warranty recovered from vendors")),
        ("756600", pl("Unwinding of provisions")),
        ("844800", pl("Service: spare parts used")),
        ("844500", pl("Service: labour")),
        ("845400", pl("Service: labour absorbed")),
        ("845100", pl("Service: external services and expenses")),
        ("845700", pl("Service costs settled")),
        ("846000", pl("Cost of services sold")),
        ("846300", pl("Goodwill service")),
        ("846600", pl("Maintenance contract cost")),
        ("846900", pl("Internal service")),
        ("847200", pl("Change in service work in process")),
    ] {
        c.accounts.insert(s(no), a);
    }
    c.partners.insert(
        s("V-2"),
        Partner {
            name: s("Drive component supplier"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N30")),
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    for (k, v) in [("SV", Series::new("SV", 8, false, None)), ("SC", Series::new("SC", 8, false, None))] {
        c.series.insert(s(k), v);
    }
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("844800"),
        credit_account: None,
        modifier: Some(s("SRV")),
    });
    for (k, desc, kind) in
        [("GI_SVC", "Spare part to service order", MovementKind::Issue), ("GR_SVC", "Spare part back from service order", MovementKind::Receipt)]
    {
        c.movement_types.insert(
            s(k),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("SRV")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.service = ServiceConfig {
        doc_type: s("SV"),
        record_doc_type: s("SC"),
        spare_movement: s("GI_SVC"),
        spare_return_movement: s("GR_SVC"),
        received_movement: s("GR_SVC_DEFECT"),
        labour_cost: s("844500"),
        labour_absorption: s("845400"),
        activity_rates: [(s("FITTER"), dec("1500"))].into_iter().collect(),
        external_cost: s("845100"),
        settle_credit: s("845700"),
        cost_of_service: s("846000"),
        goodwill: s("846300"),
        amc_cost: s("846600"),
        internal: s("846900"),
        provision: s("498100"),
        provision_expense: s("713300"),
        provision_release: None,
        finance_cost: s("756600"),
        warranty: [(s("FG-1"), WarrantyRule { percent: Some(dec("2")), per_unit: None, months: 12, counter: None })].into_iter().collect(),
        wip: Some(s("844200")),
        wip_change: Some(s("847200")),
        recovery: s("716600"),
        claim_needs_part: true,
        rr_materials: [
            (CostType::Material, s("SV-1")),
            (CostType::Labour, s("SV-1")),
            (CostType::External, s("SV-1")),
            (CostType::Expense, s("SV-1")),
        ]
        .into_iter()
        .collect(),
        rr_markup: [(CostType::Material, dec("10")), (CostType::Labour, dec("20"))].into_iter().collect(),
        rr_item_category: s("SRV"),
        rr_condition: s("PRICE"),
        supplier_warranty_required: false,
        superior: Default::default(),
        inherit_superior: false,
    };
    c
}

pub fn service() -> Harness {
    use ledger_kernel::service::*;
    use revenue_common::*;
    let mut h = harness("service", service_config());
    let srv = |r: ServiceRequest| Request::Service(Box::new(r));
    let sorder = |id: &str, date: Date, kind: OrderKind, machine: Option<&str>| {
        srv(ServiceRequest::Order(Box::new(ServiceOrder {
            id: s(id),
            date,
            customer: s("C-4"),
            kind,
            machine: machine.map(s),
            sales_order: None,
            equipment: None,
        })))
    };
    let cost =
        |order: &str, date: Date, entry: CostEntry| srv(ServiceRequest::Cost(Box::new(OrderCost { order: s(order), date, entry, billable: None })));
    let spare = |qty: &str| CostEntry::Spare { material: s("SP-1"), plant: s(PLANT), quantity: dec(qty) };
    let labour = |hours: &str| CostEntry::Labour { activity: s("FITTER"), hours: dec(hours) };
    let external = |amount: &str| CostEntry::External { vendor: s("V-2"), amount: dec(amount), reference: s("SUB-1") };
    h.ok(&Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 1),
        material: s("SP-1"),
        plant: s(PLANT),
        quantity: dec("10"),
        value: Some(dec("50000")),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }));
    let o = h.ok(&order_req(so(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "2", "SRV"), "PRICE", "5000000")])));
    let inv = h.ok(&bill_req(billing("INV", d(2026, 7, 1), vec![of_order(&o)])));
    let p = Provide {
        billing: inv.number.clone(),
        date: d(2026, 7, 1),
        serials: [(10, vec![s("MNT-001"), s("MNT-002")])].into_iter().collect(),
        start: None,
    };
    h.ok(&srv(ServiceRequest::Provide(Box::new(p.clone()))));
    h.refused(&srv(ServiceRequest::Provide(Box::new(p))));
    h.ok(&srv(ServiceRequest::Start { machine: s("MNT-002"), date: d(2026, 9, 1) }));
    h.refused(&sorder("W0", d(2026, 8, 1), OrderKind::Warranty, Some("MNT-002")));
    h.refused(&sorder("W0", d(2026, 8, 1), OrderKind::Warranty, Some("MNT-9")));
    h.ok(&sorder("W1", d(2026, 10, 1), OrderKind::Warranty, Some("MNT-001")));
    h.ok(&cost("W1", d(2026, 10, 2), spare("3")));
    h.ok(&cost("W1", d(2026, 10, 3), CostEntry::SpareReturn { material: s("SP-1"), plant: s(PLANT), quantity: dec("1") }));
    h.refused(&cost("W1", d(2026, 10, 3), CostEntry::SpareReturn { material: s("SP-1"), plant: s(PLANT), quantity: dec("3") }));
    h.refused(&cost("W1", d(2026, 10, 3), spare("79228162514264337593543950335")));
    h.step(&cost("W1", d(2026, 10, 3), spare("-2"))).ok();
    h.ok(&cost("W1", d(2026, 10, 4), labour("10")));
    h.step(&cost("W1", d(2026, 10, 4), labour("79228162514264337593543950335"))).ok();
    h.ok(&cost("W1", d(2026, 10, 5), external("20000")));
    h.step(&cost("W1", d(2026, 10, 5), external("-79228162514264337593543950335"))).ok();
    h.refused(&srv(ServiceRequest::Settle { order: s("W1"), date: d(2026, 10, 6) }));
    h.ok(&srv(ServiceRequest::Complete { order: s("W1"), date: d(2026, 10, 6) }));
    h.refused(&cost("W1", d(2026, 10, 7), labour("1")));
    h.ok(&srv(ServiceRequest::Settle { order: s("W1"), date: d(2026, 10, 31) }));
    h.ok(&sorder("R1", d(2026, 10, 1), OrderKind::ResourceRelated, None));
    h.ok(&cost("R1", d(2026, 10, 2), labour("20")));
    h.ok(&cost("R1", d(2026, 10, 2), spare("2")));
    h.ok(&cost("R1", d(2026, 10, 3), CostEntry::Expense { amount: dec("5000"), credit: s("111400") }));
    h.step(&srv(ServiceRequest::BillingRequest { order: s("R1"), date: d(2026, 10, 31) })).ok();
    h.step(&srv(ServiceRequest::Expiry { date: d(2027, 9, 30) })).ok();
    h.step(&srv(ServiceRequest::Expiry { date: d(2027, 9, 30) })).ok();
    h
}

// ---------------------------------------------------------------- foreign trade

pub fn trade() -> Harness {
    use crate::tax_common::{jr, partner_item};
    use crate::trade_common::*;
    use ledger_kernel::trade::*;
    let (jul1, aug1, sep1, sep30) = (d(2026, 7, 1), d(2026, 8, 1), d(2026, 9, 1), d(2026, 9, 30));
    let mut h = harness("trade", trade_cfg());
    h.ok(&treq(TradeRequest::BillOfEntry(boe("BE-1001", jul1, vec![boe_item()]))));
    h.refused(&treq(TradeRequest::BillOfEntry(boe("BE-1001", jul1, vec![boe_item()]))));
    h.refused(&treq(TradeRequest::BillOfEntry(boe("BE-1002", jul1, vec![]))));
    let mut big = boe_item();
    big.fob = dec("79228162514264337593543950335");
    h.refused(&treq(TradeRequest::BillOfEntry(boe("BE-1003", jul1, vec![big]))));
    let mut neg = boe_item();
    neg.bcd_pct = dec("-10");
    h.step(&treq(TradeRequest::BillOfEntry(boe("BE-1004", jul1, vec![neg])))).ok();
    let mut huge_rate = boe("BE-1005", jul1, vec![boe_item()]);
    huge_rate.rate = Some(dec("79228162514264337593543950335"));
    h.refused(&treq(TradeRequest::BillOfEntry(huge_rate)));
    h.ok(&treq(TradeRequest::BillOfEntry(boe("BE-1006", aug1, vec![boe_item(), boe_item()]))));
    // Export: invoice, shipping bill with incentives, receipts, scrip sale.
    let inv = h.ok(&jr("SI", jul1, "USD", &[("180300", Some("C-1"), "12000", None), ("864000", None, "-12000", None)]));
    let mut b = sb("SB-1", jul1, vec![partner_item(&inv, "180300")], "12000");
    b.drawback_pct = Some(dec("1.5"));
    b.remission_pct = Some(dec("0.9"));
    b.remission_cap = Some(dec("8000"));
    h.ok(&treq(TradeRequest::ShippingBill(b.clone())));
    h.refused(&treq(TradeRequest::ShippingBill(b.clone())));
    let mut hostile_sb = b;
    hostile_sb.number = s("SB-2");
    hostile_sb.fob = dec("79228162514264337593543950335");
    hostile_sb.drawback_pct = Some(dec("79228162514264337593543950335"));
    h.step(&treq(TradeRequest::ShippingBill(hostile_sb))).ok();
    let receipt = |kind: IncentiveKind, amount: &str, account: &str, partial: bool| {
        treq(TradeRequest::IncentiveReceipt(IncentiveReceipt {
            doc_type: s("IR"),
            date: aug1,
            shipping_bill: s("SB-1"),
            kind,
            amount: dec(amount),
            account: s(account),
            partial,
        }))
    };
    h.refused(&receipt(IncentiveKind::Drawback, "79228162514264337593543950335", "111400", false));
    h.ok(&receipt(IncentiveKind::Drawback, "15000", "111400", false));
    h.refused(&receipt(IncentiveKind::Drawback, "10", "111400", false));
    h.ok(&receipt(IncentiveKind::Remission, "5000", "205600", true));
    h.refused(&receipt(IncentiveKind::Remission, "3500", "205600", true));
    h.ok(&receipt(IncentiveKind::Remission, "3000", "205600", false));
    let sale = |face: &str, proceeds: &str| {
        treq(TradeRequest::ScripSale(ScripSale { doc_type: s("IR"), date: sep1, face: dec(face), proceeds: dec(proceeds), bank: s("111400") }))
    };
    h.step(&sale("79228162514264337593543950335", "1")).ok();
    h.step(&sale("8000", "-79228162514264337593543950335")).ok();
    h.ok(&sale("8000", "7680"));
    h.step(&jr("JE", sep30, "INR", &[("205600", None, "50000", None), ("882400", None, "-50000", None)])).ok();
    h
}

// ---------------------------------------------------------------- controls

pub fn controls() -> Harness {
    use ctl_common::*;
    use ledger_kernel::controls::*;
    use ledger_kernel::gl::model::{Entry, GlRequest, Park, PostParked};
    let dec10 = d(2026, 12, 10);
    let mut p = policy();
    if let Some(r) = p.roles.get_mut("CLERK") {
        if let Some(g) = r.grants.first_mut() {
            g.max_document = None;
        }
    }
    let lvl = |from: &str, group: &str| ReleaseLevel { from: dec(from), group: st(group) };
    p.strategies = vec![ReleaseStrategy {
        object: ObjectKind::ParkedDocument,
        doc_types: vec![],
        plants: vec![],
        levels: vec![lvl("1000000", "MANAGER"), lvl("2500000", "CFO")],
        changeability: Changeability::default(),
        value_tolerance_pct: None,
    }];
    let mut c = base_config();
    c.controls = Some(Box::new(p));
    let mut h = harness("controls", c);
    let entry = |amount: &str| {
        let Request::Journal(mut j) = vendor_invoice(amount) else { panic!("not a journal") };
        j.date = dec10;
        Entry::new(j)
    };
    let park = |id: &str, amount: &str| Request::Gl(GlRequest::Park(Park { date: dec10, id: st(id), entry: entry(amount), complete: true }));
    let change =
        |id: &str, amount: &str| Request::Gl(GlRequest::ChangeParked(Park { date: dec10, id: st(id), entry: entry(amount), complete: true }));
    let post_parked = |id: &str| Request::Gl(GlRequest::PostParked(PostParked { id: st(id), date: None }));
    let pd = ObjectKind::ParkedDocument;
    let (clerk, clerk2, mgr, mgr2, cfo) = (as_user("CLERK1"), as_user("CLERK2"), as_user("MGR1"), as_user("MGR2"), as_user("CFO1"));
    h.ok_with(&park("P-1", "3000000"), &clerk);
    h.step_with(&post_parked("P-1"), &clerk).err();
    h.step_with(&approve(pd, "P-1"), &cfo).err();
    h.ok_with(&approve(pd, "P-1"), &mgr);
    h.step_with(&approve(pd, "P-1"), &mgr).err();
    h.ok_with(&change("P-1", "2900000"), &clerk2);
    h.ok_with(&approve(pd, "P-1"), &mgr);
    h.ok_with(&approve(pd, "P-1"), &cfo);
    h.ok_with(&post_parked("P-1"), &clerk);
    h.step_with(&park("P-H", "79228162514264337593543950335"), &clerk).ok();
    h.step_with(&park("P-N", "-79228162514264337593543950335"), &clerk).ok();
    h.ok_with(&park("P-3", "1200000"), &clerk);
    h.step_with(&reject(pd, "P-3", ""), &mgr).err();
    h.ok_with(&reject(pd, "P-3", "no contract on file"), &mgr);
    h.step_with(&approve(pd, "P-3"), &mgr2).err();
    h.ok_with(&change("P-3", "1100000"), &clerk);
    h.ok_with(&approve(pd, "P-3"), &mgr2);
    h.step_with(&revoke(pd, "P-3"), &mgr).err();
    h.ok_with(&revoke(pd, "P-3"), &mgr2);
    h.ok_with(&approve(pd, "P-3"), &mgr2);
    h.ok_with(&post_parked("P-3"), &clerk);
    h.step_with(&approve(pd, "NOPE"), &mgr).err();
    // Not authorised: no user, and an unknown user.
    h.step_with(&vendor_invoice("1000"), &Context::default()).ok();
    h.step_with(&vendor_invoice("1000"), &as_user("NOBODY")).err();
    let inv = h.ok_with(&vendor_invoice("1000"), &clerk);
    h.step_with(&pay(vec![item(&inv, 1)], "1000"), &clerk).ok();
    h
}

// ---------------------------------------------------------------- group layer

/// One inter-company request of the group layer.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum GroupOp {
    Execute(String, Request),
    CrossCompany(CrossCompany),
    StockTransfer(StockTransfer),
    IcBilling(IcBilling),
}

fn run_op(g: &mut Group, op: &GroupOp) -> Result<Vec<(String, Document)>, GroupRejection> {
    match op {
        GroupOp::Execute(c, r) => g.execute(c, r).map(|d| vec![(c.clone(), d)]),
        GroupOp::CrossCompany(x) => g.cross_company(x),
        GroupOp::StockTransfer(x) => g.stock_transfer(x),
        GroupOp::IcBilling(x) => g.ic_billing(x),
    }
}

/// Group counterpart of `Harness`: after every request a refusal leaves every company and the
/// index unchanged; every document of an accepted transaction balances in document, company
/// and group currency, reads back identical, and the group audit passes; the group reversal of
/// the transaction (when allowed) restores every company's state.
pub struct GroupHarness {
    pub g: Group,
    pub steps: Vec<(Group, GroupOp)>,
    pub stats: BTreeMap<String, usize>,
}

impl GroupHarness {
    fn count(&mut self, k: String) {
        *self.stats.entry(k).or_default() += 1;
    }

    pub fn step(&mut self, op: &GroupOp) -> Result<Vec<(String, Document)>, GroupRejection> {
        let before = self.g.clone();
        self.steps.push((before.clone(), op.clone()));
        let text = serde_json::to_string(op).unwrap_or_default();
        let back: GroupOp = serde_json::from_str(&text).unwrap_or_else(|e| panic!("group request does not read back: {e}"));
        assert_eq!(&back, op, "group request changes in a JSON round trip");
        let r = run_op(&mut self.g, op);
        match &r {
            Err(e) => {
                for (c, k) in &before.companies {
                    assert!(self.g.companies.get(c).is_some_and(|x| x.state == k.state), "refused {e:?} changed company {c}");
                }
                assert_eq!(before.index, self.g.index, "refused {e:?} changed the group index");
                self.count(s("group refused"));
            }
            Ok(docs) => {
                self.count(format!(
                    "group posted {}",
                    serde_json::to_value(op).ok().and_then(|v| v.as_object().and_then(|m| m.keys().next().cloned())).unwrap_or_default()
                ));
                for (c, doc) in docs {
                    check::document(doc).unwrap_or_else(|e| panic!("[group {c}] {e}"));
                    balanced_three_ways(doc).unwrap_or_else(|e| panic!("[group {c}] {e}"));
                    document_round_trip(doc);
                    let k = self.g.companies.get(c).unwrap_or_else(|| panic!("no company {c}"));
                    assert_eq!(k.state.documents.get(&doc.number), Some(doc), "[group {c}] stored document differs from the posted one");
                    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("[group {c}] {e}"));
                }
                grp::audit::audit(&self.g).unwrap_or_else(|e| panic!("[group] {e}"));
                let txn = docs.iter().find_map(|(_, d)| d.group.as_ref().map(|l| l.transaction.clone()));
                if let (Some(txn), Some((_, first))) = (txn, docs.first()) {
                    let mut copy = self.g.clone();
                    match copy.reverse(&txn, first.date, "01") {
                        Ok(_) => {
                            for (c, k) in &before.companies {
                                let after = copy.companies.get(c).map(|x| &x.state).unwrap_or_else(|| panic!("no company {c}"));
                                restored(&k.state, after).unwrap_or_else(|e| panic!("[group {c}] reversal of {txn}: {e}"));
                            }
                            grp::audit::audit(&copy).unwrap_or_else(|e| panic!("[group] after reversal of {txn}: {e}"));
                            self.count(s("reversal restored"));
                        }
                        Err(_) => self.count(s("group reversal refused")),
                    }
                }
            }
        }
        r
    }

    pub fn ok(&mut self, op: GroupOp) -> Vec<(String, Document)> {
        self.step(&op).unwrap_or_else(|e| panic!("[group] expected a posting, got {e:?} for {op:?}"))
    }

    pub fn refused(&mut self, op: GroupOp) -> GroupRejection {
        match self.step(&op) {
            Ok(_) => panic!("[group] expected a refusal for {op:?}"),
            Err(e) => e,
        }
    }
}

pub fn group() -> GroupHarness {
    use group_common::{jl, jr, NOV10};
    let mut h = GroupHarness { g: group_common::group(), steps: Vec::new(), stats: BTreeMap::new() };
    let stock = |c: &str, plant: &str, qty: &str, value: &str| {
        GroupOp::Execute(
            s(c),
            Request::GoodsMovement(GoodsMovement {
                movement_type: s("GR_INITIAL"),
                date: d(2026, 11, 1),
                material: s("M-100"),
                plant: s(plant),
                quantity: dec(qty),
                value: Some(dec(value)),
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            }),
        )
    };
    h.ok(stock("PM02", "PL02", "10", "600000"));
    let charge = |amount: &str| {
        GroupOp::CrossCompany(CrossCompany {
            date: NOV10,
            currency: s("INR"),
            text: s("Shared services November"),
            reference: Some(s("SS-11")),
            doc_type: None,
            parts: vec![
                grp::CompanyLines { company: s("PM01"), lines: vec![jl("976000", None, &format!("-{amount}"))] },
                grp::CompanyLines { company: s("PM02"), lines: vec![jl("600500", None, amount)] },
            ],
        })
    };
    h.ok(charge("111400"));
    h.refused(charge("79228162514264337593543950335"));
    h.ok(charge("0.01"));
    let mut bad = charge("100");
    if let GroupOp::CrossCompany(x) = &mut bad {
        x.parts[1].lines.push(jl("999999", None, "1"));
        x.parts[0].lines.push(jl("976000", None, "-1"));
    }
    h.refused(bad);
    let mut bad_date = charge("100");
    if let GroupOp::CrossCompany(x) = &mut bad_date {
        x.date = d(2026, 2, 30);
    }
    h.step(&bad_date).ok();
    h.ok(GroupOp::Execute(s("PM01"), jr("JE", NOV10, vec![jl("180300", Some("C-1"), "1000000"), jl("860500", None, "-1000000")])));
    let transfer = |qty: &str| {
        GroupOp::StockTransfer(StockTransfer {
            date: NOV10,
            from_company: s("PM02"),
            from_plant: s("PL02"),
            to_company: s("PM01"),
            to_plant: s("PL01"),
            material: s("M-100"),
            quantity: dec(qty),
        })
    };
    h.ok(transfer("4"));
    h.refused(transfer("400"));
    h.step(&transfer("-1")).ok();
    h.step(&transfer("79228162514264337593543950335")).ok();
    let billing = |qty: &str, amount: &str| {
        GroupOp::IcBilling(IcBilling {
            date: NOV10,
            seller: s("PM02"),
            buyer: s("PM01"),
            currency: s("INR"),
            items: vec![IcItem { material: Some(s("M-100")), plant: Some(s("PL02")), quantity: dec(qty), amount: dec(amount), cost_account: None }],
            goods_issue: true,
            credit_memo: false,
            return_goods: false,
            reference: Some(s("ICB-1")),
            text: s("Inter-company sale"),
        })
    };
    h.ok(billing("2", "800000"));
    h.step(&billing("2", "-79228162514264337593543950335")).ok();
    h.step(&billing("79228162514264337593543950335", "1")).ok();
    h
}

/// Hostile variants of every recorded group request on the group it was posted on: no panic;
/// what is accepted balances and passes the group audit.
pub fn fuzz_group(h: &GroupHarness, seed: u64, per_step: usize, out: &mut FuzzStats) {
    let mut rng = Rng::new(seed);
    let names: Vec<String> = ["PM01", "PM02", "M-100", "PL01", "PL02", "976000", "600500", "180300", "C-1", "V-1"].iter().map(|x| s(x)).collect();
    for (g, op) in &h.steps {
        let base = serde_json::to_value(op).unwrap_or(serde_json::Value::Null);
        for _ in 0..per_step {
            let mut v = base.clone();
            for _ in 0..1 + rng.below(3) {
                mutate(&mut rng, &mut v, &names);
            }
            out.cases += 1;
            let text = v.to_string();
            let Ok(op) = serde_json::from_value::<GroupOp>(v) else {
                out.unreadable += 1;
                continue;
            };
            let res = no_panic(|| -> Result<bool, String> {
                let mut g = g.clone();
                match run_op(&mut g, &op) {
                    Err(_) => Ok(false),
                    Ok(docs) => {
                        for (_, d) in &docs {
                            check::document(d)?;
                            balanced_three_ways(d)?;
                        }
                        grp::audit::audit(&g)?;
                        Ok(true)
                    }
                }
            });
            match res {
                Ok(Ok(true)) => out.accepted += 1,
                Ok(Ok(false)) => out.rejected += 1,
                Ok(Err(e)) => out.record_panic(format!("invariant broken by accepted hostile group request: {e}"), &text),
                Err(p) => out.record_panic(p, &text),
            }
        }
    }
}

// ---------------------------------------------------------------- consolidation

/// Companies and settings of a consolidation with every method: the parent, a foreign
/// subsidiary, a subsidiary holding a sub-subsidiary, an associate and a joint operation.
pub fn consolidation_world() -> (BTreeMap<String, Kernel>, ledger_kernel::consol::ConsConfig) {
    use cons_common::*;
    let mut w = World::new();
    w.gs01("40000");
    w.gs02("600000");
    w.gs03();
    w.ga01();
    w.gj01();
    let mut cfg = config(vec![parent(), u_gs01("100", "40000"), u_gs02("600000"), u_gs03(), u_ga01(), u_gj01("50")]);
    cfg.eliminations.push(set("IC-BAL", &["BS-ICREC"], &["BS-ICPAY"]));
    (w.kernels, cfg)
}

/// Consolidation properties: the run is deterministic, never changes the companies, its
/// statement balances and so does every consolidation entry.
pub fn consolidation_checked(cfg: &ledger_kernel::consol::ConsConfig, companies: &BTreeMap<String, Kernel>, key: Date) -> Result<bool, String> {
    use ledger_kernel::consol::consolidate;
    let before: Vec<State> = companies.values().map(|k| k.state.clone()).collect();
    let a = consolidate(cfg, companies, key);
    let b = consolidate(cfg, companies, key);
    if a != b {
        return Err(s("consolidation is not deterministic"));
    }
    let after: Vec<State> = companies.values().map(|k| k.state.clone()).collect();
    if before != after {
        return Err(s("consolidation changed a company"));
    }
    let Ok(r) = a else { return Ok(false) };
    let mut total = rust_decimal::Decimal::ZERO;
    for x in &r.statement {
        total = total.checked_add(x.total).ok_or("statement total overflows")?;
    }
    if !total.is_zero() {
        return Err(format!("consolidated statement does not balance: {total}"));
    }
    for e in &r.entries {
        let mut sum = rust_decimal::Decimal::ZERO;
        for l in &e.lines {
            sum = sum.checked_add(l.amount).ok_or("entry total overflows")?;
        }
        if !sum.is_zero() {
            return Err(format!("consolidation entry {} does not balance: {sum}", e.number));
        }
    }
    Ok(true)
}

/// Hostile consolidation settings (shares, rates, considerations, tolerances) and key dates:
/// no panic; an accepted run still balances.
pub fn fuzz_consolidation(seed: u64, cases: usize, out: &mut FuzzStats) {
    use crate::robust_common::DATES;
    let (companies, cfg) = consolidation_world();
    let base = serde_json::to_value(&cfg).unwrap_or(serde_json::Value::Null);
    let names: Vec<String> = companies.keys().cloned().chain(cfg.items.keys().cloned()).collect();
    let mut rng = Rng::new(seed);
    for i in 0..cases {
        let mut v = base.clone();
        for _ in 0..1 + rng.below(3) {
            mutate(&mut rng, &mut v, &names);
        }
        let key = if i % 5 == 0 {
            let (y, m, dd) = DATES[rng.below(DATES.len() as u64) as usize];
            let y = i32::try_from(y).unwrap_or(i32::MAX);
            Date::new(y, u32::try_from(m).unwrap_or(0), u32::try_from(dd).unwrap_or(0))
        } else {
            cons_common::KEY
        };
        let Ok(c) = serde_json::from_value::<ledger_kernel::consol::ConsConfig>(v.clone()) else {
            out.unreadable += 1;
            continue;
        };
        out.cases += 1;
        match no_panic(|| consolidation_checked(&c, &companies, key)) {
            Ok(Ok(true)) => out.accepted += 1,
            Ok(Ok(false)) => out.rejected += 1,
            Ok(Err(e)) => out.record_panic(format!("invariant broken by accepted hostile consolidation: {e}"), &format!("key {key:?} | {v}")),
            Err(p) => out.record_panic(p, &format!("key {key:?}")),
        }
    }
}

// ---------------------------------------------------------------- regressions

/// Activity allocation of a quantity at the decimal limit (used to overflow multiplying by the
/// activity price).
pub fn activity_allocation_at_limit() -> Result<Document, Rejection> {
    use ledger_kernel::controlling::*;
    let mut k = Kernel::new(controlling_common::cfg());
    let r = controlling_common::ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
        date: d(2026, 5, 20),
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        receiver: Obj::cc("CC-100"),
        quantity: dec("79228162514264337593543950335"),
    }));
    k.execute(&r)
}

/// Labour hours at the decimal limit on a service order (used to overflow multiplying by the
/// activity rate).
pub fn service_labour_at_limit() -> Result<Document, Rejection> {
    use ledger_kernel::service::*;
    let mut k = Kernel::new(service_config());
    let srv = |r: ServiceRequest| Request::Service(Box::new(r));
    k.execute(&srv(ServiceRequest::Order(Box::new(ServiceOrder {
        id: s("R1"),
        date: d(2026, 10, 1),
        customer: s("C-4"),
        kind: OrderKind::ResourceRelated,
        machine: None,
        sales_order: None,
        equipment: None,
    }))))?;
    k.execute(&srv(ServiceRequest::Cost(Box::new(OrderCost {
        order: s("R1"),
        date: d(2026, 10, 2),
        entry: CostEntry::Labour { activity: s("FITTER"), hours: dec("79228162514264337593543950335") },
        billable: None,
    }))))
}

/// An independent requirement at the decimal limit (used to overflow the planning run's scrap
/// and lot-size arithmetic).
pub fn planning_requirement_at_limit() -> Result<Document, Rejection> {
    use ledger_kernel::planning::*;
    let mut k = Kernel::new(planning_common::cfg());
    let pir = IndependentReq {
        id: s("PIR-1"),
        material: s("BLT"),
        plant: s(planning_common::PLANT),
        segment: Segment::Plant,
        date: d(2027, 3, 1),
        quantity: dec("79228162514264337593543950335"),
    };
    k.execute(&Request::Planning(PlanningRequest::Requirements(Requirements { date: d(2026, 11, 2), independent: vec![pir], schedules: vec![] })))
}

/// Acquisition and value change of an asset at the decimal limit (the asset totals used
/// to overflow when they were added up).
pub fn asset_amounts_at_limit() -> Vec<Result<Document, Rejection>> {
    use aaco::*;
    let mut c = ax::config();
    c.assets.assets.insert(s("A1"), ax::machine("M1"));
    let mut k = Kernel::new(c);
    let huge = "79228162514264337593543950335";
    let change = ValueChange {
        asset: s("A1"),
        date: d(2026, 8, 20),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Unplanned,
        amount: dec(huge),
        areas: vec![],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    vec![
        k.execute(&Request::Asset(acq("A1", d(2026, 8, 15), huge))),
        k.execute(&Request::Asset(acq("A1", d(2026, 8, 15), "1000001000000000000"))),
        k.execute(&Request::Asset(AssetRequest::Change(change))),
    ]
}

/// Reversal of a depreciation run that posts an unplanned write-down through the ledger only
/// (register amount zero): the reversal used to carry a negative zero, stored as "-0" and read
/// back as "0", so the stored document no longer matched its hash.
pub fn asset_run_reversal_with_zero_value() -> Result<Document, Rejection> {
    use aaco::*;
    let mut c = ax::config();
    c.assets.assets.insert(s("A1"), ax::machine("M1"));
    let mut k = Kernel::new(c);
    k.execute(&Request::Asset(acq("A1", d(2026, 8, 15), "1200000")))?;
    for p in 1..=6 {
        k.execute(&Request::Asset(AssetRequest::Run(ax::run(2026, p))))?;
    }
    let change = ValueChange {
        asset: s("A1"),
        date: d(2026, 10, 25),
        value_date: None,
        ttype: None,
        kind: ChangeKind::Unplanned,
        amount: dec("5000"),
        areas: vec![],
        offset_account: None,
        reason: None,
        text: String::new(),
    };
    k.execute(&Request::Asset(AssetRequest::Change(change)))?;
    let run = k.execute(&Request::Asset(AssetRequest::Run(ax::run(2026, 7))))?;
    k.execute(&Request::Reversal(Reversal { date: run.date, document: run.number, reason: s("01") }))
}
