//! Commitments on internal orders and cost centres (the assets and controlling spec AST-B12) and budget
//! availability control with commitments (AST-B11), in the project test company (INR, group
//! currency USD at 83 in May 2026; April-March year). Internal order IO-1 has an annual budget
//! of 1,00,000 for 2026 with profile B1 (warning above 90 %, error above 110 %). Every amount
//! is worked out by hand in the comments; the audit runs after each step.

mod projects_common;
use ledger_kernel::controlling::order_commit::commitment_of;
use ledger_kernel::controlling::*;
use ledger_kernel::logistics::{AccountAssignment, OrderLine};
use ledger_kernel::planning::convert::ManualRequisition;
use ledger_kernel::planning::{OrderRequisitions, PlanningRequest, RequisitionItem, RequisitionKind, RequisitionPurchase, Segment};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

fn io1() -> Obj {
    Obj::order("IO-1")
}

/// Open commitment of an object in fiscal year 2026 (nothing exempt).
fn commitment(k: &Kernel, o: &Obj) -> Decimal {
    commitment_of(&k.config, &k.state, o, Some(2026), &BTreeSet::new())
}

/// An order line without material on account `account`, assigned to an order or a cost centre.
fn assigned(item: u32, account: &str, object: Option<&str>, cc: Option<&str>, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s(account)), cost_center: cc.map(s), object: object.map(s) }),
        ..matfx::ol(item, "", qty, price)
    }
}

/// Ledger lines of a document: (account, document, company, group currency), sorted.
fn ledger(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn ln(a: &str, d: &str, l: &str, g: &str) -> (String, Decimal, Decimal, Decimal) {
    (s(a), dec(d), dec(l), dec(g))
}

fn expense(date: Date, amount: &str) -> Request {
    let neg = (-dec(amount)).to_string();
    ctrlfx::journal(date, vec![ctrlfx::l("600500", amount).order("IO-1"), ctrlfx::l("111400", &neg)])
}

fn planning(r: PlanningRequest) -> Request {
    Request::Planning(r)
}

/// AST-B12: purchase order PO-B12 (10 May) has line 10, 10 x 3,000 on account 600500 for
/// internal order IO-1, and line 20, 5 x 1,000 for cost centre CC-200: commitments IO-1
/// 30,000, CC-200 5,000.
/// - Receipt of 4 of line 10 (15 May): Dr 600500 on IO-1 12,000 (USD 144.58 at 83) / Cr GR/IR
///   270200 12,000; IO-1 carries 12,000 actual, its commitment falls to 6 x 3,000 = 18,000.
/// - The invoice of the 4 received (12,000) changes no commitment (valuated receipt).
/// - Dollar order PO-B12U (20 May): 2 x USD 100 for IO-1 = USD 200 = 16,600 at 83:
///   commitment 18,000 + 16,600 = 34,600. Its receipt of 2 (28 May): Dr 600500 USD 200 /
///   16,600 (group 200) / Cr 270200: commitment back to 18,000.
/// - Requisition RQ-B12 (25 May) for IO-1: 2 x 1,000 = 2,000 more (20,000). Converted into
///   PO-B12R at the requisition's price for vendor V-1: the requisition is ordered and the
///   commitment moves to the order line (still 20,000).
/// - Delivery completed on line 20: CC-200's commitment goes.
#[test]
fn co_b12_commitments_from_orders_and_requisitions() {
    let mut k = kernel();
    release(&mut k, io1(), d(2026, 5, 1));
    let lines = vec![assigned(10, "600500", Some("IO-1"), None, "10", "3000"), assigned(20, "600500", None, Some("CC-200"), "5", "1000")];
    ok(&mut k, &matfx::po("PO-B12", d(2026, 5, 10), lines));
    assert_eq!(commitment(&k, &io1()), dec("30000"));
    assert_eq!(commitment(&k, &Obj::cc("CC-200")), dec("5000"));
    assert_eq!(obj_bal(&k, &io1()), Decimal::ZERO);

    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 15), vec![matfx::rl("PO-B12", 10, "4")]));
    assert_eq!(ledger(&gr), vec![ln("270200", "-12000", "-12000", "-144.58"), ln("600500", "12000", "12000", "144.58")]);
    assert_eq!(obj_bal(&k, &io1()), dec("12000"));
    assert_eq!(commitment(&k, &io1()), dec("18000"));
    ok(&mut k, &matfx::iv(d(2026, 5, 18), vec![matfx::il("PO-B12", 10, "4", "12000")]));
    assert_eq!(commitment(&k, &io1()), dec("18000"));

    let usd = matfx::order("PO-B12U", "V-1", "USD", d(2026, 5, 20), vec![assigned(10, "600500", Some("IO-1"), None, "2", "100")]);
    ok(&mut k, &matfx::po_req(usd));
    assert_eq!(commitment(&k, &io1()), dec("34600"));
    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 28), vec![matfx::rl("PO-B12U", 10, "2")]));
    assert_eq!(ledger(&gr), vec![ln("270200", "-200", "-16600", "-200"), ln("600500", "200", "16600", "200")]);
    assert_eq!(commitment(&k, &io1()), dec("18000"));
    assert_eq!(obj_bal(&k, &io1()), dec("28600"));

    let rq = ManualRequisition {
        number: s("RQ-B12"),
        date: d(2026, 5, 25),
        material: None,
        plant: s("P1"),
        quantity: dec("2"),
        delivery: d(2026, 6, 1),
        vendor: Some(s("V-1")),
        purchase: RequisitionPurchase {
            price: Some(dec("1000")),
            currency: None,
            assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("IO-1")) }),
            operation: None,
            text: Some(s("Display panels")),
        },
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    };
    let doc = ok(&mut k, &planning(PlanningRequest::Requisition(Box::new(rq))));
    assert!(doc.lines.is_empty());
    assert_eq!(commitment(&k, &io1()), dec("20000"));
    let conv = OrderRequisitions {
        po: s("PO-B12R"),
        date: d(2026, 5, 26),
        vendor: None,
        items: vec![RequisitionItem { requisition: s("RQ-B12"), quantity: None }],
    };
    ok(&mut k, &planning(PlanningRequest::OrderRequisitions(conv)));
    let line = &k.state.logistics.orders["PO-B12R"].lines[0];
    assert_eq!((line.price, line.material.clone()), (dec("1000"), None));
    assert_eq!(line.account_assignment.as_ref().and_then(|a| a.object.clone()), Some(s("IO-1")));
    assert_eq!(k.state.planning.requisitions["RQ-B12"].ordered, dec("2"));
    assert_eq!(commitment(&k, &io1()), dec("20000"));

    let mut o = k.state.logistics.orders["PO-B12"].clone();
    if let Some(l) = o.lines.iter_mut().find(|l| l.item == 20) {
        l.delivery_completed = true;
    }
    ok(&mut k, &matfx::po_req(o));
    assert_eq!(commitment(&k, &Obj::cc("CC-200")), Decimal::ZERO);
}

