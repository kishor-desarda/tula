//! Procurement and material components of project activities (the project system spec PROJ-059,
//! PROJ-060, PROJ-063) and the project variant of the invoicing plan (MAT-132).
//!
//! Network N2 on PM7.3 (erection and commissioning): 0010 machining of the rolls by a
//! subcontractor (external, 10 pieces at 8,300 INR), 0020 erection service (external, 5 days at
//! 16,600 INR), 0030 material for erection (general costs, nothing planned of its own) with the
//! components steel plate M-100 (stock item, 4 pieces at the moving price) and anchor bolts
//! M-NS (non-stock item, 2 sets at 4,150 INR).
//!
//! Rates: 1 USD = 83 INR (April to November 2026); the group currency is USD. Orders in USD
//! post in USD (document), INR (company) and USD (group); INR documents translate to USD at 83.

mod projects_common;
use ledger_kernel::logistics::*;
use ledger_kernel::projects::actproc::{activity_values, ActivityValues};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;

fn kernel_n2() -> Kernel {
    let mut c = cfg();
    c.movement_types.insert(
        s("GI_PROJ"),
        MovementType {
            description: s("Issue to project"),
            kind: MovementKind::Issue,
            modifier: Some(s("CONS")),
            reason_required: false,
            account_override_allowed: false,
            cost_center_required: false,
        },
    );
    let activity = |d: &str, kind: ActivityKind| Activity { description: s(d), kind, element: None };
    c.projects.networks.insert(
        s("N2"),
        Network {
            description: s("MNT-7 erection"),
            element: s("PM7.3"),
            activities: [
                (s("A10"), activity("Machining of rolls", ActivityKind::External { quantity: dec("10"), price: dec("8300") })),
                (s("A20"), activity("Erection service", ActivityKind::External { quantity: dec("5"), price: dec("16600") })),
                (s("A30"), activity("Erection material", ActivityKind::General { planned_cost: Decimal::ZERO })),
            ]
            .into_iter()
            .collect(),
            milestones: Default::default(),
            header_assigned: false,
        },
    );
    // N3: header-assigned network on PM7.3 (a cost object of its own): subcontracted painting,
    // 2 pieces at 8,300 INR.
    c.controlling.orders.insert(s("N3"), ctrlfx::order_master("Network N3: painting", ledger_kernel::controlling::OrderKind::Overhead));
    c.projects.networks.insert(
        s("N3"),
        Network {
            description: s("MNT-7 painting (header-assigned)"),
            element: s("PM7.3"),
            activities: [(s("A10"), activity("Painting", ActivityKind::External { quantity: dec("2"), price: dec("8300") }))].into_iter().collect(),
            milestones: Default::default(),
            header_assigned: true,
        },
    );
    c.projects.components.insert(
        s("N2"),
        vec![
            ledger_kernel::projects::network::Component { activity: s("A30"), material: s("M-100"), plant: s("P1"), quantity: dec("4"), price: None },
            ledger_kernel::projects::network::Component {
                activity: s("A30"),
                material: s("M-NS"),
                plant: s("P1"),
                quantity: dec("2"),
                price: Some(dec("4150")),
            },
        ],
    );
    let mut k = Kernel::new(c);
    // 10 plates at 830 INR = 8,300 INR = 100 USD.
    projects_common::matfx::initial(&mut k, d(2026, 5, 1), "M-100", "10", "8300");
    start(&mut k, "PM7", d(2026, 5, 1));
    k
}

