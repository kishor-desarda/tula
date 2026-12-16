//! Sales WP2 (the sales spec): billing requests and the customer line: delivery and
//! order related invoices, credit / debit memos, returns, corrections, pro forma, cancellation,
//! partner roles, installments, value date, split criteria and the cash-discount base.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn service_invoice(k: &mut Kernel, customer: &str, qty: &str, price: &str, date: Date) -> (Document, Document) {
    let o = order(k, so(date, customer, vec![taxed(manual(item(10, "SV-1", qty, "SRV"), "PRICE", price), "G18")]));
    let inv = bill(k, "INV", date, vec![of_order(&o)]);
    (o, inv)
}

fn memo_request(kind: OrderKind, date: Date, reference: Option<&Document>, items: Vec<OrderItem>, blocked: bool) -> SalesOrder {
    SalesOrder { kind, reference_invoice: reference.map(|d| d.number.clone()), billing_block: blocked, ..so(date, "C-1", items) }
}

/// SAL-034: 3 ordered, 2 delivered: the invoice bills 2; the same delivery cannot be billed
/// again; the third unit is billed from its own delivery.
#[test]
fn sales_034_delivery_related_billing_bills_what_was_delivered() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "200000"), ("860500", "-200000")]));
    assert_eq!(record(&inv).items[0].quantity, dec("2"));
    let again = bill_req(billing("INV", d(2026, 6, 3), vec![of_delivery(&dl)]));
    assert_eq!(sales_refusal(refused(&mut k, &again)), SalesRejection::NothingToBill);
    // Nothing more than ordered is delivered.
    let over = delivery_req(&o, d(2026, 6, 4), &[(10, "2")]);
    assert!(matches!(sales_refusal(refused(&mut k, &over)), SalesRejection::OverDelivery { .. }));
    let dl2 = deliver(&mut k, &o, d(2026, 6, 4), &[(10, "1")]);
    let inv2 = bill(&mut k, "INV", d(2026, 6, 5), vec![of_delivery(&dl2)]);
    assert_eq!(by_account(&inv2), amounts(&[("180300", "100000"), ("860500", "-100000")]));
    assert_eq!(k.state.sales.orders.get(&o.number).and_then(|x| x.items.get(&10)).map(|i| i.billed), Some(dec("3")));
}

/// SAL-035, SAL-073: order-related billing of a service: revenue at billing.
#[test]
fn sales_035_order_related_billing() {
    let mut k = kernel();
    let (o, inv) = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    assert_eq!(by_account(&inv), amounts(&[("180300", "11800"), ("865000", "-10000"), ("233500", "-1800")]));
    let again = bill_req(billing("INV", d(2026, 6, 2), vec![of_order(&o)]));
    assert_eq!(sales_refusal(refused(&mut k, &again)), SalesRejection::NothingToBill);
}

/// SAL-040: invoice 10 x 1,000 + 18 % = 11,800; corrected price 950: the correction credits the
/// original elements and debits the new ones in one document: net Cr C-1 590 (Dr revenue 500,
/// Dr tax 90), referring to the invoice's customer item.
#[test]
fn sales_040_invoice_correction() {
    let mut k = kernel();
    let (_, inv) = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    let corr = BillingRequest {
        reference: Some(inv.number.clone()),
        corrections: vec![ItemCondition { item: 10, condition: s("PRICE"), rate: dec("950") }],
        ..billing("G3", d(2026, 6, 10), vec![])
    };
    let c = ok(&mut k, &bill_req(corr));
    assert_eq!(by_account(&c), amounts(&[("865000", "500"), ("233500", "90"), ("180300", "-590")]));
    let cust = c.lines.iter().find(|l| l.role == LineRole::Customer).and_then(|l| l.invoice_ref.clone());
    assert_eq!(cust, Some(customer_item(&inv)));
    assert_eq!(record(&c).gross, dec("-590"));
    assert_eq!(bal(&k, "180300"), dec("11210"));
}

/// SAL-011: a pro forma invoice is numbered and recorded but posts nothing and bills nothing.
#[test]
fn sales_011_pro_forma_posts_nothing() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "SV-1", "1", "SRV"), "G18")]));
    let pf = bill(&mut k, "PROFORMA", d(2026, 6, 1), vec![of_order(&o)]);
    assert_eq!((pf.doc_type.as_str(), pf.lines.len()), ("PF", 0));
    assert!(pf.number.starts_with("PF"));
    assert_eq!(record(&pf).gross, dec("11800"));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(bal(&k, "180300"), dec("11800"));
    assert_eq!(inv.doc_type, "SI");
}

