//! Revenue accounting (the revenue spec): contracts with several performance
//! obligations, allocation by standalone selling prices, recognition at a point in time and
//! over time, billing independent of recognition (billing clearing, contract asset and
//! contract liability), variable consideration, financing component, modifications,
//! collectability, contract costs, reports.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::revenue::report;
use ledger_kernel::revenue::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn tp(k: &Kernel, id: &str) -> Decimal {
    let cs = k.state.contracts.contracts.get(id).unwrap_or_else(|| panic!("no contract {id}"));
    calc::transaction_price(&k.config, &k.state, cs).unwrap_or_else(|e| panic!("{e:?}"))
}

fn alloc(k: &Kernel, id: &str) -> Vec<(String, Decimal)> {
    let cs = k.state.contracts.contracts.get(id).unwrap_or_else(|| panic!("no contract {id}"));
    calc::total_allocated(&k.config, &k.state, cs).unwrap_or_else(|e| panic!("{e:?}")).into_iter().collect()
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, Decimal)> {
    v.iter().map(|(a, b)| (s(a), dec(b))).collect()
}

/// REV-001, 002, 003, 008-010, 020-023, 029-031, 043-048: a paper machine sold in two orders
/// negotiated together (machine 80,00,000 + 18 % tax; erection 15,00,000 and training
/// 5,00,000). Selling prices 90,00,000 / 15,00,000 / 15,00,000 (1,20,00,000): the price of
/// 1,00,00,000 is allocated 75,00,000 / 12,50,000 / 12,50,000. Machine at delivery, erection by
/// progress, training over October and November.
#[test]
fn rev_001_030_machine_erection_training_package() {
    let mut k = rkernel();
    let o1 = order(&mut k, prj(d(2026, 7, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "SRV"), "PRICE", "8000000"), "G18")]));
    let o2 = order(
        &mut k,
        prj(
            d(2026, 7, 1),
            "C-4",
            vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1500000"), manual(item(20, "SV-1", "1", "SRV"), "PRICE", "500000")],
        ),
    );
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
    let rec = create(&mut k, c);
    assert!(rec.lines.is_empty());
    assert_eq!(k.state.contracts.contracts.get("K1").map(|c| c.contract.orders.len()), Some(2));
    assert_eq!(tp(&k, "K1"), dec("10000000"));
    assert_eq!(alloc(&k, "K1"), pairs(&[("E", "1250000"), ("M", "7500000"), ("T", "1250000")]));

    // Billing posts no revenue: the contract's revenue waits on the clearing account.
    let inv = bill(&mut k, "INV", d(2026, 8, 1), vec![of_order(&o1)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "9440000"), ("274800", "-8000000"), ("233500", "-1440000")]));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("274800", "8000000"), ("843300", "-8000000")]));

    fulfil(&mut k, "K1", "M", d(2026, 9, 15), event("delivery"));
    fulfil(&mut k, "K1", "E", d(2026, 9, 30), pct("40"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("860500", "-7500000"), ("867000", "-500000"), ("843300", "8000000")]));
    let rpo = report::remaining(&k.config, &k.state, d(2026, 9, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    let rp: Vec<(String, Decimal, Decimal)> = rpo.iter().map(|r| (r.obligation.clone(), r.remaining, r.within_year)).collect();
    assert_eq!(rp, vec![(s("E"), dec("750000"), dec("750000")), (s("T"), dec("1250000"), dec("1250000"))]);

    bill(&mut k, "INV", d(2026, 10, 1), vec![of_order(&o2)]);
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("274800", "2000000"), ("867500", "-625000"), ("843300", "-1375000")]));

    fulfil(&mut k, "K1", "E", d(2026, 11, 30), pct("100"));
    let nov = ok(&mut k, &run_of(d(2026, 11, 30)));
    assert_eq!(by_account(&nov), amounts(&[("867000", "-750000"), ("867500", "-625000"), ("843300", "1375000")]));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2026, 12, 31)))), RevenueRejection::NothingDue);

    let r = report::reconciliation(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
    let r = r.first().unwrap_or_else(|| panic!("no row"));
    assert_eq!(
        (r.billed, r.billed_posted, r.recognised, r.contract_asset, r.contract_liability),
        (dec("10000000"), dec("10000000"), dec("10000000"), Decimal::ZERO, Decimal::ZERO)
    );
    assert_eq!((bal(&k, "274800"), bal(&k, "201200"), bal(&k, "843300")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    let mv = report::movements(&k.state, d(2026, 11, 1), d(2026, 11, 30));
    let m = mv.first().unwrap_or_else(|| panic!("no movement"));
    assert_eq!(
        (m.opening_liability, m.revenue, m.from_opening_liability, m.closing_liability),
        (dec("1375000"), dec("1375000"), dec("1375000"), Decimal::ZERO)
    );
    let dis = report::disaggregation(&k.state, d(2026, 4, 1), d(2027, 3, 31));
    let dv: Vec<(&str, String, Decimal)> = dis.into_iter().map(|((t, a), v)| (t, a, v)).collect();
    assert_eq!(
        dv,
        vec![("over time", s("867000"), dec("1250000")), ("over time", s("867500"), dec("1250000")), ("point in time", s("860500"), dec("7500000"))]
    );
}

/// REV-022, 027, 029, 030, 043: erection by progress before billing gives a contract asset; the
/// run is reversed exactly and posted again; billing turns the asset into a liability; the
/// cancelled invoice is taken back by the next run; cost-to-cost progress (6 of 8) adds 4,50,000.
#[test]
fn rev_022_030_043_progress_asset_reversal_and_cancellation() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    create(&mut k, contract("K2", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "1000000", Method::Progress, "867000"), &[(&o, 10)])]));
    fulfil(&mut k, "K2", "E", d(2026, 8, 31), pct("30"));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "300000"), ("867000", "-300000")]));
    ok(&mut k, &sample::reverse(d(2026, 8, 31), &aug.number));
    assert_eq!(bal(&k, "201200"), Decimal::ZERO);
    let again = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&again), by_account(&aug));

    let inv = bill(&mut k, "INV", d(2026, 9, 15), vec![of_order(&o)]);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "1000000"), ("201200", "-300000"), ("843300", "-700000")]));
    ok(&mut k, &cancel_req("S1", d(2026, 10, 5), &inv));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("274800", "-1000000"), ("201200", "300000"), ("843300", "700000")]));
    fulfil(&mut k, "K2", "E", d(2026, 11, 30), Progress::Cost { actual: dec("600000"), estimate: dec("800000") });
    let nov = ok(&mut k, &run_of(d(2026, 11, 30)));
    assert_eq!(by_account(&nov), amounts(&[("201200", "450000"), ("867000", "-450000")]));
    // Progress is checked against the method.
    assert_eq!(rev_refusal(refused(&mut k, &fulfil_req("K2", "E", d(2026, 11, 30), pct("101")))), RevenueRejection::BadProgress);
    assert!(matches!(rev_refusal(refused(&mut k, &fulfil_req("K2", "E", d(2026, 11, 30), event("delivery")))), RevenueRejection::WrongMethod { .. }));
    assert!(matches!(rev_refusal(refused(&mut k, &fulfil_req("K2", "X", d(2026, 11, 30), pct("5")))), RevenueRejection::UnknownObligation { .. }));
}

