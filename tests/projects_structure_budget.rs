//! Project structure, planning, budget, commitments and joint venture (the project system spec
//! PROJ-008, PROJ-012, PROJ-013, PROJ-019, PROJ-037, PROJ-040, PROJ-045, PROJ-052, PROJ-078, PROJ-081, PROJ-104):
//! project overhead with the responsible cost centre and on commitments, operative project for
//! a sales item, grouping element, unit costing and plan versions, planned interest and plan
//! project result valuation, budget transfer across projects and years, availability control in object
//! currency, purchase order from a requisition in a foreign currency, joint-venture cost
//! sharing and the transaction names of the down-payment kinds.
//!
//! Company currency INR, group currency USD at 83 (every amount below divided by 83 is the
//! group amount, rounded to the paisa / cent), EUR 1 = INR 90.1234; April-March year (June =
//! period 3).

mod projects_common;
use projects_common::*;

use ledger_kernel::controlling::*;
use ledger_kernel::logistics::{AccountAssignment, OrderLine};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn obj_name(o: &Obj) -> String {
    match o {
        Obj::CostCenter(c) => format!("CC {c}"),
        Obj::Order(x) => format!("order {x}"),
        Obj::Wbs(w) => format!("WBS {w}"),
        Obj::Market(m) => format!("segment {m:?}"),
    }
}

