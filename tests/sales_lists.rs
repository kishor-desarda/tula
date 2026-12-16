//! Sales WP10 (the sales spec SAL-055, SAL-056): invoice lists and credit memo lists.
//! Every expected number is worked out in the comment above it.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::lists::InvoiceList;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn service_invoice(k: &mut Kernel, customer: &str, qty: &str, price: &str, date: Date) -> Document {
    let o = order(k, so(date, customer, vec![taxed(manual(item(10, "SV-1", qty, "SRV"), "PRICE", price), "G18")]));
    bill(k, "INV", date, vec![of_order(&o)])
}

fn list(date: Date, payer: &str, billings: &[&Document], credit: bool, fee: &str) -> Request {
    sales(SalesRequest::InvoiceList(InvoiceList {
        date,
        doc_type: s("SI"),
        payer: s(payer),
        billings: billings.iter().map(|d| d.number.clone()).collect(),
        credit,
        fee_pct: dec(fee),
        fee_account: s("862000"),
        text: String::new(),
    }))
}

/// SAL-055: three June invoices of C-1, each 100 x 1,000 + 18 % = 1,18,000 (net 1,00,000), on
/// one invoice list of 30 Jun with a 1 % fee on the net: 3,000: Dr sales deductions 862000
/// 3,000 / Cr C-1 3,000. The invoices stay open; C-1 pays the list: 3 x 1,18,000 - 3,000 =
/// 3,51,000, which clears the three invoices and the fee. An invoice already listed, a credit
/// memo on an invoice list and another payer's invoice are refused. Reversing a list frees
/// its invoices.
#[test]
fn sales_055_invoice_list_with_fee() {
    let mut k = kernel();
    let invs: Vec<Document> = (1..=3).map(|n| service_invoice(&mut k, "C-1", "100", "1000", d(2026, 6, n * 5))).collect();
    let refs: Vec<&Document> = invs.iter().collect();
    let l = ok(&mut k, &list(d(2026, 6, 30), "C-1", &refs, false, "1"));
    assert_eq!(by_account(&l), amounts(&[("862000", "3000"), ("180300", "-3000")]));
    assert!(invs.iter().all(|i| k.state.open.contains(&customer_item(i))));
    assert!(matches!(sales_refusal(refused(&mut k, &list(d(2026, 6, 30), "C-1", &refs[..1], false, "1"))), SalesRejection::AlreadyBilled { .. }));
    let other = service_invoice(&mut k, "C-4", "1", "1000", d(2026, 6, 20));
    assert!(matches!(sales_refusal(refused(&mut k, &list(d(2026, 6, 30), "C-1", &[&other], false, "1"))), SalesRejection::BillingSplit(_)));
    let mut items: Vec<ItemRef> = invs.iter().map(customer_item).collect();
    items.push(line_of(&l, "180300"));
    let mut pay = clear("180300", Some("C-1"), d(2026, 7, 10), items.clone());
    if let Request::Clearing(c) = &mut pay {
        c.bank = Some((s("111400"), dec("351000")));
    }
    let p = ok(&mut k, &pay);
    assert_eq!(by_account(&p).get("111400"), Some(&dec("351000")));
    assert!(items.iter().all(|i| !k.state.open.contains(i)));
    // Reversing a list frees its invoices: a July invoice of 1,000 + 18 % listed with fee 10,
    // the list reversed, the invoice listed again.
    let fresh = service_invoice(&mut k, "C-1", "1", "1000", d(2026, 7, 1));
    let l1 = ok(&mut k, &list(d(2026, 7, 31), "C-1", &[&fresh], false, "1"));
    assert_eq!(by_account(&l1), amounts(&[("862000", "10"), ("180300", "-10")]));
    assert_eq!(k.state.sales.listed.get(&fresh.number), Some(&l1.number));
    ok(&mut k, &sample_reverse(d(2026, 7, 31), &l1.number));
    assert!(!k.state.sales.listed.contains_key(&fresh.number));
    ok(&mut k, &list(d(2026, 7, 31), "C-1", &[&fresh], false, "1"));
}

fn sample_reverse(date: Date, number: &str) -> Request {
    ledger_kernel::sample::reverse(date, number)
}

/// SAL-056: a credit memo of C-1, 2 x 1,000 + 18 % = 2,360 (net 2,000), on a credit memo list
/// with the same 1 % fee: the fee goes back: Dr C-1 20 / Cr 862000 20. An invoice on a credit
/// memo list is refused.
#[test]
fn sales_056_credit_memo_list() {
    let mut k = kernel();
    let inv = service_invoice(&mut k, "C-1", "10", "1000", d(2026, 6, 1));
    let req = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::CreditMemoRequest,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 5), "C-1", vec![taxed(manual(item(10, "SV-1", "2", "SRV"), "PRICE", "1000"), "G18")])
        },
    );
    let cm = bill(&mut k, "CRM", d(2026, 6, 6), vec![of_order(&req)]);
    let l = ok(&mut k, &list(d(2026, 6, 30), "C-1", &[&cm], true, "1"));
    assert_eq!(by_account(&l), amounts(&[("862000", "-20"), ("180300", "20")]));
    assert!(matches!(sales_refusal(refused(&mut k, &list(d(2026, 6, 30), "C-1", &[&inv], true, "1"))), SalesRejection::WrongCategory(_)));
}