/// SAL-036, SAL-037: a credit memo request waits for approval; its credit memo refers to the
/// invoice and is due with it. Without a reference the credit is due at once.
#[test]
fn sales_036_037_credit_memos() {
    let mut k = kernel();
    let (_, inv) = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    let req = order(
        &mut k,
        memo_request(
            OrderKind::CreditMemoRequest,
            d(2026, 6, 5),
            Some(&inv),
            vec![taxed(manual(item(10, "SV-1", "2", "SRV"), "PRICE", "1000"), "G18")],
            true,
        ),
    );
    let g2 = bill_req(billing("CRM", d(2026, 6, 6), vec![of_order(&req)]));
    assert!(matches!(sales_refusal(refused(&mut k, &g2)), SalesRejection::BillingBlocked(_)));
    // An invoice type does not bill a credit memo request.
    let f2 = bill_req(billing("INV", d(2026, 6, 6), vec![of_order(&req)]));
    assert!(matches!(sales_refusal(refused(&mut k, &f2)), SalesRejection::WrongCategory(_)));
    ok(
        &mut k,
        &sales(SalesRequest::Change(SalesChange::ReleaseBillingBlock { order: req.number.clone(), date: d(2026, 6, 6), user: s("SALES-MGR") })),
    );
    let cm = ok(&mut k, &g2);
    assert_eq!(cm.doc_type, "CN");
    assert_eq!(by_account(&cm), amounts(&[("865000", "2000"), ("233500", "360"), ("180300", "-2360")]));
    let cust = cm.lines.iter().find(|l| l.role == LineRole::Customer).and_then(|l| l.invoice_ref.clone());
    assert_eq!(cust, Some(customer_item(&inv)));

    let free = order(
        &mut k,
        memo_request(OrderKind::CreditMemoRequest, d(2026, 6, 7), None, vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "500")], false),
    );
    let cm2 = bill(&mut k, "CRM", d(2026, 6, 7), vec![of_order(&free)]);
    assert_eq!(by_account(&cm2), amounts(&[("865000", "500"), ("180300", "-500")]));
    assert_eq!(cm2.lines.iter().find(|l| l.role == LineRole::Customer).and_then(|l| l.invoice_ref.clone()), None);
}

/// SAL-038: debit memo request (price escalation), then a debit memo.
#[test]
fn sales_038_debit_memo() {
    let mut k = kernel();
    let (_, inv) = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    let req = order(
        &mut k,
        memo_request(
            OrderKind::DebitMemoRequest,
            d(2026, 6, 5),
            Some(&inv),
            vec![taxed(manual(item(10, "SV-1", "1", "SRV"), "PRICE", "2000"), "G18")],
            false,
        ),
    );
    let dm = bill(&mut k, "DRM", d(2026, 6, 6), vec![of_order(&req)]);
    assert_eq!(dm.doc_type, "DN");
    assert_eq!(by_account(&dm), amounts(&[("865000", "-2000"), ("233500", "-360"), ("180300", "2360")]));
}

/// SAL-029, SAL-039: returns order, returns delivery back into stock (Dr stock / Cr cost of
/// sales at the moving average), returns credit memo with every element reversed.
#[test]
fn sales_039_returns_credit_memo() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "5", "350000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![taxed(item(10, "FG-1", "2", "STD"), "G18")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let ret = order(&mut k, memo_request(OrderKind::Returns, d(2026, 6, 10), Some(&inv), vec![taxed(item(10, "FG-1", "1", "RETURN"), "G18")], false));
    let rdl = deliver(&mut k, &ret, d(2026, 6, 11), &[(10, "1")]);
    assert_eq!(by_account(&rdl), amounts(&[("840900", "70000"), ("664900", "-70000")]));
    let cm = bill(&mut k, "PI", d(2026, 6, 12), vec![of_delivery(&rdl)]);
    assert_eq!(by_account(&cm), amounts(&[("860500", "100000"), ("233500", "18000"), ("180300", "-118000")]));
    assert_eq!(bal(&k, "180300"), dec("118000"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, dec("4"));
}

/// SAL-043: cancellation in the same period as a negative posting (no turnover), in a later
/// period as a normal posting. The cancelled quantities can be billed again.
#[test]
fn sales_043_cancellation_negative_in_the_same_period_only() {
    let mut c = cfg();
    if let Some(t) = c.sales.billing_types.get_mut("S1") {
        t.negative_posting = NegativeRule::SamePeriod;
    }
    let mut k = Kernel::new(c);
    let (o, inv) = service_invoice(&mut k, "C-1", "1", "1000", d(2026, 6, 1));
    let s1 = ok(&mut k, &cancel_req("S1", d(2026, 6, 20), &inv));
    assert_eq!(s1.reverses.as_deref(), Some(inv.number.as_str()));
    assert!(s1.lines.iter().all(|l| l.negative));
    assert_eq!(by_account(&s1), amounts(&[("180300", "-1180"), ("865000", "1000"), ("233500", "180")]));
    assert!(k.state.open.is_empty(), "invoice and cancellation clear each other");
    // Cancelled once only; a cancellation is not cancelled.
    assert!(matches!(refused(&mut k, &cancel_req("S1", d(2026, 6, 21), &inv)), Rejection::AlreadyReversed(_)));
    assert!(matches!(refused(&mut k, &cancel_req("S1", d(2026, 6, 21), &s1)), Rejection::CannotReverseReversal(_)));
    // Billed again, and cancelled in a later period: a normal posting.
    let inv2 = bill(&mut k, "INV", d(2026, 6, 25), vec![of_order(&o)]);
    let s2 = ok(&mut k, &cancel_req("S1", d(2026, 7, 2), &inv2));
    assert!(s2.lines.iter().all(|l| !l.negative));
    assert_eq!(s2.period, 4);
}