/// Cost-module entries of a document: (object, element, company currency, group currency).
fn entries(doc: &Document) -> Vec<(String, String, Decimal, Decimal)> {
    let mut v: Vec<(String, String, Decimal, Decimal)> = doc
        .controlling
        .as_deref()
        .map(|r| r.entries.iter().map(|e| (obj_name(&e.object), e.element.clone(), e.local, e.group)).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn e(o: &str, el: &str, l: &str, g: &str) -> (String, String, Decimal, Decimal) {
    (s(o), s(el), dec(l), dec(g))
}

/// Ledger lines of a document: (account, profit centre, document, company, group currency).
fn ledger(doc: &Document) -> Vec<(String, Option<String>, Decimal, Decimal, Decimal)> {
    let mut v: Vec<(String, Option<String>, Decimal, Decimal, Decimal)> =
        doc.lines.iter().map(|l| (l.account.clone(), l.profit_center.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn ln(a: &str, pc: Option<&str>, d: &str, l: &str, g: &str) -> (String, Option<String>, Decimal, Decimal, Decimal) {
    (s(a), pc.map(s), dec(d), dec(l), dec(g))
}

/// A ledger line with its partner: (account, partner, project element, company, group currency).
type PartnerLine = (String, Option<String>, Option<String>, Decimal, Decimal);

fn partner_lines(doc: &Document) -> Vec<PartnerLine> {
    let mut v: Vec<PartnerLine> = doc
        .lines
        .iter()
        .map(|l| (l.account.clone(), l.partner.clone(), l.controlling.as_ref().and_then(|c| c.wbs.clone()), l.local, l.group))
        .collect();
    v.sort();
    v
}

fn overhead_run(w: &str, date: Date) -> Request {
    proj_req(ProjectsRequest::Overhead(ProjectOverhead { element: s(w), date }))
}

/// PM7.2 (profit centre PC2) carries overhead sheet CS1 (10 % on material 510900, credit CC-OH in
/// PC1); its responsible cost centre is CC-300 (PC2).
fn overhead_company() -> Kernel {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7.2") {
        m.costing_sheet = Some(s("CS1"));
        m.profit_center = Some(s("PC2"));
    }
    k.config
        .projects
        .elements
        .insert(s("PM7.2"), ElementData { planning: true, responsible_cost_center: Some(s("CC-300")), ..ElementData::default() });
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 6, 5), "510900", "250000", "PM7.2"));
    k
}

/// PROJ-008, PROJ-078. Material 2,50,000 on PM7.2: overhead 10 % = 25,000 (USD 301.20).
/// Default: the row's cost centre CC-OH is credited; it lies in PC1, the element in PC2, so the
/// reconciliation account 972400 carries the crossing (Dr PC2 / Cr PC1, 25,000 / USD 301.20).
/// With the project options the responsible cost centre CC-300 (PC2) is credited (no crossing),
/// and the open purchase order of 10 x 5,000 on account 510900 carries overhead of 5,000 as a
/// commitment: the element's commitment is 50,000 + 5,000 = 55,000. After a receipt of 4
/// (20,000) the July run charges 10 % of 2,70,000 = 27,000, i.e. 2,000 more (USD 24.10), and
/// cuts the overhead commitment to 10 % of the 30,000 still open = 3,000 (-2,000): commitment
/// 30,000 + 3,000 = 33,000.
#[test]
fn projects_008_078_overhead_to_responsible_cost_centre_and_on_commitments() {
    let mut k = overhead_company();
    let doc = ok(&mut k, &overhead_run("PM7", d(2026, 6, 30)));
    assert_eq!(entries(&doc), vec![e("CC CC-OH", "941000", "-25000", "-301.20"), e("WBS PM7.2", "941000", "25000", "301.20")]);
    assert_eq!(doc.currency, "INR");
    assert_eq!(ledger(&doc), vec![ln("972400", Some("PC1"), "-25000", "-25000", "-301.20"), ln("972400", Some("PC2"), "25000", "25000", "301.20")]);
    assert!(matches!(projects_refusal(refused(&mut k, &overhead_run("PM7", d(2026, 6, 30)))), ProjectsRejection::Invalid(_)));

    let mut k = overhead_company();
    k.config.projects.overhead.insert(s("PM7"), OverheadOptions { credit_responsible: true, on_commitments: true });
    let line = OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("510900")), cost_center: None, object: Some(s("PM7.2")) }),
        ..matfx::ol(10, "", "10", "5000")
    };
    ok(&mut k, &matfx::po("PO-7", d(2026, 6, 10), vec![line]));
    let june = ok(&mut k, &overhead_run("PM7", d(2026, 6, 30)));
    assert_eq!(entries(&june), vec![e("CC CC-300", "941000", "-25000", "-301.20"), e("WBS PM7.2", "941000", "25000", "301.20")]);
    assert!(june.lines.is_empty());
    let oc = june.projects.as_deref().map(|r| r.overhead_commitments.clone()).unwrap_or_default();
    assert_eq!(oc.len(), 1);
    assert_eq!((oc[0].element.as_str(), oc[0].fiscal_year, oc[0].cost_element.as_str(), oc[0].amount), ("PM7.2", 2026, "941000", dec("5000")));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.2", None), dec("55000"));
    ok(&mut k, &matfx::gr(d(2026, 7, 5), vec![matfx::rl("PO-7", 10, "4")]));
    let july = ok(&mut k, &overhead_run("PM7", d(2026, 7, 31)));
    assert_eq!(entries(&july), vec![e("CC CC-300", "941000", "-2000", "-24.10"), e("WBS PM7.2", "941000", "2000", "24.10")]);
    let oc = july.projects.as_deref().map(|r| r.overhead_commitments.clone()).unwrap_or_default();
    assert_eq!(oc.iter().map(|x| x.amount).collect::<Vec<_>>(), vec![dec("-2000")]);
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.2", None), dec("33000"));
    // The run is reversed exactly: overhead and overhead commitment both go back.
    ok(&mut k, &reverse(&july.number, d(2026, 7, 31)));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.2", None), dec("35000"));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7.2")).get("941000").copied(), Some(dec("25000")));
}

fn customer_dp(order: &Document, request: Option<&Document>, date: Date, amount: &str) -> Request {
    sdfx::sales(ledger_kernel::sales::SalesRequest::DownPayment(Box::new(ledger_kernel::sales::plans::DownPayment {
        date,
        order: order.number.clone(),
        request: request.map(|r| r.number.clone()),
        bank_account: s("111400"),
        amount: dec(amount),
        tax_code: None,
        rate: None,
    })))
}

