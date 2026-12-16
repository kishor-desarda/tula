//! Sales WP0 (the sales spec): deliveries of standard-price goods, samples and
//! warranty replacements with their own offsetting accounts, reversal of a delivery, and the
//! billing number as the reference a customer's payment quotes.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::bank::{self, Match, Statement, StatementLine};
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion};
use ledger_kernel::sales::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

/// SAL-091: FG-2 has a standard price of 50,000; it was received at 52,000 (the difference went
/// to price differences). Delivering 3 costs 3 x 50,000 = 1,50,000.
#[test]
fn sales_091_delivery_of_standard_price_goods() {
    let mut k = kernel();
    stock(&mut k, "FG-2", "3", "156000");
    assert_eq!(bal(&k, "333300"), dec("6000"));
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "FG-2", "3", "STD"), "PRICE", "60000")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "3")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "150000"), ("840900", "-150000")]));
    assert_eq!(k.state.stock_of("FG-2", PLANT).quantity, Decimal::ZERO);
}

/// SAL-094: the delivery's goods issue reversed the next day at the original value; the stock is
/// back and the delivery can be made again.
#[test]
fn sales_094_delivery_reversed_at_original_value() {
    let mut k = kernel();
    stock(&mut k, "FG-2", "3", "156000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "FG-2", "3", "STD"), "PRICE", "60000")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "3")]);
    let rev = ok(&mut k, &sample::reverse(d(2026, 6, 3), &dl.number));
    assert_eq!(by_account(&rev), amounts(&[("664900", "-150000"), ("840900", "150000")]));
    assert_eq!(k.state.stock_of("FG-2", PLANT).quantity, dec("3"));
    assert_eq!(k.state.stock_of("FG-2", PLANT).local, dec("150000"));
    assert_eq!(bal(&k, "664900"), Decimal::ZERO);
    // Nothing is delivered any more: the order can be delivered again.
    let dl2 = deliver(&mut k, &o, d(2026, 6, 4), &[(10, "3")]);
    // A billed delivery is not reversed (the billing is cancelled first).
    bill(&mut k, "INV", d(2026, 6, 5), vec![of_delivery(&dl2)]);
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 6, 6), &dl2.number)), Rejection::ReversalBlocked { .. }));
}

/// SAL-093, SAL-099: a free sample (movement 511) and a warranty replacement (521) go to their own
/// expense accounts at the moving average (10,00,000); they are not billed.
#[test]
fn sales_093_099_samples_and_replacements_to_their_own_accounts() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "2", "2000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "FREE_IN"), item(20, "FG-1", "1", "TAW")]));
    let sample = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&sample), amounts(&[("607000", "1000000"), ("840900", "-1000000")]));
    let repl = deliver(&mut k, &o, d(2026, 6, 2), &[(20, "1")]);
    assert_eq!(by_account(&repl), amounts(&[("843600", "1000000"), ("840900", "-1000000")]));
    // Free of charge: no price, no invoice.
    let rec = match o.sales.as_deref() {
        Some(SalesRecord::Order(r)) => r.clone(),
        other => panic!("{other:?}"),
    };
    assert!(rec.values.iter().all(|v| v.gross_local.is_zero()));
    let e = refused(&mut k, &bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&sample)])));
    assert_eq!(sales_refusal(e), SalesRejection::NothingToBill);
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
}

/// SAL-014: the billing number is the ledger document number and the customer's purchase
/// order its reference; the order number is the assignment. A statement line quoting the
/// billing number clears the invoice.
#[test]
fn sales_014_payment_quoting_the_billing_number_clears_it() {
    let mut k = kernel();
    let mut o = so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "SV-1", "1", "SRV"), "G18")]);
    o.customer_reference = Some(s("PO-4711"));
    let o = order(&mut k, o);
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    assert!(inv.number.starts_with("INV"));
    assert_eq!(inv.reference.as_deref(), Some("PO-4711"));
    let cust = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| (l.local, l.assignment.clone()));
    assert_eq!(cust, Some((dec("11800"), Some(o.number.clone()))));
    let st = Statement {
        id: s("HDFC-1"),
        bank_account: s("111400"),
        currency: s("INR"),
        date: d(2026, 6, 25),
        opening: Decimal::ZERO,
        closing: dec("11800"),
        lines: vec![StatementLine {
            code: s("NEFT"),
            amount: dec("11800"),
            note: format!("UTR 77 {}", inv.number),
            partner_bank: None,
            ..Default::default()
        }],
        user_group: None,
    };
    let out = bank::interpret(&k.config, &k.state, &st, Some(Decimal::ZERO)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), [Match::Document]);
    for x in &out {
        ok(&mut k, &x.bank_posting);
        if let Some(c) = &x.clearing {
            ok(&mut k, c);
        }
    }
    let rule = AutoClearRule { from_account: s("123600"), to_account: s("123600"), criteria: vec![Criterion::Assignment] };
    let (reqs, _) = payments::auto_clear(&k.state, &AutoClear { doc_type: s("AJ"), date: None, with_tolerance: false, rules: vec![rule] })
        .unwrap_or_else(|e| panic!("{e:?}"));
    for r in &reqs {
        ok(&mut k, r);
    }
    assert!(k.state.cleared.contains_key(&customer_item(&inv)));
    assert_eq!((bal(&k, "180300"), bal(&k, "111400")), (Decimal::ZERO, dec("11800")));
}
