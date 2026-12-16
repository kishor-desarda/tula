//! Project runs and checks (the project system spec, part 2): project interest (section L), the
//! settlement of a whole project in one run with header-assigned networks as cost objects
//! (sections G, M), cancellation of a resource-related billing (section K) and the
//! reconciliation of project values with the ledger (section O).

mod projects_common;
use projects_common::*;
use projects_common::{ctrlfx, sdfx};

use ledger_kernel::controlling::*;
use ledger_kernel::gl::model::{Entry, GlRequest};
use ledger_kernel::projects::network::network_costs;
use ledger_kernel::projects::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn profile(summarised: bool) -> InterestProfile {
    InterestProfile {
        element: s("945000"),
        cost_center: s("CC-OH"),
        debit_rate: dec("10"),
        credit_rate: dec("6"),
        threshold: dec("100"),
        summarised,
        relevant: Default::default(),
        down_payment_accounts: Default::default(),
        value_date: InterestDate::Posting,
        compound: false,
        year_days: 365,
        min_days: 0,
    }
}

fn interest_kernel(p: InterestProfile) -> Kernel {
    let mut c = cfg();
    c.controlling.cost_elements.insert(s("945000"), CostElement { name: s("Project interest (calculated)"), category: ElementCategory::Overhead });
    c.projects.interest.insert(s("PM7"), p);
    Kernel::new(c)
}

fn interest_run(from: Date, to: Date) -> Request {
    proj_req(ProjectsRequest::Interest(InterestRun { project: s("PM7"), from, to }))
}

/// PROJ-076: interest per element on the cost balance, 10 % a year on a debit balance. June
/// (30 days): PM7.2 carries 3,65,000 from May: 3,65,000 x 10 % x 30/365 = 3,000.00; PM7.3
/// gets 7,30,000 on 16 June: 15 days, 7,30,000 x 10 % x 15/365 = 3,000.00; PM7.1 with 1,000
/// would get 8.22, below the threshold of 100: not posted. Cost accounting only: Dr the elements
/// with the interest element, Cr the financing cost centre; no ledger lines. Runs follow each
/// other; the latest is reversed first.
#[test]
fn projects_076_project_interest_per_element() {
    let mut k = interest_kernel(profile(false));
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &cost(d(2026, 5, 1), "600500", "365000", "PM7.2"));
    ok(&mut k, &cost(d(2026, 5, 1), "600500", "1000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 6, 16), "600500", "730000", "PM7.3"));
    let run = ok(&mut k, &interest_run(d(2026, 6, 1), d(2026, 6, 30)));
    assert!(run.lines.is_empty());
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&[("600500", "365000"), ("945000", "3000")]));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.3")), amounts(&[("600500", "730000"), ("945000", "3000")]));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("600500", "1000")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-6000"));
    // The same period again is refused.
    assert!(matches!(projects_refusal(refused(&mut k, &interest_run(d(2026, 6, 15), d(2026, 7, 31)))), ProjectsRejection::Invalid(_)));
    // July (31 days, not compound): PM7.2 3,65,000 x 10 % x 31/365 = 3,100.00; PM7.3 7,30,000
    // x 10 % x 31/365 = 6,200.00; PM7.1 8.49 stays below the threshold.
    let july = ok(&mut k, &interest_run(d(2026, 7, 1), d(2026, 7, 31)));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("-15300"));
    assert!(format!("{:?}", refused(&mut k, &reverse(&run.number, d(2026, 7, 31)))).contains("latest"));
    ok(&mut k, &reverse(&july.number, d(2026, 7, 31)));
    ok(&mut k, &reverse(&run.number, d(2026, 7, 31)));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), Decimal::ZERO);
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&[("600500", "365000")]));
}