/// PROJ-012: the standard structure PM7 is copied into an operative project for item 10 of the
/// order with reference SO1: PM7-SO1-10 with its three elements below it, a billing element.
/// The sales item is assigned to it; the customer's down payment of 8,30,000 (USD 10,000) is
/// posted with the new element (Dr bank / Cr advances 184500 on PM7-SO1-10).
#[test]
fn projects_012_operative_project_for_a_sales_item() {
    use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
    let mut k = kernel();
    let copy = assembly::for_sales_item(&k.config, "PM7", "SO1", 10, "Paper machine for order SO1").unwrap_or_else(|e| panic!("{e:?}"));
    let top = s("PM7-SO1-10");
    assert_eq!(copy.top, top);
    assert_eq!(copy.elements.keys().cloned().collect::<Vec<_>>(), vec![s("PM7-SO1-10"), s("PM7-SO1-10.1"), s("PM7-SO1-10.2"), s("PM7-SO1-10.3")]);
    assert!(copy.elements.get(&top).is_some_and(|m| m.billing && m.parent.is_none()));
    assert_eq!(copy.elements.get("PM7-SO1-10.2").and_then(|m| m.parent.clone()), Some(top.clone()));
    assert!(matches!(assembly::for_sales_item(&k.config, "PM7", " ", 10, "x"), Err(Rejection::Projects(ProjectsRejection::Invalid(_)))));
    structure::store_copy(&mut k.config, copy);
    start(&mut k, &top, d(2026, 5, 1));
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 1), kind: PlanKind::DownPayment, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2027, 3, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let it = ledger_kernel::sales::OrderItem { wbs: Some(top.clone()), ..planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "8300000"), plan) };
    let o = sdfx::order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let dp = ok(&mut k, &customer_dp(&o, None, d(2026, 6, 1), "830000"));
    assert_eq!(
        partner_lines(&dp),
        vec![(s("111400"), None, None, dec("830000"), dec("10000")), (s("184500"), Some(s("C-4")), Some(top.clone()), dec("-830000"), dec("-10000")),]
    );
}

/// PROJ-013: PM7.9 groups the stock of PM7.2 and PM7.3. A receipt into PM7.2's own project stock
/// is refused. Material of 3,00,000 (USD 3,614.46) charged to the grouping element is passed on
/// by used quantity 2 : 1: PM7.2 2,00,000 (USD 2,409.64), PM7.3 1,00,000 (the rest, USD
/// 1,204.82); the grouping element is credited; one profit centre, no ledger lines.
#[test]
fn projects_013_grouping_element() {
    let mut k = kernel();
    k.config.controlling.projects.insert(s("PM7.9"), ctrlfx::wbs("Grouping of manufacturing and erection", Some("PM7")));
    k.config.projects.grouping.insert(s("PM7.2"), s("PM7.9"));
    k.config.projects.grouping.insert(s("PM7.3"), s("PM7.9"));
    start(&mut k, "PM7", d(2026, 4, 1));
    assert_eq!(grouping::stock_element(&k.config, "PM7.3"), "PM7.9");
    assert_eq!(grouping::grouped(&k.config, "PM7.9").into_iter().collect::<Vec<_>>(), vec![s("PM7.2"), s("PM7.3")]);
    let receipt = proj_req(ProjectsRequest::ProjectStock(ProjectStockMovement {
        action: ProjectStockAction::Receipt,
        element: s("PM7.2"),
        date: d(2026, 5, 2),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec("1"),
        movement_type: None,
        value: Some(dec("1000")),
        to: None,
    }));
    assert_eq!(projects_refusal(refused(&mut k, &receipt)), ProjectsRejection::GroupedElement { element: s("PM7.2"), grouping: s("PM7.9") });
    ok(&mut k, &cost(d(2026, 5, 5), "510900", "300000", "PM7.9"));
    let dist = |used: &[(&str, &str)]| {
        proj_req(ProjectsRequest::GroupingDistribution(GroupingDistribution {
            grouping: s("PM7.9"),
            date: d(2026, 5, 31),
            used: used.iter().map(|(w, q)| (s(w), dec(q))).collect(),
        }))
    };
    assert!(matches!(projects_refusal(refused(&mut k, &dist(&[("PM7.1", "1")]))), ProjectsRejection::Invalid(_)));
    let doc = ok(&mut k, &dist(&[("PM7.2", "2"), ("PM7.3", "1")]));
    assert_eq!(
        entries(&doc),
        vec![
            e("WBS PM7.2", "510900", "200000", "2409.64"),
            e("WBS PM7.3", "510900", "100000", "1204.82"),
            e("WBS PM7.9", "510900", "-200000", "-2409.64"),
            e("WBS PM7.9", "510900", "-100000", "-1204.82"),
        ]
    );
    assert!(doc.lines.is_empty());
    assert_eq!(obj_bal(&k, &wbs_obj("PM7.9")), Decimal::ZERO);
}