/// (role, account, document amount, INR, USD) per line, sorted.
fn rows3(doc: &Document) -> Vec<(LineRole, String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn want(x: &[(LineRole, &str, &str, &str, &str)]) -> Vec<(LineRole, String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = x.iter().map(|(r, a, dc, l, g)| (*r, s(a), dec(dc), dec(l), dec(g))).collect();
    v.sort();
    v
}

/// (account, document amount, INR, USD) per line, sorted by account.
fn rows4(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn wbs_of(doc: &Document, account: &str) -> Option<String> {
    doc.lines.iter().find(|l| l.account == account).and_then(|l| l.controlling.as_ref()).and_then(|c| c.wbs.clone())
}

fn act_req(number: &str, activity: &str, material: Option<&str>, qty: Option<&str>) -> Request {
    proj_req(ProjectsRequest::ActivityRequisition(ActivityRequisition {
        number: s(number),
        date: d(2026, 5, 4),
        network: s("N2"),
        activity: s(activity),
        material: material.map(s),
        quantity: qty.map(dec),
    }))
}

/// Order line on PM7.3 (account 600500), no material.
fn line(qty: &str, price: &str) -> OrderLine {
    OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("PM7.3")) }),
        ..matfx::ol(10, "", qty, price)
    }
}

fn from_req(requisition: &str, po: &str, cur: &str, l: OrderLine) -> Request {
    proj_req(ProjectsRequest::OrderFromRequisition(Box::new(OrderFromRequisition {
        requisition: s(requisition),
        order: matfx::order(po, "V-1", cur, d(2026, 5, 5), vec![l]),
        close: false,
    })))
}

fn values(k: &Kernel, activity: &str) -> ActivityValues {
    activity_values(&k.config, &k.state, "N2", activity, 2026).unwrap_or_else(|e| panic!("{e:?}"))
}

fn vals(plan: &str, commitment: &str, actual: &str) -> ActivityValues {
    ActivityValues { plan: dec(plan), commitment: dec(commitment), actual: dec(actual) }
}

fn commitment(k: &Kernel, w: &str) -> Decimal {
    ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, w, None)
}

