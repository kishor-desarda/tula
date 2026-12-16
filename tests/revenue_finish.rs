//! Revenue accounting, remaining rows (the revenue spec): contracts in the
//! customer's currency (REV-018), expected credit loss on contract assets (REV-031), a
//! modification that is a separate contract (REV-032) and onerous contracts (REV-039).
//!
//! Rates of the test company: USD 83 INR from 1 Apr 2026, 84 from 1 Dec, 85 from 10 Dec. The
//! group currency is USD: billings carry their document amount, the run's lines translate the
//! company currency at the run date and the contract position takes the rounding.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::revenue::*;
use ledger_kernel::sales::plans::{BillingPlan, DownPayment, PlanDate, PlanKind};
use ledger_kernel::sales::{BillingRequest, SalesOrder, SalesRequest, Source};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Group currency amount per account (summed).
fn by_group(doc: &Document) -> std::collections::BTreeMap<String, Decimal> {
    let mut m = std::collections::BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.group;
    }
    m
}

/// Document currency amount per account (summed).
fn by_doc(doc: &Document) -> std::collections::BTreeMap<String, Decimal> {
    let mut m = std::collections::BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.doc;
    }
    m
}

fn usd(mut o: SalesOrder) -> SalesOrder {
    o.currency = s("USD");
    o
}

fn in_usd(mut c: Contract) -> Contract {
    c.currency = Some(s("USD"));
    c
}

fn group_sum(doc: &Document) -> Decimal {
    doc.lines.iter().map(|l| l.group).sum()
}

/// REV-018: export machine sold for USD 1,00,000 in two orders (advance invoice USD 30,000,
/// balance USD 70,000), one obligation satisfied at delivery.
/// - 1 Jul: advance invoiced at 83: Dr customer / Cr clearing 24,90,000 (USD 30,000).
/// - Run 31 Jul: Dr clearing 24,90,000 / Cr contract liability 24,90,000 (group USD 30,000).
/// - Delivery 5 Dec (rate 84): revenue = advanced part at the advance's rate 24,90,000 + USD
///   70,000 x 84 = 58,80,000, together 83,70,000 (Ind AS 21 Appendix B). Dr liability 24,90,000,
///   Dr contract asset 58,80,000 / Cr revenue 83,70,000. Group (run date rate 84): revenue
///   83,70,000 / 84 = 99,642.857 -> 99,642.86; asset 70,000.00; liability 24,90,000 / 84 =
///   29,642.857 -> 29,642.86; sum 0.
/// - 10 Dec: balance invoiced at 85: clearing 59,50,000 (USD 70,000).
/// - Run 31 Dec: Dr clearing 59,50,000 (group 70,000) / Cr contract asset 58,80,000 / Cr
///   realised exchange gain 70,000. Group at 85: asset 69,176.47, gain 823.53; 70,000 -
///   69,176.47 - 823.53 = 0.
///
/// The earlier run cannot be reversed while the later one stands; the later one is reversed
/// and posted again unchanged.
#[test]
fn rev_018_contract_in_customer_currency_with_advance_invoice() {
    let mut k = rkernel();
    let o1 = order(&mut k, usd(prj(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "30000")])));
    let o2 = order(&mut k, usd(prj(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "70000")])));
    let c = in_usd(contract("KX", "C-4", d(2026, 7, 1), vec![with_items(ob("M", "100000", at("delivery"), "860500"), &[(&o1, 10), (&o2, 10)])]));
    create(&mut k, c);
    let cs = k.state.contracts.contracts.get("KX").unwrap_or_else(|| panic!("no contract"));
    assert_eq!(calc::transaction_price(&k.config, &k.state, cs).unwrap_or_else(|e| panic!("{e:?}")), dec("100000"));

    let adv = bill(&mut k, "INV", d(2026, 7, 1), vec![of_order(&o1)]);
    assert_eq!(by_account(&adv), amounts(&[("180300", "2490000"), ("274800", "-2490000")]));
    assert_eq!(by_doc(&adv).get("274800").copied(), Some(dec("-30000")));
    let jul = ok(&mut k, &run_of(d(2026, 7, 31)));
    assert_eq!(by_account(&jul), amounts(&[("274800", "2490000"), ("843300", "-2490000")]));
    assert_eq!(by_group(&jul), amounts(&[("274800", "30000"), ("843300", "-30000")]));

    fulfil(&mut k, "KX", "M", d(2026, 12, 5), event("delivery"));
    let dec5 = ok(&mut k, &run_of(d(2026, 12, 5)));
    assert_eq!(by_account(&dec5), amounts(&[("860500", "-8370000"), ("201200", "5880000"), ("843300", "2490000")]));
    assert_eq!(by_group(&dec5), amounts(&[("860500", "-99642.86"), ("201200", "70000"), ("843300", "29642.86")]));

    let inv = bill(&mut k, "INV", d(2026, 12, 10), vec![of_order(&o2)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "5950000"), ("274800", "-5950000")]));
    let dec31 = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&dec31), amounts(&[("274800", "5950000"), ("201200", "-5880000"), ("330900", "-70000")]));
    assert_eq!(by_group(&dec31), amounts(&[("274800", "70000"), ("201200", "-69176.47"), ("330900", "-823.53")]));
    assert_eq!((bal(&k, "274800"), bal(&k, "201200"), bal(&k, "843300")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(bal(&k, "860500"), dec("-8370000"));

    // Only the latest run of the contract is reversed.
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 12, 31), &dec5.number)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &sample::reverse(d(2026, 12, 31), &dec31.number));
    assert_eq!(bal(&k, "201200"), dec("5880000"));
    let again = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&again), by_account(&dec31));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2027, 1, 15)))), RevenueRejection::NothingDue);
}