fn unit_costing(version: u32, items: &[(&str, &str, &str)]) -> Request {
    proj_req(ProjectsRequest::UnitCosting(UnitCosting {
        element: s("PM7.2"),
        date: d(2026, 4, 20),
        version,
        fiscal_year: None,
        items: items.iter().map(|(el, q, p)| UnitCostItem { cost_element: s(el), quantity: dec(q), price: dec(p), text: String::new() }).collect(),
    }))
}

fn plan_lines(doc: &Document) -> Vec<(String, u32, i32, String, Decimal)> {
    doc.projects
        .as_deref()
        .map(|r| r.plan.iter().map(|p| (p.line.element.clone(), p.version, p.line.fiscal_year, p.line.cost_element.clone(), p.line.amount)).collect())
        .unwrap_or_default()
}

/// PROJ-037: unit costing of manufacturing: 10 rolls x 25,000 = 2,50,000 on 510900 and 40 hours x
/// 1,500 = 60,000 on 600500 (plan values of 2026, version 0; no ledger lines). Costed again
/// with 12 rolls, only the difference of 50,000 is planned. Version 1 (10 rolls at 28,000 =
/// 2,80,000) is kept beside it: plan cost 3,60,000 in version 0 against 2,80,000 in version 1.
#[test]
fn projects_037_unit_costing_and_plan_versions() {
    let mut k = kernel();
    let first = ok(&mut k, &unit_costing(0, &[("510900", "10", "25000"), ("600500", "40", "1500")]));
    assert!(first.lines.is_empty());
    assert_eq!(plan_lines(&first), vec![(s("PM7.2"), 0, 2026, s("510900"), dec("250000")), (s("PM7.2"), 0, 2026, s("600500"), dec("60000"))]);
    let again = ok(&mut k, &unit_costing(0, &[("510900", "12", "25000"), ("600500", "40", "1500")]));
    assert_eq!(plan_lines(&again), vec![(s("PM7.2"), 0, 2026, s("510900"), dec("50000"))]);
    assert!(matches!(
        projects_refusal(refused(&mut k, &unit_costing(0, &[("510900", "12", "25000"), ("600500", "40", "1500")]))),
        ProjectsRejection::Invalid(_)
    ));
    assert!(matches!(refused(&mut k, &unit_costing(0, &[("860500", "1", "100")])), Rejection::Projects(ProjectsRejection::Invalid(_))));
    ok(&mut k, &unit_costing(1, &[("510900", "10", "28000")]));
    let v = unitcost::versions(&k.config, &k.state, "PM7", Some(2026));
    assert_eq!(v.into_iter().collect::<Vec<_>>(), vec![(0, (dec("360000"), Decimal::ZERO)), (1, (dec("280000"), Decimal::ZERO))]);
    let rows = unitcost::compare(&k.config, &k.state, "PM7", 0, 1, Some(2026));
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].element.as_str(), rows[0].base, rows[0].other, rows[0].difference()), ("PM7.2", dec("360000"), dec("280000"), dec("-80000")));
}

