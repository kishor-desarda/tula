//! Customer service and warranty (the service spec): warranty provision at sale per
//! machine serial number, its use by warranty orders and claims, re-measurement, unwinding and
//! release at expiry; service orders with spare parts, labour, external services and expenses;
//! resource-related billing through a sales order; work in process; settlement by order kind;
//! maintenance contracts; vendor recovery claims.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::service::*;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn scfg() -> Config {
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
    for (k, desc, kind) in [
        ("GI_SVC", "Spare part to service order", MovementKind::Issue),
        ("GR_SVC", "Spare part back from service order", MovementKind::Receipt),
        ("GR_SVC_DEFECT", "Defective unit or part from service order", MovementKind::Receipt),
    ] {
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
        received_movement: s("GR_SVC_DEFECT"),
        superior: Default::default(),
        inherit_superior: false,
    };
    c
}

fn srv(r: ServiceRequest) -> Request {
    Request::Service(Box::new(r))
}

fn srv_refusal(e: Rejection) -> ServiceRejection {
    match e {
        Rejection::Service(x) => x,
        other => panic!("not a service rejection: {other:?}"),
    }
}

fn sorder(id: &str, date: Date, kind: OrderKind, machine: Option<&str>, sales_order: Option<&Document>) -> Request {
    srv(ServiceRequest::Order(Box::new(ServiceOrder {
        id: s(id),
        date,
        customer: s("C-4"),
        kind,
        machine: machine.map(s),
        sales_order: sales_order.map(|d| d.number.clone()),
        equipment: None,
    })))
}

fn cost(order: &str, date: Date, entry: CostEntry) -> Request {
    srv(ServiceRequest::Cost(Box::new(OrderCost { order: s(order), date, entry, billable: None })))
}

fn spare(qty: &str) -> CostEntry {
    CostEntry::Spare { material: s("SP-1"), plant: s(PLANT), quantity: dec(qty) }
}

fn labour(hours: &str) -> CostEntry {
    CostEntry::Labour { activity: s("FITTER"), hours: dec(hours) }
}

fn external(amount: &str) -> CostEntry {
    CostEntry::External { vendor: s("V-2"), amount: dec(amount), reference: s("SUB-1") }
}

fn complete(k: &mut Kernel, order: &str, date: Date) {
    ok(k, &srv(ServiceRequest::Complete { order: s(order), date }));
}

fn settle(order: &str, date: Date) -> Request {
    srv(ServiceRequest::Settle { order: s(order), date })
}

/// Two paper machines of 50,00,000 billed; warranty 2 % for 12 months per serial number.
fn machines(k: &mut Kernel, serials: &[&str], date: Date) -> Document {
    let n = serials.len().to_string();
    let o = order(k, so(date, "C-4", vec![manual(item(10, "FG-1", &n, "SRV"), "PRICE", "5000000")]));
    let inv = bill(k, "INV", date, vec![of_order(&o)]);
    let p = Provide { billing: inv.number.clone(), date, serials: [(10, serials.iter().map(|x| s(x)).collect())].into_iter().collect(), start: None };
    ok(k, &srv(ServiceRequest::Provide(Box::new(p))))
}

fn remaining(k: &Kernel, machine: &str) -> Decimal {
    provision_report(&k.state).iter().find(|r| r.machine == machine).map(|r| r.remaining).unwrap_or_else(|| panic!("no machine {machine}"))
}

/// SRV-001-003, 005, 007, 008, 012-020, 024, 029, 041, 044: provision 2 % of 1,00,00,000 = 2,00,000 (1,00,000 per serial);
/// warranty of MNT-002 starts at commissioning (1 Sep). A warranty order for MNT-001 uses spares
/// (3 issued at 5,000, 1 returned), 10 fitter hours (15,000) and a subcontractor (20,000):
/// 45,000 settled to the provision. A second order of 80,000 takes the remaining 55,000 and
/// 25,000 goes to warranty expense. MNT-002's unused 1,00,000 is released at expiry.
#[test]
fn srv_005_007_008_provision_use_and_release() {
    let mut k = Kernel::new(scfg());
    stock(&mut k, "SP-1", "10", "50000");
    let prov = machines(&mut k, &["MNT-001", "MNT-002"], d(2026, 7, 1));
    assert_eq!(by_account(&prov), amounts(&[("713300", "200000"), ("498100", "-200000")]));
    let again = Provide { billing: prov.reference.clone().unwrap_or_default(), date: d(2026, 7, 2), serials: Default::default(), start: None };
    assert!(matches!(srv_refusal(refused(&mut k, &srv(ServiceRequest::Provide(Box::new(again))))), ServiceRejection::AlreadyProvided { .. }));
    ok(&mut k, &srv(ServiceRequest::Start { machine: s("MNT-002"), date: d(2026, 9, 1) }));
    assert_eq!(check(&k.state, "MNT-002", d(2026, 8, 1)), WarrantyCheck::BeforeStart);
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W0", d(2026, 8, 1), OrderKind::Warranty, Some("MNT-002"), None))),
        ServiceRejection::Warranty(WarrantyCheck::BeforeStart)
    );
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W0", d(2026, 8, 1), OrderKind::Warranty, Some("MNT-9"), None))),
        ServiceRejection::Warranty(WarrantyCheck::NoWarranty)
    );

    ok(&mut k, &sorder("W1", d(2026, 10, 1), OrderKind::Warranty, Some("MNT-001"), None));
    let sp = ok(&mut k, &cost("W1", d(2026, 10, 2), spare("3")));
    assert_eq!(by_account(&sp), amounts(&[("844800", "15000"), ("840900", "-15000")]));
    let back = ok(&mut k, &cost("W1", d(2026, 10, 3), CostEntry::SpareReturn { material: s("SP-1"), plant: s(PLANT), quantity: dec("1") }));
    assert_eq!(by_account(&back), amounts(&[("844800", "-5000"), ("840900", "5000")]));
    assert!(matches!(
        srv_refusal(refused(
            &mut k,
            &cost("W1", d(2026, 10, 3), CostEntry::SpareReturn { material: s("SP-1"), plant: s(PLANT), quantity: dec("3") })
        )),
        ServiceRejection::ReturnTooLarge { .. }
    ));
    let lab = ok(&mut k, &cost("W1", d(2026, 10, 4), labour("10")));
    assert_eq!(by_account(&lab), amounts(&[("844500", "15000"), ("845400", "-15000")]));
    let ext = ok(&mut k, &cost("W1", d(2026, 10, 5), external("20000")));
    assert_eq!(rows(&ext), vec![(s("845100"), None, dec("20000")), (s("220900"), Some(s("V-2")), dec("-20000"))]);
    assert_eq!(srv_refusal(refused(&mut k, &settle("W1", d(2026, 10, 6)))), ServiceRejection::Status { order: s("W1"), status: Status::Open });
    complete(&mut k, "W1", d(2026, 10, 6));
    assert!(matches!(srv_refusal(refused(&mut k, &cost("W1", d(2026, 10, 7), labour("1")))), ServiceRejection::Status { .. }));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 10, 7), &lab.number)), Rejection::ReversalBlocked { .. }));
    let st1 = ok(&mut k, &settle("W1", d(2026, 10, 31)));
    assert_eq!(by_account(&st1), amounts(&[("498100", "45000"), ("845700", "-45000")]));
    assert_eq!(remaining(&k, "MNT-001"), dec("55000"));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 10, 31), &prov.number)), Rejection::ReversalBlocked { .. }));

    ok(&mut k, &sorder("W2", d(2026, 11, 1), OrderKind::Warranty, Some("MNT-001"), None));
    ok(&mut k, &cost("W2", d(2026, 11, 2), external("80000")));
    // Extra work the customer pays for: billable, so not from the provision.
    ok(&mut k, &srv(ServiceRequest::Cost(Box::new(OrderCost { order: s("W2"), date: d(2026, 11, 2), entry: labour("2"), billable: Some(true) }))));
    complete(&mut k, "W2", d(2026, 11, 3));
    let st2 = ok(&mut k, &settle("W2", d(2026, 11, 30)));
    assert_eq!(by_account(&st2), amounts(&[("846000", "3000"), ("498100", "55000"), ("713300", "25000"), ("845700", "-83000")]));
    // A settlement is reversed exactly and posted again.
    ok(&mut k, &sample::reverse(d(2026, 11, 30), &st2.number));
    assert_eq!(remaining(&k, "MNT-001"), dec("55000"));
    ok(&mut k, &settle("W2", d(2026, 11, 30)));
    assert_eq!(remaining(&k, "MNT-001"), Decimal::ZERO);

    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W3", d(2027, 8, 1), OrderKind::Warranty, Some("MNT-001"), None))),
        ServiceRejection::Warranty(WarrantyCheck::Expired)
    );
    let exp = ok(&mut k, &srv(ServiceRequest::Expiry { date: d(2027, 9, 30) }));
    assert_eq!(by_account(&exp), amounts(&[("498100", "100000"), ("713300", "-100000")]));
    assert_eq!(bal(&k, "498100"), Decimal::ZERO);
    assert_eq!(srv_refusal(refused(&mut k, &srv(ServiceRequest::Expiry { date: d(2027, 9, 30) }))), ServiceRejection::NothingDue);
}

