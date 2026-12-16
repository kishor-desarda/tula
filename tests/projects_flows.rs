//! Project flows (the project system spec, sections F, G, H, I, K, L, O): commitments from
//! requisitions and account-assigned purchase orders, activity confirmations, milestones that
//! release billing-plan dates, resource-related billing, borrowing-cost capitalisation and the
//! project reports.

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::projects::report;
use ledger_kernel::projects::*;
use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::matfx;
use rust_decimal::Decimal;

fn commitment(k: &Kernel, w: &str) -> Decimal {
    ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, w, None)
}

// ---------------------------------------------------------------- commitments

/// PROJ-070, PROJ-080, PROJ-081, PROJ-082: a purchase order line on a project element is a commitment of the open
/// quantity; the receipt turns it into actual cost on the element; a hold status refuses new
/// commitments.
#[test]
fn projects_080_082_purchase_order_commitment() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    ok(&mut k, &po_wbs("PO-1", d(2026, 5, 2), "PM7.2", "10", "12000", false));
    assert_eq!(commitment(&k, "PM7.2"), dec("120000"));
    ok(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-1", 10, "4")]));
    assert_eq!(commitment(&k, "PM7.2"), dec("72000"));
    let row = hierarchy_row(&k, "PM7", "PM7.2");
    assert_eq!((row.actual, row.commitment), (dec("48000"), dec("72000")));
    // The invoice for the received quantity leaves the commitment as it is.
    ok(&mut k, &matfx::iv(d(2026, 5, 12), vec![matfx::il("PO-1", 10, "4", "48000")]));
    assert_eq!(commitment(&k, "PM7.2"), dec("72000"));
    let top = hierarchy_row(&k, "PM7", "PM7");
    assert_eq!((top.total_actual, top.total_commitment), (dec("48000"), dec("72000")));
    // Hold: no new commitments.
    ok(&mut k, &user_status("PM7", "HOLD", true, d(2026, 5, 13)));
    let e = projects_refusal(refused(&mut k, &po_wbs("PO-2", d(2026, 5, 13), "PM7.3", "1", "5000", false)));
    assert_eq!(e, ProjectsRejection::UserStatusForbids { element: s("PM7.3"), status: s("HOLD"), transaction: Business::Commitment });
    // Requisitions: number reused for changes; the open value is the commitment.
    ok(&mut k, &user_status("PM7", "HOLD", false, d(2026, 5, 14)));
    ok(&mut k, &requisition("PR-1", d(2026, 5, 14), "PM7.3", "25000"));
    assert_eq!(commitment(&k, "PM7.3"), dec("25000"));
    let e = projects_refusal(refused(&mut k, &requisition("PR-1", d(2026, 5, 15), "PM7.2", "25000")));
    assert!(matches!(e, ProjectsRejection::Requisition(_)), "{e:?}");
    assert_eq!(hierarchy_row(&k, "PM7", "PM7").total_commitment, dec("97000"));
}

// ---------------------------------------------------------------- confirmations and milestones

fn confirm(activity: &str, hours: &str, final_confirmation: bool, date: Date) -> Request {
    proj_req(ProjectsRequest::Confirm(ActivityConfirmation { date, network: s("N1"), activity: s(activity), hours: dec(hours), final_confirmation }))
}

fn milestone(m: &str, date: Date) -> Request {
    proj_req(ProjectsRequest::Milestone(MilestoneReached { date, network: s("N1"), milestone: s(m) }))
}

