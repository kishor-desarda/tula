//! Sales WP9 (the sales spec): cash sales, payment cards and the sales credit check
//! (open items + open orders + delivered not billed + held billings), enforced at order,
//! delivery and billing, with the credit representative's release.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::credit::exposure;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn card(auth: Option<&str>, valid_to: Date) -> Card {
    Card { card_type: s("VISA"), authorisation: auth.map(s), valid_to }
}

fn card_bill(o: &Document, c: Card) -> Request {
    bill_req(BillingRequest { card: Some(c), ..billing("INV", d(2026, 6, 1), vec![of_order(o)]) })
}

/// SAL-115: a cash sale debits the sales point's cash account instead of the customer.
#[test]
fn sales_115_cash_sale() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "SV-1", "1", "SRV"), "G18")]));
    let inv = ok(&mut k, &bill_req(BillingRequest { sales_point: Some(s("SHOP")), ..billing("CASH", d(2026, 6, 1), vec![of_order(&o)]) }));
    assert_eq!(by_account(&inv), amounts(&[("115600", "11800"), ("865000", "-10000"), ("233500", "-1800")]));
    assert!(inv.lines.iter().all(|l| l.role != LineRole::Customer));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    let o2 = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "SV-1", "1", "SRV")]));
    let unknown = bill_req(BillingRequest { sales_point: Some(s("KIOSK")), ..billing("CASH", d(2026, 6, 1), vec![of_order(&o2)]) });
    assert!(matches!(sales_refusal(refused(&mut k, &unknown)), SalesRejection::Unknown { what: "sales point", .. }));
}

/// SAL-116, SAL-117: card sale 10,000 + 18 % = 11,800: Dr 128400 (VISA clearing) with the
/// authorisation as assignment; settlement: Dr bank 11,564 · Dr card fees 236 · Cr 128400
/// 11,800, the two clearing items cleared. Missing or expired authorisation refuses the billing.
#[test]
fn sales_116_117_payment_card_sale_and_settlement() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "SV-1", "1", "SRV"), "G18")]));
    assert_eq!(sales_refusal(refused(&mut k, &card_bill(&o, card(None, d(2027, 12, 31))))), SalesRejection::CardNotAuthorised);
    assert_eq!(sales_refusal(refused(&mut k, &card_bill(&o, card(Some("A-77"), d(2026, 5, 31))))), SalesRejection::CardExpired(d(2026, 5, 31)));
    let inv = ok(&mut k, &card_bill(&o, card(Some("A-77"), d(2027, 12, 31))));
    assert_eq!(by_account(&inv), amounts(&[("128400", "11800"), ("865000", "-10000"), ("233500", "-1800")]));
    let cl = inv.lines.iter().find(|l| l.account == "128400").map(|l| (l.assignment.clone(), l.open_item));
    assert_eq!(cl, Some((Some(s("A-77")), true)));
    assert_eq!(record(&inv).card_authorisation.as_deref(), Some("A-77"));
    let st = ok(&mut k, &journal(d(2026, 6, 3), &[("111400", None, "11564"), ("623300", None, "236"), ("128400", None, "-11800")]));
    ok(&mut k, &clear("128400", None, d(2026, 6, 3), vec![line_of(&inv, "128400"), line_of(&st, "128400")]));
    assert_eq!((bal(&k, "128400"), bal(&k, "111400"), bal(&k, "623300")), (Decimal::ZERO, dec("11564"), dec("236")));
    assert!(k.state.open.is_empty());
}

/// SAL-118, SAL-119: C-6 has a limit of 1,00,00,000. Open items 90,00,000 and an open order of
/// 8,00,000; a new order of 5,00,000 makes 1,03,00,000: the order is credit-blocked (a check
/// of receivables alone, 95,00,000, would pass). Its delivery is refused until a credit
/// representative releases the order; the release is recorded and the delivery passes. Billing
/// of the other (unreleased) order is checked again and refused while over the limit.
#[test]
fn sales_118_119_credit_check_and_release() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "2", "140000");
    let first = order(&mut k, so(d(2026, 6, 1), "C-6", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "9000000")]));
    bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&first)]);
    let open = order(&mut k, so(d(2026, 6, 2), "C-6", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "800000")]));
    let new = order(&mut k, so(d(2026, 6, 3), "C-6", vec![manual(item(10, "FG-1", "1", "STD"), "PRICE", "500000")]));
    let e = exposure(&k.config, &k.state, "C-6").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((e.receivables, e.open_orders, e.total), (dec("9000000"), dec("1300000"), dec("10300000")));
    match new.sales.as_deref() {
        Some(SalesRecord::Order(r)) => assert!(r.credit_block),
        other => panic!("{other:?}"),
    }
    let dl = delivery_req(&new, d(2026, 6, 4), &[(10, "1")]);
    assert!(matches!(sales_refusal(refused(&mut k, &dl)), SalesRejection::CreditBlocked { .. }));
    let rel = ok(
        &mut k,
        &sales(SalesRequest::Change(SalesChange::ReleaseCredit { order: new.number.clone(), date: d(2026, 6, 4), user: s("CREDIT-REP") })),
    );
    assert!(matches!(rel.sales.as_deref(), Some(SalesRecord::ReleaseCredit { user, .. }) if user == "CREDIT-REP"));
    let again = sales(SalesRequest::Change(SalesChange::ReleaseCredit { order: new.number.clone(), date: d(2026, 6, 4), user: s("CREDIT-REP") }));
    assert_eq!(refused(&mut k, &again), Rejection::NothingToChange);
    let dl = ok(&mut k, &dl);
    bill(&mut k, "INV", d(2026, 6, 5), vec![of_delivery(&dl)]);
    let other = bill_req(billing("INV", d(2026, 6, 5), vec![of_order(&open)]));
    assert!(matches!(sales_refusal(refused(&mut k, &other)), SalesRejection::CreditBlocked { .. }));
}