/// PROJ-077: summarised on the project, the invoice date as value date, customer down payments
/// in the balance and compound interest. A supplier invoice of 7,30,000 dated 1 June is posted
/// on 20 June; the customer's advance of 10,95,000 is received on 1 June with PM7. June: balance
/// 7,30,000 - 10,95,000 = -3,65,000 for 30 days at the credit rate of 6 %: -1,800.00 (credit
/// interest lowers the project cost). July, compound: (-3,65,000 - 1,800) x 6 % x 31/365 =
/// -1,869.17.
#[test]
fn projects_077_interest_on_down_payments_by_invoice_date() {
    let mut p = profile(true);
    p.down_payment_accounts = [s("230530")].into_iter().collect();
    p.value_date = InterestDate::Document;
    p.compound = true;
    let mut k = interest_kernel(p);
    start(&mut k, "PM7", d(2026, 5, 1));
    let Request::Journal(j) = cost(d(2026, 6, 20), "600500", "730000", "PM7.2") else { panic!("not a journal") };
    let e = Entry { document_date: Some(d(2026, 6, 1)), ..Entry::new(j) };
    ok(&mut k, &Request::Gl(GlRequest::Entry(e)));
    ok(&mut k, &ctrlfx::journal(d(2026, 6, 1), vec![ctrlfx::l("111400", "1095000"), ctrlfx::l("230530", "-1095000").wbs("PM7")]));
    ok(&mut k, &interest_run(d(2026, 6, 1), d(2026, 6, 30)));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7")), amounts(&[("945000", "-1800")]));
    assert_eq!(obj_bal(&k, &Obj::cc("CC-OH")), dec("1800"));
    ok(&mut k, &interest_run(d(2026, 7, 1), d(2026, 7, 31)));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7")), amounts(&[("945000", "-3669.17")]));
    // Elements below carry no interest of their own when summarised.
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&[("600500", "730000")]));
}

/// PROJ-076 finance view: a value bears interest from the day it was paid. On 1 June a supplier
/// invoice of 3,65,000 on PM7.2 (paid 16 June), an unpaid one of 1,00,000 on PM7.1 and a cash
/// cost of 73,000 on PM7.3. June at 10 %: PM7.2 3,65,000 x 10 % x 15/365 = 1,500.00; PM7.3
/// 73,000 x 10 % x 30/365 = 600.00; PM7.1 nothing (not paid). With a minimum runtime of 20
/// days, PM7.2 (15 days in June) bears nothing in June; PM7.3 600.00 as before. July (31 days):
/// PM7.2 3,65,000 x 10 % x 31/365 = 3,100.00, and with the minimum runtime also the 15 June
/// days it missed (1,500.00), so both settings reach 4,600.00 by the end of July; PM7.3
/// 73,000 x 10 % x 31/365 = 620.00, 1,220.00 in all.
#[test]
fn projects_076_finance_view_by_payment_dates_and_minimum_runtime() {
    for (min_days, pm72) in [(0, Some("1500")), (20, None)] {
        let mut p = profile(false);
        p.value_date = InterestDate::Payment;
        p.min_days = min_days;
        let mut k = interest_kernel(p);
        start(&mut k, "PM7", d(2026, 5, 1));
        let invoice = |amount: &str, w: &str| {
            let neg = format!("-{amount}");
            ctrlfx::journal(d(2026, 6, 1), vec![ctrlfx::l("600500", amount).wbs(w), ctrlfx::l("220900", &neg).partner("V-1")])
        };
        let inv = ok(&mut k, &invoice("365000", "PM7.2"));
        ok(&mut k, &invoice("100000", "PM7.1"));
        ok(&mut k, &cost(d(2026, 6, 1), "600500", "73000", "PM7.3"));
        let line = inv.lines.iter().find(|l| l.account == "220900").map(|l| l.no).unwrap_or_default();
        ok(
            &mut k,
            &Request::Clearing(Clearing {
                date: d(2026, 6, 16),
                doc_type: s("PY"),
                currency: s("INR"),
                account: s("220900"),
                partner: Some(s("V-1")),
                items: vec![ItemRef { document: inv.number.clone(), line }],
                bank: Some((s("111400"), dec("365000"))),
                mode: Default::default(),
                user_group: None,
                reason: None,
                text: String::new(),
                reference: None,
                assignment: None,
                discount_override: vec![],
                payment_run: false,
            }),
        );
        ok(&mut k, &interest_run(d(2026, 6, 1), d(2026, 6, 30)));
        let want72: Vec<(&str, &str)> = match pm72 {
            Some(i) => vec![("600500", "365000"), ("945000", i)],
            None => vec![("600500", "365000")],
        };
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&want72));
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.3")), amounts(&[("600500", "73000"), ("945000", "600")]));
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("600500", "100000")]));
        ok(&mut k, &interest_run(d(2026, 7, 1), d(2026, 7, 31)));
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")), amounts(&[("600500", "365000"), ("945000", "4600")]));
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.3")), amounts(&[("600500", "73000"), ("945000", "1220")]));
        assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("600500", "100000")]));
    }
}