/// PROJ-059: external processing activity 0010 (10 x 8,300 = 83,000 INR planned).
/// - The requisition from the activity commits 83,000 INR on PM7.3 (no ledger line).
/// - The purchase order from it: 10 x 100 USD = 1,000 USD = 83,000 INR at 83; the requisition
///   is closed by what the order commits, the order line belongs to the activity.
/// - Receipt of 4: Dr 600500 on PM7.3 / Cr GR/IR 270200, 400 USD / 33,200 INR / 400 USD; the
///   commitment drops to 6 x 100 = 600 USD = 49,800 INR.
/// - Invoice of the 4 for 404 USD: GR/IR cleared 400 / 33,200 / 400; the price difference of
///   4 USD (332 INR, 4 USD) is cost of the activity on PM7.3; vendor -404 / -33,532 / -404.
///   Activity: plan 83,000, commitment 49,800, actual 33,200 + 332 = 33,532.
/// - A header-assigned network (N3) is charged itself: see the last part of the test.
#[test]
fn projects_059_external_processing_activity() {
    let mut k = kernel_n2();
    let r = ok(&mut k, &act_req("PR-10", "A10", None, None));
    assert!(r.lines.is_empty());
    assert_eq!(commitment(&k, "PM7.3"), dec("83000"));
    assert_eq!(values(&k, "A10"), vals("83000", "83000", "0"));
    // Only external activities and components are procured; numbers are used once.
    let e = projects_refusal(refused(&mut k, &act_req("PR-11", "A30", None, None)));
    assert!(matches!(e, ProjectsRejection::Invalid(_)), "{e:?}");
    let e = projects_refusal(refused(&mut k, &act_req("PR-10", "A10", None, Some("1"))));
    assert!(matches!(e, ProjectsRejection::Requisition(_)), "{e:?}");

    ok(&mut k, &from_req("PR-10", "PO-10", "USD", line("10", "100")));
    assert_eq!(k.state.projects.requisitions["PR-10"].open, Decimal::ZERO);
    assert_eq!(commitment(&k, "PM7.3"), dec("83000"));
    assert_eq!(values(&k, "A10"), vals("83000", "83000", "0"));

    let g = ok(&mut k, &matfx::gr(d(2026, 6, 10), vec![matfx::rl("PO-10", 10, "4")]));
    assert_eq!(
        rows3(&g),
        want(&[(LineRole::AccountAssignment, "600500", "400", "33200", "400"), (LineRole::GrIr, "270200", "-400", "-33200", "-400")])
    );
    assert_eq!(wbs_of(&g, "600500"), Some(s("PM7.3")));
    assert_eq!(commitment(&k, "PM7.3"), dec("49800"));
    assert_eq!(values(&k, "A10"), vals("83000", "49800", "33200"));

    let i = ok(&mut k, &matfx::iv_req(matfx::invoice(d(2026, 6, 20), "V-1", "USD", vec![matfx::il("PO-10", 10, "4", "404")])));
    assert_eq!(
        rows3(&i),
        want(&[
            (LineRole::GrIr, "270200", "400", "33200", "400"),
            (LineRole::AccountAssignment, "600500", "4", "332", "4"),
            (LineRole::Vendor, "220900", "-404", "-33532", "-404"),
        ])
    );
    assert_eq!(wbs_of(&i, "600500"), Some(s("PM7.3")));
    assert_eq!(values(&k, "A10"), vals("83000", "49800", "33532"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), dec("33532"));

    // Header-assigned network N3: the requisition (2 x 8,300 = 16,600) commits on PM7.3; the
    // order line names the network; its receipt charges the network: Dr 600500 on order N3 /
    // Cr GR/IR, 16,600 INR / 200 USD; nothing more on PM7.3.
    ok(
        &mut k,
        &proj_req(ProjectsRequest::ActivityRequisition(ActivityRequisition {
            number: s("PR-50"),
            date: d(2026, 5, 4),
            network: s("N3"),
            activity: s("A10"),
            material: None,
            quantity: None,
        })),
    );
    assert_eq!(commitment(&k, "PM7.3"), dec("66400"));
    let mut l3 = line("2", "8300");
    l3.account_assignment = Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("N3")) });
    ok(&mut k, &from_req("PR-50", "PO-50", "INR", l3));
    assert_eq!(commitment(&k, "PM7.3"), dec("66400"));
    let g = ok(&mut k, &matfx::gr(d(2026, 6, 21), vec![matfx::rl("PO-50", 10, "2")]));
    assert_eq!(
        rows3(&g),
        want(&[(LineRole::AccountAssignment, "600500", "16600", "16600", "200"), (LineRole::GrIr, "270200", "-16600", "-16600", "-200")])
    );
    assert_eq!(g.lines.iter().find(|l| l.account == "600500").and_then(|l| l.controlling.as_ref()).and_then(|c| c.order.clone()), Some(s("N3")));
    assert_eq!(obj_bal(&k, &ledger_kernel::controlling::Obj::order("N3")), dec("16600"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.3")), dec("33532"));
    assert_eq!(commitment(&k, "PM7.3"), dec("49800"));
    let n3 = activity_values(&k.config, &k.state, "N3", "A10", 2026).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(n3, vals("16600", "0", "16600"));
}

fn sheet(number: &str, qty: &str, accepted: bool, date: Date) -> Request {
    proj_req(ProjectsRequest::ServiceEntry(ServiceEntry { number: s(number), date, po: s("PO-20"), item: 10, quantity: dec(qty), accepted }))
}

/// PROJ-060: service activity 0020 (5 days x 16,600 = 83,000 INR planned), ordered as 5 days x
/// 200 USD = 1,000 USD (83,000 INR).
/// - Sheet SES-1 for 2 days entered: no posting, the commitment stays 83,000.
/// - SES-1 accepted: Dr 600500 on PM7.3 / Cr GR/IR, 400 USD / 33,200 INR / 400 USD; the
///   commitment drops to 3 x 200 = 600 USD = 49,800 INR. A second acceptance is refused.
/// - The acceptance reversed: cost and commitment back (0 actual, 83,000 committed), the sheet
///   entered again; accepted anew as before.
/// - SES-2 for 3 days entered and accepted at once: 600 USD / 49,800 INR / 600 USD; nothing
///   left committed; the activity carries 83,000 INR actual.
#[test]
fn projects_060_service_activity_with_service_entry_sheets() {
    let mut k = kernel_n2();
    ok(&mut k, &act_req("PR-20", "A20", None, None));
    ok(&mut k, &from_req("PR-20", "PO-20", "USD", line("5", "200")));
    assert_eq!(values(&k, "A20"), vals("83000", "83000", "0"));

    let e = ok(&mut k, &sheet("SES-1", "2", false, d(2026, 6, 12)));
    assert!(e.lines.is_empty());
    assert!(!k.state.projects.sheets["SES-1"].accepted);
    assert_eq!(values(&k, "A20"), vals("83000", "83000", "0"));

    let a = ok(&mut k, &sheet("SES-1", "2", true, d(2026, 6, 15)));
    assert_eq!(
        rows3(&a),
        want(&[(LineRole::AccountAssignment, "600500", "400", "33200", "400"), (LineRole::GrIr, "270200", "-400", "-33200", "-400")])
    );
    assert_eq!(wbs_of(&a, "600500"), Some(s("PM7.3")));
    assert!(k.state.projects.sheets["SES-1"].accepted);
    assert_eq!(values(&k, "A20"), vals("83000", "49800", "33200"));
    let e = projects_refusal(refused(&mut k, &sheet("SES-1", "2", true, d(2026, 6, 16))));
    assert!(matches!(e, ProjectsRejection::Invalid(_)), "{e:?}");
    // A changed quantity is refused too.
    let e = projects_refusal(refused(&mut k, &sheet("SES-1", "3", true, d(2026, 6, 16))));
    assert!(matches!(e, ProjectsRejection::Invalid(_)), "{e:?}");

    ok(&mut k, &reverse(&a.number, d(2026, 6, 15)));
    assert!(!k.state.projects.sheets["SES-1"].accepted);
    assert_eq!(values(&k, "A20"), vals("83000", "83000", "0"));
    ok(&mut k, &sheet("SES-1", "2", true, d(2026, 6, 16)));
    assert_eq!(values(&k, "A20"), vals("83000", "49800", "33200"));

    let b = ok(&mut k, &sheet("SES-2", "3", true, d(2026, 6, 25)));
    assert_eq!(
        rows3(&b),
        want(&[(LineRole::AccountAssignment, "600500", "600", "49800", "600"), (LineRole::GrIr, "270200", "-600", "-49800", "-600")])
    );
    assert!(k.state.projects.sheets["SES-2"].accepted);
    assert_eq!(values(&k, "A20"), vals("83000", "0", "83000"));
    assert_eq!(commitment(&k, "PM7.3"), Decimal::ZERO);
}

fn reservation(number: &str, qty: Option<&str>) -> Request {
    proj_req(ProjectsRequest::ComponentReservation(ComponentReservation {
        number: s(number),
        date: d(2026, 5, 6),
        network: s("N2"),
        activity: s("A30"),
        material: s("M-100"),
        quantity: qty.map(dec),
    }))
}

fn issue(reservation: &str, qty: &str, final_issue: bool) -> Request {
    proj_req(ProjectsRequest::ComponentIssue(ComponentIssue {
        reservation: s(reservation),
        date: d(2026, 6, 2),
        quantity: dec(qty),
        movement_type: s("GI_PROJ"),
        final_issue,
    }))
}

/// PROJ-063: material components of activity 0030 (plan: plates 4 x 830 = 3,320 INR plus bolts
/// 2 x 4,150 = 8,300 INR = 11,620 INR).
/// - Stock item: reservation RES-1 of 4 plates commits 3,320 INR (no ledger line). The issue
///   of 3 against it: Dr consumption 510900 on PM7.3 / Cr stock 441400, 2,490 INR (document
///   INR) / 30 USD (100 USD x 3/10); the reservation keeps 3,320 x 1/4 = 830.
/// - Non-stock item: requisition PR-30 for the 2 bolt sets (8,300 INR), ordered in INR at
///   4,150; the receipt: Dr 600500 on PM7.3 / Cr GR/IR, 8,300 INR / 100 USD.
/// - Third-party item: requisition PR-31 for 1 bolt set, ordered without goods receipt (the
///   supplier ships to the customer's site): the invoice posts Dr 600500 on PM7.3 / Cr vendor,
///   4,150 INR / 50 USD.
/// - Activity: commitment 830, actual 2,490 + 8,300 + 4,150 = 14,940.
/// - Project-stock item: 2 plates ordered into PM7.3's project stock (2 x 830 = 1,660 INR,
///   20 USD) and issued from it to the element (Dr 510900 on PM7.3 / Cr 441400).
/// - RES-2 for 2 more plates (1,660): technical completion of N2 cancels both open
///   reservations (830 + 1,660); nothing stays committed on the activity.
#[test]
fn projects_063_material_components_of_activities() {
    let mut k = kernel_n2();
    let r = ok(&mut k, &reservation("RES-1", None));
    assert!(r.lines.is_empty());
    assert_eq!(commitment(&k, "PM7.3"), dec("3320"));
    assert_eq!(values(&k, "A30"), vals("11620", "3320", "0"));
    let e = projects_refusal(refused(&mut k, &reservation("RES-1", None)));
    assert!(matches!(e, ProjectsRejection::Invalid(_)), "{e:?}");

    let i = ok(&mut k, &issue("RES-1", "3", false));
    assert_eq!(i.currency, "INR");
    assert_eq!(rows4(&i), vec![(s("441400"), dec("-2490"), dec("-2490"), dec("-30")), (s("510900"), dec("2490"), dec("2490"), dec("30"))]);
    assert_eq!(wbs_of(&i, "510900"), Some(s("PM7.3")));
    assert_eq!(k.state.projects.reservations["RES-1"].open, dec("830"));
    assert_eq!(k.state.projects.components["RES-1"].issued, dec("3"));
    assert_eq!(values(&k, "A30"), vals("11620", "830", "2490"));

    ok(&mut k, &act_req("PR-30", "A30", Some("M-NS"), None));
    assert_eq!(k.state.projects.requisitions["PR-30"].open, dec("8300"));
    ok(&mut k, &from_req("PR-30", "PO-30", "INR", line("2", "4150")));
    let g = ok(&mut k, &matfx::gr(d(2026, 6, 3), vec![matfx::rl("PO-30", 10, "2")]));
    assert_eq!(
        rows3(&g),
        want(&[(LineRole::AccountAssignment, "600500", "8300", "8300", "100"), (LineRole::GrIr, "270200", "-8300", "-8300", "-100")])
    );

    ok(&mut k, &act_req("PR-31", "A30", Some("M-NS"), Some("1")));
    let mut tp = line("1", "4150");
    tp.goods_receipt = false;
    ok(&mut k, &from_req("PR-31", "PO-31", "INR", tp));
    let inv = ok(&mut k, &matfx::iv(d(2026, 6, 4), vec![matfx::il("PO-31", 10, "1", "4150")]));
    assert_eq!(
        rows3(&inv),
        want(&[(LineRole::AccountAssignment, "600500", "4150", "4150", "50"), (LineRole::Vendor, "220900", "-4150", "-4150", "-50")])
    );
    assert_eq!(wbs_of(&inv, "600500"), Some(s("PM7.3")));
    assert_eq!(values(&k, "A30"), vals("11620", "830", "14940"));

    // Project-stock item.
    let key = ledger_kernel::projects::pstock::stock_key("P1", "PM7.3");
    ok(&mut k, &matfx::po("PO-32", d(2026, 5, 7), vec![matfx::with_line(matfx::ol(10, "M-100", "2", "830"), |l| l.plant = key.clone())]));
    let g = ok(&mut k, &matfx::gr(d(2026, 6, 5), vec![matfx::rl("PO-32", 10, "2")]));
    assert_eq!(rows4(&g), vec![(s("270200"), dec("-1660"), dec("-1660"), dec("-20")), (s("441400"), dec("1660"), dec("1660"), dec("20"))]);
    assert_eq!(k.state.stock_of("M-100", &key).quantity, dec("2"));
    let out = ProjectStockMovement {
        action: ProjectStockAction::Issue,
        element: s("PM7.3"),
        date: d(2026, 6, 6),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec("2"),
        movement_type: Some(s("GI_PROJ")),
        value: None,
        to: None,
    };
    let x = ok(&mut k, &proj_req(ProjectsRequest::ProjectStock(out)));
    assert_eq!(by_account(&x), amounts(&[("510900", "1660"), ("441400", "-1660")]));
    assert_eq!(wbs_of(&x, "510900"), Some(s("PM7.3")));

    // Technical completion cancels the open reservations of the network.
    ok(&mut k, &reservation("RES-2", Some("2")));
    assert_eq!(values(&k, "A30").commitment, dec("2490"));
    ok(
        &mut k,
        &proj_req(ProjectsRequest::NetworkStatus(NetworkStatusChange {
            network: s("N2"),
            action: NetworkAction::TechnicallyComplete,
            date: d(2026, 6, 30),
        })),
    );
    assert_eq!(k.state.projects.reservations["RES-1"].open, Decimal::ZERO);
    assert_eq!(k.state.projects.reservations["RES-2"].open, Decimal::ZERO);
    assert_eq!(values(&k, "A30").commitment, Decimal::ZERO);
    // No new reservation on a technically complete network.
    let e = projects_refusal(refused(&mut k, &reservation("RES-3", Some("1"))));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { .. }), "{e:?}");
}

