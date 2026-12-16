//! Revenue accounting: sales with a right of return (REV-050, the revenue spec).
//! Refund liability 275210, asset for the right to recover returned goods 202000, refund
//! clearing 275400. Rates of the test company: USD 83 INR until 30 Nov 2026 (the group
//! currency is USD); every line is translated at the posting date and rounded to cents.

#[path = "revenue_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::revenue::returns::{GoodsReturned, ReturnEstimate, ReturnRight};
use ledger_kernel::revenue::*;
use ledger_kernel::sales::{OrderKind, SalesOrder};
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

fn returnable(mut o: Obligation, until: Date) -> Obligation {
    o.returns = Some(ReturnRight { until, cost_account: s("664900") });
    o
}

fn estimate(contract: &str, date: Date, percent: &str, carrying: &str, recovery: &str, loss: &str) -> Request {
    rev(RevenueRequest::Returns(ReturnEstimate {
        contract: s(contract),
        obligation: s("G"),
        date,
        percent: dec(percent),
        carrying: dec(carrying),
        recovery_cost: dec(recovery),
        value_loss: dec(loss),
    }))
}

fn returned(contract: &str, date: Date, refund: &str, account: &str, carrying: &str) -> Request {
    rev(RevenueRequest::Returned(GoodsReturned {
        contract: s(contract),
        obligation: s("G"),
        date,
        refund: dec(refund),
        refund_account: s(account),
        carrying: dec(carrying),
    }))
}