/// SAL-044: cancelling an invoice already paid: the cancellation posts and its credit stays
/// open against the payment (default). A cancellation type set the other way refuses.
#[test]
fn sales_044_cancelling_a_paid_invoice_leaves_an_open_credit() {
    let mut c = cfg();
    c.sales.billing_types.insert(s("S1X"), BillingType { cancel_cleared_as_open_credit: false, ..bt(Category::Cancellation, "CN") });
    let mut k = Kernel::new(c);
    let (_, inv) = service_invoice(&mut k, "C-1", "1", "1000", d(2026, 6, 1));
    ok(&mut k, &pay("C-1", d(2026, 6, 25), vec![customer_item(&inv)], "1180"));
    assert!(k.state.open.is_empty());
    assert!(matches!(refused(&mut k, &cancel_req("S1X", d(2026, 6, 26), &inv)), Rejection::ItemCleared { .. }));
    let s1 = ok(&mut k, &cancel_req("S1", d(2026, 6, 26), &inv));
    let credit = customer_item(&s1);
    assert!(k.state.open.contains(&credit));
    assert_eq!(bal(&k, "180300"), dec("-1180"));
}

/// SAL-048, SAL-049: the payer carries the open item, the sold-to party stays on the record; a
/// branch's items go to its head office.
#[test]
fn sales_048_049_payer_and_head_office() {
    let mut k = kernel();
    let o = order(&mut k, SalesOrder { payer: Some(s("C-4")), ..so(d(2026, 6, 1), "C-1", vec![item(10, "SV-1", "1", "SRV")]) });
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let c = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| (l.partner.clone(), l.text.clone()));
    assert_eq!(c, Some((Some(s("C-4")), Some(s("sold-to C-1")))));
    assert_eq!((record(&inv).payer.as_str(), record(&inv).sold_to.as_str()), ("C-4", "C-1"));

    let b = order(&mut k, so(d(2026, 6, 1), "C-5", vec![item(10, "SV-1", "1", "SRV")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&b)]);
    let c = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| l.partner.clone());
    assert_eq!(c, Some(Some(s("C-1"))));
    assert_eq!(record(&inv).branch.as_deref(), Some("C-5"));
}

