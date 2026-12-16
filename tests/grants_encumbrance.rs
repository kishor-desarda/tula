//! Grants management with encumbrance accounting, the grants spec GM-023: the award
//! budget check counts the award's open commitments (encumbrances of its fund, and with
//! `purchasing` open purchase orders and requisitions on its order) besides the cost charged
//! to it.
//!
//! The test company is the project test company (INR; April-March year, so May 2026 is in
//! fiscal year 2026) with encumbrance accounting (document type EN, no budgets of its own, so
//! only the award's check acts) and grants (document type JE). Sponsor: customer C-4. Every
//! award has a budget line MATERIALS of 50,000 and maps account 600500 to MATERIALS. Every
//! amount is worked out by hand in the comments; the audit runs after each step.

mod projects_common;
use ledger_kernel::controlling::Obj;
use ledger_kernel::encumbrance::*;
use ledger_kernel::grants::commit::{commitments, received};
use ledger_kernel::grants::*;
use ledger_kernel::logistics::{AccountAssignment, OrderLine};
use ledger_kernel::payroll::CostShare;
use ledger_kernel::planning::convert::ManualRequisition;
use ledger_kernel::planning::{PlanningRequest, RequisitionKind, RequisitionPurchase, Segment};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn setup(purchasing: bool) -> Kernel {
    let mut c = cfg();
    let mut en = c.series["JE"].clone();
    en.prefix = s("90");
    c.series.insert(s("EN"), en);
    c.encumbrance = Some(Box::new(EncumbranceConfig {
        doc_type: s("EN"),
        control: Control::default(),
        budgets: BTreeMap::new(),
        purchasing,
        year_end: YearEndRules::default(),
    }));
    c.grants = Some(Box::new(GrantsConfig { doc_type: s("JE"), profiles: [(s("STD"), Profile::default())].into_iter().collect() }));
    Kernel::new(c)
}

fn g(r: GrantsRequest) -> Request {
    Request::Grants(Box::new(r))
}

fn enc(r: EncRequest) -> Request {
    Request::Encumbrance(Box::new(r))
}

fn share(cc: Option<&str>, order: Option<&str>) -> CostShare {
    CostShare { cost_center: cc.map(s), order: order.map(s), wbs: None, percent: dec("100") }
}

/// Award of 1,00,000 (1 Apr 2026 to 31 Mar 2027), budget MATERIALS 50,000, account 600500 in
/// MATERIALS.
fn award(id: &str, control: BudgetControl, cost: CostShare) -> Request {
    g(GrantsRequest::Award(Box::new(Award {
        id: s(id),
        profile: s("STD"),
        sponsor: s("C-4"),
        currency: s("INR"),
        date: d(2026, 4, 1),
        amount: dec("100000"),
        start: d(2026, 4, 1),
        end: d(2027, 3, 31),
        sponsor_share: None,
        budget: [(s("MATERIALS"), dec("50000"))].into_iter().collect(),
        control,
        indirect: None,
        unallowable: Vec::new(),
        cost: vec![cost],
        commitment_categories: [(s("600500"), s("MATERIALS"))].into_iter().collect(),
    })))
}

/// MATERIALS on 600500 charged to the award, paid from the bank 111400.
fn charge(id: &str, date: Date, amount: &str) -> Request {
    g(GrantsRequest::Charge(Box::new(Charge {
        award: s(id),
        date,
        lines: vec![ChargeLine {
            category: s("MATERIALS"),
            account: s("600500"),
            amount: dec(amount),
            unallowable: false,
            cost: Vec::new(),
            text: None,
        }],
        offset: s("111400"),
        partner: None,
        due: None,
        offset_cost: Vec::new(),
    })))
}

/// Obligation (purchase order) on 600500, cost centre CC-100, fund `fund`.
fn obligation(id: &str, date: Date, fund: Option<&str>, amount: &str) -> Request {
    let line = EncLine { account: s("600500"), cost_center: Some(s("CC-100")), project: None, fund: fund.map(s), amount: dec(amount) };
    enc(EncRequest::Encumber(Encumber {
        id: s(id),
        kind: EncKind::Obligation,
        date,
        text: String::new(),
        reference: None,
        lines: vec![line],
        relieve: vec![],
    }))
}

fn rl(id: &str, amount: Option<&str>, final_relief: bool) -> ReliefLine {
    ReliefLine { encumbrance: s(id), line: 1, amount: amount.map(dec), final_relief }
}