/// REV-011, 012, 013, 024, 036: machine 50,00,000 and 10 spares at 1,00,000 each; selling prices
/// 50,00,000 and 15,00,000; the discount of 5,00,000 belongs to the spares only; a penalty for
/// late delivery estimated at 2,00,000 belongs to the machine (48,00,000). Spares by quantity
/// delivered (4 of 10). The penalty re-estimated at 1,00,000 is caught up by the next run.
#[test]
fn rev_011_013_specific_discount_variable_and_catch_up() {
    let mut k = rkernel();
    stock(&mut k, "SP-1", "10", "500000");
    let o = order(
        &mut k,
        prj(
            d(2026, 8, 1),
            "C-4",
            vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "5000000"), manual(item(20, "SP-1", "10", "STD"), "PRICE", "100000")],
        ),
    );
    let mut c = contract(
        "K3",
        "C-4",
        d(2026, 8, 1),
        vec![
            with_items(ob("M", "5000000", at("delivery"), "860500"), &[(&o, 10)]),
            with_items(ob("S", "1500000", Method::Delivered, "868000"), &[(&o, 20)]),
        ],
    );
    c.discount_to = vec![s("S")];
    c.variable = vec![Variable { id: s("LD"), amount: dec("-200000"), obligation: Some(s("M")) }];
    create(&mut k, c);
    assert_eq!(alloc(&k, "K3"), pairs(&[("M", "4800000"), ("S", "1000000")]));
    fulfil(&mut k, "K3", "M", d(2026, 9, 1), event("delivery"));
    deliver(&mut k, &o, d(2026, 9, 1), &[(20, "4")]);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("860500", "-4800000"), ("868000", "-400000"), ("201200", "5200000")]));
    let mut m = modification("K3", d(2026, 10, 15), ModKind::CatchUp);
    m.variable = vec![Variable { id: s("LD"), amount: dec("-100000"), obligation: Some(s("M")) }];
    modify(&mut k, m);
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("860500", "-100000"), ("201200", "100000")]));
    // The discount cannot be larger than the obligations it belongs to.
    let mut bad = modification("K3", d(2026, 10, 31), ModKind::CatchUp);
    bad.price = Some(dec("4000000"));
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Modify(Box::new(bad))))), RevenueRejection::Allocation(_)));
    // A second contract may not take an order of this one.
    let other = Contract {
        orders: vec![o.number.clone()],
        ..contract("K3B", "C-4", d(2026, 10, 31), vec![priced(ob("X", "1", at("delivery"), "860500"), "1")])
    };
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(other))))), RevenueRejection::OrderInOtherContract { .. }));
}

/// REV-014, 016: advance of 10,00,000 billed and paid 14 months before delivery, 12 % a year:
/// interest accrues monthly on the contract liability (10,000 in April 2026, 1,49,474.20 in all)
/// and is recognised as revenue at delivery (11,49,474.20).
#[test]
fn rev_014_016_financing_on_an_advance() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 4, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "1000000")]));
    let mut c = contract("K4", "C-4", d(2026, 4, 1), vec![with_items(ob("M", "1000000", at("delivery"), "860500"), &[(&o, 10)])]);
    c.financing =
        Some(Financing { kind: FinancingKind::AdvanceReceived, principal: dec("1000000"), rate: dec("12"), start: d(2026, 4, 1), months: 14 });
    create(&mut k, c);
    assert_eq!(tp(&k, "K4"), dec("1149474.20"));
    bill(&mut k, "INV", d(2026, 4, 1), vec![of_order(&o)]);
    let apr = ok(&mut k, &rev(RevenueRequest::Run(RevenueRun { date: d(2026, 4, 30), contract: Some(s("K4")) })));
    assert_eq!(by_account(&apr), amounts(&[("274800", "1000000"), ("752200", "10000"), ("843300", "-1010000")]));
    fulfil(&mut k, "K4", "M", d(2027, 5, 31), event("delivery"));
    let may = ok(&mut k, &run_of(d(2027, 5, 31)));
    assert_eq!(by_account(&may), amounts(&[("752200", "139474.20"), ("860500", "-1149474.20"), ("843300", "1010000")]));
    // Within the practical expedient (12 months) there is no financing component.
    let o2 = order(&mut k, prj(d(2026, 4, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "1000000")]));
    let mut c2 = contract("K6", "C-4", d(2026, 4, 1), vec![with_items(ob("M", "1000000", at("delivery"), "860500"), &[(&o2, 10)])]);
    c2.financing =
        Some(Financing { kind: FinancingKind::AdvanceReceived, principal: dec("1000000"), rate: dec("12"), start: d(2026, 4, 1), months: 12 });
    create(&mut k, c2);
    assert_eq!(tp(&k, "K6"), dec("1000000"));
}