/// PROJ-040: plan of PM7: material 12,00,000 in April (period 1) and 6,00,000 in October (period
/// 7) on PM7.2, revenue 30,00,000 in January (period 10) on PM7. Plan project result valuation at the
/// end of September: plan cost due 12,00,000 of 18,00,000 = 66.67 %, planned revenue earned
/// 20,00,000, planned margin 12,00,000. Planned interest at 12 % (debit) / 6 % (credit) a year,
/// 1 % / 0.5 % a month on the balance up to the period before: PM7.2 bears 12,00,000 x 1 % in
/// periods 2-7 (72,000) and 18,00,000 x 1 % in periods 8-12 (90,000) = 1,62,000; PM7 is in
/// credit by 30,00,000 in periods 11 and 12: -15,000 x 2 = -30,000. A second run plans nothing.
#[test]
fn projects_040_planned_interest_and_plan_results_analysis() {
    let mut k = kernel();
    k.config.projects.interest.insert(
        s("PM7"),
        InterestProfile {
            element: s("606500"),
            cost_center: s("CC-OH"),
            debit_rate: dec("12"),
            credit_rate: dec("6"),
            threshold: Decimal::ZERO,
            summarised: false,
            relevant: Default::default(),
            down_payment_accounts: Default::default(),
            value_date: InterestDate::Posting,
            compound: false,
            year_days: 365,
            min_days: 0,
        },
    );
    let pl = |w: &str, period: u32, el: &str, a: &str| PlanLine {
        element: s(w),
        fiscal_year: 2026,
        period: Some(period),
        cost_element: s(el),
        amount: dec(a),
    };
    ok(
        &mut k,
        &proj_req(ProjectsRequest::Plan(PlanDoc {
            date: d(2026, 4, 2),
            version: 0,
            lines: vec![pl("PM7.2", 1, "510900", "1200000"), pl("PM7.2", 7, "510900", "600000"), pl("PM7", 10, "860500", "-3000000")],
        })),
    );
    let r = planra::plan_results(&k.config, &k.state, "PM7", 0, d(2026, 9, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        (r.planned_cost, r.planned_revenue, r.cost_to_date, r.poc, r.revenue_to_date, r.margin),
        (dec("1800000"), dec("3000000"), dec("1200000"), dec("0.6667"), dec("2000000"), dec("1200000"))
    );
    let run = proj_req(ProjectsRequest::PlanRun(PlanRun {
        project: s("PM7"),
        date: d(2026, 4, 30),
        version: 0,
        fiscal_year: 2026,
        kind: PlanRunKind::Interest,
    }));
    let doc = ok(&mut k, &run);
    assert!(doc.lines.is_empty());
    assert_eq!(plan_lines(&doc), vec![(s("PM7"), 0, 2026, s("606500"), dec("-30000")), (s("PM7.2"), 0, 2026, s("606500"), dec("162000"))]);
    assert_eq!(projects_refusal(refused(&mut k, &run)), ProjectsRejection::Invalid("nothing to plan"));
}

/// PROJ-045: one budget document moves 5,00,000 from PM7's 2026 budget to the 2027 budget of the
/// capital project CAP; a transfer that does not net to zero is refused; the reversal restores
/// both budgets. Budget documents carry no ledger lines.
#[test]
fn projects_045_budget_transfer_across_projects_and_years() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &budget(BudgetKind::Original, d(2026, 4, 2), &[("PM7", Some(2026), "5000000"), ("CAP", Some(2027), "1000000")]));
    let bad = budget(BudgetKind::Transfer, d(2026, 6, 1), &[("PM7", Some(2026), "-500000"), ("CAP", Some(2027), "400000")]);
    assert_eq!(projects_refusal(refused(&mut k, &bad)), ProjectsRejection::TransferNotBalanced);
    let doc = ok(&mut k, &budget(BudgetKind::Transfer, d(2026, 6, 1), &[("PM7", Some(2026), "-500000"), ("CAP", Some(2027), "500000")]));
    assert!(doc.lines.is_empty());
    let got: Vec<(String, Option<i32>, Decimal)> =
        doc.projects.as_deref().map(|r| r.budget.iter().map(|b| (b.element.clone(), b.year, b.budget)).collect()).unwrap_or_default();
    assert_eq!(got, vec![(s("PM7"), Some(2026), dec("-500000")), (s("CAP"), Some(2027), dec("500000"))]);
    assert_eq!((k.state.projects.budget_of("PM7", Some(2026)), k.state.projects.budget_of("CAP", Some(2027))), (dec("4500000"), dec("1500000")));
    ok(&mut k, &reverse(&doc.number, d(2026, 6, 2)));
    assert_eq!((k.state.projects.budget_of("PM7", Some(2026)), k.state.projects.budget_of("CAP", Some(2027))), (dec("5000000"), dec("1000000")));
}

