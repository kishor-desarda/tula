//! Revenue accounting: repurchase agreements (REV-051), non-refundable upfront fees
//! (REV-052) and customers' unexercised rights (breakage, REV-053), the revenue spec.
//! Accounts: 275600 repurchase liability, 202400 goods under repurchase agreements, 828800
//! lease income, 752200 interest (financing expense). Rates of the test company: USD 83 INR
//! until 30 Nov 2026, 84 from 1 Dec, 85 from 10 Dec (the group currency is USD); each line is translated at the
//! posting date and rounded to cents.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::revenue::repurchase::{Repurchase, RepurchaseAction, RepurchaseKind, RepurchaseStep, Treatment};
use ledger_kernel::revenue::upfront::UpfrontFee;
use ledger_kernel::revenue::*;
use ledger_kernel::sales::SalesOrder;
use ledger_kernel::sample::dec;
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

fn machine(kind: RepurchaseKind, price: &str) -> Obligation {
    let mut o = priced(ob("M", "1000000", at("delivery"), "860500"), "1000000");
    o.repurchase = Some(Repurchase { kind, price: dec(price), until: d(2026, 11, 30), cost_account: s("664900") });
    o
}

fn step(contract: &str, date: Date, action: RepurchaseAction) -> Request {
    rev(RevenueRequest::Repurchase(RepurchaseStep { contract: s(contract), obligation: s("M"), date, action }))
}

/// Machine of 10,00,000 (carrying amount 6,00,000) delivered on 1 Sep and recognised by the
/// run of that day: Dr 201200 / Cr 860500 10,00,000.
fn sold(k: &mut Kernel, id: &str, o: Obligation) {
    create(k, contract(id, "C-4", d(2026, 8, 1), vec![o]));
    fulfil(k, id, "M", d(2026, 9, 1), event("delivery"));
    let run = ok(k, &run_of(d(2026, 9, 1)));
    assert_eq!(by_account(&run), amounts(&[("201200", "1000000"), ("860500", "-1000000")]));
}

/// REV-051, call option at 10,90,000 (above the consideration of 10,00,000): a financing
/// arrangement. 1 Sep to 30 Nov is 90 days.
/// - Transfer 1 Sep: Dr 860500 / Cr 275600 10,00,000 (group 12,048.19); Dr 202400 / Cr 664900
///   6,00,000 (group 7,228.92).
/// - 31 Oct (60 days): interest 90,000 x 60 / 90 = 60,000, Dr 752200 / Cr 275600 (group
///   722.89).
/// - Exercise 30 Nov: the last 30,000 of interest (group 361.45); Dr 275600 / Cr bank 111400
///   10,90,000 (group 13,132.53); Dr 664900 / Cr 202400 6,00,000 (group 7,228.92).
///
/// End: no revenue, interest 90,000, liability and asset at zero.
#[test]
fn rev_051_call_option_is_a_financing() {
    let mut k = rkernel();
    sold(&mut k, "KB", machine(RepurchaseKind::Call, "1090000"));
    let t = ok(&mut k, &step("KB", d(2026, 9, 1), RepurchaseAction::Transfer { carrying: dec("600000") }));
    assert_eq!(by_account(&t), amounts(&[("860500", "1000000"), ("275600", "-1000000"), ("202400", "600000"), ("664900", "-600000")]));
    assert_eq!(by_group(&t), amounts(&[("860500", "12048.19"), ("275600", "-12048.19"), ("202400", "7228.92"), ("664900", "-7228.92")]));
    assert!(t.lines.iter().all(|l| l.assignment.as_deref() == Some("KB")));
    assert_eq!(
        rev_refusal(refused(&mut k, &step("KB", d(2026, 9, 2), RepurchaseAction::Transfer { carrying: dec("600000") }))),
        RevenueRejection::Repurchase("already transferred")
    );

    let oct = ok(&mut k, &step("KB", d(2026, 10, 31), RepurchaseAction::Accrue));
    assert_eq!(by_account(&oct), amounts(&[("752200", "60000"), ("275600", "-60000")]));
    assert_eq!(by_group(&oct), amounts(&[("752200", "722.89"), ("275600", "-722.89")]));
    assert_eq!(rev_refusal(refused(&mut k, &step("KB", d(2026, 10, 31), RepurchaseAction::Accrue))), RevenueRejection::NothingDue);
    assert_eq!(
        rev_refusal(refused(&mut k, &step("KB", d(2026, 10, 31), RepurchaseAction::Lapse))),
        RevenueRejection::Repurchase("the option is still open")
    );

    let ex = ok(&mut k, &step("KB", d(2026, 11, 30), RepurchaseAction::Exercise { paid_to: s("111400") }));
    assert_eq!(
        by_account(&ex),
        amounts(&[("752200", "30000"), ("275600", "1060000"), ("111400", "-1090000"), ("664900", "600000"), ("202400", "-600000")])
    );
    assert_eq!(
        by_group(&ex),
        amounts(&[("752200", "361.45"), ("275600", "12771.08"), ("111400", "-13132.53"), ("664900", "7228.92"), ("202400", "-7228.92")])
    );
    assert_eq!(
        (bal(&k, "860500"), bal(&k, "275600"), bal(&k, "202400"), bal(&k, "752200")),
        (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, dec("90000"))
    );
    assert_eq!(
        rev_refusal(refused(&mut k, &step("KB", d(2026, 12, 1), RepurchaseAction::Accrue))),
        RevenueRejection::Repurchase("the agreement is closed")
    );
}