/// REV-015: machine of 10,00,000 delivered and billed on 1 Jun, payable after 18 months (12 %):
/// revenue is the present value 8,36,017.31; interest income 8,360.17 for June; the rest of
/// the invoice waits as contract liability.
#[test]
fn rev_015_financing_on_deferred_payment() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 6, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "1000000")]));
    let mut c = contract("K5", "C-4", d(2026, 6, 1), vec![with_items(ob("M", "1000000", at("delivery"), "860500"), &[(&o, 10)])]);
    c.financing =
        Some(Financing { kind: FinancingKind::DeferredPayment, principal: dec("1000000"), rate: dec("12"), start: d(2026, 6, 1), months: 18 });
    create(&mut k, c);
    fulfil(&mut k, "K5", "M", d(2026, 6, 1), event("delivery"));
    bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let jun = ok(&mut k, &run_of(d(2026, 6, 30)));
    assert_eq!(by_account(&jun), amounts(&[("274800", "1000000"), ("860500", "-836017.31"), ("820800", "-8360.17"), ("843300", "-155622.52")]));
    let jul = ok(&mut k, &run_of(d(2026, 7, 31)));
    assert_eq!(by_account(&jul), amounts(&[("820800", "-8443.77"), ("843300", "8443.77")]));
}

/// REV-035, 038: a 12-month maintenance obligation (12,00,000) runs six months (6,00,000); on
/// 30 Sep a 6-month remote-monitoring service (from 1 Oct) (selling price 6,00,000) is added for 4,00,000:
/// prospective, so the unrecognised 6,00,000 + 4,00,000 = 10,00,000 is allocated by remaining
/// selling prices 6,00,000 / 6,00,000 = 5,00,000 each. Terminated on 15 Jan 2027: January is
/// recognised up to the 15th (15/31 of the month), nothing after.
#[test]
fn rev_035_038_prospective_modification_and_termination() {
    let mut k = rkernel();
    let mut c = contract(
        "K7",
        "C-4",
        d(2026, 4, 1),
        vec![priced(ob("A", "1200000", Method::Time { start: d(2026, 4, 1), months: 12 }, "865000"), "1200000")],
    );
    c.price = Some(dec("1200000"));
    create(&mut k, c);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("201200", "600000"), ("865000", "-600000")]));
    let mut m = modification("K7", d(2026, 9, 30), ModKind::Prospective);
    m.price = Some(dec("1600000"));
    m.add = vec![priced(ob("B", "600000", Method::Time { start: d(2026, 10, 1), months: 6 }, "867500"), "400000")];
    modify(&mut k, m);
    assert_eq!(alloc(&k, "K7"), pairs(&[("A", "1100000"), ("B", "500000")]));
    let dec31 = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&dec31), amounts(&[("201200", "500000"), ("865000", "-250000"), ("867500", "-250000")]));
    modify(&mut k, modification("K7", d(2027, 1, 15), ModKind::Terminate));
    let jan = ok(&mut k, &run_of(d(2027, 1, 31)));
    // Revenue up to the termination date only: 15/31 of January's 83,333.33 per obligation
    // (issue #133; the figure asserted before, a whole month each, was the code's own output).
    assert_eq!(by_account(&jan), amounts(&[("201200", "80645.16"), ("865000", "-40322.58"), ("867500", "-40322.58")]));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2027, 2, 28)))), RevenueRejection::NothingDue);
    assert!(matches!(rev_refusal(refused(&mut k, &fulfil_req("K7", "A", d(2027, 2, 1), pct("5")))), RevenueRejection::Terminated(_)));
    assert!(report::remaining(&k.config, &k.state, d(2027, 2, 28)).unwrap_or_default().is_empty());
}

/// REV-005: collection not probable: the invoice and the work done give no revenue; the billing
/// waits as contract liability; once collectable the next run catches up.
#[test]
fn rev_005_collectability() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "500000")]));
    let c = Contract {
        collectable: false,
        ..contract("K10", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "500000", Method::Progress, "867000"), &[(&o, 10)])])
    };
    create(&mut k, c);
    fulfil(&mut k, "K10", "E", d(2026, 8, 20), pct("100"));
    bill(&mut k, "INV", d(2026, 8, 20), vec![of_order(&o)]);
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("274800", "500000"), ("843300", "-500000")]));
    let mut m = modification("K10", d(2026, 9, 10), ModKind::CatchUp);
    m.collectable = Some(true);
    modify(&mut k, m);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("843300", "500000"), ("867000", "-500000")]));
}