/// PROJ-052: PM7 is controlled in its object currency EUR (profile AV in object currency). A
/// budget entered in INR 90,12,340 is EUR 1,00,000. Cost of INR 85,61,723 (EUR 95,000; USD
/// 1,03,153.29) passes the 90 % warning; INR 9,01,234 more (EUR 10,000) would take the assigned
/// value to EUR 1,05,000 and is refused against the EUR budget.
#[test]
fn projects_052_availability_control_in_object_currency() {
    let mut k = kernel();
    k.config.projects.object_currency.insert(s("PM7"), s("EUR"));
    k.config.projects.availability_currency.insert(s("AV"), BudgetCurrency::Object);
    start(&mut k, "PM7", d(2026, 4, 1));
    let b = BudgetDoc {
        date: d(2026, 4, 2),
        kind: BudgetKind::Original,
        lines: vec![BudgetLine { element: s("PM7"), year: None, amount: dec("9012340") }],
        text: String::new(),
    };
    ok(&mut k, &proj_req(ProjectsRequest::BudgetInCurrency(BudgetInCurrency { doc: b, currency: s("INR") })));
    assert_eq!(k.state.projects.budget_of("PM7", None), dec("100000"));
    assert_eq!(avccur::budget_currency(&k.config, "PM7.1"), "EUR");
    let (doc, msgs) = ok_msgs(&mut k, &cost(d(2026, 5, 5), "600500", "8561723", "PM7.1"));
    assert_eq!(ledger(&doc), vec![ln("111400", None, "-8561723", "-8561723", "-103153.29"), ln("600500", None, "8561723", "8561723", "103153.29")]);
    assert!(msgs.iter().any(|m| m.starts_with("PROJ-050 ") && m.contains("95")), "{msgs:?}");
    let e = projects_refusal(refused(&mut k, &cost(d(2026, 5, 6), "600500", "901234", "PM7.1")));
    assert_eq!(e, ProjectsRejection::BudgetExceeded { element: s("PM7"), year: None, budget: dec("100000"), assigned: dec("105000") });
}

/// PROJ-081: requisition R-1 of 1,00,000 on PM7.3 becomes purchase order PO-E for EUR 1,000
/// (INR 90,123.40 at 90.1234): the order commits 90,123.40, the requisition keeps 9,876.60; the
/// element's commitment stays 1,00,000. Closing the requisition leaves the order's 90,123.40.
/// A closed requisition is not converted again. No ledger lines.
#[test]
fn projects_081_purchase_order_from_requisition_in_foreign_currency() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &requisition("R-1", d(2026, 5, 10), "PM7.3", "100000"));
    let line = |po: &str| {
        let l = OrderLine {
            material: None,
            account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: None, object: Some(s("PM7.3")) }),
            ..matfx::ol(10, "", "1", "1000")
        };
        matfx::order(po, "V-1", "EUR", d(2026, 5, 12), vec![l])
    };
    let conv = |po: &str| {
        proj_req(ProjectsRequest::OrderFromRequisition(Box::new(OrderFromRequisition { requisition: s("R-1"), order: line(po), close: false })))
    };
    let doc = ok(&mut k, &conv("PO-E"));
    assert!(doc.lines.is_empty());
    let req: Vec<(String, Decimal)> =
        doc.projects.as_deref().map(|r| r.requisitions.iter().map(|q| (q.number.clone(), q.open)).collect()).unwrap_or_default();
    assert_eq!(req, vec![(s("R-1"), dec("-90123.40"))]);
    assert!(k.state.logistics.orders.contains_key("PO-E"));
    assert_eq!(k.state.projects.requisitions.get("R-1").map(|q| q.open), Some(dec("9876.60")));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.3", None), dec("100000"));
    ok(&mut k, &requisition("R-1", d(2026, 5, 13), "PM7.3", "0"));
    assert_eq!(commit::commitment_of(&k.config, &k.state, "PM7.3", None), dec("90123.40"));
    assert_eq!(projects_refusal(refused(&mut k, &conv("PO-F"))), ProjectsRejection::Requisition("the requisition is closed"));
}

