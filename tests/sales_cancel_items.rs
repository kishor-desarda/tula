//! Cancellation of selected items of a billing document (the sales spec SAL-124). Amounts in
//! INR.

mod sales_common;
use sales_common::*;

use ledger_kernel::sales::cancel_items::{CancelItem, ItemCancellation};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn cancel_items(invoice: &Document, date: Date, items: &[u32]) -> Request {
    sales(SalesRequest::CancelItems(Box::new(ItemCancellation {
        billing_type: s("S1"),
        date,
        reference: invoice.number.clone(),
        items: items.iter().map(|i| CancelItem { order: None, item: *i }).collect(),
    })))
}

fn blocked(e: Rejection) -> &'static str {
    match e {
        Rejection::ReversalBlocked { reason, .. } => reason,
        other => panic!("not blocked: {other:?}"),
    }
}

/// SAL-124: an invoice of two items, FG-1 2 x 1,00,000 less 10 % (20,000) = 1,80,000 and FG-2
/// 3 x 40,000 = 1,20,000; CGST/SGST 9 % of 3,00,000 = 27,000 each; customer 3,54,000.
///
/// Item 10 is cancelled on its own: revenue 2,00,000 debited, the deduction 20,000 credited,
/// tax 9 % of 1,80,000 = 16,200 per part debited, customer credited 2,12,400 (open, referring
/// to the invoice's customer item). Item 10 is billable again and billed by a new invoice of
/// 2,12,400; item 20 stays billed. The whole invoice can no longer be cancelled, corrected or
/// item 10 cancelled twice. Then item 20 is cancelled: revenue 1,20,000 and tax 10,800 per part
/// debited, customer 1,41,600 credited. The invoice and its two item cancellations balance
/// (3,54,000 - 2,12,400 - 1,41,600 = 0) and are cleared together.
#[test]
fn sales_124_cancel_selected_items_of_an_invoice() {
    let mut k = kernel();
    k.config.sales.prices.push(price("PRICE", Some("FG-2"), "40000"));
    stock(&mut k, "FG-1", "2", "140000");
    stock(&mut k, "FG-2", "3", "150000");
    let o = order(
        &mut k,
        so(
            d(2026, 6, 1),
            "C-1",
            vec![manual(taxed(item(10, "FG-1", "2", "STD"), "G18L"), "DISC_PCT", "10"), taxed(item(20, "FG-2", "3", "STD"), "G18L")],
        ),
    );
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2"), (20, "3")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "354000"), ("860500", "-320000"), ("862000", "20000"), ("232500", "-27000"), ("233010", "-27000")])
    );

    // Unknown item, wrong billing type.
    let e = refused(&mut k, &cancel_items(&inv, d(2026, 6, 5), &[30]));
    assert!(matches!(sales_refusal(e), SalesRejection::UnknownItem { item: 30, .. }));
    let wrong = sales(SalesRequest::CancelItems(Box::new(ItemCancellation {
        billing_type: s("CRM"),
        date: d(2026, 6, 5),
        reference: inv.number.clone(),
        items: vec![CancelItem { order: Some(o.number.clone()), item: 10 }],
    })));
    assert!(matches!(sales_refusal(refused(&mut k, &wrong)), SalesRejection::WrongCategory(_)));

    let c1 = ok(&mut k, &cancel_items(&inv, d(2026, 6, 5), &[10]));
    assert_eq!(
        by_account(&c1),
        amounts(&[("180300", "-212400"), ("860500", "200000"), ("862000", "-20000"), ("232500", "16200"), ("233010", "16200")])
    );
    let cust = c1.lines.iter().find(|l| l.role == LineRole::Customer).unwrap_or_else(|| panic!("no customer line"));
    assert_eq!((cust.open_item, cust.invoice_ref.clone()), (true, Some(customer_item(&inv))));
    let rec = record(&c1);
    assert_eq!((rec.category, rec.reference.clone(), rec.gross), (Category::Cancellation, Some(inv.number.clone()), dec("212400")));
    assert_eq!(rec.items.iter().map(|i| i.item).collect::<Vec<_>>(), vec![10]);

    assert_eq!(blocked(refused(&mut k, &cancel_items(&inv, d(2026, 6, 6), &[10]))), "the item is already cancelled");
    assert_eq!(blocked(refused(&mut k, &cancel_req("S1", d(2026, 6, 6), &inv))), "items of this billing are cancelled one by one");
    let corr = bill_req(BillingRequest {
        reference: Some(inv.number.clone()),
        corrections: vec![ItemCondition { item: 20, condition: s("PRICE"), rate: dec("35000") }],
        ..billing("G3", d(2026, 6, 6), vec![])
    });
    assert_eq!(blocked(refused(&mut k, &corr)), "items of this billing are cancelled one by one");

    // The cancelled item is billed again; the other one is not.
    let inv2 = bill(&mut k, "INV", d(2026, 6, 7), vec![of_delivery(&dl)]);
    assert_eq!(
        by_account(&inv2),
        amounts(&[("180300", "212400"), ("860500", "-200000"), ("862000", "20000"), ("232500", "-16200"), ("233010", "-16200")])
    );
    assert_eq!(record(&inv2).items.iter().map(|i| i.item).collect::<Vec<_>>(), vec![10]);

    let c2 = ok(&mut k, &cancel_items(&inv, d(2026, 6, 8), &[20]));
    assert_eq!(by_account(&c2), amounts(&[("180300", "-141600"), ("860500", "120000"), ("232500", "10800"), ("233010", "10800")]));
    ok(&mut k, &clear("180300", Some("C-1"), d(2026, 6, 9), vec![customer_item(&inv), customer_item(&c1), customer_item(&c2)]));
    // Open: only the second invoice.
    assert_eq!(bal(&k, "180300"), dec("212400"));
    assert_eq!(bal(&k, "860500"), dec("-200000"));
}