fn net(doc: &Document) -> Vec<(String, Option<String>, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.cost_center.clone(), l.local)).collect();
    v.sort();
    v
}

fn amounts(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(k, v)| (s(k), dec(v))).collect()
}

/// (used, committed) of MATERIALS from the award summary, and the commitments hook.
fn materials(k: &Kernel, id: &str) -> (Decimal, Decimal) {
    let sm = summary(&k.config, &k.state, id).expect("summary");
    let hook = commitments(&k.config, &k.state, id).expect("commitments");
    assert_eq!(sm.committed, hook);
    let get = |m: &BTreeMap<String, Decimal>| m.get("MATERIALS").copied().unwrap_or_default();
    (get(&sm.used), get(&sm.committed))
}

/// Received-not-charged MATERIALS cost from the award summary, and the hook.
fn receipts(k: &Kernel, id: &str) -> Decimal {
    let sm = summary(&k.config, &k.state, id).expect("summary");
    assert_eq!(sm.received, received(&k.config, &k.state, id).expect("received"));
    sm.received.get("MATERIALS").copied().unwrap_or_default()
}

/// The award check refused the request for MATERIALS of the award with the use given.
fn exceeded(e: &Rejection, id: &str, used: &str, committed: &str) {
    let want = format!("award {id}: MATERIALS uses {used} (open commitments {committed}), budget 50000: budget exceeded");
    assert!(matches!(e, Rejection::GrantsInvalid(t) if *t == want), "{e:?} != {want}");
}

/// GM-023, block: award G-1 (control block) charges to cost centre CC-100.
/// - Charge 30 Apr: Dr 600500 CC-100 20,000 / Cr bank 111400 20,000: used 20,000.
/// - Purchase-order encumbrance PO-G1 (5 May) of 25,000 for fund G-1: 20,000 + 25,000 =
///   45,000 <= 50,000, passes; committed 25,000. An encumbrance without the fund (PO-X,
///   90,000) is not the award's and passes.
/// - PO-G2 of 10,000: 45,000 + 10,000 = 55,000 > 50,000 (commitments 35,000): refused. A
///   direct charge of 6,000: 26,000 + 25,000 = 51,000 > 50,000: refused (cost alone, 26,000,
///   would have passed).
/// - Invoice 12 May: charge of 24,000 in a settlement relieving PO-G1 by 24,000 with final
///   relief (the rest, 1,000, closes): Dr 600500 CC-100 24,000 / Cr 111400; used 44,000,
///   committed 0, total 44,000 (the charge adds 24,000, the relief frees 25,000).
/// - PO-G3 of 6,000: 44,000 + 6,000 = 50,000 = budget, passes. PO-G4 of 1: 50,001 refused
///   (commitments 6,001). PO-G3 cancelled: committed 0; the cancellation reversed: 6,000
///   again; the encumbrance reversed: 0.
/// - The settlement reversed: used 20,000, PO-G1 open 25,000 again (45,000), and PO-G2 is
///   refused with the same 55,000 as before.
#[test]
fn gm_023_award_budget_counts_encumbrances_block() {
    let mut k = setup(false);
    ok(&mut k, &award("G-1", BudgetControl::Block, share(Some("CC-100"), None)));
    let c = ok(&mut k, &charge("G-1", d(2026, 4, 30), "20000"));
    assert_eq!(net(&c), vec![(s("111400"), None, dec("-20000")), (s("600500"), Some(s("CC-100")), dec("20000"))]);
    assert_eq!(materials(&k, "G-1"), (dec("20000"), Decimal::ZERO));

    let po1 = ok(&mut k, &obligation("PO-G1", d(2026, 5, 5), Some("G-1"), "25000"));
    assert!(po1.lines.is_empty());
    assert_eq!(materials(&k, "G-1"), (dec("20000"), dec("25000")));
    ok(&mut k, &obligation("PO-X", d(2026, 5, 5), None, "90000"));
    assert_eq!(commitments(&k.config, &k.state, "G-1"), Ok(amounts(&[("MATERIALS", "25000")])));

    let e = refused(&mut k, &obligation("PO-G2", d(2026, 5, 8), Some("G-1"), "10000"));
    exceeded(&e, "G-1", "55000", "35000");
    let e = refused(&mut k, &charge("G-1", d(2026, 5, 8), "6000"));
    exceeded(&e, "G-1", "51000", "25000");

    let inv = settle(charge("G-1", d(2026, 5, 12), "24000"), vec![rl("PO-G1", Some("24000"), true)]);
    let sd = ok(&mut k, &inv);
    assert_eq!(net(&sd), vec![(s("111400"), None, dec("-24000")), (s("600500"), Some(s("CC-100")), dec("24000"))]);
    let deltas: Vec<(Decimal, EncReason)> = sd
        .encumbrance
        .as_deref()
        .map(|r| {
            r.events.iter().filter_map(|e| if let EncEvent::Delta { amount, reason, .. } = e { Some((*amount, *reason)) } else { None }).collect()
        })
        .unwrap_or_default();
    assert_eq!(deltas, vec![(dec("-24000"), EncReason::Invoice), (dec("-1000"), EncReason::Closed)]);
    assert_eq!(materials(&k, "G-1"), (dec("44000"), Decimal::ZERO));

    let po3 = ok(&mut k, &obligation("PO-G3", d(2026, 5, 15), Some("G-1"), "6000"));
    assert_eq!(materials(&k, "G-1"), (dec("44000"), dec("6000")));
    let e = refused(&mut k, &obligation("PO-G4", d(2026, 5, 15), Some("G-1"), "1"));
    exceeded(&e, "G-1", "50001", "6001");
    let cancel = ok(
        &mut k,
        &enc(EncRequest::Relieve(Relieve {
            date: d(2026, 5, 16),
            text: String::new(),
            reason: EncReason::Cancellation,
            lines: vec![rl("PO-G3", None, false)],
        })),
    );
    assert_eq!(materials(&k, "G-1"), (dec("44000"), Decimal::ZERO));
    ok(&mut k, &reverse(&cancel.number, d(2026, 5, 17)));
    assert_eq!(materials(&k, "G-1"), (dec("44000"), dec("6000")));
    ok(&mut k, &reverse(&po3.number, d(2026, 5, 18)));
    assert_eq!(materials(&k, "G-1"), (dec("44000"), Decimal::ZERO));

    ok(&mut k, &reverse(&sd.number, d(2026, 5, 20)));
    assert_eq!(materials(&k, "G-1"), (dec("20000"), dec("25000")));
    assert_eq!(k.state.encumbrance.encumbrances["PO-G1"].lines[&1].open, dec("25000"));
    let e = refused(&mut k, &obligation("PO-G2", d(2026, 5, 21), Some("G-1"), "10000"));
    exceeded(&e, "G-1", "55000", "35000");
}

