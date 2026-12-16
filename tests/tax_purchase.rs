//! Tax P2: input tax on purchases, non-deductible tax, reverse charge, import
//! (the tax spec, TAX-030, 031, 034..039, 060..062).

mod tax_common;
use ledger_kernel::sample::{dec, issue, receipt};
use ledger_kernel::tax::*;
use ledger_kernel::*;
use tax_common::*;

const NOV2: Date = Date::new(2026, 11, 2);
const NOV3: Date = Date::new(2026, 11, 3);
const NOV10: Date = Date::new(2026, 11, 10);
const NOV20: Date = Date::new(2026, 11, 20);

fn vinv(qty: &str, amount: &str, code: &str, costs: Vec<CostLine>) -> Request {
    Request::Tax(TaxRequest::VendorInvoice(Box::new(TaxedVendorInvoice {
        invoice: VendorInvoice {
            date: NOV10,
            po: s("PO-1"),
            vendor_account: s("220900"),
            vendor: s("V-1"),
            quantity: dec(qty),
            amount: dec(amount),
            gr_based: false,
            reference: Some(s("V-INV-77")),
            terms: None,
        },
        code: s(code),
        header: TaxHeader::default(),
        costs,
    })))
}

/// Order 100 units at 1,000 received; 40 issued, 60 in stock.
fn received() -> Kernel {
    let mut k = kernel();
    ok(&mut k, &receipt(NOV2, "PO-1", "M-100", "P1", "100", "1000", "INR"));
    ok(&mut k, &issue(NOV3, "M-100", "P1", "40"));
    k
}

#[test]
fn tax_035_non_deductible_tax_distributed_by_stock_coverage() {
    let mut k = received();
    // 18 % IGST not deductible on 1,00,000 = 18,000: 60 % in stock -> 10,800, rest 7,200 to
    // price differences; one vendor item 1,18,000.
    let doc = ok(&mut k, &vinv("100", "100000", "PN", vec![]));
    assert_eq!(on(&doc, "220900"), dec("-118000"));
    assert_eq!(doc.lines.iter().filter(|l| l.account == "220900").count(), 1);
    assert_eq!(on(&doc, "270200"), dec("100000"));
    assert_eq!(on(&doc, "441400"), dec("10800"));
    assert_eq!(on(&doc, "333300"), dec("7200"));
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("70800"));
    let it = &doc.tax_items[0];
    assert_eq!((it.posting, it.tax_doc, it.base_doc, it.account.clone()), (TaxPosting::Distributed, dec("18000"), dec("100000"), None));
}

#[test]
fn tax_031_deductible_input_tax_on_order_invoice_in_one_document() {
    let mut k = received();
    let doc = ok(&mut k, &vinv("100", "100000", "P1", vec![]));
    assert_eq!(on(&doc, "232010"), dec("9000"));
    assert_eq!(on(&doc, "235000"), dec("9000"));
    assert_eq!(on(&doc, "270200"), dec("100000"));
    assert_eq!(on(&doc, "220900"), dec("-118000"));
    assert_eq!(doc.tax_items.len(), 2);
    assert_eq!(doc.tax_data.as_ref().and_then(|t| t.partner_gstin.clone()), Some(s("27AABCV2222V1Z2")));
}

#[test]
fn tax_037_delivery_costs_with_their_own_code() {
    let mut k = received();
    let freight = CostLine { account: s("672400"), amount: dec("5000"), code: s("P2"), cost_center: None, text: Some(s("freight")) };
    let doc = ok(&mut k, &vinv("100", "100000", "P1", vec![freight]));
    // Goods: CGST 9,000 + SGST 9,000; freight 5,000 with IGST 900.
    assert_eq!(on(&doc, "672400"), dec("5000"));
    assert_eq!(on(&doc, "235500"), dec("900"));
    assert_eq!(on(&doc, "232010"), dec("9000"));
    assert_eq!(on(&doc, "220900"), dec("-123900"));
}

#[test]
fn tax_038_vendor_credit_follows_the_invoice_code() {
    let mut k = received();
    ok(&mut k, &vinv("100", "100000", "P1", vec![]));
    let cr = Request::Tax(TaxRequest::VendorCredit(Box::new(TaxedVendorCredit {
        credit: VendorCredit {
            date: NOV20,
            po: s("PO-1"),
            vendor_account: s("220900"),
            vendor: s("V-1"),
            kind: CreditKind::SubsequentCredit,
            quantity: dec("100"),
            amount: dec("5000"),
            reference: None,
        },
        code: None,
        header: TaxHeader::default(),
    })));
    let doc = ok(&mut k, &cr);
    // Credit 5,000 net: CGST 450 + SGST 450 credited, vendor debited 5,900.
    assert_eq!(on(&doc, "220900"), dec("5900"));
    assert_eq!(on(&doc, "232010"), dec("-450"));
    assert_eq!(on(&doc, "235000"), dec("-450"));
    assert!(doc.tax_items.iter().all(|t| t.code == "P1"));
}