/// SRV-013, 016, 018, 020-022, 026: resource-related order: 20 fitter hours (30,000), 2 spares
/// (10,000), travel 5,000: work in process 45,000 at the end of October; the billing request
/// bills spares +10 % (11,000), labour +20 % (36,000), travel at cost (5,000) = 52,000 through a
/// sales order and sales billing; work in process cleared; settlement to cost of services sold.
#[test]
fn srv_021_026_resource_related_billing_and_wip() {
    let mut k = Kernel::new(scfg());
    stock(&mut k, "SP-1", "10", "50000");
    ok(&mut k, &sorder("R1", d(2026, 10, 1), OrderKind::ResourceRelated, None, None));
    ok(&mut k, &cost("R1", d(2026, 10, 2), labour("20")));
    ok(&mut k, &cost("R1", d(2026, 10, 2), spare("2")));
    let tr = ok(&mut k, &cost("R1", d(2026, 10, 3), CostEntry::Expense { amount: dec("5000"), credit: s("111400") }));
    assert_eq!(by_account(&tr), amounts(&[("845100", "5000"), ("111400", "-5000")]));
    let w = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 10, 31) }));
    assert_eq!(by_account(&w), amounts(&[("844200", "45000"), ("847200", "-45000")]));
    complete(&mut k, "R1", d(2026, 10, 31));
    assert_eq!(srv_refusal(refused(&mut k, &settle("R1", d(2026, 10, 31)))), ServiceRejection::UnbilledCosts(s("R1")));
    let req = ok(&mut k, &srv(ServiceRequest::BillingRequest { order: s("R1"), date: d(2026, 11, 5) }));
    assert!(req.lines.is_empty());
    assert_eq!(
        srv_refusal(refused(&mut k, &srv(ServiceRequest::BillingRequest { order: s("R1"), date: d(2026, 11, 6) }))),
        ServiceRejection::NothingDue
    );
    let inv = bill(&mut k, "INV", d(2026, 11, 6), vec![of_order(&req)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "52000"), ("865000", "-52000")]));
    let w2 = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 11, 30) }));
    assert_eq!(by_account(&w2), amounts(&[("844200", "-45000"), ("847200", "45000")]));
    let st = ok(&mut k, &settle("R1", d(2026, 11, 30)));
    assert_eq!(by_account(&st), amounts(&[("846000", "45000"), ("845700", "-45000")]));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 11, 30), &tr.number)), Rejection::ReversalBlocked { .. }));
}

/// SRV-020, 024, 027, 043: a fixed-price order is work in process until its sales order is billed;
/// goodwill and internal orders settle to their own accounts; a repair order records the
/// customer's equipment without value.
#[test]
fn srv_020_024_fixed_price_goodwill_internal_repair() {
    let mut k = Kernel::new(scfg());
    let so1 = order(&mut k, so(d(2026, 10, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "50000")]));
    ok(&mut k, &sorder("F1", d(2026, 10, 1), OrderKind::FixedPrice, None, Some(&so1)));
    ok(&mut k, &cost("F1", d(2026, 10, 2), labour("10")));
    let w = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 10, 31) }));
    assert_eq!(by_account(&w), amounts(&[("844200", "15000"), ("847200", "-15000")]));
    bill(&mut k, "INV", d(2026, 11, 2), vec![of_order(&so1)]);
    let w2 = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 11, 30) }));
    assert_eq!(by_account(&w2), amounts(&[("844200", "-15000"), ("847200", "15000")]));
    complete(&mut k, "F1", d(2026, 11, 30));
    assert_eq!(by_account(&ok(&mut k, &settle("F1", d(2026, 11, 30)))), amounts(&[("846000", "15000"), ("845700", "-15000")]));

    ok(&mut k, &sorder("G1", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    ok(&mut k, &cost("G1", d(2026, 10, 2), external("8000")));
    complete(&mut k, "G1", d(2026, 10, 3));
    assert_eq!(by_account(&ok(&mut k, &settle("G1", d(2026, 10, 31)))), amounts(&[("846300", "8000"), ("845700", "-8000")]));
    ok(&mut k, &sorder("I1", d(2026, 10, 1), OrderKind::Internal, None, None));
    ok(&mut k, &cost("I1", d(2026, 10, 2), labour("2")));
    complete(&mut k, "I1", d(2026, 10, 3));
    assert_eq!(by_account(&ok(&mut k, &settle("I1", d(2026, 10, 31)))), amounts(&[("846900", "3000"), ("845700", "-3000")]));

    let rep = ServiceOrder {
        id: s("RP1"),
        date: d(2026, 10, 5),
        customer: s("C-4"),
        kind: OrderKind::ResourceRelated,
        machine: None,
        sales_order: None,
        equipment: Some(s("CUSTOMER-PUMP-7")),
    };
    let doc = ok(&mut k, &srv(ServiceRequest::Order(Box::new(rep))));
    assert!(doc.lines.is_empty());
    assert_eq!(k.state.service.orders.get("RP1").and_then(|o| o.order.equipment.clone()), Some(s("CUSTOMER-PUMP-7")));
    assert!(matches!(srv_refusal(refused(&mut k, &sorder("RP1", d(2026, 10, 5), OrderKind::Internal, None, None))), ServiceRejection::Exists { .. }));
}

/// SRV-029, 030, 033: maintenance contract of 1,20,000 for April 2026 to March 2027 (deferred and
/// released monthly by sales); a visit in June under the contract (4 fitter hours, 6,000) is
/// settled to the contract's cost; a visit after the contract is refused; report: revenue 30,000
/// to June against cost 6,000.
#[test]
fn srv_029_033_maintenance_contract() {
    let mut k = Kernel::new(scfg());
    let mut it = manual(item(10, "SV-1", "1", "TIME"), "PRICE", "120000");
    it.service = Some((d(2026, 4, 1), 12));
    let amc = order(&mut k, so(d(2026, 4, 1), "C-4", vec![it]));
    bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&amc)]);
    ok(&mut k, &run_req(d(2026, 6, 30)));
    ok(&mut k, &sorder("A1", d(2026, 6, 15), OrderKind::Amc, None, Some(&amc)));
    ok(&mut k, &cost("A1", d(2026, 6, 15), labour("4")));
    complete(&mut k, "A1", d(2026, 6, 16));
    assert_eq!(by_account(&ok(&mut k, &settle("A1", d(2026, 6, 30)))), amounts(&[("846600", "6000"), ("845700", "-6000")]));
    assert!(matches!(
        srv_refusal(refused(&mut k, &sorder("A2", d(2027, 4, 15), OrderKind::Amc, None, Some(&amc)))),
        ServiceRejection::NotCovered { .. }
    ));
    let r = amc_report(&k.state);
    assert_eq!(r, vec![AmcRow { sales_order: amc.number.clone(), revenue: dec("30000"), cost: dec("6000") }]);
}