/// GM-023, warn and off: award G-2 (warn) and G-3 (off), both on CC-100.
/// - G-2: charge 20,000 and PO-W1 of 25,000 for its fund (45,000); PO-W2 of 10,000: 55,000 >
///   50,000 posts with message GRT-B "award G-2: MATERIALS uses 55000 (open commitments
///   35000), budget 50000"; committed 35,000.
/// - G-3: PO-F1 of 99,000 for its fund posts without a message (control off); its committed
///   amount is still reported (99,000).
#[test]
fn gm_023_award_budget_counts_encumbrances_warn_and_off() {
    let mut k = setup(false);
    ok(&mut k, &award("G-2", BudgetControl::Warn, share(Some("CC-100"), None)));
    ok(&mut k, &award("G-3", BudgetControl::Off, share(Some("CC-100"), None)));
    ok(&mut k, &charge("G-2", d(2026, 4, 30), "20000"));
    let (_, m) = ok_msgs(&mut k, &obligation("PO-W1", d(2026, 5, 5), Some("G-2"), "25000"));
    assert!(m.iter().all(|x| !x.starts_with("GRT-B")), "{m:?}");
    let (_, m) = ok_msgs(&mut k, &obligation("PO-W2", d(2026, 5, 6), Some("G-2"), "10000"));
    assert!(m.contains(&s("GRT-B award G-2: MATERIALS uses 55000 (open commitments 35000), budget 50000")), "{m:?}");
    assert_eq!(materials(&k, "G-2"), (dec("20000"), dec("35000")));

    let (_, m) = ok_msgs(&mut k, &obligation("PO-F1", d(2026, 5, 6), Some("G-3"), "99000"));
    assert!(m.iter().all(|x| !x.starts_with("GRT-B")), "{m:?}");
    assert_eq!(materials(&k, "G-3"), (Decimal::ZERO, dec("99000")));
}

fn assigned(item: u32, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("IO-1")) }),
        ..matfx::ol(item, "", qty, price)
    }
}