/// AST-B11 with commitments: profile B1 gets a mail at 100 % besides its warning at 90 % and
/// error at 110 %; account 606010 is exempt.
/// - Expense of 20,000 on IO-1 (actual) and order PO-B11 of 1 x 50,000 for IO-1 (6 May):
///   assigned 70,000 (70 %), no message.
/// - Order PO-B11A of 2 x 12,000 = 24,000: assigned 94,000 (94 %): warning.
/// - Order PO-B11B of 1 x 17,000: 1,11,000 (111 %): refused, budget 1,00,000.
/// - Expense of 10,000: 1,04,000 (104 %): mail.
/// - Receipt of PO-B11 in full: actual +50,000, commitment -50,000: no check, no message.
/// - Order of 2,00,000 on the exempt account 606010: no check.
/// - Requisition of 1 x 7,000 for IO-1: 1,11,000: refused.
#[test]
fn co_b11_budget_control_counts_commitments() {
    let mut k = kernel();
    if let Some(p) = k.config.controlling.budget_profiles.get_mut("B1") {
        p.tolerances.push(BudgetTolerance { percent: dec("100"), action: BudgetAction::Mail });
        p.exempt.insert(s("606010"));
    }
    release(&mut k, io1(), d(2026, 5, 1));
    let (_, m) = ok_msgs(&mut k, &expense(d(2026, 5, 5), "20000"));
    assert!(m.iter().all(|m| !m.starts_with("B11")), "{m:?}");
    let (_, m) = ok_msgs(&mut k, &matfx::po("PO-B11", d(2026, 5, 6), vec![assigned(10, "600500", Some("IO-1"), None, "1", "50000")]));
    assert!(m.iter().all(|m| !m.starts_with("B11")), "{m:?}");
    let (_, m) = ok_msgs(&mut k, &matfx::po("PO-B11A", d(2026, 5, 7), vec![assigned(10, "600500", Some("IO-1"), None, "2", "12000")]));
    assert!(m.iter().any(|m| m.starts_with("B11 ")), "{m:?}");
    let e =
        controlling_refusal(refused(&mut k, &matfx::po("PO-B11B", d(2026, 5, 8), vec![assigned(10, "600500", Some("IO-1"), None, "1", "17000")])));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: io1(), budget: dec("100000"), assigned: dec("111000") });
    let (_, m) = ok_msgs(&mut k, &expense(d(2026, 5, 9), "10000"));
    assert!(m.iter().any(|m| m.starts_with("B11M ")), "{m:?}");
    let (_, m) = ok_msgs(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-B11", 10, "1")]));
    assert!(m.iter().all(|m| !m.starts_with("B11")), "{m:?}");
    assert_eq!(obj_bal(&k, &io1()), dec("80000"));
    assert_eq!(commitment(&k, &io1()), dec("24000"));
    let (_, m) = ok_msgs(&mut k, &matfx::po("PO-B11X", d(2026, 5, 11), vec![assigned(10, "606010", Some("IO-1"), None, "1", "200000")]));
    assert!(m.iter().all(|m| !m.starts_with("B11")), "{m:?}");
    let rq = ManualRequisition {
        number: s("RQ-B11"),
        date: d(2026, 5, 12),
        material: None,
        plant: s("P1"),
        quantity: dec("1"),
        delivery: d(2026, 6, 1),
        vendor: None,
        purchase: RequisitionPurchase {
            price: Some(dec("7000")),
            currency: None,
            assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("IO-1")) }),
            operation: None,
            text: None,
        },
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    };
    let e = controlling_refusal(refused(&mut k, &planning(PlanningRequest::Requisition(Box::new(rq)))));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: io1(), budget: dec("100000"), assigned: dec("111000") });
}

