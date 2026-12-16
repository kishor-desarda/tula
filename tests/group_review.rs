//! Inter-company review fixes (the group design spec): one test per issue.

mod group_common;

use group_common::*;
use ledger_kernel::group::*;
use ledger_kernel::sample::dec;

#[test]
fn issue_117_return_value_beyond_the_decimal_range_is_refused() {
    // PM02 issues 1 piece worth 10^10 to PM01; a credit memo returns 10^19 pieces: their value
    // at the issue's unit value (10^29) is beyond the decimal range, so it is refused.
    let mut g = group();
    initial_stock(&mut g, "PM02", "PL02", "1", "10000000000");
    let item = |qty: &str, amount: &str| IcItem {
        material: Some(s("M-100")),
        plant: Some(s("PL02")),
        quantity: dec(qty),
        amount: dec(amount),
        cost_account: None,
    };
    let sale = IcBilling {
        date: NOV10,
        seller: s("PM02"),
        buyer: s("PM01"),
        currency: s("INR"),
        items: vec![item("1", "12000000000")],
        goods_issue: true,
        credit_memo: false,
        return_goods: false,
        reference: Some(s("ICB-117")),
        text: s("Inter-company sale"),
    };
    ok(&mut g, |g| g.ic_billing(&sale));
    let credit = IcBilling { credit_memo: true, return_goods: true, goods_issue: false, items: vec![item("10000000000000000000", "1")], ..sale };
    let e = refused(&mut g, |g| g.ic_billing(&credit));
    assert_eq!(e, GroupRejection::Invalid("value of the returned goods is out of range"));
}

#[test]
fn issue_117_partial_transit_receipt_of_a_large_transport_divides_first() {
    // 10^11 pieces in transit worth 10^18; receiving 10^11 - 1 of them would overflow if the
    // value were multiplied first: 10^18 / 10^11 x (10^11 - 1) = 999,999,999,990,000,000.
    let mut g = group();
    initial_stock(&mut g, "PM02", "PL02", "100000000000", "100000000000000000");
    let st = StockTransport {
        date: NOV10,
        seller: s("PM02"),
        buyer: s("PM01"),
        from_plant: s("PL02"),
        to_plant: s("PL01"),
        material: s("M-100"),
        quantity: dec("100000000000"),
        currency: s("INR"),
        amount: dec("1000000000000000000"),
        reference: None,
    };
    let docs = ok(&mut g, |g| g.stock_transport(&st));
    let t = link(&docs[0].1).transaction.clone();
    let r = ok(&mut g, |g| g.transport_receipt(&TransitReceipt { date: NOV20, transaction: t.clone(), quantity: Some(dec("99999999999")) }));
    assert_eq!(r[0].1.stock[0].local, dec("999999999990000000.00"));
    assert_eq!(g.in_transit(&t), Some((dec("1"), dec("10000000.00"))));
}