/// PROJ-057, PROJ-058: confirmed hours of an internal activity are charged at the activity
/// price to the activity's project element and credited to the work centre; a final confirmation
/// ends the activity; a confirmation is cancelled by reversal.
#[test]
fn projects_057_058_activity_confirmations() {
    let mut k = kernel();
    let e = projects_refusal(refused(&mut k, &confirm("A10", "40", false, d(2026, 5, 2))));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { status: "created", .. }), "{e:?}");
    start(&mut k, "PM7", d(2026, 5, 1));
    let doc = ok(&mut k, &confirm("A10", "40", false, d(2026, 5, 2)));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")), amounts(&[("943000", "24000")]));
    assert_eq!(obj_bal(&k, &Obj::CostCenter(s("CC-PROD"))), dec("-24000"));
    let a = k.state.projects.activities.get(&(s("N1"), s("A10"))).cloned().unwrap_or_default();
    assert_eq!((a.hours, a.cost), (dec("40"), dec("24000")));
    // Activity 0020 sits on erection.
    ok(&mut k, &confirm("A20", "10", true, d(2026, 5, 3)));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.3")), amounts(&[("943000", "6000")]));
    let e = projects_refusal(refused(&mut k, &confirm("A20", "2", false, d(2026, 5, 4))));
    assert_eq!(e, ProjectsRejection::FinallyConfirmed { network: s("N1"), activity: s("A20") });
    // General-cost activities are not confirmed in hours.
    assert!(matches!(projects_refusal(refused(&mut k, &confirm("A30", "1", false, d(2026, 5, 4)))), ProjectsRejection::Invalid(_)));
    // Cancel the first confirmation.
    ok(&mut k, &reverse(&doc.number, d(2026, 5, 5)));
    assert!(ctrlfx::obj_values(&k, &wbs_obj("PM7.1")).is_empty());
    let a = k.state.projects.activities.get(&(s("N1"), s("A10"))).cloned().unwrap_or_default();
    assert_eq!((a.hours, a.cost), (Decimal::ZERO, Decimal::ZERO));
}

/// PROJ-062, PROJ-100, PROJ-102, PROJ-128: the "drawings approved" milestone of the network releases the 30 % date of
/// the sales item assigned to the billing element; the invoice puts the revenue on PM7.
#[test]
fn projects_062_100_102_milestone_releases_billing_date() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    // No sales item yet.
    assert_eq!(projects_refusal(refused(&mut k, &milestone("M1", d(2026, 5, 2)))), ProjectsRejection::NoSalesItem(s("PM7.1")));
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 1), kind: PlanKind::Milestone, percent: Some(dec("30")), value: None, event: Some(s("drawings")) },
        PlanDate { date: d(2026, 12, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let it = OrderItem { wbs: Some(s("PM7")), ..planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "10000000"), plan) };
    let o = order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let src = || vec![Source::Plan { order: o.number.clone(), item: 10, index: 0 }];
    let blocked = bill_req(billing("INV", d(2026, 6, 2), src()));
    assert!(matches!(refused(&mut k, &blocked), Rejection::Sales(SalesRejection::BillingBlocked(_))));
    let m1 = ok(&mut k, &milestone("M1", d(2026, 6, 2)));
    assert_eq!(
        projects_refusal(refused(&mut k, &milestone("M1", d(2026, 6, 3)))),
        ProjectsRejection::MilestoneAlreadyReached { network: s("N1"), milestone: s("M1") }
    );
    assert!(matches!(refused(&mut k, &reverse(&m1.number, d(2026, 6, 3))), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &milestone("M2", d(2026, 6, 3)));
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 3), src())));
    assert_eq!(by_account(&inv).get("860500").copied(), Some(dec("-3000000")));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7")), amounts(&[("860500", "-3000000")]));
    let row = hierarchy_row(&k, "PM7", "PM7");
    assert_eq!(row.revenue, dec("3000000"));
    assert_eq!(report::margin(&k.config, &k.state, "PM7").revenue, dec("3000000"));
}

// ---------------------------------------------------------------- resource-related billing

fn rrb(date: Date, reject: &[(&str, &str)]) -> Request {
    proj_req(ProjectsRequest::ResourceBilling(Box::new(ResourceBilling {
        date,
        element: s("SRV"),
        profile: s("RRB"),
        sold_to: s("C-4"),
        upto: date,
        reject: reject.iter().map(|(a, v)| (s(a), dec(v))).collect(),
        postpone: Default::default(),
    })))
}