/// REV-050: 10 machines of 1,00,000 (cost 70,000 each, 7,00,000) sold on 5 Aug with a right
/// of return until 31 Oct.
/// - Delivery Dr 664900 / Cr 840900 7,00,000; invoice Dr 180300 / Cr clearing 274800
///   10,00,000; run 31 Aug Dr 274800 / Cr revenue 860500 10,00,000 (as without the option).
/// - 31 Aug, 10 % expected back, recovery cost 2,000, loss in value 3,000: refund liability
///   10,00,000 x 10 % = 1,00,000 (Dr 860500 / Cr 275210); return asset 7,00,000 x 10 % less
///   2,000 and 3,000 = 65,000 (Dr 202000 / Cr 664900). Group at 83: 1,204.82 and 783.13.
/// - 30 Sep, 15 %, costs 3,000 and 4,500: liability 1,50,000 (+50,000, group 602.41); asset
///   1,05,000 - 7,500 = 97,500 (+32,500, group 391.57).
/// - 10 Oct one machine comes back: returns order (added to the contract), returns delivery
///   Dr 840900 / Cr 664900 70,000, returns credit memo Dr 274800 / Cr 180300 1,00,000.
///   Settlement: Dr 275210 1,00,000 / Cr 274800 1,00,000 (the credit memo is taken over
///   against the refund liability, not the contract position); Dr 664900 / Cr 202000 70,000
///   (group 1,204.82 and 843.37). Liability 50,000, asset 27,500; the run has nothing to do.
/// - 31 Oct, 10 % of the 9 machines kept (consideration 9,00,000, carrying 6,30,000), costs
///   1,000 and 1,500: liability 90,000 (+40,000, group 481.93), asset 63,000 - 2,500 = 60,500
///   (+33,000, group 397.59).
/// - 30 Nov, the period is over: Dr 275210 / Cr 860500 90,000 (group 1,084.34); Dr 664900 /
///   Cr 202000 60,500 (group 728.92).
///
/// End: revenue 9,00,000 (nine machines), cost of sales 6,30,000 (7,00,000 less 65,000, 32,500,
/// 70,000 and 33,000, plus 70,000 and 60,500), one machine back in stock at 70,000 (two in stock), refund liability,
/// return asset and clearing at zero.
#[test]
fn rev_050_right_of_return_estimate_return_and_expiry() {
    let mut k = rkernel();
    // One more in stock than sold, so the moving price stays 70,000.
    stock(&mut k, "FG-1", "11", "770000");
    let o = order(&mut k, prj(d(2026, 8, 1), "C-4", vec![manual(item(10, "FG-1", "10", "STD"), "PRICE", "100000")]));
    let g = returnable(with_items(ob("G", "1000000", at("delivery"), "860500"), &[(&o, 10)]), d(2026, 10, 31));
    create(&mut k, contract("VI", "C-4", d(2026, 8, 1), vec![g]));
    let dl = deliver(&mut k, &o, d(2026, 8, 5), &[(10, "10")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "700000"), ("840900", "-700000")]));
    let inv = bill(&mut k, "INV", d(2026, 8, 5), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "1000000"), ("274800", "-1000000")]));
    fulfil(&mut k, "VI", "G", d(2026, 8, 5), event("delivery"));
    let run = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&run), amounts(&[("274800", "1000000"), ("860500", "-1000000")]));

    let aug = ok(&mut k, &estimate("VI", d(2026, 8, 31), "10", "700000", "2000", "3000"));
    assert_eq!(by_account(&aug), amounts(&[("860500", "100000"), ("275210", "-100000"), ("202000", "65000"), ("664900", "-65000")]));
    assert_eq!(by_doc(&aug), by_account(&aug));
    assert_eq!(by_group(&aug), amounts(&[("860500", "1204.82"), ("275210", "-1204.82"), ("202000", "783.13"), ("664900", "-783.13")]));
    assert!(aug.lines.iter().all(|l| l.assignment.as_deref() == Some("VI")));
    assert_eq!(
        returns::targets(
            &k.config,
            &k.state,
            &ReturnEstimate {
                contract: s("VI"),
                obligation: s("G"),
                date: d(2026, 8, 31),
                percent: dec("10"),
                carrying: dec("700000"),
                recovery_cost: dec("2000"),
                value_loss: dec("3000"),
            }
        )
        .unwrap_or_else(|e| panic!("{e:?}")),
        (dec("100000"), dec("65000"))
    );
    // The same estimate again changes nothing.
    assert_eq!(rev_refusal(refused(&mut k, &estimate("VI", d(2026, 8, 31), "10", "700000", "2000", "3000"))), RevenueRejection::NothingDue);

    let sep = ok(&mut k, &estimate("VI", d(2026, 9, 30), "15", "700000", "3000", "4500"));
    assert_eq!(by_account(&sep), amounts(&[("860500", "50000"), ("275210", "-50000"), ("202000", "32500"), ("664900", "-32500")]));
    assert_eq!(by_group(&sep), amounts(&[("860500", "602.41"), ("275210", "-602.41"), ("202000", "391.57"), ("664900", "-391.57")]));

    // One machine comes back: logistics and billing as for any return.
    let ret = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..prj(d(2026, 10, 10), "C-4", vec![item(10, "FG-1", "1", "RETURN")])
        },
    );
    modify(&mut k, Modification { orders: vec![ret.number.clone()], ..modification("VI", d(2026, 10, 10), ModKind::CatchUp) });
    let rdl = deliver(&mut k, &ret, d(2026, 10, 10), &[(10, "1")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "70000"), ("664900", "-70000")]));
    let cm = bill(&mut k, "PI", d(2026, 10, 10), vec![of_delivery(&rdl)]);
    assert_eq!(by_account(&cm), amounts(&[("274800", "100000"), ("180300", "-100000")]));
    let back = ok(&mut k, &returned("VI", d(2026, 10, 10), "100000", "274800", "70000"));
    assert_eq!(by_account(&back), amounts(&[("275210", "100000"), ("274800", "-100000"), ("664900", "70000"), ("202000", "-70000")]));
    assert_eq!(by_group(&back), amounts(&[("275210", "1204.82"), ("274800", "-1204.82"), ("664900", "843.37"), ("202000", "-843.37")]));
    assert_eq!((bal(&k, "275210"), bal(&k, "202000"), bal(&k, "274800")), (dec("-50000"), dec("27500"), Decimal::ZERO));
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2026, 10, 31)))), RevenueRejection::NothingDue);

    let oct = ok(&mut k, &estimate("VI", d(2026, 10, 31), "10", "630000", "1000", "1500"));
    assert_eq!(by_account(&oct), amounts(&[("860500", "40000"), ("275210", "-40000"), ("202000", "33000"), ("664900", "-33000")]));
    assert_eq!(by_group(&oct), amounts(&[("860500", "481.93"), ("275210", "-481.93"), ("202000", "397.59"), ("664900", "-397.59")]));

    // After the return period: no more returns; the rest is released.
    assert_eq!(
        rev_refusal(refused(&mut k, &returned("VI", d(2026, 11, 1), "100000", "274800", "70000"))),
        RevenueRejection::ReturnPeriodOver(s("G"))
    );
    let nov = ok(&mut k, &estimate("VI", d(2026, 11, 30), "10", "630000", "0", "0"));
    assert_eq!(by_account(&nov), amounts(&[("275210", "90000"), ("860500", "-90000"), ("664900", "60500"), ("202000", "-60500")]));
    assert_eq!(by_group(&nov), amounts(&[("275210", "1084.34"), ("860500", "-1084.34"), ("664900", "728.92"), ("202000", "-728.92")]));
    assert_eq!(rev_refusal(refused(&mut k, &estimate("VI", d(2026, 12, 15), "10", "630000", "0", "0"))), RevenueRejection::NothingDue);

    assert_eq!(bal(&k, "860500"), dec("-900000"));
    assert_eq!(bal(&k, "664900"), dec("630000"));
    assert_eq!((bal(&k, "275210"), bal(&k, "202000"), bal(&k, "274800")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, dec("2"));
    let pos = k.state.contracts.contracts.get("VI").and_then(|c| c.returns.get("G").cloned()).unwrap_or_else(|| panic!("no position"));
    assert_eq!(
        (pos.liability, pos.asset, pos.revenue, pos.refunded, pos.returned),
        (Decimal::ZERO, Decimal::ZERO, dec("-100000"), dec("100000"), dec("70000"))
    );
    let cs = k.state.contracts.contracts.get("VI").unwrap_or_else(|| panic!("no contract"));
    assert_eq!((cs.asset, cs.liability, cs.revenue_total()), (Decimal::ZERO, Decimal::ZERO, dec("1000000")));
}