/// REV-051, put option at 7,00,000 (below the consideration of 10,00,000) that the customer
/// has a significant incentive to exercise: a lease. Lease income 3,00,000 over 90 days.
/// - Transfer 1 Sep as in the financing case.
/// - 31 Oct: 3,00,000 x 60 / 90 = 2,00,000, Dr 275600 / Cr 828800 (group 2,409.64).
/// - Not exercised; 1 Dec the option has lapsed: the last 1,00,000 of lease income (group at
///   84: 1,190.48); the liability of 7,00,000 becomes revenue (Dr 275600 / Cr 860500, group
///   8,333.33) and the goods' 6,00,000 cost of sales (group 7,142.86).
///
/// End: revenue 7,00,000 plus lease income 3,00,000.
#[test]
fn rev_051_put_option_with_incentive_is_a_lease_and_lapses() {
    let mut k = rkernel();
    let put = RepurchaseKind::Put { incentive: true, market_value: dec("500000") };
    sold(&mut k, "KP", machine(put, "700000"));
    ok(&mut k, &step("KP", d(2026, 9, 1), RepurchaseAction::Transfer { carrying: dec("600000") }));
    let oct = ok(&mut k, &step("KP", d(2026, 10, 31), RepurchaseAction::Accrue));
    assert_eq!(by_account(&oct), amounts(&[("275600", "200000"), ("828800", "-200000")]));
    assert_eq!(by_group(&oct), amounts(&[("275600", "2409.64"), ("828800", "-2409.64")]));

    assert_eq!(
        rev_refusal(refused(&mut k, &step("KP", d(2026, 12, 1), RepurchaseAction::Exercise { paid_to: s("111400") }))),
        RevenueRejection::Repurchase("the option has lapsed")
    );
    let lapse = ok(&mut k, &step("KP", d(2026, 12, 1), RepurchaseAction::Lapse));
    assert_eq!(
        by_account(&lapse),
        amounts(&[("275600", "800000"), ("828800", "-100000"), ("860500", "-700000"), ("664900", "600000"), ("202400", "-600000")])
    );
    assert_eq!(
        by_group(&lapse),
        amounts(&[("275600", "9523.81"), ("828800", "-1190.48"), ("860500", "-8333.33"), ("664900", "7142.86"), ("202400", "-7142.86")])
    );
    assert_eq!(
        (bal(&k, "860500"), bal(&k, "828800"), bal(&k, "275600"), bal(&k, "202400")),
        (dec("-700000"), dec("-300000"), Decimal::ZERO, Decimal::ZERO)
    );
}

