//! Customer service, remaining rows (the service spec): an onerous annual
//! maintenance contract (SRV-034).

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::revenue::*;
use ledger_kernel::sample::dec;
use ledger_kernel::service;
use ledger_kernel::*;
use rust_decimal::Decimal;

/// SRV-034: annual maintenance contract of 1,20,000 from 1 Apr 2026, invoiced in advance and
/// held as a revenue contract with one time-based obligation (earned evenly by day).
/// - Run 30 Sep: half the year earned: Dr clearing 1,20,000 / Cr 865000 60,000 / Cr contract
///   liability 60,000.
/// - 30 Sep: the visits of the last six months are expected to cost 90,000 against 60,000 still
///   to be earned: provision 30,000 (Dr 772400 / Cr 495400; group at 83: 361.45).
/// - 31 Dec: nine months earned (30,000 left), three months of visits expected at 42,000:
///   provision 12,000, Dr 495400 / Cr 772400 18,000.
/// - 31 Mar 2027: the year is over, nothing to come: the last 12,000 is released.
#[test]
fn srv_034_onerous_maintenance_contract() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 4, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "120000")]));
    create(
        &mut k,
        contract(
            "AMC-1",
            "C-4",
            d(2026, 4, 1),
            vec![with_items(ob("AMC", "120000", Method::Time { start: d(2026, 4, 1), months: 12 }, "865000"), &[(&o, 10)])],
        ),
    );
    let inv = bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "120000"), ("274800", "-120000")]));
    let sep = ok(&mut k, &rev(RevenueRequest::Run(RevenueRun { date: d(2026, 9, 30), contract: Some(s("AMC-1")) })));
    assert_eq!(by_account(&sep), amounts(&[("274800", "120000"), ("865000", "-60000"), ("843300", "-60000")]));

    let assess = |date: Date, cost: &str| {
        rev(RevenueRequest::Onerous(onerous::Onerous { contract: s("AMC-1"), date, remaining_cost: dec(cost), exit_cost: None }))
    };
    let first = ok(&mut k, &assess(d(2026, 9, 30), "90000"));
    assert_eq!(by_account(&first), amounts(&[("772400", "30000"), ("495400", "-30000")]));
    let g: Vec<Decimal> = first.lines.iter().map(|l| l.group).collect();
    assert_eq!(g, vec![dec("361.45"), dec("-361.45")]);

    let dec31 = ok(&mut k, &assess(d(2026, 12, 31), "42000"));
    assert_eq!(by_account(&dec31), amounts(&[("772400", "-18000"), ("495400", "18000")]));
    let end = ok(&mut k, &assess(d(2027, 3, 31), "0"));
    assert_eq!(by_account(&end), amounts(&[("772400", "-12000"), ("495400", "12000")]));
    assert_eq!(bal(&k, "495400"), Decimal::ZERO);
    assert_eq!(rev_refusal(refused(&mut k, &assess(d(2027, 3, 31), "0"))), RevenueRejection::NothingDue);
}

/// The revenue company with service orders (labour 1,500 an hour) and controlling: the
/// service cost accounts are primary cost types; service order S1 has a controlling order
/// master of the same number, settled 60 % to the profitability segment (customer C-4, product
/// SV-1) and 40 % to cost centre CC-100 with the internal settlement element 993300.
fn controlling_service_cfg() -> Config {
    use ledger_kernel::controlling;
    let mut c = rcfg();
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, name) in [
        ("844500", "Service: labour"),
        ("845400", "Service: labour absorbed"),
        ("845100", "Service: external services and expenses"),
        ("845700", "Service costs settled"),
        ("846000", "Cost of services sold"),
        ("846300", "Goodwill service"),
    ] {
        c.accounts.insert(s(no), pl(name));
    }
    for (k, v) in [("SV", Series::new("SV", 8, false, None)), ("SC", Series::new("SC", 8, false, None)), ("CO", Series::new("CO", 8, false, None))] {
        c.series.insert(s(k), v);
    }
    c.service = service::ServiceConfig {
        doc_type: s("SV"),
        record_doc_type: s("SC"),
        labour_cost: s("844500"),
        labour_absorption: s("845400"),
        activity_rates: [(s("FITTER"), dec("1500"))].into_iter().collect(),
        external_cost: s("845100"),
        settle_credit: s("845700"),
        cost_of_service: s("846000"),
        goodwill: s("846300"),
        ..service::ServiceConfig::default()
    };
    let mut k = controlling::ControllingConfig { doc_type: s("CO"), ..controlling::ControllingConfig::default() };
    for (no, name, cat) in [
        ("844500", "Service labour", controlling::ElementCategory::Primary),
        ("845100", "Service expenses", controlling::ElementCategory::Primary),
        ("993300", "Internal settlement", controlling::ElementCategory::InternalSettlement),
    ] {
        k.cost_elements.insert(s(no), controlling::CostElement { name: s(name), category: cat });
    }
    k.cost_centers.insert(s("CC-100"), controlling::CostCenterLink::default());
    k.settlement_profiles.insert(
        s("SP"),
        controlling::SettlementProfile {
            internal_element: s("993300"),
            external_account: s("845700"),
            by_cost_element: false,
            area_exclusions: Default::default(),
        },
    );
    let pct = |receiver: controlling::Receiver, p: &str| controlling::Distribution {
        receiver,
        share: controlling::SettleShare::Percent(dec(p)),
        kind: controlling::RuleKind::Periodic,
        from: None,
        to: None,
    };
    let segment: std::collections::BTreeMap<String, String> = [(s("customer"), s("C-4")), (s("product"), s("SV-1"))].into_iter().collect();
    k.orders.insert(
        s("S1"),
        controlling::OrderMaster {
            description: s("Goodwill visit at C-4"),
            kind: controlling::OrderKind::Maintenance,
            settlement: vec![pct(controlling::Receiver::Market(segment), "60"), pct(controlling::Receiver::CostCenter(s("CC-100")), "40")],
            settlement_profile: Some(s("SP")),
            ..controlling::OrderMaster::default()
        },
    );
    c.controlling = k;
    c
}