/// A requisition entered by hand: `qty` x `price` (currency `cur`, none: INR) on account
/// 600500 for `object`, vendor V-1.
fn manual_rq(number: &str, date: Date, delivery: Date, object: &str, qty: &str, price: &str, cur: Option<&str>) -> Request {
    planning(PlanningRequest::Requisition(Box::new(ManualRequisition {
        number: s(number),
        date,
        material: None,
        plant: s("P1"),
        quantity: dec(qty),
        delivery,
        vendor: Some(s("V-1")),
        purchase: RequisitionPurchase {
            price: Some(dec(price)),
            currency: cur.map(s),
            assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s(object)) }),
            operation: None,
            text: Some(s("Site material")),
        },
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    })))
}

fn commitment_in(k: &Kernel, o: &Obj, year: i32) -> Decimal {
    commitment_of(&k.config, &k.state, o, Some(year), &BTreeSet::new())
}

/// AST-B12 commitment date (standard practice): an order line commits in the fiscal year
/// of its delivery date, and budget control by year follows it. IO-1 has a 2026 budget of
/// 1,00,000 (profile B1, annual: warning above 90 %, error above 110 %) and none for 2027.
/// - PO-DD1 of 10 Nov 2026 (year 2026): 1 x 30,000 for IO-1, delivered 10 Apr 2027 (year 2027):
///   refused against the 2027 budget of 0 (assigned 30,000).
/// - With a 2027 budget of 40,000 it passes (75 %): commitment 2027 30,000, 2026 nothing.
/// - PO-DD2 of 10 Nov 2026: 1 x USD 100 delivered 20 Apr 2027 = 8,300 at 83: 2027 38,300
///   (95.75 %): warning.
/// - Receipt of PO-DD2 on 20 Nov 2026: Dr 600500 on IO-1 USD 100 / 8,300 (group USD 100) /
///   Cr GR/IR 270200: actual 8,300 in 2026 (8.3 % of its budget), commitment 2027 back to 30,000.
/// - Requisition RQ-DD (12 Nov 2026, delivery 5 May 2027): 1 x 2,000: 2027 32,000.
/// - `co.commitment_by_order_date` (the earlier behaviour): PO-DD1 commits 30,000 in 2026 and
///   needs no 2027 budget.
#[test]
fn co_b12_commitment_dated_by_delivery_date() {
    let mut k = kernel();
    release(&mut k, io1(), d(2026, 5, 1));
    let line = |item: u32, qty: &str, price: &str, delivery: Date| OrderLine {
        delivery_date: Some(delivery),
        ..assigned(item, "600500", Some("IO-1"), None, qty, price)
    };
    let dd1 = matfx::po("PO-DD1", d(2026, 11, 10), vec![line(10, "1", "30000", d(2027, 4, 10))]);
    let e = controlling_refusal(refused(&mut k, &dd1));
    assert_eq!(e, ControllingRejection::BudgetExceeded { object: io1(), budget: Decimal::ZERO, assigned: dec("30000") });
    if let Some(o) = k.config.controlling.orders.get_mut("IO-1") {
        o.budget.annual.insert(2027, dec("40000"));
    }
    let (_, m) = ok_msgs(&mut k, &dd1);
    assert!(m.iter().all(|m| !m.starts_with("B11")), "{m:?}");
    assert_eq!((commitment_in(&k, &io1(), 2026), commitment_in(&k, &io1(), 2027)), (Decimal::ZERO, dec("30000")));

    let usd = matfx::order("PO-DD2", "V-1", "USD", d(2026, 11, 10), vec![line(10, "1", "100", d(2027, 4, 20))]);
    let (_, m) = ok_msgs(&mut k, &matfx::po_req(usd));
    assert!(m.iter().any(|m| m.starts_with("B11 ")), "{m:?}");
    assert_eq!(commitment_in(&k, &io1(), 2027), dec("38300"));
    let gr = ok(&mut k, &matfx::gr(d(2026, 11, 20), vec![matfx::rl("PO-DD2", 10, "1")]));
    assert_eq!(ledger(&gr), vec![ln("270200", "-100", "-8300", "-100"), ln("600500", "100", "8300", "100")]);
    assert_eq!(obj_bal(&k, &io1()), dec("8300"));
    assert_eq!((commitment_in(&k, &io1(), 2026), commitment_in(&k, &io1(), 2027)), (Decimal::ZERO, dec("30000")));

    ok(&mut k, &manual_rq("RQ-DD", d(2026, 11, 12), d(2027, 5, 5), "IO-1", "1", "2000", None));
    assert_eq!((commitment_in(&k, &io1(), 2026), commitment_in(&k, &io1(), 2027)), (Decimal::ZERO, dec("32000")));

    let mut k = kernel();
    k.config.controlling.commitment_by_order_date = true;
    release(&mut k, io1(), d(2026, 5, 1));
    ok(&mut k, &dd1);
    assert_eq!((commitment_in(&k, &io1(), 2026), commitment_in(&k, &io1(), 2027)), (dec("30000"), Decimal::ZERO));
}