/// SRV-009, 010, 035-041, 050: customer claim of 30,000 accepted at 25,000 (credited to the
/// customer from the provision); vendor recovery 25,000 (part returned) of which the vendor
/// accepts 20,000; provision raised by 10,000 (estimate) and 2,000 (unwinding); a duplicate serial
/// and a wrong serial count are refused; the claim is reversed exactly.
#[test]
fn srv_035_041_claims_vendor_recovery_and_remeasurement() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-010"], d(2026, 7, 1));
    let claim = |id: &str, m: &str, claimed: &str, accepted: &str| {
        srv(ServiceRequest::Claim { id: s(id), machine: s(m), date: d(2026, 9, 1), claimed: dec(claimed), accepted: dec(accepted) })
    };
    let cl = ok(&mut k, &claim("CL1", "MNT-010", "30000", "25000"));
    assert_eq!(rows(&cl), vec![(s("498100"), None, dec("25000")), (s("180300"), Some(s("C-4")), dec("-25000"))]);
    assert!(matches!(srv_refusal(refused(&mut k, &claim("CL2", "MNT-010", "10000", "20000"))), ServiceRejection::TooMuch { .. }));
    assert_eq!(srv_refusal(refused(&mut k, &claim("CL2", "MNT-404", "10000", "5000"))), ServiceRejection::Warranty(WarrantyCheck::NoWarranty));
    // A rejected claim is recorded without value.
    assert!(ok(&mut k, &claim("CL3", "MNT-010", "5000", "0")).lines.is_empty());

    let vc = |part: bool| {
        srv(ServiceRequest::VendorClaim {
            id: s("VC1"),
            vendor: s("V-2"),
            date: d(2026, 9, 5),
            amount: dec("25000"),
            machine: Some(s("MNT-010")),
            part_returned: part,
        })
    };
    assert_eq!(srv_refusal(refused(&mut k, &vc(false))), ServiceRejection::PartNotReturned);
    let v = ok(&mut k, &vc(true));
    assert_eq!(rows(&v), vec![(s("220900"), Some(s("V-2")), dec("25000")), (s("716600"), None, dec("-25000"))]);
    let ans = ok(&mut k, &srv(ServiceRequest::VendorAnswer { id: s("VC1"), date: d(2026, 9, 20), accepted: dec("20000") }));
    assert_eq!(rows(&ans), vec![(s("716600"), None, dec("5000")), (s("220900"), Some(s("V-2")), dec("-5000"))]);
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 9, 20), &v.number)), Rejection::ReversalBlocked { .. }));

    let adj = |amount: &str, reason| srv(ServiceRequest::Adjust { machine: s("MNT-010"), date: d(2026, 9, 30), amount: dec(amount), reason });
    assert_eq!(by_account(&ok(&mut k, &adj("10000", AdjustReason::Estimate))), amounts(&[("713300", "10000"), ("498100", "-10000")]));
    assert_eq!(by_account(&ok(&mut k, &adj("2000", AdjustReason::Unwinding))), amounts(&[("756600", "2000"), ("498100", "-2000")]));
    assert_eq!(remaining(&k, "MNT-010"), dec("87000"));
    ok(&mut k, &sample::reverse(d(2026, 9, 30), &cl.number));
    assert_eq!(remaining(&k, "MNT-010"), dec("112000"));

    // Serial numbers are unique and one per unit.
    let o = order(&mut k, so(d(2026, 10, 1), "C-4", vec![manual(item(10, "FG-1", "2", "SRV"), "PRICE", "5000000")]));
    let inv = bill(&mut k, "INV", d(2026, 10, 1), vec![of_order(&o)]);
    let p = |serials: Vec<&str>| {
        srv(ServiceRequest::Provide(Box::new(Provide {
            billing: inv.number.clone(),
            date: d(2026, 10, 1),
            serials: [(10, serials.into_iter().map(s).collect())].into_iter().collect(),
            start: None,
        })))
    };
    assert_eq!(srv_refusal(refused(&mut k, &p(vec!["MNT-010", "MNT-011"]))), ServiceRejection::DuplicateSerial(s("MNT-010")));
    assert!(matches!(srv_refusal(refused(&mut k, &p(vec!["MNT-011"]))), ServiceRejection::SerialCount { .. }));
    let ok2 = ok(&mut k, &p(vec!["MNT-011", "MNT-012"]));
    // A provision not yet used is reversed (invoice cancelled): the serials are free again.
    ok(&mut k, &sample::reverse(d(2026, 10, 1), &ok2.number));
    assert_eq!(check(&k.state, "MNT-011", d(2026, 10, 2)), WarrantyCheck::NoWarranty);
    // Without serial numbers the warranty is kept per invoice item.
    let o3 = order(&mut k, so(d(2026, 10, 2), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "5000000")]));
    let inv3 = bill(&mut k, "INV", d(2026, 10, 2), vec![of_order(&o3)]);
    let p3 = ok(
        &mut k,
        &srv(ServiceRequest::Provide(Box::new(Provide {
            billing: inv3.number.clone(),
            date: d(2026, 10, 2),
            serials: Default::default(),
            start: None,
        }))),
    );
    assert_eq!(by_account(&p3), amounts(&[("713300", "100000"), ("498100", "-100000")]));
    assert_eq!(check(&k.state, &format!("{}/10", inv3.number), d(2026, 10, 3)), WarrantyCheck::Valid);
}