/// REV-018 with a down payment (SAL-061): order USD 1,00,000 with a down payment of USD 30,000
/// received on 1 Jul at 83 (24,90,000 on the down-payment account, outside the contract
/// position). Delivery 5 Dec at 84: the revenue covered by the open down payment takes its
/// value: 24,90,000 + USD 70,000 x 84 = 58,80,000 = 83,70,000, all contract asset (group
/// 99,642.86 at 84). The final invoice on 10 Dec at 85 deducts the down payment at its own
/// value: clearing 24,90,000 + 70,000 x 85 = 59,50,000 = 84,40,000 (USD 1,00,000). Run 31 Dec:
/// the down payment's part clears the asset at 24,90,000 (no difference), the rest
/// 59,50,000 against 58,80,000: gain 70,000. Dr clearing 84,40,000 / Cr asset 83,70,000 /
/// Cr gain 70,000.
#[test]
fn rev_018_contract_in_customer_currency_with_down_payment() {
    let mut k = rkernel();
    let pd = |date: Date, kind: PlanKind| PlanDate {
        date,
        kind,
        percent: if kind == PlanKind::DownPayment { Some(dec("30")) } else { None },
        value: None,
        event: None,
    };
    let plan = BillingPlan::Milestone(vec![pd(d(2026, 6, 1), PlanKind::DownPayment), pd(d(2026, 12, 10), PlanKind::Closing)]);
    let o = order(&mut k, usd(prj(d(2026, 6, 1), "C-4", vec![planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "100000"), plan)])));
    create(&mut k, in_usd(contract("KD", "C-4", d(2026, 6, 1), vec![with_items(ob("M", "100000", at("delivery"), "860500"), &[(&o, 10)])])));
    let dp = ok(
        &mut k,
        &sales(SalesRequest::DownPayment(Box::new(DownPayment {
            date: d(2026, 7, 1),
            order: o.number.clone(),
            request: None,
            bank_account: s("111400"),
            amount: dec("30000"),
            tax_code: None,
            rate: None,
        }))),
    );
    assert_eq!(by_account(&dp), amounts(&[("111400", "2490000"), ("184500", "-2490000")]));

    fulfil(&mut k, "KD", "M", d(2026, 12, 5), event("delivery"));
    let dec5 = ok(&mut k, &run_of(d(2026, 12, 5)));
    assert_eq!(by_account(&dec5), amounts(&[("860500", "-8370000"), ("201200", "8370000")]));
    assert_eq!(by_group(&dec5), amounts(&[("860500", "-99642.86"), ("201200", "99642.86")]));

    let inv = ok(
        &mut k,
        &bill_req(BillingRequest {
            clear_down_payments: true,
            ..billing("INV", d(2026, 12, 10), vec![Source::Plan { order: o.number.clone(), item: 10, index: 1 }])
        }),
    );
    assert_eq!(by_account(&inv).get("274800").copied(), Some(dec("-8440000")));
    let dec31 = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&dec31), amounts(&[("274800", "8440000"), ("201200", "-8370000"), ("330900", "-70000")]));
    assert_eq!(group_sum(&dec31), Decimal::ZERO);
    assert_eq!((bal(&k, "274800"), bal(&k, "201200"), bal(&k, "184500")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
}

/// REV-018: what a contract in the customer's currency cannot hold is refused: an order in
/// another currency, a financing component, contract costs and non-cash consideration (all
/// valued in the company currency).
#[test]
fn rev_018_customer_currency_refusals() {
    let mut k = rkernel();
    let inr = order(&mut k, prj(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")]));
    let bad = in_usd(contract("KA", "C-4", d(2026, 7, 1), vec![with_items(ob("M", "100000", at("delivery"), "860500"), &[(&inr, 10)])]));
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(bad))))), RevenueRejection::ContractCurrency(_)));
    let o = order(&mut k, usd(prj(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "100000")])));
    let mut fin = in_usd(contract("KB", "C-4", d(2026, 7, 1), vec![with_items(ob("M", "100000", at("delivery"), "860500"), &[(&o, 10)])]));
    fin.financing =
        Some(Financing { kind: FinancingKind::AdvanceReceived, principal: dec("100000"), rate: dec("12"), start: d(2026, 7, 1), months: 24 });
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(fin))))), RevenueRejection::ContractCurrency(_)));
    create(&mut k, in_usd(contract("KC", "C-4", d(2026, 7, 1), vec![with_items(ob("M", "100000", at("delivery"), "860500"), &[(&o, 10)])])));
    let cost = rev(RevenueRequest::Cost(ContractCost {
        contract: s("KC"),
        date: d(2026, 7, 1),
        kind: CostKind::Fulfil,
        amount: dec("1000"),
        account: s("510900"),
    }));
    assert!(matches!(rev_refusal(refused(&mut k, &cost)), RevenueRejection::ContractCurrency(_)));
    let nc = rev(RevenueRequest::NonCash(noncash::NonCash {
        contract: s("KC"),
        date: d(2026, 7, 1),
        amount: dec("1000"),
        account: s("204000"),
        text: String::new(),
    }));
    assert!(matches!(rev_refusal(refused(&mut k, &nc)), RevenueRejection::ContractCurrency(_)));
}