/// PROJ-107, PROJ-108: costs on the service project are billed at cost plus 20 % for labour
/// and at cost for expenses; rejected costs are not billed; costs billed once are not billed
/// again.
#[test]
fn projects_107_108_resource_related_billing() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 5, 1));
    let alloc = ctrl_req(ControllingRequest::ActivityAllocation(alloc::ActivityAllocation {
        date: d(2026, 5, 5),
        cost_center: s("CC-PROD"),
        activity: s("LAB"),
        receiver: wbs_obj("SRV.1"),
        quantity: dec("10"),
    }));
    ok(&mut k, &alloc);
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "30000", "SRV.1"));
    ok(&mut k, &cost(d(2026, 5, 7), "600500", "2000", "SRV.1"));
    assert_eq!(ledger_kernel::projects::rrb::open(&k.config, &k.state, "SRV", "943000", d(2026, 5, 31)), dec("6000"));
    // Not a billing element.
    let mut bad = rrb(d(2026, 5, 31), &[]);
    if let Request::Projects(ProjectsRequest::ResourceBilling(b)) = &mut bad {
        b.element = s("SRV.1");
    }
    assert!(matches!(projects_refusal(refused(&mut k, &bad)), ProjectsRejection::Invalid(_)));
    // 2,000 of expenses rejected (not chargeable to the customer).
    let req = ok(&mut k, &rrb(d(2026, 5, 31), &[("600500", "2000")]));
    let SalesRecord::Order(o) = req.sales.as_deref().cloned().unwrap_or_else(|| panic!("no sales order")) else { panic!("not an order") };
    let prices: Vec<(String, Decimal)> =
        o.order.items.iter().map(|i| (i.material.clone(), i.manual.first().map(|m| m.rate).unwrap_or_default())).collect();
    assert_eq!(prices, vec![(s("SV-1"), dec("7200")), (s("SV-1"), dec("30000"))]);
    assert!(o.order.items.iter().all(|i| i.wbs.as_deref() == Some("SRV")));
    assert_eq!(ledger_kernel::projects::rrb::open(&k.config, &k.state, "SRV", "600500", d(2026, 5, 31)), Decimal::ZERO);
    assert_eq!(projects_refusal(refused(&mut k, &rrb(d(2026, 5, 31), &[]))), ProjectsRejection::NothingToBill(s("SRV")));
    // The billing request is invoiced with the standard sales billing; revenue lands on SRV.
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 1), vec![Source::Order(req.number.clone())])));
    assert_eq!(by_account(&inv).get("865000").copied(), Some(dec("-37200")));
    let m = report::margin(&k.config, &k.state, "SRV");
    assert_eq!((m.revenue, m.cost, m.margin), (dec("37200"), dec("38000"), dec("-800")));
}

// ---------------------------------------------------------------- borrowing costs

fn borrowing(from: Date, to: Date) -> Request {
    proj_req(ProjectsRequest::BorrowingCost(BorrowingRun { project: s("CAP"), from, to, investment_income: Decimal::ZERO, general_cost_cap: None }))
}