/// SRV-043: the vendor settles recovery claims like any vendor item. Claim VC1 of 25,000, of
/// which the vendor accepts 20,000, is set off against the vendor's next invoice of 20,000
/// (claim, write-back and invoice cleared together, nothing left). Claim VC2 of 8,000 is
/// refunded by the vendor into the bank and cleared with the refund. An answered claim stays
/// settled: its reversal is refused.
#[test]
fn srv_043_vendor_claims_cleared_by_set_off_and_refund() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-020"], d(2026, 7, 1));
    let vc = |id: &str, amount: &str| {
        srv(ServiceRequest::VendorClaim {
            id: s(id),
            vendor: s("V-2"),
            date: d(2026, 9, 5),
            amount: dec(amount),
            machine: Some(s("MNT-020")),
            part_returned: true,
        })
    };
    let c1 = ok(&mut k, &vc("VC1", "25000"));
    let a1 = ok(&mut k, &srv(ServiceRequest::VendorAnswer { id: s("VC1"), date: d(2026, 9, 20), accepted: dec("20000") }));
    let inv = ok(&mut k, &journal(d(2026, 9, 25), &[("220900", Some("V-2"), "-20000"), ("845100", None, "20000")]));
    let set_off =
        ok(&mut k, &clear("220900", Some("V-2"), d(2026, 9, 30), vec![line_of(&c1, "220900"), line_of(&a1, "220900"), line_of(&inv, "220900")]));
    assert!(set_off.lines.iter().all(|l| l.account == "220900"));
    assert_eq!(set_off.lines.iter().map(|l| l.local).sum::<Decimal>(), Decimal::ZERO);
    for it in [line_of(&c1, "220900"), line_of(&a1, "220900"), line_of(&inv, "220900")] {
        assert!(!k.state.open.contains(&it));
    }

    let c2 = ok(&mut k, &vc("VC2", "8000"));
    assert_eq!(rows(&c2), vec![(s("220900"), Some(s("V-2")), dec("8000")), (s("716600"), None, dec("-8000"))]);
    let refund = ok(&mut k, &journal(d(2026, 10, 10), &[("111400", None, "8000"), ("220900", Some("V-2"), "-8000")]));
    ok(&mut k, &clear("220900", Some("V-2"), d(2026, 10, 10), vec![line_of(&c2, "220900"), line_of(&refund, "220900")]));
    assert!(!k.state.open.contains(&line_of(&c2, "220900")));
    assert_eq!(bal(&k, "220900"), Decimal::ZERO);
    assert_eq!(bal(&k, "716600"), dec("-28000"));
    assert!(matches!(
        refused(&mut k, &sample::reverse(d(2026, 10, 11), &c1.number)),
        Rejection::ReversalBlocked { .. } | Rejection::ItemCleared { .. }
    ));
}

/// SRV-004: the main drive of MNT-030 carries the drive supplier's warranty of 6 months from
/// 1 Jul 2026 (to 31 Dec 2026). A recovery claim of 15,000 on 5 Sep is inside it and posts; one
/// on 1 Feb 2027 is refused as expired, and passes once the supplier extends the warranty to 12
/// months (the record is replaced). With supplier warranties required, a claim for a machine
/// without one is refused; a claim naming no machine is not checked. The record is not reversed.
#[test]
fn srv_004_supplier_warranty_checked_before_recovery_claim() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-030", "MNT-031"], d(2026, 7, 1));
    let sw = |months: u32, vendor: &str, machine: &str| {
        srv(ServiceRequest::SupplierWarranty(Box::new(supplier::SupplierWarranty {
            machine: s(machine),
            vendor: s(vendor),
            component: s("main drive"),
            start: d(2026, 7, 1),
            months,
        })))
    };
    let rec = ok(&mut k, &sw(6, "V-2", "MNT-030"));
    assert!(rec.lines.is_empty());
    assert!(matches!(refused(&mut k, &sw(6, "C-4", "MNT-030")), Rejection::PartnerRequired(_)));
    assert!(matches!(srv_refusal(refused(&mut k, &sw(6, "V-2", "MNT-999"))), ServiceRejection::Unknown { .. }));
    assert!(matches!(refused(&mut k, &sw(0, "V-2", "MNT-030")), Rejection::NotPositive(_)));
    assert_eq!(supplier::check(&k.state, "MNT-030", "V-2", d(2026, 6, 30)), WarrantyCheck::BeforeStart);
    assert_eq!(supplier::check(&k.state, "MNT-030", "V-2", d(2026, 12, 31)), WarrantyCheck::Valid);
    assert_eq!(supplier::check(&k.state, "MNT-031", "V-2", d(2026, 12, 31)), WarrantyCheck::NoWarranty);

    let vc = |id: &str, date: Date, machine: Option<&str>| {
        srv(ServiceRequest::VendorClaim { id: s(id), vendor: s("V-2"), date, amount: dec("15000"), machine: machine.map(s), part_returned: true })
    };
    let c1 = ok(&mut k, &vc("VC1", d(2026, 9, 5), Some("MNT-030")));
    assert_eq!(rows(&c1), vec![(s("220900"), Some(s("V-2")), dec("15000")), (s("716600"), None, dec("-15000"))]);
    assert_eq!(srv_refusal(refused(&mut k, &vc("VC2", d(2027, 2, 1), Some("MNT-030")))), ServiceRejection::SupplierWarranty(WarrantyCheck::Expired));
    ok(&mut k, &sw(12, "V-2", "MNT-030"));
    ok(&mut k, &vc("VC2", d(2027, 2, 1), Some("MNT-030")));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2027, 2, 1), &rec.number)), Rejection::ReversalBlocked { .. }));
    // A machine whose supplier warranty is recorded keeps its customer provision.
    let prov = machines_doc(&k);
    assert!(matches!(refused(&mut k, &sample::reverse(d(2027, 2, 1), &prov)), Rejection::ReversalBlocked { .. }));

    // Not required: a machine without a supplier warranty passes; required: refused.
    ok(&mut k, &vc("VC3", d(2026, 9, 6), Some("MNT-031")));
    k.config.service.supplier_warranty_required = true;
    assert_eq!(
        srv_refusal(refused(&mut k, &vc("VC4", d(2026, 9, 6), Some("MNT-031")))),
        ServiceRejection::SupplierWarranty(WarrantyCheck::NoWarranty)
    );
    ok(&mut k, &vc("VC4", d(2026, 9, 6), None));
    assert_eq!(bal(&k, "716600"), dec("-60000"));
}

/// The warranty provision document of the test's machines.
fn machines_doc(k: &Kernel) -> String {
    k.state
        .order
        .iter()
        .find(|n| k.state.documents.get(*n).is_some_and(|d| matches!(d.service.as_deref(), Some(ServiceRecord::Provision(_)))))
        .cloned()
        .unwrap_or_else(|| panic!("no provision"))
}

fn loaner(action: ledger_kernel::special_stock::SpecialAction, date: Date, qty: &str, movement_type: Option<&str>) -> Request {
    use ledger_kernel::logistics::{LogisticsRequest, StockType};
    use ledger_kernel::special_stock::{SpecialKind, SpecialMovement};
    Request::Logistics(LogisticsRequest::Special(Box::new(SpecialMovement {
        action,
        special: SpecialKind::PackagingAtCustomer,
        owner: s("C-4"),
        date,
        material: s("LN-1"),
        plant: s(PLANT),
        quantity: dec(qty),
        movement_type: movement_type.map(s),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    })))
}

fn lent(k: &Kernel) -> Decimal {
    use ledger_kernel::logistics::{StockKey, StockType};
    use ledger_kernel::special_stock::SpecialKind;
    let key = StockKey {
        special: s(SpecialKind::PackagingAtCustomer.code()),
        owner: s("C-4"),
        ..StockKey::new("LN-1", PLANT, "", StockType::Unrestricted)
    };
    k.state.logistics.bucket(&k.state, &key)
}