/// REV-031: contract K1 (erection 10,00,000) 30 % done and K2 (10,00,000) 50 % done, nothing
/// billed: contract assets 3,00,000 and 5,00,000. Expected credit loss 2 % (provision matrix),
/// K2's customer 10 %: 6,000 + 50,000 = 56,000, Dr 787200 / Cr allowance 201600. K1 is then
/// invoiced in full: its asset is gone (liability 7,00,000), so its 6,000 is released at the
/// next assessment; K2 is unchanged.
#[test]
fn rev_031_expected_credit_loss_on_contract_assets() {
    let mut k = rkernel();
    let o1 = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    let o2 = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    create(&mut k, contract("K1", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "1000000", Method::Progress, "867000"), &[(&o1, 10)])]));
    create(&mut k, contract("K2", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "1000000", Method::Progress, "867000"), &[(&o2, 10)])]));
    fulfil(&mut k, "K1", "E", d(2026, 8, 31), pct("30"));
    fulfil(&mut k, "K2", "E", d(2026, 8, 31), pct("50"));
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("201200", "800000"), ("867000", "-800000")]));

    let assess = |date: Date| {
        rev(RevenueRequest::Allowance(allowance::Allowance { date, percent: dec("2"), rates: vec![(s("K2"), dec("10"))], contract: None }))
    };
    let a = allowance::Allowance { date: d(2026, 8, 31), percent: dec("2"), rates: vec![(s("K2"), dec("10"))], contract: None };
    let t = allowance::targets(&k.config, &k.state, &a).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(t.into_iter().collect::<Vec<_>>(), vec![(s("K1"), dec("6000")), (s("K2"), dec("50000"))]);
    let first = ok(&mut k, &assess(d(2026, 8, 31)));
    assert_eq!(by_account(&first), amounts(&[("787200", "56000"), ("201600", "-56000")]));
    // Group at 83: 6,000 / 83 = 72.29, 50,000 / 83 = 602.41.
    assert_eq!(by_group(&first), amounts(&[("787200", "674.70"), ("201600", "-674.70")]));
    assert_eq!(rev_refusal(refused(&mut k, &assess(d(2026, 8, 31)))), RevenueRejection::NothingDue);

    bill(&mut k, "INV", d(2026, 9, 15), vec![of_order(&o1)]);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "1000000"), ("201200", "-300000"), ("843300", "-700000")]));
    let second = ok(&mut k, &assess(d(2026, 9, 30)));
    assert_eq!(by_account(&second), amounts(&[("787200", "-6000"), ("201600", "6000")]));
    assert_eq!(bal(&k, "201600"), dec("-50000"));
    // A rate above 100 % is refused.
    let bad = rev(RevenueRequest::Allowance(allowance::Allowance { date: d(2026, 9, 30), percent: dec("101"), rates: vec![], contract: None }));
    assert!(matches!(refused(&mut k, &bad), Rejection::NotPositive(_)));
    // The assessment is reversed exactly.
    ok(&mut k, &sample::reverse(d(2026, 9, 30), &second.number));
    assert_eq!(bal(&k, "201600"), dec("-56000"));
}