/// PROJ-080 with requisitions of planning: PM7 has an overall budget of 1,00,000 (profile AV:
/// requisition mail above 80 %, warning above 90 %, error above 100 %).
/// - RQ-W1 (5 May, delivery 20 May): 3 x 20,000 on 600500 for PM7.2: commitment 60,000.
/// - RQ-W2 of 2 x 25,000 for PM7.3 is refused (1,10,000); 1 x 25,000 passes with the mail
///   (85,000, 85 %).
/// - Two of RQ-W1 become PO-W1 (6 May) at 20,000 for V-1: the order line on PM7.2 commits
///   40,000, the requisition keeps 1 x 20,000: PM7.2 still 60,000, PM7 85,000.
/// - Receipt of the 2 (8 May): Dr 600500 on PM7.2 40,000 (USD 481.93 at 83) / Cr GR/IR 270200:
///   PM7.2 commits 20,000 and carries 40,000 actual.
/// - RQ-W3 (10 May): 1 x USD 100 for PM7.3 = 8,300 at 83: PM7.3 33,300.
#[test]
fn projects_080_planning_requisitions_on_wbs_elements() {
    use ledger_kernel::projects::commit::{commitment_of as wbs_commitment, open_commitment};
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(ledger_kernel::projects::BudgetKind::Original, d(2026, 4, 2), &[("PM7", None, "100000")]));
    let (may5, may20) = (d(2026, 5, 5), d(2026, 5, 20));
    ok(&mut k, &manual_rq("RQ-W1", may5, may20, "PM7.2", "3", "20000", None));
    assert_eq!(wbs_commitment(&k.config, &k.state, "PM7.2", None), dec("60000"));
    let e = projects_refusal(refused(&mut k, &manual_rq("RQ-W2", may5, may20, "PM7.3", "2", "25000", None)));
    assert_eq!(
        e,
        ledger_kernel::projects::ProjectsRejection::BudgetExceeded { element: s("PM7"), year: None, budget: dec("100000"), assigned: dec("110000") }
    );
    let (_, m) = ok_msgs(&mut k, &manual_rq("RQ-W2", may5, may20, "PM7.3", "1", "25000", None));
    assert!(m.iter().any(|m| m.starts_with("PROJ-050M ")), "{m:?}");
    assert_eq!(open_commitment(&k.config, &k.state, "PM7"), dec("85000"));

    let conv = OrderRequisitions {
        po: s("PO-W1"),
        date: d(2026, 5, 6),
        vendor: None,
        items: vec![RequisitionItem { requisition: s("RQ-W1"), quantity: Some(dec("2")) }],
    };
    ok(&mut k, &planning(PlanningRequest::OrderRequisitions(conv)));
    let line = &k.state.logistics.orders["PO-W1"].lines[0];
    assert_eq!((line.quantity, line.price), (dec("2"), dec("20000")));
    assert_eq!(line.account_assignment.as_ref().and_then(|a| a.object.clone()), Some(s("PM7.2")));
    assert_eq!(k.state.planning.requisitions["RQ-W1"].open(), dec("1"));
    assert_eq!(wbs_commitment(&k.config, &k.state, "PM7.2", None), dec("60000"));
    assert_eq!(open_commitment(&k.config, &k.state, "PM7"), dec("85000"));

    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 8), vec![matfx::rl("PO-W1", 10, "2")]));
    assert_eq!(ledger(&gr), vec![ln("270200", "-40000", "-40000", "-481.93"), ln("600500", "40000", "40000", "481.93")]);
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("40000"));
    assert_eq!(wbs_commitment(&k.config, &k.state, "PM7.2", None), dec("20000"));

    ok(&mut k, &manual_rq("RQ-W3", d(2026, 5, 10), may20, "PM7.3", "1", "100", Some("USD")));
    assert_eq!(wbs_commitment(&k.config, &k.state, "PM7.3", None), dec("33300"));
    assert_eq!(wbs_commitment(&k.config, &k.state, "PM7.3", Some(2026)), dec("33300"));
}