// ---------------------------------------------------------------- networks and settlement

fn network_kernel() -> Kernel {
    let mut c = cfg();
    let mut n2 = ctrlfx::order_master("Network N2: erection", ledger_kernel::controlling::OrderKind::Overhead);
    n2.costing_sheet = Some(s("CS1"));
    c.controlling.orders.insert(s("N2"), n2);
    c.projects.networks.insert(
        s("N2"),
        Network {
            description: s("MNT-7 erection (header-assigned)"),
            element: s("PM7.3"),
            activities: [
                (
                    s("A10"),
                    Activity {
                        description: s("Erection crew"),
                        kind: ActivityKind::Internal { cost_center: s("CC-PROD"), activity_type: s("LAB"), planned_hours: dec("50") },
                        element: None,
                    },
                ),
                (s("A20"), Activity { description: s("Site costs"), kind: ActivityKind::General { planned_cost: dec("40000") }, element: None }),
            ]
            .into_iter()
            .collect(),
            milestones: Default::default(),
            header_assigned: true,
        },
    );
    let rule = |w: &str| vec![ctrlfx::pct(Receiver::Wbs(s(w)), "100")];
    if let Some(m) = c.controlling.projects.get_mut("PM7.2") {
        m.settlement = rule("PM7");
    }
    if let Some(m) = c.controlling.projects.get_mut("PM7.3") {
        m.settlement = rule("PM7");
    }
    if let Some(m) = c.controlling.projects.get_mut("PM7") {
        m.settlement = vec![ctrlfx::pct(Receiver::Account(s("255700")), "100")];
    }
    Kernel::new(c)
}

fn project_settlement(date: Date) -> Request {
    proj_req(ProjectsRequest::Settle(ProjectSettlement { project: s("PM7"), date, full: false }))
}

/// PROJ-056, PROJ-061, PROJ-065, PROJ-066, PROJ-038 (network costing): the header-assigned network N2 is
/// a cost object of its own, released with its element PM7.3. Confirmation of 20 h at 600 =
/// 12,000; direct postings of components 30,000 and site costs 8,000; overhead 10 % of the
/// component cost = 3,000: the network carries 53,000 against a plan of 50 h x 600 + 40,000 =
/// 70,000; nothing reaches PM7.3 until the network is settled.
#[test]
fn projects_056_061_065_header_assigned_network() {
    let mut k = network_kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    assert_eq!(k.state.controlling.status_of(&Obj::order("N2")).status, Status::Released);
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Confirm(ActivityConfirmation {
            date: d(2026, 5, 5),
            network: s("N2"),
            activity: s("A10"),
            hours: dec("20"),
            final_confirmation: false,
        })),
    );
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 6), vec![ctrlfx::l("510900", "30000").order("N2"), ctrlfx::l("111400", "-30000")]));
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 7), vec![ctrlfx::l("600500", "8000").order("N2"), ctrlfx::l("111400", "-8000")]));
    ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: Obj::order("N2"), date: d(2026, 5, 31) })));
    assert_eq!(
        ctrlfx::obj_values(&k, &Obj::order("N2")),
        amounts(&[("510900", "30000"), ("600500", "8000"), ("941000", "3000"), ("943000", "12000")])
    );
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), Decimal::ZERO);
    let c = network_costs(&k.config, &k.state, "N2", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((c.plan, c.actual, c.settled), (dec("70000"), dec("53000"), Decimal::ZERO));
}