/// PROJ-074, PROJ-075, PROJ-130 (Ind AS 23): a term loan of 80,00,000 at 9 % taken for the coating
/// line, 1,00,00,000 spent on 1 Apr and 36,50,000 on 1 Jul. For 1 Apr - 30 Sep (183 days):
/// specific 80,00,000 x 9 % x 183/365 = 3,60,986.30; general: weighted spend 59,33,698.63 less
/// weighted loan 40,10,958.90 = 19,22,739.73 x 7.5 % = 1,44,205.48. Dr interest during
/// construction (on CAP) 5,05,191.78 / Cr finance cost.
#[test]
fn projects_074_075_130_borrowing_cost_capitalisation() {
    let mut k = kernel();
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 4, 1), "600500", "10000000", "CAP.1"));
    ok(&mut k, &cost(d(2026, 7, 1), "600500", "3650000", "CAP.1"));
    let doc = ok(&mut k, &borrowing(d(2026, 4, 1), d(2026, 9, 30)));
    assert_eq!(by_account(&doc), amounts(&[("606500", "505191.78"), ("751100", "-505191.78")]));
    let c = doc.projects.as_deref().and_then(|r| r.capitalised.first().cloned()).unwrap_or_else(|| panic!("no capitalisation"));
    assert_eq!((c.specific, c.general), (dec("360986.30"), dec("144205.48")));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("CAP")), amounts(&[("606500", "505191.78")]));
    // The same period again.
    let e = projects_refusal(refused(&mut k, &borrowing(d(2026, 9, 1), d(2026, 12, 31))));
    assert_eq!(e, ProjectsRejection::AlreadyCapitalised { project: s("CAP"), upto: d(2026, 9, 30) });
    // The latest run is reversed and run again with the same result.
    ok(&mut k, &reverse(&doc.number, d(2026, 9, 30)));
    let again = ok(&mut k, &borrowing(d(2026, 4, 1), d(2026, 9, 30)));
    assert_eq!(by_account(&again), by_account(&doc));
    // Ageing of the capital work in progress at 30 Jun 2027: the April spend is over a year old.
    let a = report::ageing(&k.config, &k.state, "CAP", d(2027, 6, 30));
    assert_eq!(a.buckets, [dec("4155191.78"), dec("10000000"), Decimal::ZERO, Decimal::ZERO]);
    // Capitalisation ceases at technical completion (asset substantially ready).
    ok(&mut k, &status(wbs_obj("CAP"), d(2026, 10, 31), StatusAction::TechnicallyComplete));
    assert!(matches!(projects_refusal(refused(&mut k, &borrowing(d(2026, 10, 1), d(2026, 12, 31)))), ProjectsRejection::Invalid(_)));
}

/// Issue 86: a requisition change is a delta of the open value; only the latest standing
/// change is reversed. PR-1 on erection 10,00,000 (A), changed to 3,00,000 (B): reversing A
/// first would leave -7,00,000 open and is refused; B then A takes the requisition away.
#[test]
fn issue_86_requisition_reversal_latest_first() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 5, 1));
    let a = ok(&mut k, &requisition("PR-1", d(2026, 5, 2), "PM7.3", "1000000"));
    let b = ok(&mut k, &requisition("PR-1", d(2026, 5, 3), "PM7.3", "300000"));
    let e = refused(&mut k, &reverse(&a.number, d(2026, 5, 4)));
    assert!(matches!(e, Rejection::ReversalBlocked { reason: "only the latest change of a requisition is reversed", .. }), "{e:?}");
    assert_eq!(commitment(&k, "PM7.3"), dec("300000"));
    ok(&mut k, &reverse(&b.number, d(2026, 5, 4)));
    assert_eq!(commitment(&k, "PM7.3"), dec("1000000"));
    ok(&mut k, &reverse(&a.number, d(2026, 5, 4)));
    assert_eq!(commitment(&k, "PM7.3"), Decimal::ZERO);
    assert!(!k.state.projects.requisitions.contains_key("PR-1"));
}

/// An order line in an order unit (boxes of 10) on a project element: the commitment is the open
/// quantity in that unit at the order price. A receipt counts in base units (4 boxes = 40
/// pieces), so taking it from the ordered 10 boxes directly would clear the whole commitment
/// after 4 of 10 boxes.
#[test]
fn commitment_in_order_unit_cleared_by_base_quantity() {
    use ledger_kernel::logistics::{AccountAssignment, OrderLine, UnitConversion};
    let mut k = kernel();
    k.config.logistics.base_units.insert(s("M-100"), s("PC"));
    k.config.logistics.units.insert(s("M-100"), vec![UnitConversion { unit: s("BOX"), alt: dec("1"), base: dec("10") }]);
    start(&mut k, "PM7", d(2026, 5, 1));
    let line = OrderLine {
        unit: Some(s("BOX")),
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("PM7.2")) }),
        ..matfx::ol(10, "M-100", "10", "1200")
    };
    ok(&mut k, &matfx::po("PO-1", d(2026, 5, 2), vec![line]));
    assert_eq!(commitment(&k, "PM7.2"), dec("12000"));
    ok(&mut k, &matfx::gr(d(2026, 5, 10), vec![matfx::rl("PO-1", 10, "4")]));
    assert_eq!(commitment(&k, "PM7.2"), dec("7200"));
}