/// SAL-051, SAL-072: installment terms split the customer line: 10 % at once, 80 % net 30, 10 %
/// retention due after a year.
#[test]
fn sales_051_072_installments_and_retention() {
    let mut k = kernel();
    let o = order(
        &mut k,
        SalesOrder { terms: Some(s("INST")), ..so(d(2026, 6, 1), "C-4", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000")]) },
    );
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let parts: Vec<(Decimal, Option<String>)> =
        inv.lines.iter().filter(|l| l.role == LineRole::Customer).map(|l| (l.local, l.terms.clone())).collect();
    assert_eq!(parts, vec![(dec("10000"), Some(s("IMM"))), (dec("80000"), Some(s("N30"))), (dec("10000"), Some(s("N365")))]);
    assert_eq!(inv.lines.iter().filter(|l| l.role == LineRole::Customer && l.open_item).count(), 3);
}

/// SAL-052, SAL-053: fixed value date and payment method from the order go to the open item.
#[test]
fn sales_052_053_value_date_and_payment_method() {
    let mut k = kernel();
    let o = order(
        &mut k,
        SalesOrder {
            value_date: Some(d(2026, 7, 15)),
            payment_method: Some(s("NEFT")),
            ..so(d(2026, 6, 1), "C-1", vec![item(10, "SV-1", "1", "SRV")])
        },
    );
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let c = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| (l.baseline, l.payment_method.clone()));
    assert_eq!(c, Some((Some(d(2026, 7, 15)), Some(s("NEFT")))));
}

/// SAL-054: one invoice for several deliveries of the same payer; sources of different payers
/// are refused together and the split groups them into one invoice each.
#[test]
fn sales_054_collective_invoice_and_split() {
    let mut k = kernel();
    stock(&mut k, "FG-1", "5", "350000");
    let a = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let b = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let c = order(&mut k, so(d(2026, 6, 1), "C-4", vec![item(10, "FG-1", "1", "STD")]));
    let (da, db, dc) = (
        deliver(&mut k, &a, d(2026, 6, 2), &[(10, "1")]),
        deliver(&mut k, &b, d(2026, 6, 2), &[(10, "1")]),
        deliver(&mut k, &c, d(2026, 6, 2), &[(10, "1")]),
    );
    let all = vec![of_delivery(&da), of_delivery(&db), of_delivery(&dc)];
    let mixed = bill_req(billing("INV", d(2026, 6, 3), all.clone()));
    assert!(matches!(sales_refusal(refused(&mut k, &mixed)), SalesRejection::BillingSplit(_)));
    let groups = ledger_kernel::sales::billing::split(&k.state, &all);
    assert_eq!(groups.len(), 2);
    for g in groups {
        bill(&mut k, "INV", d(2026, 6, 3), g);
    }
    let invoices: Vec<usize> = k
        .state
        .documents
        .values()
        .filter_map(|x| match x.sales.as_deref() {
            Some(SalesRecord::Billing(r)) => Some(r.items.len()),
            _ => None,
        })
        .collect();
    let mut sorted = invoices;
    sorted.sort();
    assert_eq!(sorted, vec![1, 2]);
}

/// SAL-015, SAL-024: freight of 5,000 earns no cash discount: an invoice of 1,05,000 on 2 %
/// terms carries a discount base of 1,00,000; paid within 10 days, the discount is 2,000.
#[test]
fn sales_015_discount_base_leaves_out_freight() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000"), "FREIGHT", "5000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 1), vec![of_order(&o)]);
    let c = inv.lines.iter().find(|l| l.role == LineRole::Customer).map(|l| (l.local, l.discount_base));
    assert_eq!(c, Some((dec("105000"), Some(dec("100000")))));
    ok(&mut k, &pay("C-1", d(2026, 6, 5), vec![customer_item(&inv)], "103000"));
    assert_eq!((bal(&k, "564900"), bal(&k, "180300")), (dec("2000"), Decimal::ZERO));
}

/// #233: a credit memo type with negative posting in the same period. Invoice 10 x 1,000 on 1
/// Jun (revenue credit turnover 10,000). A credit of 2 x 1,000 + 18 % referring to it on 6 Jun
/// is a negative posting: revenue credit turnover falls to 8,000, debit turnover stays 0. A
/// credit referring to it on 1 Jul (next period) is an ordinary posting (debit turnover 1,000).
/// With "always", a credit without a reference is negative too. Balances are the same either way.
#[test]
fn issue_233_credit_memo_negative_posting() {
    let mut c = cfg();
    c.sales.billing_types.insert(s("G2S"), BillingType { negative_posting: NegativeRule::SamePeriod, ..bt(Category::CreditMemo, "CN") });
    c.sales.billing_types.insert(s("G2A"), BillingType { negative_posting: NegativeRule::Always, ..bt(Category::CreditMemo, "CN") });
    let mut k = Kernel::new(c);
    let (_, inv) = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    let turnover = |k: &Kernel| {
        let t = k.state.turnover.get("865000").copied().unwrap_or_default();
        (t.debit, t.credit)
    };
    assert_eq!(turnover(&k), (Decimal::ZERO, dec("10000")));
    let credit = |k: &mut Kernel, date: Date, reference: Option<&Document>, qty: &str| {
        let items = vec![taxed(manual(item(10, "SV-1", qty, "SRV"), "PRICE", "1000"), "G18")];
        order(k, memo_request(OrderKind::CreditMemoRequest, date, reference, items, false))
    };
    let r1 = credit(&mut k, d(2026, 6, 6), Some(&inv), "2");
    let cm = bill(&mut k, "G2S", d(2026, 6, 6), vec![of_order(&r1)]);
    assert!(cm.lines.iter().all(|l| l.negative));
    assert_eq!(by_account(&cm), amounts(&[("865000", "2000"), ("233500", "360"), ("180300", "-2360")]));
    assert_eq!(turnover(&k), (Decimal::ZERO, dec("8000")));

    let r2 = credit(&mut k, d(2026, 7, 1), Some(&inv), "1");
    let cm2 = bill(&mut k, "G2S", d(2026, 7, 1), vec![of_order(&r2)]);
    assert!(cm2.lines.iter().all(|l| !l.negative));
    assert_eq!(turnover(&k), (dec("1000"), dec("8000")));

    let r3 = credit(&mut k, d(2026, 7, 2), None, "1");
    let cm3 = bill(&mut k, "G2A", d(2026, 7, 2), vec![of_order(&r3)]);
    assert!(cm3.lines.iter().all(|l| l.negative));
    assert_eq!(turnover(&k), (dec("1000"), dec("7000")));
    assert_eq!(bal(&k, "865000"), dec("-6000"));
}