/// REV-051: the treatment by kind of agreement and price; a put option that is a sale with a
/// right of return is refused here (REV-050 applies); an obligation without an agreement and
/// a transfer before any revenue are refused.
#[test]
fn rev_051_treatment_and_refusals() {
    let r = |kind: RepurchaseKind, price: &str| Repurchase { kind, price: dec(price), until: d(2026, 11, 30), cost_account: s("664900") };
    let c = dec("1000000");
    let put = |incentive: bool, market: &str| RepurchaseKind::Put { incentive, market_value: dec(market) };
    assert_eq!(repurchase::treatment(&r(RepurchaseKind::Forward, "900000"), c), Treatment::Lease);
    assert_eq!(repurchase::treatment(&r(RepurchaseKind::Forward, "1000000"), c), Treatment::Financing);
    assert_eq!(repurchase::treatment(&r(RepurchaseKind::Call, "1100000"), c), Treatment::Financing);
    assert_eq!(repurchase::treatment(&r(put(false, "664900"), "700000"), c), Treatment::SaleWithReturn);
    assert_eq!(repurchase::treatment(&r(put(false, "1050000"), "1100000"), c), Treatment::Financing);
    assert_eq!(repurchase::treatment(&r(put(false, "1200000"), "1100000"), c), Treatment::SaleWithReturn);

    let mut k = rkernel();
    create(&mut k, contract("KQ", "C-4", d(2026, 8, 1), vec![machine(put(false, "664900"), "700000")]));
    assert_eq!(
        rev_refusal(refused(&mut k, &step("KQ", d(2026, 9, 1), RepurchaseAction::Transfer { carrying: dec("600000") }))),
        RevenueRejection::Repurchase("no revenue recognised for the obligation yet")
    );
    fulfil(&mut k, "KQ", "M", d(2026, 9, 1), event("delivery"));
    ok(&mut k, &run_of(d(2026, 9, 1)));
    assert_eq!(
        rev_refusal(refused(&mut k, &step("KQ", d(2026, 9, 1), RepurchaseAction::Transfer { carrying: dec("600000") }))),
        RevenueRejection::Repurchase("a sale with a right of return: use the returns assessment")
    );
    assert_eq!(rev_refusal(refused(&mut k, &step("KQ", d(2026, 9, 1), RepurchaseAction::Accrue))), RevenueRejection::Repurchase("not transferred"));

    create(&mut k, contract("VPY", "C-4", d(2026, 8, 1), vec![priced(ob("M", "1000", at("delivery"), "860500"), "1000")]));
    assert_eq!(rev_refusal(refused(&mut k, &step("VPY", d(2026, 9, 1), RepurchaseAction::Accrue))), RevenueRejection::NoRepurchase(s("M")));
}

fn fee(id: &str, amount: Option<&str>, items: Vec<(String, u32)>, obligation: Option<&str>) -> UpfrontFee {
    UpfrontFee { id: s(id), items, amount: amount.map(dec), obligation: obligation.map(s) }
}

/// REV-052: a maintenance service of 12,00,000 over 12 months from 1 Sep and a non-refundable
/// joining fee of 60,000 billed on 1 Sep (its own order item). The fee is no obligation: the
/// transaction price is 12,60,000, all of it for the service, 1,05,000 a month.
/// - Fee invoiced 1 Sep: Dr 180300 / Cr 274800 60,000.
/// - Run 30 Sep: Dr 274800 60,000, Dr contract asset 201200 45,000 / Cr 865000 1,05,000.
/// - Run 31 Oct: Dr 201200 / Cr 865000 1,05,000.
#[test]
fn rev_052_upfront_fee_is_part_of_the_price() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 9, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "60000")]));
    let svc = priced(ob("S", "1200000", Method::Time { start: d(2026, 9, 1), months: 12 }, "865000"), "1200000");
    let c = Contract { fees: vec![fee("JOIN", None, vec![(o.number.clone(), 10)], None)], ..contract("KF", "C-4", d(2026, 9, 1), vec![svc]) };
    create(&mut k, c);
    let cs = k.state.contracts.contracts.get("KF").unwrap_or_else(|| panic!("no contract"));
    assert_eq!(cs.contract.orders, vec![o.number.clone()]);
    assert_eq!(calc::transaction_price(&k.config, &k.state, cs).unwrap_or_else(|e| panic!("{e:?}")), dec("1260000"));

    let inv = bill(&mut k, "INV", d(2026, 9, 1), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "60000"), ("274800", "-60000")]));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("274800", "60000"), ("201200", "45000"), ("865000", "-105000")]));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("201200", "105000"), ("865000", "-105000")]));
    assert_eq!(by_group(&oct), amounts(&[("201200", "1265.06"), ("865000", "-1265.06")]));
}

/// REV-052: a fee that also buys the option to renew belongs to the renewal (a material right,
/// REV-004): service 12,00,000 keeps its price; the renewal option without a price of its own
/// takes the fee of 60,000 and is recognised when exercised. Unknown obligations, fees without
/// an amount and fees of a contract in the customer's currency are refused.
#[test]
fn rev_052_fee_for_a_renewal_right_and_refusals() {
    let mut k = rkernel();
    let svc = priced(ob("S", "1200000", Method::Time { start: d(2026, 9, 1), months: 12 }, "865000"), "1200000");
    let renew = priced(ob("R", "0", at("renewal"), "865000"), "0");
    let c = Contract { fees: vec![fee("JOIN", Some("60000"), vec![], Some("R"))], ..contract("KR2", "C-4", d(2026, 9, 1), vec![svc, renew]) };
    create(&mut k, c);
    let cs = k.state.contracts.contracts.get("KR2").unwrap_or_else(|| panic!("no contract"));
    let alloc = calc::total_allocated(&k.config, &k.state, cs).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(alloc.into_iter().collect::<Vec<_>>(), vec![(s("R"), dec("60000")), (s("S"), dec("1200000"))]);
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("201200", "100000"), ("865000", "-100000")]));
    fulfil(&mut k, "KR2", "R", d(2026, 10, 15), event("renewal"));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("201200", "160000"), ("865000", "-160000")]));

    let one = || vec![priced(ob("S", "1000", at("delivery"), "865000"), "1000")];
    let bad = Contract { fees: vec![fee("F", Some("10"), vec![], Some("X"))], ..contract("KB1", "C-4", d(2026, 9, 1), one()) };
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(bad))))), RevenueRejection::UnknownObligation { .. }));
    let empty = Contract { fees: vec![fee("F", None, vec![], None)], ..contract("KB2", "C-4", d(2026, 9, 1), one()) };
    assert!(matches!(refused(&mut k, &rev(RevenueRequest::Create(Box::new(empty)))), Rejection::NotPositive(_)));
    let o =
        order(&mut k, SalesOrder { currency: s("USD"), ..prj(d(2026, 9, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "1000")]) });
    let usd = Contract {
        fees: vec![fee("F", Some("10"), vec![], None)],
        currency: Some(s("USD")),
        ..contract("KB3", "C-4", d(2026, 9, 1), vec![with_items(ob("S", "1000", at("delivery"), "865000"), &[(&o, 10)])])
    };
    assert_eq!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(usd))))), RevenueRejection::ContractCurrency("upfront fees"));
}