/// SRV-045: two loaner drives LN-1 at 1,00,000 each. One is lent to the mill while its drive is
/// repaired: no ledger lines, the drive stays in our stock at 2,00,000 and is shown at the
/// customer. It comes back without a posting; returning more than was lent is refused. A
/// second loan is not returned (scrapped at the mill): written off to the service spare-parts
/// account 844800 at 1,00,000 from the stock account 840900.
#[test]
fn srv_045_loaner_lent_to_the_customer_and_returned() {
    use ledger_kernel::special_stock::SpecialAction;
    let mut c = scfg();
    c.materials.insert(
        s("LN-1"),
        Material { description: s("Loaner drive"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    let mut k = Kernel::new(c);
    stock(&mut k, "LN-1", "2", "200000");
    ok(&mut k, &sorder("L1", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    let out = ok(&mut k, &loaner(SpecialAction::ToSpecial, d(2026, 10, 2), "1", None));
    assert!(out.lines.is_empty());
    assert_eq!(lent(&k), dec("1"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("200000"));
    assert!(matches!(refused(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 10, 20), "2", None)), Rejection::InsufficientStock { .. }));
    let back = ok(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 10, 20), "1", None));
    assert!(back.lines.is_empty());
    assert_eq!(lent(&k), dec("0"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).quantity, dec("2"));

    ok(&mut k, &loaner(SpecialAction::ToSpecial, d(2026, 11, 2), "1", None));
    let lost = ok(&mut k, &loaner(SpecialAction::Issue, d(2026, 11, 30), "1", Some("GI_SVC")));
    assert_eq!(by_account(&lost), amounts(&[("844800", "100000"), ("840900", "-100000")]));
    assert_eq!(lent(&k), dec("0"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("100000"));
}

fn moving(c: &mut Config, id: &str, description: &str) {
    c.materials.insert(
        s(id),
        Material { description: s(description), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
}

fn received(material: &str, value: &str) -> CostEntry {
    CostEntry::Received { material: s(material), plant: s(PLANT), quantity: dec("1"), value: dec(value) }
}

/// SRV-046: exchange under warranty. Machine MNT-001 (provision 1,00,000). A refurbished drive
/// EX-1 (stock 2 at 1,20,000 each) is sent from stock on warranty order X1: Dr spare parts used
/// 844800 1,20,000 / Cr stock 840900. The customer's defective drive is taken into stock as
/// CORE-1 at its value before repair 45,000: Dr stock 45,000 / Cr 844800 on the order. The
/// order's net cost 75,000 is settled to the provision, 25,000 remains.
#[test]
fn srv_046_exchange_unit_sent_and_defective_unit_taken_into_stock() {
    let mut c = scfg();
    moving(&mut c, "EX-1", "Refurbished drive (exchange unit)");
    moving(&mut c, "CORE-1", "Defective drive for repair");
    let mut k = Kernel::new(c);
    stock(&mut k, "EX-1", "2", "240000");
    machines(&mut k, &["MNT-001"], d(2026, 7, 1));
    assert_eq!(remaining(&k, "MNT-001"), dec("100000"));
    ok(&mut k, &sorder("X1", d(2026, 10, 1), OrderKind::Warranty, Some("MNT-001"), None));
    let out = ok(&mut k, &cost("X1", d(2026, 10, 2), CostEntry::Spare { material: s("EX-1"), plant: s(PLANT), quantity: dec("1") }));
    assert_eq!(by_account(&out), amounts(&[("844800", "120000"), ("840900", "-120000")]));
    let core = ok(&mut k, &cost("X1", d(2026, 10, 3), received("CORE-1", "45000")));
    assert_eq!(by_account(&core), amounts(&[("840900", "45000"), ("844800", "-45000")]));
    assert!(core.lines.iter().any(|l| l.account == "844800" && l.assignment.as_deref() == Some("X1")));
    assert_eq!(k.state.stock_of("CORE-1", PLANT).quantity, dec("1"));
    assert_eq!(k.state.stock_of("CORE-1", PLANT).local, dec("45000"));
    assert_eq!(k.state.stock_of("EX-1", PLANT).local, dec("120000"));
    complete(&mut k, "X1", d(2026, 10, 4));
    let st = ok(&mut k, &settle("X1", d(2026, 10, 31)));
    assert_eq!(by_account(&st), amounts(&[("498100", "75000"), ("845700", "-75000")]));
    assert_eq!(remaining(&k, "MNT-001"), dec("25000"));
    // A value of zero is refused.
    ok(&mut k, &sorder("X2", d(2026, 11, 1), OrderKind::Warranty, Some("MNT-001"), None));
    assert!(matches!(refused(&mut k, &cost("X2", d(2026, 11, 2), received("CORE-1", "0"))), Rejection::NotPositive("value")));
}

/// SRV-047: a defective part returned by the customer on goodwill order G7 is valued at its
/// scrap value 2,000 (Dr stock 840900 / Cr 844800 on the order) and then scrapped with the
/// scrapping movement: Dr scrapping 516300 2,000 / Cr stock 840900. The order's cost is the
/// spare part 5,000 less the 2,000 recovered.
#[test]
fn srv_047_returned_defective_part_valued_and_scrapped() {
    let mut c = scfg();
    moving(&mut c, "DEF-1", "Defective drive part");
    let mut k = Kernel::new(c);
    stock(&mut k, "SP-1", "10", "50000");
    ok(&mut k, &sorder("G7", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    ok(&mut k, &cost("G7", d(2026, 10, 2), spare("1")));
    let back = ok(&mut k, &cost("G7", d(2026, 10, 3), received("DEF-1", "2000")));
    assert_eq!(by_account(&back), amounts(&[("840900", "2000"), ("844800", "-2000")]));
    let scrap = ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GI_SCRAP"),
            date: d(2026, 10, 5),
            material: s("DEF-1"),
            plant: s(PLANT),
            quantity: dec("1"),
            value: None,
            cost_center: Some(s("CC-100")),
            account: None,
            to_plant: None,
            reason: Some(s("Not repairable")),
        }),
    );
    assert_eq!(by_account(&scrap), amounts(&[("516300", "2000"), ("840900", "-2000")]));
    assert_eq!(k.state.stock_of("DEF-1", PLANT).quantity, Decimal::ZERO);
    complete(&mut k, "G7", d(2026, 10, 6));
    let st = ok(&mut k, &settle("G7", d(2026, 10, 31)));
    assert_eq!(by_account(&st), amounts(&[("846300", "3000"), ("845700", "-3000")]));
}

/// Labour hours beyond any amount are refused, never a panic (docs/robustness.md).
#[test]
fn service_labour_overflow_is_refused_not_a_panic() {
    let mut k = Kernel::new(scfg());
    ok(&mut k, &sorder("I9", d(2026, 10, 1), OrderKind::Internal, None, None));
    assert!(k.execute(&cost("I9", d(2026, 10, 2), labour("10000000000000000000000000000"))).is_err());
}

/// Issue #106: a resource-related order's 15,000 of labour stays work in process after the
/// billing request on 31 Oct (a sales order, no revenue yet) and is released when the request
/// is invoiced on 5 Nov. A fixed-price order of 50,000 billed 10 % by milestone releases 10 % of
/// its 15,000 (1,500), the rest with the closing invoice.
#[test]
fn issue_106_wip_release_timing() {
    use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
    let mut k = Kernel::new(scfg());
    ok(&mut k, &sorder("R1", d(2026, 10, 1), OrderKind::ResourceRelated, None, None));
    ok(&mut k, &cost("R1", d(2026, 10, 2), labour("10")));
    let w = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 10, 31) }));
    assert_eq!(by_account(&w), amounts(&[("844200", "15000"), ("847200", "-15000")]));
    let req = ok(&mut k, &srv(ServiceRequest::BillingRequest { order: s("R1"), date: d(2026, 10, 31) }));
    assert_eq!(srv_refusal(refused(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 10, 31) }))), ServiceRejection::NothingDue);
    bill(&mut k, "INV", d(2026, 11, 5), vec![of_order(&req)]);
    let w2 = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 11, 30) }));
    assert_eq!(by_account(&w2), amounts(&[("844200", "-15000"), ("847200", "15000")]));

    let plan = BillingPlan::Milestone(vec![
        PlanDate { date: d(2026, 10, 1), kind: PlanKind::Milestone, percent: Some(dec("10")), value: None, event: None },
        PlanDate { date: d(2026, 12, 1), kind: PlanKind::Closing, percent: None, value: None, event: None },
    ]);
    let so1 = order(&mut k, so(d(2026, 10, 1), "C-4", vec![planned(manual(item(10, "SV-1", "1", "PLAN"), "PRICE", "50000"), plan)]));
    ok(&mut k, &sorder("F1", d(2026, 10, 1), OrderKind::FixedPrice, None, Some(&so1)));
    ok(&mut k, &cost("F1", d(2026, 10, 2), labour("10")));
    let plan_src = |index| ledger_kernel::sales::Source::Plan { order: so1.number.clone(), item: 10, index };
    bill(&mut k, "INV", d(2026, 11, 2), vec![plan_src(0)]);
    let w3 = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 11, 30) }));
    assert_eq!(by_account(&w3), amounts(&[("844200", "13500"), ("847200", "-13500")]));
    bill(&mut k, "INV", d(2026, 12, 1), vec![plan_src(1)]);
    let w4 = ok(&mut k, &srv(ServiceRequest::Wip { date: d(2026, 12, 31) }));
    assert_eq!(by_account(&w4), amounts(&[("844200", "-13500"), ("847200", "13500")]));
}