/// REV-032: machine contract K (50,00,000, its own order). Spares (selling price 5,00,000) are
/// added on 1 Sep through a new order at 5,00,000: a separate contract K-S for the same
/// customer; K keeps its one obligation and its allocation. At a price below the selling price
/// (5,00,000 against 6,00,000) the separate-contract modification is refused. The spares are
/// billed (Dr customer / Cr clearing 5,00,000) and delivered; the run posts Dr clearing / Cr
/// spares revenue 5,00,000 for K-S only.
#[test]
fn rev_032_modification_as_separate_contract() {
    let mut k = rkernel();
    let o1 = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "5000000")]));
    create(&mut k, contract("K", "C-4", d(2026, 8, 1), vec![with_items(ob("M", "5000000", at("delivery"), "860500"), &[(&o1, 10)])]));
    let o2 = order(&mut k, prj(d(2026, 9, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "500000")]));
    let mut m = modification("K", d(2026, 9, 1), ModKind::Separate);
    m.add = vec![with_items(ob("S", "600000", at("delivery"), "868000"), &[(&o2, 10)])];
    m.new_contract = Some(s("K-S"));
    assert_eq!(
        rev_refusal(refused(&mut k, &rev(RevenueRequest::Modify(Box::new(m.clone()))))),
        RevenueRejection::NotAtSellingPrice { price: dec("500000"), ssp: dec("600000") }
    );
    m.add = vec![with_items(ob("S", "500000", at("delivery"), "868000"), &[(&o2, 10)])];
    let mut no_id = m.clone();
    no_id.new_contract = None;
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Modify(Box::new(no_id))))), RevenueRejection::SeparateContract(_)));
    let rec = modify(&mut k, m);
    assert!(rec.lines.is_empty());
    let ks = k.state.contracts.contracts.get("K-S").unwrap_or_else(|| panic!("no separate contract"));
    assert_eq!(
        (ks.contract.origin.as_deref(), ks.contract.customer.as_str(), ks.contract.orders.clone()),
        (Some("K"), "C-4", vec![o2.number.clone()])
    );
    let kk = k.state.contracts.contracts.get("K").unwrap_or_else(|| panic!("no contract"));
    assert_eq!(kk.contract.obligations.len(), 1);
    let alloc = calc::total_allocated(&k.config, &k.state, kk).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(alloc.into_iter().collect::<Vec<_>>(), vec![(s("M"), dec("5000000"))]);

    bill(&mut k, "INV", d(2026, 9, 10), vec![of_order(&o2)]);
    fulfil(&mut k, "K-S", "S", d(2026, 9, 10), event("delivery"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "500000"), ("868000", "-500000")]));
    assert!(sep.lines.iter().all(|l| l.assignment.as_deref() == Some("K-S")));
}