/// REV-039, 040, 041: commission of 1,00,000 (cost to obtain) and set-up of 2,00,000 (cost to
/// fulfil) capitalised and amortised with progress (25 %: 25,000 and 50,000). Remaining
/// consideration 15,00,000 less 14,00,000 still to spend leaves 1,00,000: impairment
/// 1,25,000; when the estimate falls to 13,00,000, 1,00,000 is reversed. A contract ending
/// within a year expenses the commission (practical expedient).
#[test]
fn rev_039_041_contract_costs() {
    let mut k = rkernel();
    let mut e = priced(ob("E", "2000000", Method::Progress, "867000"), "2000000");
    e.expected_end = Some(d(2027, 12, 31));
    create(&mut k, contract("K8", "C-4", d(2026, 7, 1), vec![e]));
    let cost = |kind, amount: &str, account: &str| {
        rev(RevenueRequest::Cost(ContractCost { contract: s("K8"), date: d(2026, 7, 15), kind, amount: dec(amount), account: s(account) }))
    };
    let c1 = ok(&mut k, &cost(CostKind::Obtain, "100000", "887200"));
    assert_eq!(by_account(&c1), amounts(&[("207200", "100000"), ("887200", "-100000")]));
    let c2 = ok(&mut k, &cost(CostKind::Fulfil, "200000", "600500"));
    assert_eq!(by_account(&c2), amounts(&[("207600", "200000"), ("600500", "-200000")]));
    fulfil(&mut k, "K8", "E", d(2026, 9, 30), pct("25"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(
        by_account(&sep),
        amounts(&[("201200", "500000"), ("867000", "-500000"), ("757700", "75000"), ("207200", "-25000"), ("207600", "-50000")])
    );
    let imp = |rc: &str| rev(RevenueRequest::Impairment(CostImpairment { contract: s("K8"), date: d(2026, 10, 1), remaining_cost: dec(rc) }));
    let i1 = ok(&mut k, &imp("1400000"));
    assert_eq!(by_account(&i1), amounts(&[("758800", "125000"), ("207200", "-41666.67"), ("207600", "-83333.33")]));
    let i2 = ok(&mut k, &imp("1300000"));
    assert_eq!(by_account(&i2), amounts(&[("758800", "-100000"), ("207200", "33333.34"), ("207600", "66666.66")]));
    assert_eq!(rev_refusal(refused(&mut k, &imp("1300000"))), RevenueRejection::NothingDue);
    assert_eq!(rev_refusal(refused(&mut k, &sample::reverse(d(2026, 10, 1), &c1.number))), RevenueRejection::CostInUse);

    let mut short = priced(ob("E", "500000", Method::Progress, "867000"), "500000");
    short.expected_end = Some(d(2026, 12, 31));
    create(&mut k, contract("K9", "C-4", d(2026, 7, 1), vec![short]));
    let r = rev(RevenueRequest::Cost(ContractCost {
        contract: s("K9"),
        date: d(2026, 7, 15),
        kind: CostKind::Obtain,
        amount: dec("10000"),
        account: s("887200"),
    }));
    assert_eq!(rev_refusal(refused(&mut k, &r)), RevenueRejection::ExpenseUnderExpedient);
}

/// Contract records are checked: duplicate contract, duplicate obligation, unknown order item,
/// records without value are not reversed.
#[test]
fn rev_049_contract_record_checks() {
    let mut k = rkernel();
    let c = create(&mut k, contract("K11", "C-4", d(2026, 8, 1), vec![priced(ob("A", "100", at("delivery"), "860500"), "100")]));
    assert_eq!(
        rev_refusal(refused(
            &mut k,
            &rev(RevenueRequest::Create(Box::new(contract("K11", "C-4", d(2026, 8, 1), vec![priced(ob("A", "1", at("x"), "860500"), "1")]))))
        )),
        RevenueRejection::ContractExists(s("K11"))
    );
    let dup = contract("K12", "C-4", d(2026, 8, 1), vec![priced(ob("A", "1", at("x"), "860500"), "1"), priced(ob("A", "1", at("x"), "860500"), "1")]);
    assert_eq!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(dup))))), RevenueRejection::DuplicateObligation(s("A")));
    let bad = contract("K13", "C-4", d(2026, 8, 1), vec![Obligation { items: vec![(s("SO-X"), 10)], ..ob("A", "1", at("x"), "860500") }]);
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(bad))))), RevenueRejection::UnknownOrderItem { .. }));
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 8, 1), &c.number)), Rejection::ReversalBlocked { .. }));
}

/// REV-003, 004, 027, 051: erection (6,00,000) and commissioning (2,00,000) are one obligation
/// (not distinct: selling price 9,00,000); a voucher for future spares (material right, no price
/// of its own, selling price 1,00,000) shares the price of 8,00,000: 7,20,000 and 80,000.
/// Progress 50 % then corrected to 40 % (revenue reduced by 72,000); the voucher expires.
/// One invoice for orders of two contracts cannot be split by the run and is refused.
#[test]
fn rev_003_bundle_material_right_progress_down_and_mixed_billing() {
    let mut k = rkernel();
    let o = order(
        &mut k,
        prj(
            d(2026, 8, 1),
            "C-4",
            vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "600000"), manual(item(20, "SV-1", "1", "SRV"), "PRICE", "200000")],
        ),
    );
    create(
        &mut k,
        contract(
            "KB",
            "C-4",
            d(2026, 8, 1),
            vec![with_items(ob("EC", "900000", Method::Progress, "867000"), &[(&o, 10), (&o, 20)]), ob("R", "100000", at("voucher ends"), "868000")],
        ),
    );
    assert_eq!(tp(&k, "KB"), dec("800000"));
    assert_eq!(alloc(&k, "KB"), pairs(&[("EC", "720000"), ("R", "80000")]));
    fulfil(&mut k, "KB", "EC", d(2026, 8, 31), pct("50"));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "360000"), ("867000", "-360000")]));
    fulfil(&mut k, "KB", "EC", d(2026, 9, 30), pct("40"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("201200", "-72000"), ("867000", "72000")]));
    fulfil(&mut k, "KB", "R", d(2026, 10, 31), event("voucher ends"));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("201200", "80000"), ("868000", "-80000")]));

    let o2 = order(&mut k, prj(d(2026, 11, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000")]));
    create(&mut k, contract("KC", "C-4", d(2026, 11, 1), vec![with_items(ob("X", "100000", Method::Progress, "867000"), &[(&o2, 10)])]));
    bill(&mut k, "INV", d(2026, 11, 5), vec![of_order(&o), of_order(&o2)]);
    assert!(matches!(rev_refusal(refused(&mut k, &run_of(d(2026, 11, 30)))), RevenueRejection::MixedBilling(_)));
}

/// REV-030: an advance of 2,00,000 received on the contract's order is a contract liability of
/// the contract: with 30 % of 10,00,000 done (contract asset 3,00,000) the contract is shown net,
/// an asset of 1,00,000. The final invoice settles the advance (Dr 184500 2,00,000, customer
/// 8,00,000, clearing 10,00,000); the run takes the billing over and the asset turns into a
/// liability of 7,00,000; the movement shows the advance open at the start of September and
/// settled by its end.
#[test]
fn rev_030_advances_are_part_of_the_contract_position() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    create(&mut k, contract("K8", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "1000000", Method::Progress, "867000"), &[(&o, 10)])]));
    let dp = sales(ledger_kernel::sales::SalesRequest::DownPayment(Box::new(ledger_kernel::sales::plans::DownPayment {
        date: d(2026, 8, 5),
        order: o.number.clone(),
        request: None,
        bank_account: s("111400"),
        amount: dec("200000"),
        tax_code: None,
        rate: None,
    })));
    let adv = ok(&mut k, &dp);
    assert_eq!(by_account(&adv), amounts(&[("111400", "200000"), ("184500", "-200000")]));
    fulfil(&mut k, "K8", "E", d(2026, 8, 31), pct("30"));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "300000"), ("867000", "-300000")]));
    let net = |k: &Kernel| {
        let r = report::reconciliation(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
        let r = r.first().unwrap_or_else(|| panic!("no row"));
        (r.contract_asset, r.contract_liability, r.advances, r.net_asset, r.net_liability)
    };
    assert_eq!(net(&k), (dec("300000"), Decimal::ZERO, dec("200000"), dec("100000"), Decimal::ZERO));

    let mut b = billing("INV", d(2026, 9, 15), vec![of_order(&o)]);
    b.clear_down_payments = true;
    let inv = ok(&mut k, &bill_req(b));
    assert_eq!(by_account(&inv), amounts(&[("274800", "-1000000"), ("184500", "200000"), ("180300", "800000")]));
    assert_eq!(net(&k), (dec("300000"), Decimal::ZERO, Decimal::ZERO, dec("300000"), Decimal::ZERO));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "1000000"), ("201200", "-300000"), ("843300", "-700000")]));
    assert_eq!(net(&k), (Decimal::ZERO, dec("700000"), Decimal::ZERO, Decimal::ZERO, dec("700000")));
    let mv = report::movements(&k.state, d(2026, 9, 1), d(2026, 9, 30));
    let m = mv.first().unwrap_or_else(|| panic!("no movement"));
    assert_eq!(
        (m.opening_asset, m.opening_advances, m.billed, m.closing_liability, m.closing_advances),
        (dec("300000"), dec("200000"), dec("1000000"), dec("700000"), Decimal::ZERO)
    );
    // Before the advance: nothing open.
    let jul = report::movements(&k.state, d(2026, 7, 1), d(2026, 7, 31));
    assert_eq!(jul.first().map(|m| (m.opening_advances, m.closing_advances)), Some((Decimal::ZERO, Decimal::ZERO)));
}