/// GM-023 with `purchasing`: award G-P (block) has internal order IO-1 as its cost object,
/// released 1 May.
/// - PO-P1 (10 May): 4 x 10,000 = 40,000 on 600500 for IO-1: committed 40,000.
/// - PO-P2: 2 x 6,000 = 12,000: 40,000 + 12,000 = 52,000 > 50,000: refused.
/// - Requisition RQ-P (25 May) for IO-1: 3 x 1,000 = 3,000: committed 43,000.
/// - Receipt of 1 on PO-P1 (28 May): Dr 600500 10,000 / Cr GR/IR 270200: the order's open
///   commitment falls to 3 x 10,000 = 30,000 (committed 33,000); the receipt's cost is
///   received not charged (10,000, GM-026), so the award's use stays 43,000.
/// - An award without encumbrance accounting would count nothing: G-P's summary reports no
///   commitments and no received cost when the company has none (checked on a copy of the
///   configuration).
#[test]
fn gm_023_award_budget_counts_open_purchase_orders() {
    let mut k = setup(true);
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    ok(&mut k, &award("G-P", BudgetControl::Block, share(None, Some("IO-1"))));
    ok(&mut k, &matfx::po("PO-P1", d(2026, 5, 10), vec![assigned(10, "4", "10000")]));
    assert_eq!(materials(&k, "G-P"), (Decimal::ZERO, dec("40000")));
    let e = refused(&mut k, &matfx::po("PO-P2", d(2026, 5, 11), vec![assigned(10, "2", "6000")]));
    exceeded(&e, "G-P", "52000", "52000");

    let rq = ManualRequisition {
        number: s("RQ-P"),
        date: d(2026, 5, 25),
        material: None,
        plant: s("P1"),
        quantity: dec("3"),
        delivery: d(2026, 6, 1),
        vendor: Some(s("V-1")),
        purchase: RequisitionPurchase {
            price: Some(dec("1000")),
            currency: None,
            assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("IO-1")) }),
            operation: None,
            text: Some(s("Lab consumables")),
        },
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    };
    ok(&mut k, &Request::Planning(PlanningRequest::Requisition(Box::new(rq))));
    assert_eq!(materials(&k, "G-P"), (Decimal::ZERO, dec("43000")));

    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 28), vec![matfx::rl("PO-P1", 10, "1")]));
    let mut lines: Vec<_> = gr.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    lines.sort();
    assert_eq!(lines, vec![(s("270200"), dec("-10000")), (s("600500"), dec("10000"))]);
    assert_eq!(materials(&k, "G-P"), (Decimal::ZERO, dec("33000")));
    assert_eq!(receipts(&k, "G-P"), dec("10000"));

    let mut plain = k.config.clone();
    plain.encumbrance = None;
    assert_eq!(commitments(&plain, &k.state, "G-P"), Ok(BTreeMap::new()));
    assert_eq!(received(&plain, &k.state, "G-P"), Ok(BTreeMap::new()));
}

fn settle(request: Request, relieve: Vec<ReliefLine>) -> Request {
    enc(EncRequest::Settle(Settle { request: Box::new(request), reason: EncReason::Invoice, relieve }))
}

/// MATERIALS on 600500 moved onto the award from its order IO-1 (cost transfer): Dr 600500
/// IO-1 with the award / Cr 600500 IO-1 without it.
fn transfer(id: &str, date: Date, amount: &str) -> Request {
    g(GrantsRequest::Charge(Box::new(Charge {
        award: s(id),
        date,
        lines: vec![ChargeLine {
            category: s("MATERIALS"),
            account: s("600500"),
            amount: dec(amount),
            unallowable: false,
            cost: Vec::new(),
            text: None,
        }],
        offset: s("600500"),
        partner: None,
        due: None,
        offset_cost: vec![share(None, Some("IO-1"))],
    })))
}

/// Order line on IO-1 (600500) with 20% over-delivery tolerance.
fn tolerant(qty: &str, price: &str) -> OrderLine {
    matfx::with_line(assigned(10, qty, price), |l| l.over_tolerance_pct = Some(dec("20")))
}