fn venture() -> JointVenture {
    JointVenture {
        venture: s("JV-1"),
        partners: vec![
            VenturePartner { partner: s("C-4"), account: s("180300"), share: dec("30") },
            VenturePartner { partner: s("C-2"), account: s("180300"), share: dec("20") },
        ],
        recovery_account: s("601500"),
        not_billable: [s("606010")].into_iter().collect(),
        doc_type: s("JE"),
    }
}

/// PROJ-019: PM7 is run as a joint venture: C-4 holds 30 %, C-2 20 %, the operator 50 %. Shared
/// costs: 8,30,000 (600500) + 4,15,000 (510900) = 12,45,000; selling cost 1,66,000 (606010) is
/// not billable. The run bills C-4 3,73,500 (USD 4,500) and C-2 2,49,000 (USD 3,000) and credits
/// 6,22,500 (USD 7,500) on 601500 with PM7: the project keeps 7,88,500. After 83,000 more on
/// PM7.3 the next run bills only the difference: 24,900 (USD 300) and 16,600 (USD 200), credit
/// 41,500 (USD 500). A run with nothing new is refused; a project without a venture too.
#[test]
fn projects_019_joint_venture_cost_sharing() {
    let mut k = kernel();
    k.config.projects.ventures.insert(s("PM7"), venture());
    assert_eq!(venture().operator_share(), dec("50"));
    start(&mut k, "PM7", d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "830000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "510900", "415000", "PM7.2"));
    ok(&mut k, &cost(d(2026, 5, 7), "606010", "166000", "PM7.2"));
    let run = |day: u32, m: u32| proj_req(ProjectsRequest::JvBilling(JvBilling { project: s("PM7"), date: d(2026, m, day) }));
    let may = ok(&mut k, &run(31, 5));
    assert_eq!(
        partner_lines(&may),
        vec![
            (s("180300"), Some(s("C-2")), None, dec("249000"), dec("3000")),
            (s("180300"), Some(s("C-4")), None, dec("373500"), dec("4500")),
            (s("601500"), None, Some(s("PM7")), dec("-622500"), dec("-7500")),
        ]
    );
    let project: Decimal = ["PM7", "PM7.1", "PM7.2", "PM7.3"].iter().map(|w| obj_bal(&k, &wbs_obj(w))).sum();
    assert_eq!(project, dec("788500"));
    assert!(matches!(projects_refusal(refused(&mut k, &run(31, 5))), ProjectsRejection::Invalid(_)));
    ok(&mut k, &cost(d(2026, 6, 5), "600500", "83000", "PM7.3"));
    let june = ok(&mut k, &run(30, 6));
    assert_eq!(
        partner_lines(&june),
        vec![
            (s("180300"), Some(s("C-2")), None, dec("16600"), dec("200")),
            (s("180300"), Some(s("C-4")), None, dec("24900"), dec("300")),
            (s("601500"), None, Some(s("PM7")), dec("-41500"), dec("-500")),
        ]
    );
    assert_eq!(jv::billed(&k.state, "PM7", "C-4"), dec("398400"));
    let cap = proj_req(ProjectsRequest::JvBilling(JvBilling { project: s("CAP"), date: d(2026, 6, 30) }));
    assert!(matches!(projects_refusal(refused(&mut k, &cap)), ProjectsRejection::Unknown { .. }));
}

/// PROJ-104: the two down-payment kinds report distinct transaction names; a grant for the
/// former shared name "ProjectsDownPayment" still covers both.
#[test]
fn projects_104_down_payment_transaction_names() {
    let cwip = ProjectsRequest::CwipDownPayment(CwipDownPayment {
        element: s("CAP.1"),
        date: d(2026, 6, 1),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        amount: dec("1000"),
        bank_account: s("111400"),
        text: String::new(),
    });
    assert_eq!(cwip.transaction(), "ProjectsCwipDownPayment");
    assert_eq!(ledger_kernel::projects::legacy_transaction("ProjectsCwipDownPayment"), Some("ProjectsDownPayment"));
    assert_eq!(ledger_kernel::projects::legacy_transaction("ProjectsVendorDownPayment"), Some("ProjectsDownPayment"));
    assert_eq!(ledger_kernel::projects::legacy_transaction("ProjectsBudget"), None);
}