/// REV-049: a run dated in a closed period is refused; once the period is open again it posts.
#[test]
fn rev_049_run_in_a_closed_period_refused() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "500000")]));
    create(&mut k, contract("K9", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "500000", Method::Progress, "867000"), &[(&o, 10)])]));
    fulfil(&mut k, "K9", "E", d(2026, 8, 31), pct("20"));
    let open = k.config.periods.clone();
    for r in k.config.periods.iter_mut().filter(|r| r.fiscal_year == 2026 && r.kind != Some(PeriodKind::Material)) {
        r.from_period = 6;
    }
    assert!(matches!(refused(&mut k, &run_of(d(2026, 8, 31))), Rejection::PeriodClosed { fiscal_year: 2026, period: 5, .. }));
    assert_eq!(k.state.contracts.contracts.get("K9").map(|c| c.revenue_total()), Some(Decimal::ZERO));
    k.config.periods = open;
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "100000"), ("867000", "-100000")]));
}

/// REV-007: the instruments of a paper machine are bought out and shipped by the supplier
/// straight to the mill: an agent item. Machine 90,00,000 and instruments 10,00,000 are billed
/// (clearing 1,00,00,000); the supplier's invoice of 8,50,000 is debited to the agent clearing
/// 275010. When the instruments are delivered the run credits 8,50,000 to the agent clearing
/// and only the commission of 1,50,000 to revenue; the contract liability falls by the full
/// 10,00,000. The run is reversed exactly and posted again.
#[test]
fn rev_007_agent_item_revenue_is_the_commission() {
    let mut k = rkernel();
    let o = order(
        &mut k,
        prj(
            d(2026, 8, 1),
            "C-4",
            vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "9000000"), manual(item(20, "SV-1", "1", "SRV"), "PRICE", "1000000")],
        ),
    );
    let mut inst = with_items(ob("I", "1000000", at("delivery"), "865500"), &[(&o, 20)]);
    inst.agent = Some(agent::AgentItem { supplier_cost: dec("850000"), account: s("275010") });
    let mut bad = inst.clone();
    bad.agent = Some(agent::AgentItem { supplier_cost: dec("-1"), account: s("275010") });
    assert!(matches!(
        refused(&mut k, &rev(RevenueRequest::Create(Box::new(contract("K10", "C-4", d(2026, 8, 1), vec![bad]))))),
        Rejection::NotPositive(_)
    ));
    create(&mut k, contract("K10", "C-4", d(2026, 8, 1), vec![with_items(ob("M", "9000000", at("delivery"), "860500"), &[(&o, 10)]), inst]));
    assert_eq!(alloc(&k, "K10"), pairs(&[("I", "1000000"), ("M", "9000000")]));

    ok(&mut k, &journal(d(2026, 8, 20), &[("275010", None, "850000"), ("220900", Some("V-AG"), "-850000")]));
    let inv = bill(&mut k, "INV", d(2026, 9, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "10000000"), ("274800", "-10000000")]));
    fulfil(&mut k, "K10", "I", d(2026, 9, 10), event("delivery"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "10000000"), ("275010", "-850000"), ("865500", "-150000"), ("843300", "-9000000")]));
    assert_eq!(bal(&k, "275010"), Decimal::ZERO);
    ok(&mut k, &sample::reverse(d(2026, 9, 30), &sep.number));
    assert_eq!(bal(&k, "275010"), dec("850000"));
    let again = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&again), by_account(&sep));

    let r = report::reconciliation(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
    let r = r.first().unwrap_or_else(|| panic!("no row"));
    assert_eq!((r.recognised, r.agent_costs, r.contract_liability), (dec("1000000"), dec("850000"), dec("9000000")));
    let dis = report::disaggregation(&k.state, d(2026, 9, 1), d(2026, 9, 30));
    assert_eq!(dis.into_iter().map(|((t, a), v)| (t, a, v)).collect::<Vec<_>>(), vec![("point in time", s("865500"), dec("150000"))]);

    fulfil(&mut k, "K10", "M", d(2026, 10, 15), event("delivery"));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("860500", "-9000000"), ("843300", "9000000")]));
}