/// Issue #107: two spares issued from P1 at 5,000 (10,000) and two from P2 at 6,000 (12,000).
/// Returning two to P1 credits the order 10,000 (P1's issue value, not the average 11,000);
/// one back to P2 is 6,000. A plant that issued nothing to the order takes no return.
#[test]
fn issue_107_spare_returns_per_plant() {
    let mut k = Kernel::new(scfg());
    stock(&mut k, "SP-1", "10", "50000");
    let r = Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date: d(2026, 4, 1),
        material: s("SP-1"),
        plant: s("P2"),
        quantity: dec("4"),
        value: Some(dec("24000")),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    });
    ok(&mut k, &r);
    let at = |plant: &str, qty: &str, ret: bool| {
        let (material, plant, quantity) = (s("SP-1"), s(plant), dec(qty));
        if ret {
            CostEntry::SpareReturn { material, plant, quantity }
        } else {
            CostEntry::Spare { material, plant, quantity }
        }
    };
    ok(&mut k, &sorder("S2", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    assert_eq!(by_account(&ok(&mut k, &cost("S2", d(2026, 10, 2), at(PLANT, "2", false)))), amounts(&[("844800", "10000"), ("840900", "-10000")]));
    assert_eq!(by_account(&ok(&mut k, &cost("S2", d(2026, 10, 2), at("P2", "2", false)))), amounts(&[("844800", "12000"), ("840900", "-12000")]));
    let back = ok(&mut k, &cost("S2", d(2026, 10, 3), at(PLANT, "2", true)));
    assert_eq!(by_account(&back), amounts(&[("844800", "-10000"), ("840900", "10000")]));
    assert_eq!(k.state.stock_of("SP-1", PLANT).quantity, dec("10"));
    assert!(matches!(srv_refusal(refused(&mut k, &cost("S2", d(2026, 10, 3), at(PLANT, "1", true)))), ServiceRejection::ReturnTooLarge { .. }));
    let back2 = ok(&mut k, &cost("S2", d(2026, 10, 3), at("P2", "1", true)));
    assert_eq!(by_account(&back2), amounts(&[("844800", "-6000"), ("840900", "6000")]));

    ok(&mut k, &sorder("S3", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    ok(&mut k, &cost("S3", d(2026, 10, 2), at(PLANT, "2", false)));
    assert!(matches!(srv_refusal(refused(&mut k, &cost("S3", d(2026, 10, 3), at("P2", "1", true)))), ServiceRejection::ReturnTooLarge { .. }));
}

/// Issue #108: a 12-month warranty from 15 Jul 2026 covers up to 14 Jul 2027: on 15 Jul 2027 it
/// has expired (as a maintenance contract of the same period), and the expiry run of that day
/// releases the unused 1,00,000.
#[test]
fn issue_108_warranty_end_date() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-050"], d(2026, 7, 15));
    assert_eq!(check(&k.state, "MNT-050", d(2027, 7, 14)), WarrantyCheck::Valid);
    assert_eq!(check(&k.state, "MNT-050", d(2027, 7, 15)), WarrantyCheck::Expired);
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W8", d(2027, 7, 15), OrderKind::Warranty, Some("MNT-050"), None))),
        ServiceRejection::Warranty(WarrantyCheck::Expired)
    );
    assert_eq!(srv_refusal(refused(&mut k, &srv(ServiceRequest::Expiry { date: d(2027, 7, 14) }))), ServiceRejection::NothingDue);
    let exp = ok(&mut k, &srv(ServiceRequest::Expiry { date: d(2027, 7, 15) }));
    assert_eq!(by_account(&exp), amounts(&[("498100", "100000"), ("713300", "-100000")]));
}

/// Issue #109: provision 1,00,000, of which 90,000 used by a warranty order: a reduction of the
/// estimate by 25,000 is refused (10,000 left); a reduction of 10,000 takes it to zero.
#[test]
fn issue_109_negative_provision() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-060"], d(2026, 7, 1));
    ok(&mut k, &sorder("W9", d(2026, 8, 1), OrderKind::Warranty, Some("MNT-060"), None));
    ok(&mut k, &cost("W9", d(2026, 8, 2), external("90000")));
    complete(&mut k, "W9", d(2026, 8, 3));
    ok(&mut k, &settle("W9", d(2026, 8, 31)));
    assert_eq!(remaining(&k, "MNT-060"), dec("10000"));
    let adj = |amount: &str| {
        srv(ServiceRequest::Adjust { machine: s("MNT-060"), date: d(2026, 9, 30), amount: dec(amount), reason: AdjustReason::Estimate })
    };
    assert_eq!(srv_refusal(refused(&mut k, &adj("-25000"))), ServiceRejection::TooMuch { open: dec("10000") });
    assert_eq!(by_account(&ok(&mut k, &adj("-10000"))), amounts(&[("713300", "-10000"), ("498100", "10000")]));
    assert_eq!(remaining(&k, "MNT-060"), Decimal::ZERO);
    assert_eq!(srv_refusal(refused(&mut k, &adj("-1"))), ServiceRejection::TooMuch { open: Decimal::ZERO });
}