/// REV-050: a priced obligation of 5,00,000 (no sales items) delivered on 10 Aug, returnable
/// until 30 Sep. Run 31 Aug: Dr contract asset 201200 / Cr 860500 5,00,000.
/// - 31 Aug, 2 % expected back, carrying 3,00,000: liability 10,000, asset 6,000.
/// - 15 Sep a return beyond the estimate: refund 25,000 paid through the refund clearing
///   275400, goods at 15,000: Dr 275210 10,000 (all of the liability) and Dr 860500 15,000 (not
///   expected) / Cr 275400 25,000; Dr 664900 / Cr 202000 6,000 (all of the asset; the rest of
///   the goods' cost was already credited by the returns delivery). Group at 83: 120.48,
///   180.72, 301.20; 72.29.
/// - The settlement is reversed exactly and posted again; the refund clearing is not a billing
///   (the run has nothing to do).
#[test]
fn rev_050_return_beyond_the_estimate_and_refusals() {
    let mut k = rkernel();
    let g = returnable(priced(ob("G", "500000", at("delivery"), "860500"), "500000"), d(2026, 9, 30));
    let plain = priced(ob("P", "100000", at("delivery"), "868000"), "100000");
    create(&mut k, contract("KS", "C-4", d(2026, 8, 1), vec![g, plain]));
    fulfil(&mut k, "KS", "G", d(2026, 8, 10), event("delivery"));
    let run = ok(&mut k, &run_of(d(2026, 8, 31)));
    assert_eq!(by_account(&run), amounts(&[("201200", "500000"), ("860500", "-500000")]));

    let aug = ok(&mut k, &estimate("KS", d(2026, 8, 31), "2", "300000", "0", "0"));
    assert_eq!(by_account(&aug), amounts(&[("860500", "10000"), ("275210", "-10000"), ("202000", "6000"), ("664900", "-6000")]));

    let back = ok(&mut k, &returned("KS", d(2026, 9, 15), "25000", "275400", "15000"));
    let want = amounts(&[("275210", "10000"), ("860500", "15000"), ("275400", "-25000"), ("664900", "6000"), ("202000", "-6000")]);
    assert_eq!(by_account(&back), want);
    assert_eq!(by_doc(&back), want);
    assert_eq!(
        by_group(&back),
        amounts(&[("275210", "120.48"), ("860500", "180.72"), ("275400", "-301.20"), ("664900", "72.29"), ("202000", "-72.29")])
    );
    assert_eq!((bal(&k, "275210"), bal(&k, "202000")), (Decimal::ZERO, Decimal::ZERO));

    ok(&mut k, &sample::reverse(d(2026, 9, 15), &back.number));
    assert_eq!((bal(&k, "275210"), bal(&k, "202000"), bal(&k, "275400")), (dec("-10000"), dec("6000"), Decimal::ZERO));
    let again = ok(&mut k, &returned("KS", d(2026, 9, 15), "25000", "275400", "15000"));
    assert_eq!(by_account(&again), want);
    assert_eq!(rev_refusal(refused(&mut k, &run_of(d(2026, 9, 30)))), RevenueRejection::NothingDue);
    assert_eq!(bal(&k, "860500"), dec("-475000"));

    // Nothing left to release at the end of the period.
    assert_eq!(rev_refusal(refused(&mut k, &estimate("KS", d(2026, 10, 1), "0", "0", "0", "0"))), RevenueRejection::NothingDue);
    // Refusals: no right of return on the obligation, bad estimates, after the period.
    let other = rev(RevenueRequest::Returns(ReturnEstimate {
        contract: s("KS"),
        obligation: s("P"),
        date: d(2026, 9, 30),
        percent: dec("1"),
        carrying: dec("1000"),
        recovery_cost: Decimal::ZERO,
        value_loss: Decimal::ZERO,
    }));
    assert_eq!(rev_refusal(refused(&mut k, &other)), RevenueRejection::NoReturnRight(s("P")));
    assert_eq!(rev_refusal(refused(&mut k, &estimate("KS", d(2026, 9, 30), "101", "0", "0", "0"))), RevenueRejection::BadProgress);
    assert!(matches!(refused(&mut k, &estimate("KS", d(2026, 9, 30), "5", "-1", "0", "0")), Rejection::NotPositive(_)));
    assert!(matches!(refused(&mut k, &returned("KS", d(2026, 9, 30), "-1", "275400", "0")), Rejection::NotPositive(_)));
    assert_eq!(rev_refusal(refused(&mut k, &returned("KS", d(2026, 10, 1), "1000", "275400", "0"))), RevenueRejection::ReturnPeriodOver(s("G")));
}