#[test]
fn tax_030_non_order_invoice_by_journal() {
    let mut k = kernel();
    let doc = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("P1"))]));
    assert_eq!(on(&doc, "232010"), dec("90"));
    assert_eq!(on(&doc, "235000"), dec("90"));
    // Output code on an expense account is refused (category "-").
    let e = tax_err(refuse(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("S2"))])));
    assert!(matches!(e, TaxRefusal::CodeNotAllowed { .. }), "{e:?}");
}

#[test]
fn tax_060_reverse_charge_freight() {
    let mut k = kernel();
    // Freight 10,000 at 5 %: Dr freight 10,000, Dr input 500, Cr liability 500, Cr vendor 10,000.
    let doc = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("672400", None, "10000", code_of("R5"))]));
    assert_eq!(lines(&doc).iter().filter(|l| l.0 == "235500").map(|l| l.1).sum::<rust_decimal::Decimal>(), dec("500"));
    assert_eq!(on(&doc, "385400"), dec("-500"));
    assert_eq!(on(&doc, "220900"), dec("-10000"));
    let net: rust_decimal::Decimal = doc.tax_items.iter().map(|t| t.tax_local).sum();
    assert_eq!(net, dec("0"));
    let liab = doc.tax_items.iter().find(|t| t.key == "RC-IGST").map(|t| (t.cash_only, t.reverse_charge));
    assert_eq!(liab, Some((true, true)));
}

#[test]
fn tax_061_reverse_charge_without_input_credit() {
    let mut k = kernel();
    let mut nd = comp("IN-ND", "IGST", "5");
    nd.posting = TaxPosting::Distributed;
    let mut liab = comp("RC-IGST", "IGST", "5");
    liab.negative = true;
    k.config.tax.codes.insert(s("RN"), TaxCode { reverse_charge: true, ..code("Reverse charge, credit blocked", TaxKind::Input, vec![nd, liab]) });
    let doc = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("672400", None, "10000", code_of("RN"))]));
    assert_eq!(on(&doc, "672400"), dec("10500"));
    assert_eq!(on(&doc, "385400"), dec("-500"));
    assert_eq!(on(&doc, "220900"), dec("-10000"));
}

#[test]
fn tax_034_non_deductible_tax_as_separate_expense_line() {
    let mut k = kernel();
    let mut nd = comp("IN-NDX", "IGST", "18");
    nd.posting = TaxPosting::NonDeductible;
    k.config.tax.codes.insert(s("PX"), code("Input IGST 18, separate non-deductible", TaxKind::Input, vec![nd]));
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("605500"),
        credit_account: None,
        modifier: Some(s("IN-NDX")),
    });
    let doc = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("PX"))]));
    assert_eq!(on(&doc, "600500"), dec("1000"));
    assert_eq!(on(&doc, "605500"), dec("180"));
    assert_eq!(doc.tax_items[0].posting, TaxPosting::NonDeductible);
}

#[test]
fn tax_036_partly_deductible_input_tax() {
    let mut k = kernel();
    let mut nd = comp("IN-ND", "IGST", "9");
    nd.posting = TaxPosting::Distributed;
    k.config.tax.codes.insert(s("PH"), code("IGST 18, half deductible", TaxKind::Input, vec![comp("IN-IGST", "IGST", "9"), nd]));
    let doc = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("PH"))]));
    assert_eq!(on(&doc, "600500"), dec("1090"));
    assert_eq!(on(&doc, "235500"), dec("90"));
}

#[test]
fn tax_062_import_of_services_in_foreign_currency_under_reverse_charge() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("V-1"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    // USD 1,000 at 83 = 83,000; tax at the typed customs / notified rate 82: 5 % = USD 50 = INR 4,100.
    let h = TaxHeader { tax_rate: Some(dec("82")), ..Default::default() };
    let doc = ok(&mut k, &tj("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1000", None), ("607500", None, "1000", code_of("R5"))], h));
    assert_eq!(on_local(&doc, "607500"), dec("83000"));
    assert_eq!(on_local(&doc, "235500"), dec("4100"));
    assert_eq!(on_local(&doc, "385400"), dec("-4100"));
    assert!(doc.tax_items.iter().all(|t| t.tax_local.abs() == dec("4100") && t.base_local == dec("82000")));
}

#[test]
fn tax_039_import_of_goods_bill_of_entry() {
    let mut k = kernel();
    // Assessable value 1,00,000 + basic customs duty 10,000: IGST 18 % on 1,10,000 = 19,800.
    let doc = ok(
        &mut k,
        &jr(
            "JE",
            NOV10,
            "INR",
            &[("235500", None, "19800", Some(LineTax::only("P2", dec("110000")))), ("510900", None, "10000", None), ("111400", None, "-29800", None)],
        ),
    );
    assert_eq!(doc.tax_items[0].base_local, dec("110000"));
    assert_eq!(doc.tax_items[0].tax_local, dec("19800"));
}