/// GM-026: award G-R (block, MATERIALS budget 50,000) has internal order IO-1 as its cost
/// object; use = charged + open commitments + received not charged.
/// - PO-R1 (10 May): 5 x 5,000 = 25,000: committed 25,000, use 25,000.
/// - Receipt of 5 (28 May): Dr 600500 IO-1 25,000 / Cr GR/IR 270200 25,000; committed 0,
///   received not charged 25,000: use stays 25,000 (not freed).
/// - PO-R2 of 6 x 5,000 = 30,000: 25,000 + 30,000 = 55,000 > 50,000: refused ("open
///   commitments 30000, received not charged 25000").
/// - The receipt reversed (29 May): committed 25,000 again, received 0. Received again
///   (30 May): committed 0, received 25,000.
/// - Cost transfer of 25,000 onto the award (1 Jun): Dr 600500 IO-1 (award G-R) 25,000 /
///   Cr 600500 IO-1 25,000: used 25,000, received 0: use 25,000, counted once (twice would be
///   50,000).
/// - PO-R2 of 5 x 5,000 = 25,000 (2 Jun): 25,000 + 25,000 = 50,000 = budget, passes.
///   Receipt of 6 (over-delivery within 20%): Dr 600500 30,000; committed 0, received 30,000:
///   25,000 + 30,000 = 55,000 > 50,000: refused (a receipt raising the use). Receipt of 5:
///   received 25,000, use 50,000, passes.
/// - The transfer reversed: used 0, received 25,000 + 25,000 = 50,000 (use 50,000). The second
///   receipt of PO-R1 reversed: committed 25,000, received 25,000 (use 50,000).
#[test]
fn gm_026_award_budget_counts_received_not_charged() {
    let mut k = setup(true);
    release(&mut k, Obj::order("IO-1"), d(2026, 5, 1));
    ok(&mut k, &award("G-R", BudgetControl::Block, share(None, Some("IO-1"))));
    ok(&mut k, &matfx::po("PO-R1", d(2026, 5, 10), vec![tolerant("5", "5000")]));
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, dec("25000")));
    assert_eq!(receipts(&k, "G-R"), Decimal::ZERO);

    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 28), vec![matfx::rl("PO-R1", 10, "5")]));
    let mut lines: Vec<_> = gr.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    lines.sort();
    assert_eq!(lines, vec![(s("270200"), dec("-25000")), (s("600500"), dec("25000"))]);
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(receipts(&k, "G-R"), dec("25000"));

    let e = refused(&mut k, &matfx::po("PO-R2", d(2026, 5, 28), vec![tolerant("6", "5000")]));
    let want = "award G-R: MATERIALS uses 55000 (open commitments 30000, received not charged 25000), budget 50000: budget exceeded";
    assert!(matches!(&e, Rejection::GrantsInvalid(t) if t == want), "{e:?}");

    ok(&mut k, &reverse(&gr.number, d(2026, 5, 29)));
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, dec("25000")));
    assert_eq!(receipts(&k, "G-R"), Decimal::ZERO);
    let gr2 = ok(&mut k, &matfx::gr(d(2026, 5, 30), vec![matfx::rl("PO-R1", 10, "5")]));
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(receipts(&k, "G-R"), dec("25000"));

    let t = ok(&mut k, &transfer("G-R", d(2026, 6, 1), "25000"));
    let mut tl: Vec<_> = t.lines.iter().map(|l| (l.account.clone(), l.assignment.clone(), l.local)).collect();
    tl.sort();
    assert_eq!(tl, vec![(s("600500"), None, dec("-25000")), (s("600500"), Some(s("G-R")), dec("25000"))]);
    assert_eq!(materials(&k, "G-R"), (dec("25000"), Decimal::ZERO));
    assert_eq!(receipts(&k, "G-R"), Decimal::ZERO);

    ok(&mut k, &matfx::po("PO-R2", d(2026, 6, 2), vec![tolerant("5", "5000")]));
    assert_eq!(materials(&k, "G-R"), (dec("25000"), dec("25000")));
    let e = refused(&mut k, &matfx::gr(d(2026, 6, 3), vec![matfx::rl("PO-R2", 10, "6")]));
    let want = "award G-R: MATERIALS uses 55000 (open commitments 0, received not charged 30000), budget 50000: budget exceeded";
    assert!(matches!(&e, Rejection::GrantsInvalid(t) if t == want), "{e:?}");
    ok(&mut k, &matfx::gr(d(2026, 6, 3), vec![matfx::rl("PO-R2", 10, "5")]));
    assert_eq!(materials(&k, "G-R"), (dec("25000"), Decimal::ZERO));
    assert_eq!(receipts(&k, "G-R"), dec("25000"));

    ok(&mut k, &reverse(&t.number, d(2026, 6, 4)));
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(receipts(&k, "G-R"), dec("50000"));
    ok(&mut k, &reverse(&gr2.number, d(2026, 6, 5)));
    assert_eq!(materials(&k, "G-R"), (Decimal::ZERO, dec("25000")));
    assert_eq!(receipts(&k, "G-R"), dec("25000"));
}