/// PROJ-084 with requisitions of planning: RQ-CF (10 January 2027, delivery 15 February 2027)
/// for 2 x 15,000 on 600500 for PM7.2 commits 30,000 in fiscal year 2026. The carry-forward of
/// PM7 from 2026 on 1 April 2027 moves it to 2027 (2026: 0, 2027: 30,000), together with the
/// project's own requisition PR-CF (10,000, 20 January 2027). Raising RQ-CF to 3 pieces (10
/// April 2027) adds 15,000 in 2027, the year it was carried to: 2027 commits 55,000. The
/// carry-forward has no ledger lines (a commitment is not posted).
#[test]
fn projects_084_carry_forward_moves_planning_requisitions() {
    use ledger_kernel::projects::commit::commitment_of as wbs_commitment;
    use ledger_kernel::projects::funds::CommitmentCarryForward;
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    let (jan, feb) = (d(2027, 1, 10), d(2027, 2, 15));
    ok(&mut k, &manual_rq("RQ-CF", jan, feb, "PM7.2", "2", "15000", None));
    ok(
        &mut k,
        &proj_req(ledger_kernel::projects::ProjectsRequest::Requisition(ledger_kernel::projects::commit::Requisition {
            number: s("PR-CF"),
            date: d(2027, 1, 20),
            element: s("PM7.2"),
            amount: dec("10000"),
            network: None,
            delivery: None,
        })),
    );
    let years = |k: &Kernel| (wbs_commitment(&k.config, &k.state, "PM7.2", Some(2026)), wbs_commitment(&k.config, &k.state, "PM7.2", Some(2027)));
    assert_eq!(years(&k), (dec("40000"), Decimal::ZERO));
    let cf = ok(
        &mut k,
        &proj_req(ledger_kernel::projects::ProjectsRequest::CarryForward(CommitmentCarryForward {
            project: s("PM7"),
            date: d(2027, 4, 1),
            from_year: 2026,
        })),
    );
    assert!(cf.lines.is_empty());
    assert_eq!(years(&k), (Decimal::ZERO, dec("40000")));
    assert_eq!(k.state.projects.carried_requisitions.get("RQ-CF"), Some(&d(2027, 4, 1)));
    assert!(k.state.projects.carried_requisitions.keys().all(|n| n == "RQ-CF"));
    ok(&mut k, &manual_rq("RQ-CF", d(2027, 4, 10), feb, "PM7.2", "3", "15000", None));
    assert_eq!(years(&k), (Decimal::ZERO, dec("55000")));
}