/// Issue #134 (SRV-013): an invoice whose machine has a warranty provision is not cancelled
/// (nor reversed) until the provision is reversed; then the cancellation posts and the machine
/// has no warranty.
#[test]
fn issue_134_cancelled_invoice_warranty() {
    let mut k = Kernel::new(scfg());
    let prov = machines(&mut k, &["MNT-070"], d(2026, 7, 1));
    let number = prov.reference.clone().unwrap_or_default();
    let inv = k.state.documents.get(&number).cloned().unwrap_or_else(|| panic!("no invoice {number}"));
    assert!(matches!(refused(&mut k, &cancel_req("S1", d(2026, 7, 10), &inv)), Rejection::ReversalBlocked { .. }));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 7, 10), &inv.number)), Rejection::ReversalBlocked { .. }));
    assert_eq!(check(&k.state, "MNT-070", d(2026, 7, 10)), WarrantyCheck::Valid);
    ok(&mut k, &sample::reverse(d(2026, 7, 10), &prov.number));
    let s1 = ok(&mut k, &cancel_req("S1", d(2026, 7, 10), &inv));
    assert_eq!(s1.reverses.as_deref(), Some(inv.number.as_str()));
    assert_eq!(check(&k.state, "MNT-070", d(2026, 7, 11)), WarrantyCheck::NoWarranty);
    assert_eq!(bal(&k, "498100"), Decimal::ZERO);
}

/// SRV-003: the end day of a period is covered, everywhere: a 12-month warranty from 15 Jul
/// 2026 takes a warranty order on 14 Jul 2027 (not on 15 Jul); a 6-month supplier warranty from
/// 1 Jul 2026 covers 31 Dec 2026; a maintenance contract for April 2026 to March 2027 covers a
/// visit on 31 Mar 2027 (not on 1 Apr 2027).
#[test]
fn srv_003_end_day_covered_everywhere() {
    let mut k = Kernel::new(scfg());
    machines(&mut k, &["MNT-080"], d(2026, 7, 15));
    ok(&mut k, &sorder("W80", d(2027, 7, 14), OrderKind::Warranty, Some("MNT-080"), None));
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W81", d(2027, 7, 15), OrderKind::Warranty, Some("MNT-080"), None))),
        ServiceRejection::Warranty(WarrantyCheck::Expired)
    );
    let sw = supplier::SupplierWarranty { machine: s("MNT-080"), vendor: s("V-2"), component: s("main drive"), start: d(2026, 7, 1), months: 6 };
    ok(&mut k, &srv(ServiceRequest::SupplierWarranty(Box::new(sw))));
    assert_eq!(supplier::check(&k.state, "MNT-080", "V-2", d(2026, 12, 31)), WarrantyCheck::Valid);
    assert_eq!(supplier::check(&k.state, "MNT-080", "V-2", d(2027, 1, 1)), WarrantyCheck::Expired);
    let mut it = manual(item(10, "SV-1", "1", "TIME"), "PRICE", "120000");
    it.service = Some((d(2026, 4, 1), 12));
    let amc = order(&mut k, so(d(2026, 4, 1), "C-4", vec![it]));
    ok(&mut k, &sorder("A80", d(2027, 3, 31), OrderKind::Amc, None, Some(&amc)));
    assert!(matches!(
        srv_refusal(refused(&mut k, &sorder("A81", d(2027, 4, 1), OrderKind::Amc, None, Some(&amc)))),
        ServiceRejection::NotCovered { .. }
    ));
}

/// SRV-003: a warranty limited to 2,000 running hours as well as 12 months. Without a reading
/// the check says so; 1,500 hours read on 1 Aug: valid; 2,100 hours read on 1 Sep: the counter
/// is exceeded and a warranty order is refused; the reading reversed, valid again.
#[test]
fn srv_003_counter_limited_warranty() {
    let mut c = scfg();
    c.service.warranty.insert(
        s("FG-1"),
        WarrantyRule { percent: Some(dec("2")), per_unit: None, months: 12, counter: Some(CounterLimit { unit: s("H"), limit: dec("2000") }) },
    );
    let mut k = Kernel::new(c);
    machines(&mut k, &["MNT-090"], d(2026, 7, 1));
    assert_eq!(check(&k.state, "MNT-090", d(2026, 7, 10)), WarrantyCheck::NoReading);
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W90", d(2026, 7, 10), OrderKind::Warranty, Some("MNT-090"), None))),
        ServiceRejection::Warranty(WarrantyCheck::NoReading)
    );
    let reading = |date: Date, value: &str| srv(ServiceRequest::Reading { machine: s("MNT-090"), date, unit: s("H"), value: dec(value) });
    assert!(ok(&mut k, &reading(d(2026, 8, 1), "1500")).lines.is_empty());
    assert_eq!(check(&k.state, "MNT-090", d(2026, 7, 31)), WarrantyCheck::NoReading);
    assert_eq!(check(&k.state, "MNT-090", d(2026, 8, 1)), WarrantyCheck::Valid);
    let r2 = ok(&mut k, &reading(d(2026, 9, 1), "2100"));
    assert_eq!(check(&k.state, "MNT-090", d(2026, 8, 31)), WarrantyCheck::Valid);
    assert_eq!(check(&k.state, "MNT-090", d(2026, 9, 2)), WarrantyCheck::CounterExceeded);
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W91", d(2026, 9, 2), OrderKind::Warranty, Some("MNT-090"), None))),
        ServiceRejection::Warranty(WarrantyCheck::CounterExceeded)
    );
    ok(&mut k, &sample::reverse(d(2026, 9, 2), &r2.number));
    assert_eq!(check(&k.state, "MNT-090", d(2026, 9, 2)), WarrantyCheck::Valid);
    // The date still ends it: 1 Jul 2027 is past the last day.
    assert_eq!(check(&k.state, "MNT-090", d(2027, 7, 1)), WarrantyCheck::Expired);
}

/// SRV-003: a drive built into MNT-095 has no warranty of its own. By default a warranty order
/// for it is refused; when the company inherits warranties from the superior machine, the
/// order is accepted and its cost of 20,000 is settled to MNT-095's provision (1,00,000 left
/// 80,000).
#[test]
fn srv_003_superior_warranty_inherited() {
    let mut c = scfg();
    c.service.superior.insert(s("DRIVE-1"), s("MNT-095"));
    let mut k = Kernel::new(c);
    machines(&mut k, &["MNT-095"], d(2026, 7, 1));
    assert_eq!(
        srv_refusal(refused(&mut k, &sorder("W95", d(2026, 8, 1), OrderKind::Warranty, Some("DRIVE-1"), None))),
        ServiceRejection::Warranty(WarrantyCheck::NoWarranty)
    );
    k.config.service.inherit_superior = true;
    assert_eq!(check(&k.state, "DRIVE-1", d(2026, 8, 1)), WarrantyCheck::NoWarranty);
    assert_eq!(check_with(&k.config, &k.state, "DRIVE-1", d(2026, 8, 1)), WarrantyCheck::Valid);
    ok(&mut k, &sorder("W95", d(2026, 8, 1), OrderKind::Warranty, Some("DRIVE-1"), None));
    ok(&mut k, &cost("W95", d(2026, 8, 2), external("20000")));
    complete(&mut k, "W95", d(2026, 8, 3));
    let st = ok(&mut k, &settle("W95", d(2026, 8, 31)));
    assert_eq!(by_account(&st), amounts(&[("498100", "20000"), ("845700", "-20000")]));
    assert_eq!(remaining(&k, "MNT-095"), dec("80000"));
    // A machine with no superior in the hierarchy stays without warranty.
    assert_eq!(check_with(&k.config, &k.state, "MNT-404", d(2026, 8, 1)), WarrantyCheck::NoWarranty);
}

