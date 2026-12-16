//! Sales WP8 (the sales spec): third-party items billed for the quantity the
//! supplier invoiced (SAL-105, SAL-106), and the inter-company transfer price shown as a
//! statistical element on the selling company's customer invoice (SAL-109).

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::thirdparty::SupplierInvoice;
use ledger_kernel::sales::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn third_party_kernel() -> Kernel {
    let mut k = kernel();
    k.config.sales.item_categories.insert(s("TAS3"), ItemCategory { billing: BillingRelevance::ThirdParty, ..ItemCategory::default() });
    k
}

fn supplier_invoice(order: &Document, qty: &str, amount: &str) -> Request {
    sales(SalesRequest::SupplierInvoice(Box::new(SupplierInvoice {
        date: d(2026, 6, 5),
        doc_type: s("PI"),
        order: order.number.clone(),
        item: 10,
        vendor_account: s("220900"),
        vendor: s("V-1"),
        quantity: dec(qty),
        amount: dec(amount),
        currency: s("INR"),
        reference: Some(s("SUP-77")),
        cost_account: Some(s("664900")),
    })))
}

/// SAL-105, SAL-106: three machines ordered as a third-party item (price 1,00,000 each). The
/// supplier ships to the customer and invoices 2 for 1,40,000: Dr cost of sales / Cr V-1, no
/// stock. Billing bills the 2 invoiced, then the third once the supplier invoices it.
#[test]
fn sales_105_106_third_party_item_billed_for_the_supplier_invoiced_quantity() {
    let mut k = third_party_kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "TAS3")]));
    // Nothing invoiced by the supplier yet: nothing to bill.
    assert_eq!(sales_refusal(refused(&mut k, &bill_req(billing("INV", d(2026, 6, 2), vec![of_order(&o)])))), SalesRejection::NothingToBill);
    let si = ok(&mut k, &supplier_invoice(&o, "2", "140000"));
    assert_eq!(rows(&si), vec![(s("664900"), None, dec("140000")), (s("220900"), Some(s("V-1")), dec("-140000"))]);
    assert_eq!(si.reference.as_deref(), Some("SUP-77"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, Decimal::ZERO);
    assert_eq!(k.state.sales.orders[&o.number].items[&10].supplied, dec("2"));
    let inv = bill(&mut k, "INV", d(2026, 6, 6), vec![of_order(&o)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "200000"), ("860500", "-200000")]));
    assert_eq!(record(&inv).items[0].quantity, dec("2"));
    // The supplier cannot invoice more than ordered; the billed supplier invoice is not reversed.
    let e = sales_refusal(refused(&mut k, &supplier_invoice(&o, "2", "140000")));
    assert_eq!(e, SalesRejection::OverDelivery { order: o.number.clone(), item: 10, open: dec("1") });
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 6, 6), &si.number)), Rejection::ReversalBlocked { .. }));
    // The third machine.
    let si2 = ok(&mut k, &supplier_invoice(&o, "1", "70000"));
    let inv2 = bill(&mut k, "INV", d(2026, 6, 7), vec![of_order(&o)]);
    assert_eq!(by_account(&inv2), amounts(&[("180300", "100000"), ("860500", "-100000")]));
    assert_eq!(bal(&k, "664900"), dec("210000"));
    assert_eq!(sales_refusal(refused(&mut k, &bill_req(billing("INV", d(2026, 6, 8), vec![of_order(&o)])))), SalesRejection::NothingToBill);
    // Billed supplier invoices stay; a supplier invoice for a normal item is refused.
    assert!(matches!(refused(&mut k, &sample::reverse(d(2026, 6, 8), &si2.number)), Rejection::ReversalBlocked { .. }));
    let o2 = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    assert_eq!(sales_refusal(refused(&mut k, &supplier_invoice(&o2, "1", "70000"))), SalesRejection::WrongCategory("not a third-party item"));
}

/// SAL-105: a supplier invoice not yet billed is reversed; the quantity can be invoiced again.
#[test]
fn sales_105_unbilled_supplier_invoice_reversed() {
    let mut k = third_party_kernel();
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "3", "TAS3")]));
    let si = ok(&mut k, &supplier_invoice(&o, "3", "210000"));
    let rev = ok(&mut k, &sample::reverse(d(2026, 6, 5), &si.number));
    assert_eq!(rows(&rev), vec![(s("664900"), None, dec("-210000")), (s("220900"), Some(s("V-1")), dec("210000"))]);
    assert_eq!(k.state.sales.orders[&o.number].items[&10].supplied, Decimal::ZERO);
    ok(&mut k, &supplier_invoice(&o, "3", "210000"));
}

/// SAL-109: the selling company's customer invoice carries the inter-company transfer price
/// (80,000) as a statistical element: shown on the invoice, never posted.
#[test]
fn sales_109_transfer_price_as_statistical_element_on_the_customer_invoice() {
    let mut k = kernel();
    k.config.sales.conditions.insert(
        s("IC_PRICE"),
        ConditionType {
            description: s("Inter-company price"),
            class: ConditionClass::Surcharge,
            calc: Calc::PerQuantity,
            manual: ManualRule::Allowed,
            ..ConditionType::default()
        },
    );
    if let Some(p) = k.config.sales.procedures.get_mut("STD") {
        p.steps.push(Step { step: 95, condition: s("IC_PRICE"), statistical: true, ..Step::default() });
    }
    stock(&mut k, "FG-1", "1", "60000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "FG-1", "1", "STD"), "IC_PRICE", "80000")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    let inv = bill(&mut k, "INV", d(2026, 6, 3), vec![of_delivery(&dl)]);
    assert_eq!(by_account(&inv), amounts(&[("180300", "100000"), ("860500", "-100000")]));
    let pi = record(&inv).items[0].conditions.iter().find(|c| c.condition == "IC_PRICE").cloned().expect("PI01 on the invoice");
    assert!(pi.statistical);
    assert_eq!(pi.value, dec("80000"));
}