/// REV-050 is an option: without its accounts it is refused, and a contract in the customer's
/// currency cannot use it (the refund liability would be a foreign-currency item).
#[test]
fn rev_050_needs_its_accounts_and_the_company_currency() {
    let mut c = rcfg();
    c.contracts.refund_liability = None;
    let mut k = Kernel::new(c);
    let g = returnable(priced(ob("G", "500000", at("delivery"), "860500"), "500000"), d(2026, 9, 30));
    create(&mut k, contract("KN", "C-4", d(2026, 8, 1), vec![g]));
    assert!(matches!(rev_refusal(refused(&mut k, &estimate("KN", d(2026, 8, 31), "2", "300000", "0", "0"))), RevenueRejection::NotConfigured(_)));

    let mut k = rkernel();
    let o =
        order(&mut k, SalesOrder { currency: s("USD"), ..prj(d(2026, 7, 1), "C-4", vec![manual(item(10, "FG-1", "1", "SRV"), "PRICE", "1000")]) });
    let g = returnable(with_items(ob("G", "1000", at("delivery"), "860500"), &[(&o, 10)]), d(2026, 9, 30));
    let mut c = contract("KU", "C-4", d(2026, 7, 1), vec![g]);
    c.currency = Some(s("USD"));
    create(&mut k, c);
    assert_eq!(
        rev_refusal(refused(&mut k, &estimate("KU", d(2026, 8, 31), "2", "300", "0", "0"))),
        RevenueRejection::ContractCurrency("right of return")
    );
}