/// REV-017: a rewinder upgrade for 30,00,000, of which the customer pays 5,00,000 in kind (its
/// old unwind stand, fair value at inception 5,00,000) and 25,00,000 by invoice. The stand is
/// received at fair value against the billing clearing (Dr 204000 / Cr 274800); with 40 % done
/// the run takes over both billings (30,00,000) and recognises 12,00,000, contract liability
/// 18,00,000. A reversed receipt is taken back by the next run.
#[test]
fn rev_017_non_cash_consideration_at_fair_value() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "2500000")]));
    let mut c = contract("K11", "C-4", d(2026, 8, 1), vec![priced(ob("U", "3000000", Method::Progress, "867000"), "3000000")]);
    c.orders = vec![o.number.clone()];
    c.price = Some(dec("3000000"));
    create(&mut k, c);
    let nc = |amount: &str, contract: &str| {
        rev(RevenueRequest::NonCash(noncash::NonCash {
            contract: s(contract),
            date: d(2026, 8, 1),
            amount: dec(amount),
            account: s("204000"),
            text: s("old unwind stand taken in part exchange"),
        }))
    };
    assert!(matches!(refused(&mut k, &nc("0", "K11")), Rejection::NotPositive(_)));
    assert!(matches!(rev_refusal(refused(&mut k, &nc("500000", "K99"))), RevenueRejection::UnknownContract(_)));
    let rc = ok(&mut k, &nc("500000", "K11"));
    assert_eq!(rows(&rc), vec![(s("204000"), None, dec("500000")), (s("274800"), None, dec("-500000"))]);
    bill(&mut k, "INV", d(2026, 8, 1), vec![of_order(&o)]);
    fulfil(&mut k, "K11", "U", d(2026, 8, 31), pct("40"));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("274800", "3000000"), ("867000", "-1200000"), ("843300", "-1800000")]));
    let r = report::reconciliation(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
    let r = r.first().unwrap_or_else(|| panic!("no row"));
    assert_eq!((r.billed, r.non_cash, r.recognised, r.contract_liability), (dec("3000000"), dec("500000"), dec("1200000"), dec("1800000")));

    ok(&mut k, &sample::reverse(d(2026, 9, 1), &rc.number));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "-500000"), ("843300", "500000")]));
    assert_eq!(k.state.contracts.contracts.get("K11").map(|c| c.non_cash), Some(Decimal::ZERO));
}

/// REV-025: a machine of 50,00,000 (stock value 35,00,000) is dispatched and invoiced on 1 Aug
/// but its revenue waits for commissioning: the goods issue goes to deferred cost 842100, the
/// invoice to the clearing and the run to contract liability. On commissioning (15 Oct) the run
/// recognises 50,00,000 and releases the 35,00,000 to cost of sales 664900 in the same document.
#[test]
fn rev_025_cost_of_a_machine_waits_for_its_revenue() {
    let mut k = rkernel();
    stock(&mut k, "FG-1", "1", "3500000");
    let o = order(&mut k, prj(d(2026, 7, 20), "C-4", vec![manual(item(10, "FG-1", "1", "NO_DISC"), "PRICE", "5000000")]));
    let mut m = with_items(ob("M", "5000000", at("commissioning"), "860500"), &[(&o, 10)]);
    m.cost_account = Some(s("664900"));
    create(&mut k, contract("K12", "C-4", d(2026, 7, 20), vec![m]));
    let dl = deliver(&mut k, &o, d(2026, 8, 1), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("842100", "3500000"), ("840900", "-3500000")]));
    let inv = bill(&mut k, "INV", d(2026, 8, 1), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "5000000"), ("274800", "-5000000")]));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("274800", "5000000"), ("843300", "-5000000")]));
    assert_eq!(bal(&k, "842100"), dec("3500000"));

    fulfil(&mut k, "K12", "M", d(2026, 10, 15), event("commissioning"));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("860500", "-5000000"), ("843300", "5000000"), ("664900", "3500000"), ("842100", "-3500000")]));
    assert_eq!(bal(&k, "842100"), Decimal::ZERO);
    assert_eq!(k.state.balance("842100").group, Decimal::ZERO);
    ok(&mut k, &sample::reverse(d(2026, 10, 31), &oct.number));
    assert_eq!(bal(&k, "842100"), dec("3500000"));
    let again = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&again), by_account(&oct));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2026, 11, 30)))), RevenueRejection::NothingDue);
}