fn vouchers(order: &Document, breakage: &str) -> Obligation {
    let mut v = with_items(ob("V", "100000", Method::Progress, "868000"), &[(order, 10)]);
    v.breakage = Some(dec(breakage));
    v
}

/// REV-053: vouchers sold for 1,00,000; 10 % are expected never to be redeemed. Revenue
/// follows the redemptions: redeemed / 90 %.
/// - Invoiced 1 Aug, run 31 Aug: Dr 274800 / Cr contract liability 843300 1,00,000.
/// - 30 Sep 45,000 redeemed: 45 / 90 = 50 %: Dr 843300 / Cr 868000 50,000 (group 602.41).
/// - 31 Oct 81,000 redeemed: 90 %: 40,000 more.
/// - 31 Dec the rest is no longer expected to be claimed (breakage 100 %, catch-up): the last
///   10,000 (group at 85: 117.65).
#[test]
fn rev_053_breakage_on_vouchers() {
    let mut k = rkernel();
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000")]));
    create(&mut k, contract("KV", "C-4", d(2026, 8, 1), vec![vouchers(&o, "10")]));
    bill(&mut k, "INV", d(2026, 8, 1), vec![of_order(&o)]);
    let aug = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&aug), amounts(&[("274800", "100000"), ("843300", "-100000")]));

    let redeemed = |actual: &str| Progress::Cost { actual: dec(actual), estimate: dec("100000") };
    fulfil(&mut k, "KV", "V", d(2026, 9, 30), redeemed("45000"));
    let sep = ok(&mut k, &run_of(d(2026, 9, 30)));
    assert_eq!(by_account(&sep), amounts(&[("843300", "50000"), ("868000", "-50000")]));
    assert_eq!(by_group(&sep), amounts(&[("843300", "602.41"), ("868000", "-602.41")]));
    fulfil(&mut k, "KV", "V", d(2026, 10, 31), redeemed("81000"));
    let oct = ok(&mut k, &run_of(d(2026, 10, 31)));
    assert_eq!(by_account(&oct), amounts(&[("843300", "40000"), ("868000", "-40000")]));

    modify(&mut k, Modification { change: vec![vouchers(&o, "100")], ..modification("KV", d(2026, 12, 31), ModKind::CatchUp) });
    let dec31 = ok(&mut k, &run_of(d(2026, 12, 31)));
    assert_eq!(by_account(&dec31), amounts(&[("843300", "10000"), ("868000", "-10000")]));
    assert_eq!(by_group(&dec31), amounts(&[("843300", "117.65"), ("868000", "-117.65")]));
    assert_eq!((bal(&k, "843300"), bal(&k, "868000")), (Decimal::ZERO, dec("-100000")));

    // Breakage only on progress or delivered-quantity obligations, within 0..=100 %.
    let mut p = priced(ob("P", "1000", at("delivery"), "868000"), "1000");
    p.breakage = Some(dec("10"));
    let bad = contract("KV2", "C-4", d(2026, 8, 1), vec![p]);
    assert!(matches!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(bad))))), RevenueRejection::WrongMethod { .. }));
    let mut q = priced(ob("Q", "1000", Method::Progress, "868000"), "1000");
    q.breakage = Some(dec("101"));
    let bad = contract("KV3", "C-4", d(2026, 8, 1), vec![q]);
    assert_eq!(rev_refusal(refused(&mut k, &rev(RevenueRequest::Create(Box::new(bad))))), RevenueRejection::BadProgress);
}