/// MAT-132 for projects: an invoicing plan on an order line of PM7.2 without goods receipt,
/// 12 x 100 USD = 1,200 USD (99,600 INR committed at 83), invoiced in three dates of 400 USD.
/// The first due invoice: Dr 600500 on PM7.2 / Cr vendor, 400 USD / 33,200 INR / 400 USD; the
/// commitment drops to 800 USD = 66,400 INR; nothing more is due in June.
#[test]
fn materials_132_invoicing_plan_on_a_project_order_line() {
    use ledger_kernel::valuation_run::{plan_due, InvoicingPlan, PlanDate};
    let mut k = kernel_n2();
    let l = OrderLine {
        material: None,
        goods_receipt: false,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("PM7.2")) }),
        ..matfx::ol(10, "", "12", "100")
    };
    ok(&mut k, &matfx::po_req(matfx::order("PO-40", "V-1", "USD", d(2026, 5, 5), vec![l])));
    assert_eq!(commitment(&k, "PM7.2"), dec("99600"));
    ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::InvoicingPlan(Box::new(InvoicingPlan {
            date: d(2026, 5, 5),
            po: s("PO-40"),
            item: 10,
            plan: [d(2026, 6, 1), d(2026, 7, 1), d(2026, 8, 1)].into_iter().map(|date| PlanDate { date, amount: dec("400") }).collect(),
        }))),
    );
    let due = plan_due(&k.config, &k.state, d(2026, 6, 15)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(due.len(), 1);
    let inv = ok(&mut k, &matfx::iv_req(due[0].clone()));
    assert_eq!(
        rows3(&inv),
        want(&[(LineRole::AccountAssignment, "600500", "400", "33200", "400"), (LineRole::Vendor, "220900", "-400", "-33200", "-400")])
    );
    assert_eq!(wbs_of(&inv, "600500"), Some(s("PM7.2")));
    assert_eq!(commitment(&k, "PM7.2"), dec("66400"));
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.2")), dec("33200"));
    assert!(plan_due(&k.config, &k.state, d(2026, 6, 30)).unwrap_or_else(|e| panic!("{e:?}")).is_empty());
}