/// PROJ-115, PROJ-066, PROJ-129: one run settles the project for May in dependency order: network
/// N2 (53,000, default rule) to PM7.3; PM7.2 (1,00,000) and PM7.3 (20,000 + 53,000) to PM7;
/// PM7 (1,73,000) to the ledger: Dr 255700 1,73,000 / Cr settlement 1,73,000. PM7.1 has a
/// balance of 5,000 and no rule: it is left and reported. Project values reconcile with the
/// ledger per element; the run is reversed as a whole.
#[test]
fn projects_066_115_129_project_settlement_run() {
    let mut k = network_kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Confirm(ActivityConfirmation {
            date: d(2026, 5, 5),
            network: s("N2"),
            activity: s("A10"),
            hours: dec("20"),
            final_confirmation: false,
        })),
    );
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 6), vec![ctrlfx::l("510900", "30000").order("N2"), ctrlfx::l("111400", "-30000")]));
    ok(&mut k, &ctrlfx::journal(d(2026, 5, 7), vec![ctrlfx::l("600500", "8000").order("N2"), ctrlfx::l("111400", "-8000")]));
    ok(&mut k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: Obj::order("N2"), date: d(2026, 5, 31) })));
    ok(&mut k, &cost(d(2026, 5, 10), "600500", "100000", "PM7.2"));
    ok(&mut k, &cost(d(2026, 5, 11), "600500", "20000", "PM7.3"));
    ok(&mut k, &cost(d(2026, 5, 12), "600500", "5000", "PM7.1"));
    let order: Vec<Obj> = ledger_kernel::projects::settle::sequence(&k.config, "PM7");
    assert_eq!(order, vec![Obj::order("N2"), wbs_obj("PM7.1"), wbs_obj("PM7.2"), wbs_obj("PM7.3"), wbs_obj("PM7")]);
    let (run, msgs) = ok_msgs(&mut k, &project_settlement(d(2026, 5, 31)));
    assert!(msgs.iter().any(|m| m.contains("PROJ-115") && m.contains("PM7.1")), "{msgs:?}");
    assert_eq!(by_account(&run), amounts(&[("255700", "173000"), ("736600", "-173000")]));
    let settled: Vec<Obj> = run
        .controlling
        .as_deref()
        .map(|r| r.events.iter().filter_map(|e| if let ControllingEvent::Settled { object, .. } = e { Some(object.clone()) } else { None }).collect())
        .unwrap_or_default();
    assert_eq!(settled, vec![Obj::order("N2"), wbs_obj("PM7.2"), wbs_obj("PM7.3"), wbs_obj("PM7")]);
    for o in [Obj::order("N2"), wbs_obj("PM7.2"), wbs_obj("PM7.3"), wbs_obj("PM7")] {
        assert_eq!(obj_bal(&k, &o), Decimal::ZERO, "{o:?}");
    }
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.1")), dec("5000"));
    let c = network_costs(&k.config, &k.state, "N2", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((c.actual, c.settled), (dec("53000"), dec("53000")));
    // PROJ-129: per element, values from ledger lines equal the ledger lines with the element.
    let rows = ledger_kernel::projects::report::reconcile(&k.config, &k.state, "PM7");
    let row = |w: &str| rows.iter().find(|r| r.element == w).cloned().unwrap_or_else(|| panic!("no row {w}"));
    assert_eq!((row("PM7").project, row("PM7").ledger, row("PM7").cost_only), (dec("-173000"), dec("-173000"), dec("173000")));
    assert_eq!((row("PM7.2").project, row("PM7.2").ledger, row("PM7.2").cost_only), (dec("100000"), dec("100000"), dec("-100000")));
    assert_eq!((row("PM7.3").project, row("PM7.3").cost_only), (dec("20000"), dec("-20000")));
    assert!(rows.iter().all(|r| r.difference().is_zero()));
    assert_eq!(bal(&k, "255700"), dec("173000"));
    // Nothing left to settle in the period but PM7.1 (no rule).
    assert!(matches!(projects_refusal(refused(&mut k, &project_settlement(d(2026, 5, 31)))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &reverse(&run.number, d(2026, 5, 31)));
    assert_eq!(obj_bal(&k, &Obj::order("N2")), dec("53000"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), dec("20000"));
    assert_eq!(bal(&k, "255700"), Decimal::ZERO);
    let again = ok(&mut k, &project_settlement(d(2026, 5, 31)));
    assert_eq!(by_account(&again), amounts(&[("255700", "173000"), ("736600", "-173000")]));
}

// ---------------------------------------------------------------- resource-related billing

/// PROJ-109: a resource-related billing of 6,000 hours (billed 7,200 with 20 % markup) and
/// 30,000 expenses, with 2,000 expenses rejected, is invoiced. The request cannot be cancelled
/// while billed; once the invoice is cancelled the request is cancelled: 6,000, 30,000 and the
/// rejected 2,000 are open again, the old request can no longer be billed, and a new run bills
/// the costs again.
#[test]
fn projects_109_cancel_resource_related_billing() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 5, 1));
    ok(
        &mut k,
        &ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
            date: d(2026, 5, 5),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: wbs_obj("SRV.1"),
            quantity: dec("10"),
        })),
    );
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "32000", "SRV.1"));
    let rrb_req = |reject: &[(&str, &str)]| {
        proj_req(ProjectsRequest::ResourceBilling(Box::new(ResourceBilling {
            date: d(2026, 5, 31),
            element: s("SRV"),
            profile: s("RRB"),
            sold_to: s("C-4"),
            upto: d(2026, 5, 31),
            reject: reject.iter().map(|(a, v)| (s(a), dec(v))).collect(),
            postpone: Default::default(),
        })))
    };
    let open = |k: &Kernel, src: &str| ledger_kernel::projects::rrb::open(&k.config, &k.state, "SRV", src, d(2026, 5, 31));
    let req = ok(&mut k, &rrb_req(&[("600500", "2000")]));
    assert_eq!((open(&k, "943000"), open(&k, "600500")), (Decimal::ZERO, Decimal::ZERO));
    let cancel = |n: &str| proj_req(ProjectsRequest::CancelResourceBilling(CancelResourceBilling { request: s(n), date: d(2026, 6, 5) }));
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 1), vec![Source::Order(req.number.clone())])));
    assert_eq!(by_account(&inv).get("865000").copied(), Some(dec("-37200")));
    assert!(matches!(projects_refusal(refused(&mut k, &cancel(&req.number))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &sdfx::cancel_req("S1", d(2026, 6, 5), &inv));
    ok(&mut k, &cancel(&req.number));
    assert_eq!((open(&k, "943000"), open(&k, "600500")), (dec("6000"), dec("32000")));
    assert!(matches!(projects_refusal(refused(&mut k, &cancel(&req.number))), ProjectsRejection::Invalid(_)));
    let e = refused(&mut k, &bill_req(billing("INV", d(2026, 6, 6), vec![Source::Order(req.number.clone())])));
    assert_eq!(projects_refusal(e), ProjectsRejection::Invalid("the resource-related billing request is cancelled"));
    // A new run bills the costs again (this time without rejection).
    let req2 = ok(&mut k, &rrb_req(&[]));
    let Some(SalesRecord::Order(o)) = req2.sales.as_deref() else { panic!("no billing request") };
    let prices: Vec<Decimal> = o.order.items.iter().map(|i| i.manual.first().map(|m| m.rate).unwrap_or_default()).collect();
    assert_eq!(prices, vec![dec("7200"), dec("32000")]);
}
