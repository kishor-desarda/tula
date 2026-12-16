//! Billing on projects (the project system spec sections K and L, project system part 5):
//! down-payment requests and down payments with the project element, down payments to vendors with
//! the element, periodic billing, instalments and retention, and resource-related billing
//! combined with a fixed-price part and down payments (the billing plan on a project element
//! without a sales order, PROJ-101, is tested in `projects_budget`). Amounts in INR; April-March
//! year (June = period 3).

mod projects_common;
use projects_common::*;

use ledger_kernel::projects::*;
use ledger_kernel::sales::plans::{BillingPlan, DownPayment, PlanDate, PlanKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn customer_dp(order: &Document, request: Option<&Document>, date: Date, amount: &str) -> Request {
    sdfx::sales(SalesRequest::DownPayment(Box::new(DownPayment {
        date,
        order: order.number.clone(),
        request: request.map(|r| r.number.clone()),
        bank_account: s("111400"),
        amount: dec(amount),
        tax_code: None,
        rate: None,
    })))
}

fn wbs_of(doc: &Document, account: &str) -> Option<String> {
    doc.lines.iter().find(|l| l.account == account).and_then(|l| l.controlling.as_ref()).and_then(|c| c.wbs.clone())
}

fn plan_src(o: &Document, index: usize) -> Source {
    Source::Plan { order: o.number.clone(), item: 10, index }
}

/// PROJ-103: the contract item on PM7 has a billing plan with a 10 % down payment of
/// 1,00,00,000: the request (10,00,000) is listed on PM7 as open; the customer pays it: Dr bank
/// / Cr advances 184500 with PM7 (statistical value), the request is closed. Project result valuation
/// in July (cost 40,00,000 of 80,00,000: revenue 50,00,000) shows the contract asset net of
/// the advance: 40,00,000, with 10,00,000 on the down-payment offset.
#[test]
fn projects_103_down_payment_request_and_payment_with_wbs() {
    let mut k = kernel();
    if let Some(m) = k.config.controlling.projects.get_mut("PM7") {
        m.results_analysis = Some(ledger_kernel::controlling::ResultsAnalysisKey {
            method: ledger_kernel::controlling::RaMethod::Poc,
            planned_revenue: dec("10000000"),
            planned_cost: dec("8000000"),
            accounts: ctrlfx::ra_accounts(),
            down_payment_accounts: [s("184500")].into_iter().collect(),
            ..Default::default()
        });
    }
    start(&mut k, "PM7", d(2026, 4, 1));
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 6, 1), kind: PlanKind::DownPayment, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2027, 3, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let it = OrderItem { wbs: Some(s("PM7")), ..planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "10000000"), plan) };
    let o = order(&mut k, so(d(2026, 5, 2), "C-4", vec![it]));
    let rq = ok(&mut k, &bill_req(billing("DPR", d(2026, 6, 1), vec![plan_src(&o, 0)])));
    assert!(rq.lines.is_empty());
    let rows = bplan::down_payment_requests(&k.config, &k.state, "PM7");
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].element.as_str(), rows[0].amount, rows[0].open), ("PM7", dec("1000000"), true));

    let dp = ok(&mut k, &customer_dp(&o, Some(&rq), d(2026, 7, 1), "1000000"));
    assert_eq!(by_account(&dp), amounts(&[("111400", "1000000"), ("184500", "-1000000")]));
    assert_eq!(wbs_of(&dp, "184500"), Some(s("PM7")));
    assert!(!bplan::down_payment_requests(&k.config, &k.state, "PM7")[0].open);
    ok(&mut k, &cost(d(2026, 5, 5), "600500", "1000000", "PM7.1"));
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "3000000", "PM7.2"));
    let ra = ok(
        &mut k,
        &ctrl_req(ledger_kernel::controlling::ControllingRequest::ResultsAnalysis(ledger_kernel::controlling::RaRun {
            wbs: s("PM7"),
            date: d(2026, 7, 31),
        })),
    );
    assert_eq!(by_account(&ra), amounts(&[("842700", "4000000"), ("861500", "-5000000"), ("231010", "1000000")]));
}