fn order_loaner(order: &str, action: ledger_kernel::special_stock::SpecialAction, date: Date, qty: &str, movement_type: Option<&str>) -> Request {
    let Request::Logistics(ledger_kernel::logistics::LogisticsRequest::Special(m)) = loaner(action, date, qty, movement_type) else { unreachable!() };
    srv(ServiceRequest::Loaner(Box::new(loaner::Loaner { order: s(order), movement: *m })))
}

/// SRV-045, standard practice: the loaner belongs to the service order it serves. Two loaner
/// drives LN-1 at 1,00,000 each. Under order L1 (customer C-4) one drive is lent: no ledger
/// lines, the order shows 1 drive at the customer, our stock stays 2,00,000. Returning 2 is
/// refused (only 1 out for the order). The order is completed: a new loan is refused, but the
/// drive the mill keeps is still written off under the order: 844800 Dr 1,00,000 / 840900 Cr
/// 1,00,000, both lines assigned to L1; nothing is out any more, stock 1,00,000. The loan can
/// no longer be reversed (nothing out); the write-off can, and the drive is out again.
#[test]
fn srv_045_loaner_linked_to_the_service_order() {
    use ledger_kernel::special_stock::SpecialAction;
    let mut c = scfg();
    c.materials.insert(
        s("LN-1"),
        Material { description: s("Loaner drive"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    let mut k = Kernel::new(c);
    stock(&mut k, "LN-1", "2", "200000");
    ok(&mut k, &sorder("L1", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    let lend = ok(&mut k, &order_loaner("L1", SpecialAction::ToSpecial, d(2026, 10, 2), "1", None));
    assert!(lend.lines.is_empty());
    assert_eq!(lent(&k), dec("1"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("200000"));
    let open = loaner::open_loaners(&k.state);
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].order.as_str(), open[0].customer.as_str(), open[0].quantity), ("L1", "C-4", dec("1")));
    assert!(matches!(
        refused(&mut k, &order_loaner("L1", SpecialAction::FromSpecial, d(2026, 10, 20), "2", None)),
        Rejection::Service(ServiceRejection::ReturnTooLarge { .. })
    ));
    assert!(matches!(refused(&mut k, &order_loaner("L9", SpecialAction::ToSpecial, d(2026, 10, 2), "1", None)), Rejection::Service(_)));

    ok(&mut k, &srv(ServiceRequest::Complete { order: s("L1"), date: d(2026, 10, 25) }));
    assert!(matches!(
        refused(&mut k, &order_loaner("L1", SpecialAction::ToSpecial, d(2026, 10, 26), "1", None)),
        Rejection::Service(ServiceRejection::Status { .. })
    ));
    let lost = ok(&mut k, &order_loaner("L1", SpecialAction::Issue, d(2026, 11, 30), "1", Some("GI_SVC")));
    assert_eq!(by_account(&lost), amounts(&[("844800", "100000"), ("840900", "-100000")]));
    assert!(lost.lines.iter().all(|l| l.assignment.as_deref() == Some("L1")));
    assert_eq!(lent(&k), dec("0"));
    assert!(loaner::open_loaners(&k.state).is_empty());
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("100000"));

    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 11, 30), &lend.number)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &sample::reverse(d(2026, 11, 30), &lost.number));
    assert_eq!(loaner::open_loaners(&k.state)[0].quantity, dec("1"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("200000"));
}

/// Issue #79: a loaner lent under a service order may not come back through the plain
/// special-stock movement that names no order. Two loaner drives LN-1 at 1,00,000 each
/// (stock 2,00,000). One is lent to customer C-4 without an order, one under order L1: 2 at
/// the customer, 1 out for L1. A plain return of 2 is refused (it would take L1's drive); a
/// plain return of 1 (the drive lent without an order) passes with no ledger lines, leaving 1
/// at the customer. Another plain return of 1 and a plain write-off of 1 are refused: that drive
/// is L1's. Under L1 the mill keeps it: 844800 Dr 1,00,000 / 840900 Cr 1,00,000, nothing out
/// any more, stock 1 drive at 1,00,000. With nothing out for an order the plain movements work
/// as before: lend 1 and return 1, no ledger lines.
#[test]
fn issue_79_plain_return_refused_while_loaner_out_for_order() {
    use ledger_kernel::special_stock::SpecialAction;
    let mut c = scfg();
    c.materials.insert(
        s("LN-1"),
        Material { description: s("Loaner drive"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    let mut k = Kernel::new(c);
    stock(&mut k, "LN-1", "2", "200000");
    ok(&mut k, &sorder("L1", d(2026, 10, 1), OrderKind::Goodwill, None, None));
    ok(&mut k, &loaner(SpecialAction::ToSpecial, d(2026, 10, 2), "1", None));
    ok(&mut k, &order_loaner("L1", SpecialAction::ToSpecial, d(2026, 10, 2), "1", None));
    assert_eq!(lent(&k), dec("2"));

    let e = srv_refusal(refused(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 10, 20), "2", None)));
    assert_eq!(e, ServiceRejection::LoanerOutForOrder { order: s("L1"), material: s("LN-1"), out: dec("1") });
    let back = ok(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 10, 20), "1", None));
    assert!(back.lines.is_empty());
    assert_eq!(lent(&k), dec("1"));
    assert!(matches!(
        srv_refusal(refused(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 10, 21), "1", None))),
        ServiceRejection::LoanerOutForOrder { .. }
    ));
    assert!(matches!(
        srv_refusal(refused(&mut k, &loaner(SpecialAction::Issue, d(2026, 10, 21), "1", Some("GI_SVC")))),
        ServiceRejection::LoanerOutForOrder { .. }
    ));
    assert_eq!(loaner::open_loaners(&k.state)[0].quantity, dec("1"));

    let lost = ok(&mut k, &order_loaner("L1", SpecialAction::Issue, d(2026, 11, 30), "1", Some("GI_SVC")));
    assert_eq!(by_account(&lost), amounts(&[("844800", "100000"), ("840900", "-100000")]));
    assert_eq!(lent(&k), dec("0"));
    assert!(loaner::open_loaners(&k.state).is_empty());
    assert_eq!(k.state.stock_of("LN-1", PLANT).quantity, dec("1"));
    assert_eq!(k.state.stock_of("LN-1", PLANT).local, dec("100000"));

    assert!(ok(&mut k, &loaner(SpecialAction::ToSpecial, d(2026, 12, 1), "1", None)).lines.is_empty());
    assert!(ok(&mut k, &loaner(SpecialAction::FromSpecial, d(2026, 12, 2), "1", None)).lines.is_empty());
    assert_eq!(lent(&k), dec("0"));
}