/// SRV-029: goodwill service order S1 with 4 fitter hours (6,000: Dr 844500 / Cr 845400) and an
/// expense of 2,000 (Dr 845100 / Cr bank). The cost lines carry controlling order S1, so the
/// order holds 844500 6,000 and 845100 2,000 in controlling. The controlling settlement moves
/// the 8,000 to the profitability segment (4,800) and cost centre CC-100 (3,200) on element
/// 993300 without a ledger line; the service settlement keeps its ledger posting (Dr goodwill
/// 846300 / Cr 845700 8,000). A service order without a controlling order master is unchanged
/// (its cost lines carry no cost object and the cost type is refused without one).
#[test]
fn srv_029_service_order_costs_in_controlling() {
    use ledger_kernel::controlling::{self, Obj};
    let mut k = Kernel::new(controlling_service_cfg());
    let svc = |r: service::ServiceRequest| Request::Service(Box::new(r));
    let cost = |order: &str, date: Date, entry: service::CostEntry| {
        svc(service::ServiceRequest::Cost(Box::new(service::OrderCost { order: s(order), date, entry, billable: None })))
    };
    let sorder = |id: &str| {
        svc(service::ServiceRequest::Order(Box::new(service::ServiceOrder {
            id: s(id),
            date: d(2026, 10, 1),
            customer: s("C-4"),
            kind: service::OrderKind::Goodwill,
            machine: None,
            sales_order: None,
            equipment: None,
        })))
    };
    ok(
        &mut k,
        &Request::Controlling(controlling::ControllingRequest::Status(controlling::StatusChange {
            object: Obj::order("S1"),
            date: d(2026, 10, 1),
            action: controlling::StatusAction::Release,
        })),
    );
    ok(&mut k, &sorder("S1"));
    let lab = ok(&mut k, &cost("S1", d(2026, 10, 5), service::CostEntry::Labour { activity: s("FITTER"), hours: dec("4") }));
    assert_eq!(by_account(&lab), amounts(&[("844500", "6000"), ("845400", "-6000")]));
    assert!(lab.lines.iter().filter(|l| l.account == "844500").all(|l| l.controlling == Some(controlling::ControllingAssign::order("S1"))));
    let exp = ok(&mut k, &cost("S1", d(2026, 10, 6), service::CostEntry::Expense { amount: dec("2000"), credit: s("111400") }));
    assert_eq!(by_account(&exp), amounts(&[("845100", "2000"), ("111400", "-2000")]));
    let vals: Vec<(String, Decimal)> =
        controlling::values(&k.state, &Obj::order("S1"), None).into_iter().map(|(e, v)| (e, v.local)).filter(|x| !x.1.is_zero()).collect();
    assert_eq!(vals, vec![(s("844500"), dec("6000")), (s("845100"), dec("2000"))]);

    let st = ok(
        &mut k,
        &Request::Controlling(controlling::ControllingRequest::Settle(controlling::Settle {
            sender: Obj::order("S1"),
            date: d(2026, 10, 31),
            full: true,
        })),
    );
    assert!(st.lines.is_empty(), "settlement to a segment and a cost centre has no ledger effect: {:?}", st.lines);
    let segment = Obj::Market([(s("customer"), s("C-4")), (s("product"), s("SV-1"))].into_iter().collect());
    assert_eq!(k.state.controlling.balance(&Obj::order("S1"), None).local, Decimal::ZERO);
    assert_eq!(k.state.controlling.balance(&segment, None).local, dec("4800"));
    assert_eq!(k.state.controlling.balance(&Obj::cc("CC-100"), None).local, dec("3200"));
    let cc: Vec<(String, Decimal)> = controlling::values(&k.state, &Obj::cc("CC-100"), None).into_iter().map(|(e, v)| (e, v.local)).collect();
    assert_eq!(cc, vec![(s("993300"), dec("3200"))]);

    ok(&mut k, &svc(service::ServiceRequest::Complete { order: s("S1"), date: d(2026, 10, 31) }));
    let set = ok(&mut k, &svc(service::ServiceRequest::Settle { order: s("S1"), date: d(2026, 10, 31) }));
    assert_eq!(by_account(&set), amounts(&[("846300", "8000"), ("845700", "-8000")]));

    // Without a controlling order master the cost type needs another cost object.
    ok(&mut k, &sorder("S2"));
    assert!(matches!(
        refused(&mut k, &cost("S2", d(2026, 10, 7), service::CostEntry::Labour { activity: s("FITTER"), hours: dec("1") })),
        Rejection::Controlling(controlling::ControllingRejection::CostObjectRequired { .. })
    ));
}