/// PROJ-104: a down payment of 30,000 to supplier V-1 for the coating line's machines (CAP.1,
/// purchase order of 1,20,000): Dr vendor advances 223600 (V-1, with CAP.1) / Cr bank. The
/// order commitment stays 1,20,000; a customer account is refused.
#[test]
fn projects_104_vendor_down_payment_with_wbs() {
    let mut k = kernel();
    k.config.accounts.insert(s("223600"), Account::new("Advances to vendors", AccountKind::Vendor, false));
    k.config.apar.special_ledger.push(ledger_kernel::items::SpecialLedger {
        kind: AccountKind::Vendor,
        indicator: s("A"),
        description: s("Down payment"),
        class: ledger_kernel::items::SpecialClass::DownPayment,
        accounts: [(s("220900"), s("223600"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    start(&mut k, "CAP", d(2026, 4, 1));
    ok(&mut k, &po_wbs("PO-1", d(2026, 5, 2), "CAP.1", "10", "12000", false));
    let vdp = |account: &str, element: &str| {
        proj_req(ProjectsRequest::VendorDownPayment(Box::new(VendorDownPayment {
            element: s(element),
            down_payment: ledger_kernel::special::DownPayment {
                date: d(2026, 5, 10),
                doc_type: s("CR"),
                currency: s("INR"),
                account: s(account),
                partner: s("V-1"),
                indicator: Some(s("A")),
                amount: dec("30000"),
                bank: s("111400"),
                request: None,
                tax: vec![],
                rate: None,
                text: String::new(),
                reference: None,
            },
        })))
    };
    assert!(matches!(projects_refusal(refused(&mut k, &vdp("180300", "CAP.1"))), ProjectsRejection::Invalid(_)));
    assert!(matches!(projects_refusal(refused(&mut k, &vdp("220900", "NOPE"))), ProjectsRejection::Unknown { .. }));
    let doc = ok(&mut k, &vdp("220900", "CAP.1"));
    assert_eq!(by_account(&doc), amounts(&[("223600", "30000"), ("111400", "-30000")]));
    assert_eq!(wbs_of(&doc, "223600"), Some(s("CAP.1")));
    assert_eq!(ledger_kernel::projects::commit::commitment_of(&k.config, &k.state, "CAP.1", None), dec("120000"));
}

/// PROJ-105: annual maintenance on the site service, billed 30,000 a quarter in advance: each
/// invoice puts 30,000 revenue on SRV; after two quarters SRV has 60,000 revenue.
#[test]
fn projects_105_periodic_billing_on_project() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 4, 1));
    let plan = BillingPlan::Periodic { start: d(2026, 4, 1), end: d(2027, 3, 31), months: 3, in_advance: true };
    let it = OrderItem { wbs: Some(s("SRV")), ..planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "30000"), plan) };
    let o = order(&mut k, so(d(2026, 4, 1), "C-4", vec![it]));
    for (i, date) in [d(2026, 4, 1), d(2026, 7, 1)].into_iter().enumerate() {
        let inv = ok(&mut k, &bill_req(billing("INV", date, vec![plan_src(&o, i)])));
        assert_eq!(by_account(&inv), amounts(&[("865000", "-30000"), ("180300", "30000")]));
        assert_eq!(wbs_of(&inv, "865000"), Some(s("SRV")));
    }
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("SRV")), amounts(&[("865000", "-60000")]));
    assert_eq!(hierarchy_row(&k, "SRV", "SRV").revenue, dec("60000"));
}

/// PROJ-106: the erection service on PM7 (1,00,000) is invoiced with instalment terms: 10,000
/// now, 80,000 in 30 days and 10,000 retention after a year (three open items); the revenue
/// of 1,00,000 is on PM7.
#[test]
fn projects_106_instalments_and_retention_on_project() {
    let mut k = kernel();
    start(&mut k, "PM7", d(2026, 4, 1));
    let it = OrderItem { wbs: Some(s("PM7")), ..manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000") };
    let o = order(&mut k, SalesOrder { terms: Some(s("INST")), ..so(d(2026, 6, 1), "C-4", vec![it]) });
    let inv = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 1), vec![Source::Order(o.number.clone())])));
    let parts: Vec<(Decimal, Option<String>)> =
        inv.lines.iter().filter(|l| l.role == LineRole::Customer).map(|l| (l.local, l.terms.clone())).collect();
    assert_eq!(parts, vec![(dec("10000"), Some(s("IMM"))), (dec("80000"), Some(s("N30"))), (dec("10000"), Some(s("N365")))]);
    assert_eq!(wbs_of(&inv, "865000"), Some(s("PM7")));
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("PM7")), amounts(&[("865000", "-100000")]));
}

/// PROJ-110: the site service is a mixed contract: a fixed price of 1,00,000 (closing date of the
/// item's billing plan, 10 % down payment of 10,000 received in May) plus resources billed at
/// cost (labour 6,000 + 20 % = 7,200; expenses 30,000 at cost). One final invoice bills both
/// (1,37,200 revenue on SRV) and deducts the advance: Dr advances 10,000; the customer owes
/// 1,27,200.
#[test]
fn projects_110_resource_related_billing_with_fixed_price_and_down_payment() {
    let mut k = kernel();
    start(&mut k, "SRV", d(2026, 5, 1));
    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 5, 1), kind: PlanKind::DownPayment, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2026, 6, 30), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let it = OrderItem { wbs: Some(s("SRV")), ..planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "100000"), plan) };
    let contract = order(&mut k, so(d(2026, 5, 1), "C-4", vec![it]));
    let dp = ok(&mut k, &customer_dp(&contract, None, d(2026, 5, 3), "10000"));
    assert_eq!(wbs_of(&dp, "184500"), Some(s("SRV")));
    ok(
        &mut k,
        &ctrl_req(ledger_kernel::controlling::ControllingRequest::ActivityAllocation(ledger_kernel::controlling::alloc::ActivityAllocation {
            date: d(2026, 5, 5),
            cost_center: s("CC-PROD"),
            activity: s("LAB"),
            receiver: wbs_obj("SRV.1"),
            quantity: dec("10"),
        })),
    );
    ok(&mut k, &cost(d(2026, 5, 6), "600500", "30000", "SRV.1"));
    let req = ok(
        &mut k,
        &proj_req(ProjectsRequest::ResourceBilling(Box::new(ResourceBilling {
            date: d(2026, 6, 30),
            element: s("SRV"),
            profile: s("RRB"),
            sold_to: s("C-4"),
            upto: d(2026, 6, 30),
            reject: Default::default(),
            postpone: Default::default(),
        }))),
    );
    let fin = BillingRequest {
        clear_down_payments: true,
        ..billing("INV", d(2026, 6, 30), vec![Source::Order(req.number.clone()), plan_src(&contract, 1)])
    };
    let inv = ok(&mut k, &bill_req(fin));
    assert_eq!(by_account(&inv), amounts(&[("865000", "-137200"), ("184500", "10000"), ("180300", "127200")]));
    assert_eq!(bal(&k, "184500"), Decimal::ZERO);
    assert_eq!(ctrlfx::obj_values(&k, &wbs_obj("SRV")).get("865000").copied(), Some(dec("-137200")));
}