/// REV-039: erection contract of 10,00,000 measured by progress. 30 Sep: 40 % done, costs
/// still to come 7,00,000 against 6,00,000 of consideration left: provision 1,00,000 (Dr
/// 772400 / Cr 495400; group at 83: 1,204.82). 31 Oct: 70 %, 4,50,000 to come against
/// 3,00,000: 1,50,000, Dr 50,000. 30 Nov: leaving the contract would cost 3,20,000 (lower than
/// fulfilling it): 20,000, the provision falls by 1,30,000. 31 Dec: complete, nothing to come:
/// the last 20,000 is released.
#[test]
fn rev_039_onerous_contract_provision() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000000")]));
    create(&mut k, contract("KO", "C-4", d(2026, 8, 1), vec![with_items(ob("E", "1000000", Method::Progress, "867000"), &[(&o, 10)])]));
    let assess = |date: Date, cost: &str, exit: Option<&str>| onerous::Onerous {
        contract: s("KO"),
        date,
        remaining_cost: dec(cost),
        exit_cost: exit.map(dec),
    };
    let req = |o: onerous::Onerous| rev(RevenueRequest::Onerous(o));

    fulfil(&mut k, "KO", "E", d(2026, 9, 30), pct("40"));
    assert_eq!(
        onerous::expected_loss(&k.config, &k.state, &assess(d(2026, 9, 30), "700000", None)).unwrap_or_else(|e| panic!("{e:?}")),
        dec("100000")
    );
    let sep = ok(&mut k, &req(assess(d(2026, 9, 30), "700000", Some("860500"))));
    assert_eq!(by_account(&sep), amounts(&[("772400", "100000"), ("495400", "-100000")]));
    assert_eq!(by_group(&sep), amounts(&[("772400", "1204.82"), ("495400", "-1204.82")]));

    fulfil(&mut k, "KO", "E", d(2026, 10, 31), pct("70"));
    let oct = ok(&mut k, &req(assess(d(2026, 10, 31), "450000", None)));
    assert_eq!(by_account(&oct), amounts(&[("772400", "50000"), ("495400", "-50000")]));
    let nov = ok(&mut k, &req(assess(d(2026, 11, 30), "450000", Some("320000"))));
    assert_eq!(by_account(&nov), amounts(&[("772400", "-130000"), ("495400", "130000")]));
    assert_eq!(rev_refusal(refused(&mut k, &req(assess(d(2026, 11, 30), "450000", Some("320000"))))), RevenueRejection::NothingDue);

    fulfil(&mut k, "KO", "E", d(2026, 12, 31), pct("100"));
    let end = ok(&mut k, &req(assess(d(2026, 12, 31), "0", None)));
    assert_eq!(by_account(&end), amounts(&[("772400", "-20000"), ("495400", "20000")]));
    assert_eq!(bal(&k, "495400"), Decimal::ZERO);
    // Reversed exactly; a negative estimate is refused.
    ok(&mut k, &sample::reverse(d(2026, 12, 31), &end.number));
    assert_eq!(bal(&k, "495400"), dec("-20000"));
    assert!(matches!(refused(&mut k, &req(assess(d(2026, 12, 31), "-1", None))), Rejection::NotPositive(_)));
}