/// A capitalised contract cost is recorded at the company currency's own decimals, so the
/// contract's cost pool equals the asset account also for a currency without two decimals.
#[test]
fn contract_cost_record_uses_company_currency_decimals() {
    let mut c = rcfg();
    // A three-decimal company currency (as for a subsidiary keeping its books in dinars).
    c.currency_decimals.insert(s("INR"), 3);
    let mut k = Kernel::new(c);
    let mut e = priced(ob("E", "2000000", Method::Progress, "867000"), "2000000");
    e.expected_end = Some(d(2027, 12, 31));
    create(&mut k, contract("K21", "C-4", d(2026, 7, 1), vec![e]));
    let r = rev(RevenueRequest::Cost(ContractCost {
        contract: s("K21"),
        date: d(2026, 7, 15),
        kind: CostKind::Obtain,
        amount: dec("100000.125"),
        account: s("887200"),
    }));
    let doc = k.execute(&r).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(by_account(&doc), amounts(&[("207200", "100000.125"), ("887200", "-100000.125")]));
    let pool = k.state.contracts.contracts.get("K21").and_then(|c| c.costs.get(&CostKind::Obtain)).map(|p| p.capitalised);
    assert_eq!(pool, Some(dec("100000.125")));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// A financing component whose interest grows beyond any amount is refused, never a panic
/// (docs/robustness.md).
#[test]
fn financing_component_overflow_is_refused_not_a_panic() {
    let mut k = rkernel();
    let mut c = contract("K22", "C-4", d(2026, 4, 1), vec![priced(ob("M", "1000000", at("delivery"), "860500"), "1000000")]);
    c.financing = Some(Financing {
        kind: FinancingKind::AdvanceReceived,
        principal: dec("1000000"),
        rate: dec("1000000000000"),
        start: d(2026, 4, 1),
        months: 600,
    });
    let r = rev(RevenueRequest::Create(Box::new(c.clone())));
    assert!(k.execute(&r).is_err());
    c.financing = Some(Financing {
        kind: FinancingKind::DeferredPayment,
        principal: dec("1000000"),
        rate: dec("1000000000000"),
        start: d(2026, 4, 1),
        months: 600,
    });
    assert!(k.execute(&rev(RevenueRequest::Create(Box::new(c)))).is_err());
}

/// Issue #101: an agent item (third-party maintenance arranged by us, 1,20,000 over Apr 2026 to
/// Mar 2027, supplier cost 96,000). July: revenue 40,000, of which 32,000 supplier cost and
/// 8,000 commission. Terminated on 15 Aug: revenue 1,20,000 x (4 + 15/31) / 12 = 44,838.71 and
/// supplier cost 96,000 x (4 + 15/31) / 12 = 35,870.97 at the termination, so August posts
/// 4,838.71 revenue, of which 3,870.97 supplier cost and 967.74 commission. Nothing after: the
/// supplier cost is frozen with the revenue (the run used to credit it alone, unbalanced).
#[test]
fn issue_101_agent_items_after_termination() {
    let mut k = rkernel();
    let mut x = priced(ob("X", "120000", Method::Time { start: d(2026, 4, 1), months: 12 }, "865500"), "120000");
    x.agent = Some(agent::AgentItem { supplier_cost: dec("96000"), account: s("275010") });
    create(&mut k, contract("K21", "C-4", d(2026, 4, 1), vec![x]));
    let jul = ok(&mut k, &run_of(d(2026, 7, 31)));
    assert_eq!(by_account(&jul), amounts(&[("201200", "40000"), ("275010", "-32000"), ("865500", "-8000")]));
    modify(&mut k, modification("K21", d(2026, 8, 15), ModKind::Terminate));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "4838.71"), ("275010", "-3870.97"), ("865500", "-967.74")]));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2026, 9, 30)))), RevenueRejection::NothingDue);
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2027, 3, 31)))), RevenueRejection::NothingDue);
}

/// Issue #102: a financing component that leaves the decimal range, an unbounded term and a
/// cost-to-cost progress with a huge quotient are refused or capped instead of panicking.
#[test]
fn issue_102_financing_overflow() {
    let mut k = rkernel();
    let fin = |rate: &str, months: u32| {
        let mut c = contract("K22", "C-4", d(2026, 4, 1), vec![priced(ob("M", "1000000", at("delivery"), "860500"), "1000000")]);
        c.financing =
            Some(Financing { kind: FinancingKind::AdvanceReceived, principal: dec("1000000"), rate: dec(rate), start: d(2026, 4, 1), months });
        rev(RevenueRequest::Create(Box::new(c)))
    };
    assert_eq!(refused(&mut k, &fin("120", 600)), Rejection::Overflow);
    assert_eq!(refused(&mut k, &fin("12", 4_000_000_000)), Rejection::Overflow);
    // Within the limits but 10,00,000 x (1 + 100/1200)^1200 is far beyond the decimal range.
    assert_eq!(refused(&mut k, &fin("100", 1200)), Rejection::Overflow);
    let mut c = contract("K22", "C-4", d(2026, 4, 1), vec![priced(ob("M", "1000000", at("delivery"), "860500"), "1000000")]);
    c.financing =
        Some(Financing { kind: FinancingKind::DeferredPayment, principal: dec("1000000"), rate: dec("100"), start: d(2026, 4, 1), months: 1200 });
    assert_eq!(refused(&mut k, &rev(RevenueRequest::Create(Box::new(c)))), Rejection::Overflow);

    create(&mut k, contract("K23", "C-4", d(2026, 4, 1), vec![priced(ob("E", "500000", Method::Progress, "867000"), "500000")]));
    let p = Progress::Cost { actual: dec("100000000000000000000"), estimate: dec("0.00000000000000000001") };
    let f = fulfil(&mut k, "K23", "E", d(2026, 4, 30), p);
    assert!(matches!(f.revenue.as_deref(), Some(RevenueRecord::Fulfilment { fraction, .. }) if *fraction == Decimal::ONE));
    let apr = ok(&mut k, &run_of(d(2026, 4, 30)));
    assert_eq!(by_account(&apr), amounts(&[("201200", "500000"), ("867000", "-500000")]));
}

/// Issue #103: in a company currency without decimals a contract cost of 1,00,000.40 is
/// capitalised as 1,00,000 in the ledger and in the contract (the record used to keep 0.40).
#[test]
fn issue_103_cost_rounding() {
    let mut c = rcfg();
    let local = c.local_currency.clone();
    c.currency_decimals.insert(local, 0);
    let mut k = Kernel::new(c);
    let mut e = priced(ob("E", "2000000", Method::Progress, "867000"), "2000000");
    e.expected_end = Some(d(2028, 3, 31));
    create(&mut k, contract("K24", "C-4", d(2026, 7, 1), vec![e]));
    let cost = |kind, amount: &str| {
        rev(RevenueRequest::Cost(ContractCost { contract: s("K24"), date: d(2026, 7, 15), kind, amount: dec(amount), account: s("600500") }))
    };
    let c1 = ok(&mut k, &cost(CostKind::Fulfil, "100000.40"));
    assert_eq!(by_account(&c1), amounts(&[("207600", "100000"), ("600500", "-100000")]));
    assert!(matches!(c1.revenue.as_deref(), Some(RevenueRecord::Cost { amount, .. }) if *amount == dec("100000")));
    let pool = k.state.contracts.contracts.get("K24").and_then(|c| c.costs.get(&CostKind::Fulfil)).map(|p| p.capitalised);
    assert_eq!(pool, Some(dec("100000")));
    assert_eq!(bal(&k, "207600"), dec("100000"));
    // Rounded to nothing: refused.
    assert_eq!(refused(&mut k, &cost(CostKind::Fulfil, "0.4")), Rejection::NotPositive("amount"));
}

/// Issue #104: the cost of obtaining a contract is expensed when the amortisation period is a
/// year or less, compared by date: exactly twelve months (1 Apr 2026 to 1 Apr 2027) and 11
/// months and a day (31 May 2026 to 1 May 2027) are expensed; twelve months and a day, and 13
/// months (1 May 2026 to 31 May 2027), are capitalised.
#[test]
fn issue_104_expedient_boundary() {
    let mut k = rkernel();
    let commission = |id: &str, date: Date| {
        rev(RevenueRequest::Cost(ContractCost { contract: s(id), date, kind: CostKind::Obtain, amount: dec("10000"), account: s("887200") }))
    };
    create(
        &mut k,
        contract("K25", "C-4", d(2026, 4, 1), vec![priced(ob("A", "120000", Method::Time { start: d(2026, 4, 1), months: 12 }, "865000"), "120000")]),
    );
    assert_eq!(rev_refusal(refused(&mut k, &commission("K25", d(2026, 4, 1)))), RevenueRejection::ExpenseUnderExpedient);
    let with_end = |id: &str, end: Date| {
        let mut e = priced(ob("E", "100000", Method::Progress, "867000"), "100000");
        e.expected_end = Some(end);
        contract(id, "C-4", d(2026, 4, 1), vec![e])
    };
    create(&mut k, with_end("K26", d(2027, 5, 1)));
    assert_eq!(rev_refusal(refused(&mut k, &commission("K26", d(2026, 5, 31)))), RevenueRejection::ExpenseUnderExpedient);
    create(&mut k, with_end("K27", d(2027, 4, 2)));
    let c27 = ok(&mut k, &commission("K27", d(2026, 4, 1)));
    assert_eq!(by_account(&c27), amounts(&[("207200", "10000"), ("887200", "-10000")]));
    create(&mut k, with_end("K28", d(2027, 5, 31)));
    let c28 = ok(&mut k, &commission("K28", d(2026, 5, 1)));
    assert_eq!(by_account(&c28), amounts(&[("207200", "10000"), ("887200", "-10000")]));
}

/// Issue #105: set-up cost of 1,00,000 capitalised on a 20,00,000 contract. At 50 % it is
/// amortised to 50,000; impaired by 30,000 (remaining consideration 10,00,000 less 9,80,000
/// still to spend leaves 20,000). At 75 % the carrying 20,000 is spread over the remaining
/// half: 10,000 (not 20,000). When the estimate recovers fully, the reversal stops at the
/// carrying amount without impairment, 1,00,000 x 25 % = 25,000: reversal 15,000 (not 30,000).
/// At 100 % the rest, 25,000, is amortised.
#[test]
fn issue_105_impairment_catch_up() {
    let mut k = rkernel();
    let mut e = priced(ob("E", "2000000", Method::Progress, "867000"), "2000000");
    e.expected_end = Some(d(2028, 3, 31));
    create(&mut k, contract("K29", "C-4", d(2026, 7, 1), vec![e]));
    ok(
        &mut k,
        &rev(RevenueRequest::Cost(ContractCost {
            contract: s("K29"),
            date: d(2026, 7, 15),
            kind: CostKind::Fulfil,
            amount: dec("100000"),
            account: s("600500"),
        })),
    );
    fulfil(&mut k, "K29", "E", d(2026, 9, 30), pct("50"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("201200", "1000000"), ("867000", "-1000000"), ("757700", "50000"), ("207600", "-50000")]));
    let imp = |rc: &str| rev(RevenueRequest::Impairment(CostImpairment { contract: s("K29"), date: d(2026, 10, 1), remaining_cost: dec(rc) }));
    let i1 = ok(&mut k, &imp("980000"));
    assert_eq!(by_account(&i1), amounts(&[("758800", "30000"), ("207600", "-30000")]));
    fulfil(&mut k, "K29", "E", d(2026, 12, 31), pct("75"));
    let dec31 = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&dec31), amounts(&[("201200", "500000"), ("867000", "-500000"), ("757700", "10000"), ("207600", "-10000")]));
    let i2 = ok(&mut k, &rev(RevenueRequest::Impairment(CostImpairment { contract: s("K29"), date: d(2027, 1, 1), remaining_cost: dec("0") })));
    assert_eq!(by_account(&i2), amounts(&[("758800", "-15000"), ("207600", "15000")]));
    assert_eq!(bal(&k, "207600"), dec("25000"));
    fulfil(&mut k, "K29", "E", d(2027, 3, 31), pct("100"));
    let mar = ok(&mut k, &run_of(d(2027, 3, 31)));
    assert_eq!(by_account(&mar), amounts(&[("201200", "500000"), ("867000", "-500000"), ("757700", "25000"), ("207600", "-25000")]));
    assert_eq!(bal(&k, "207600"), Decimal::ZERO);
}

/// Issue #133: a six-month service of 6,00,000 from 1 Oct (1,00,000 a month) earns by day: a run
/// on 1 Oct takes 1/31 of October (3,225.81), on 31 Oct the rest of October (96,774.19). A
/// termination on 1 Nov keeps one day of November (3,333.33), nothing after.
#[test]
fn issue_133_time_based_recognition_by_day() {
    let mut k = rkernel();
    create(
        &mut k,
        contract(
            "K30",
            "C-4",
            d(2026, 10, 1),
            vec![priced(ob("T", "600000", Method::Time { start: d(2026, 10, 1), months: 6 }, "867500"), "600000")],
        ),
    );
    let first = ok(&mut k, &run_of(d(2026, 10, 1)));
    assert_eq!(by_account(&first), amounts(&[("201200", "3225.81"), ("867500", "-3225.81")]));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("201200", "96774.19"), ("867500", "-96774.19")]));
    modify(&mut k, modification("K30", d(2026, 11, 1), ModKind::Terminate));
    let nov = ok(&mut k, &run_of(d(2026, 11, 30)));
    assert_eq!(by_account(&nov), amounts(&[("201200", "3333.33"), ("867500", "-3333.33")]));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2027, 3, 31)))), RevenueRejection::NothingDue);
}
