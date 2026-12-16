//! Tax P6: withholding (TDS / TCS): thresholds with accumulation and catch-up, base
//! without GST, at invoice and at payment, advances and provisions, certificates, challans,
//! recipient rates, grossing up, surcharge and cess, foreign currency, collection at source,
//! customer deduction, quarterly return (the tax spec, TAX-140..165).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

const MAY1: Date = Date::new(2026, 5, 1);
const JUN1: Date = Date::new(2026, 6, 1);
const JUL1: Date = Date::new(2026, 7, 1);
const JUL10: Date = Date::new(2026, 7, 10);
const NOV10: Date = Date::new(2026, 11, 10);
const NOV20: Date = Date::new(2026, 11, 20);

/// Contractor (company, 2 %): no deduction up to 30,000 per invoice unless the year's total
/// passes 1,00,000; nearest rupee.
fn contractor() -> Kernel {
    let mut k = kernel();
    let t = WhtType { single_limit: Some(dec("30000")), aggregate_limit: Some(dec("100000")), ..wtype("194C", "2") };
    k.config.tax.withholding.types.insert(s("194C"), t);
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw("194C")];
    }
    k
}

/// Contract invoice: net amount with IGST 18 % (vendor gross typed).
fn bill(date: Date, net: &str, gross: &str) -> Request {
    jr("PI", date, "INR", &[("220900", Some("V-1"), &format!("-{gross}"), None), ("605000", None, net, code_of("P2"))])
}

fn simple_type(k: &mut Kernel, id: &str, t: WhtType) {
    k.config.tax.withholding.types.insert(s(id), t);
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw(id)];
    }
}

#[test]
fn tax_144_145_threshold_crossed_taxes_earlier_invoices_too() {
    let mut k = contractor();
    let a = ok(&mut k, &bill(MAY1, "25000", "29500"));
    let b = ok(&mut k, &bill(JUN1, "28000", "33040"));
    assert_eq!(on(&a, "387200") + on(&b, "387200"), dec("0"));
    assert_eq!(a.wht_items[0].taxed_base, dec("0"));
    // Third invoice 60,000 crosses 1,00,000: 2 % x (60,000 + 53,000) = 2,260 on it; the base
    // is the value without GST; vendor 70,800 - 2,260 = 68,540.
    let c = ok(&mut k, &bill(JUL1, "60000", "70800"));
    assert_eq!(on(&c, "387200"), dec("-2260"));
    assert_eq!(on(&c, "220900"), dec("-68540"));
    let w = &c.wht_items[0];
    assert_eq!(
        (w.base_local, w.taxed_base, w.amount_local, w.section.as_str(), w.period.as_str()),
        (dec("60000"), dec("113000"), dec("-2260"), "194C", "FY2026")
    );
    assert_eq!(k.state.tax.wht_accum.get(&(s("V-1"), s("194C"), s("FY2026"))), Some(&(dec("113000"), dec("113000"))));
    // Once crossed, every invoice is taxed: 5,000 -> 100.
    let d = ok(&mut k, &bill(JUL10, "5000", "5900"));
    assert_eq!(on(&d, "387200"), dec("-100"));
}

#[test]
fn tax_157_158_159_challan_certificate_and_quarterly_return() {
    let mut k = contractor();
    ok(&mut k, &bill(MAY1, "25000", "29500"));
    ok(&mut k, &bill(JUN1, "28000", "33040"));
    let c = ok(&mut k, &bill(JUL1, "60000", "70800"));
    let item = TaxRef { document: c.number.clone(), index: 0 };
    // No certificate before the tax is deposited.
    let cert = |q| {
        taxreq(TaxRequest::Certificates(Box::new(CertificateRun {
            date: NOV20,
            doc_type: s("TX"),
            section: s("194C"),
            fiscal_year: 2026,
            quarter: q,
        })))
    };
    assert_eq!(tax_err(refuse(&mut k, &cert(2))), TaxRefusal::Nothing);
    let ch = taxreq(TaxRequest::Challan(Box::new(Challan {
        date: JUL10,
        doc_type: s("PY"),
        account: s("387200"),
        items: vec![item.clone()],
        bank: s("111400"),
        challan: s("0510032-07072026-00042"),
        user_group: None,
    })));
    let p = ok(&mut k, &ch);
    assert_eq!(on(&p, "387200"), dec("2260"));
    assert_eq!(on(&p, "111400"), dec("-2260"));
    assert_eq!(k.state.tax.challans.get(&item).map(String::as_str), Some("0510032-07072026-00042"));
    let tds_line = c.wht_items[0].line.unwrap_or(0);
    assert!(!k.state.open.contains(&ItemRef { document: c.number.clone(), line: tds_line }));
    assert!(matches!(tax_err(refuse(&mut k, &ch)), TaxRefusal::AlreadyDone(_)));
    // Certificates per deductee: 194C/2026/Q2/00001.
    let doc = ok(&mut k, &cert(2));
    assert_eq!(k.state.tax.certificates.get(&item).map(String::as_str), Some("194C/2026/Q2/00001"));
    assert_eq!(doc.tax_events.len(), 1);
    assert_eq!(tax_err(refuse(&mut k, &cert(2))), TaxRefusal::Nothing);
    // Quarterly return 26Q.
    let rows = quarterly_return(&k.config, &k.state, "26Q", 2026, 2).unwrap_or_default();
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!((r.base, r.amount, r.rate, r.pan.as_deref()), (dec("113000"), dec("2260"), dec("2"), Some("AABCV2222V")));
    assert_eq!((r.challan.as_deref(), r.certificate.as_deref()), (Some("0510032-07072026-00042"), Some("194C/2026/Q2/00001")));
    // Cancelling the certificate run frees the number for a reissue.
    ok(&mut k, &ledger_kernel::sample::reverse(NOV20, &doc.number));
    assert!(k.state.tax.certificates.is_empty());
    assert!(k.state.tax.cancelled_certificates.contains("194C/2026/Q2/00001"));
    ok(&mut k, &cert(2));
    assert_eq!(k.state.tax.certificates.get(&item).map(String::as_str), Some("194C/2026/Q2/00002"));
}

#[test]
fn tax_156_164_reversal_and_credit_memo_reduce_the_accumulation() {
    let mut k = contractor();
    ok(&mut k, &bill(MAY1, "25000", "29500"));
    ok(&mut k, &bill(JUN1, "28000", "33040"));
    let c = ok(&mut k, &bill(JUL1, "60000", "70800"));
    // Credit memo 10,000 net after the threshold: tax given back 200.
    let cm = ok(&mut k, &jr("PI", JUL10, "INR", &[("220900", Some("V-1"), "11800", None), ("605000", None, "-10000", code_of("P2"))]));
    assert_eq!(on(&cm, "387200"), dec("200"));
    assert_eq!(on(&cm, "220900"), dec("11600"));
    assert_eq!(k.state.tax.wht_accum.get(&(s("V-1"), s("194C"), s("FY2026"))), Some(&(dec("103000"), dec("103000"))));
    // Reversal mirrors the withholding item and the accumulation.
    let rv = ok(&mut k, &ledger_kernel::sample::reverse(JUL10, &c.number));
    assert_eq!(rv.wht_items[0].amount_local, dec("2260"));
    assert_eq!(k.state.tax.wht_accum.get(&(s("V-1"), s("194C"), s("FY2026"))), Some(&(dec("43000"), dec("-10000"))));
}

#[test]
fn tax_141_withholding_at_payment() {
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    assert!(inv.wht_items.is_empty());
    assert_eq!(at_payment_preview(&k.config, &k.state, "V-1", &partner_item(&inv, "220900"), NOV20).ok(), Some(dec("1000")));
    let c = clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "11800", ClearingMode::Full);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c,
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    let p = ok(&mut k, &r);
    // Base without GST 10,000: TDS 1,000; bank pays 10,800.
    assert_eq!(on(&p, "387200"), dec("-1000"));
    assert_eq!(on(&p, "111400"), dec("-10800"));
    assert_eq!(p.wht_items[0].invoice, Some(partner_item(&inv, "220900")));
}

#[test]
fn tax_152_partial_payment_proportional_base() {
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let c = clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "5900", ClearingMode::Partial);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c,
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    let p = ok(&mut k, &r);
    assert_eq!(on(&p, "387200"), dec("-500"));
    // Whole base at the first partial payment.
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { at: WhtTime::Payment, partial: PartialRule::FirstPayment, ..wtype("194J", "10") });
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let c = clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "5900", ClearingMode::Partial);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c.clone(),
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    assert_eq!(on(&ok(&mut k, &r), "387200"), dec("-1000"));
    assert_eq!(on(&ok(&mut k, &r), "387200"), dec("0"));
}

#[test]
fn tax_151_withholding_on_the_discounted_amount() {
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { at: WhtTime::Payment, after_discount: true, unit: None, ..wtype("194J", "10") });
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let c = clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "11564", ClearingMode::Full);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c,
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    let p = ok(&mut k, &r);
    // Discount 236 on 11,800: its net share 200 leaves a base of 9,800: TDS 980.
    assert_eq!(on(&p, "387200"), dec("-980"));
}

#[test]
fn tax_150_advance_taxed_at_payment_and_not_again_at_invoice() {
    let mut k = contractor();
    let c = clearing(MAY1, "INR", "220900", "V-1", vec![], "50000", ClearingMode::OnAccount);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c,
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    let adv = ok(&mut k, &r);
    assert_eq!(on(&adv, "387200"), dec("-1000"));
    assert_eq!(on(&adv, "111400"), dec("-49000"));
    // Invoice 1,00,000: only the 50,000 not covered by the advance is taxed now.
    let h = TaxHeader { wht_offsets: vec![adv.number.clone()], ..Default::default() };
    let inv = ok(&mut k, &tj("PI", JUN1, "INR", &[("220900", Some("V-1"), "-118000", None), ("605000", None, "100000", code_of("P2"))], h));
    assert_eq!(on(&inv, "387200"), dec("-1000"));
}

#[test]
fn tax_161_provision_with_withholding() {
    let mut k = contractor();
    k.config.accounts.insert(s("421200"), Account::new("Accrued expenses", AccountKind::Gl, false));
    let h = TaxHeader { wht_partner: Some(s("V-1")), ..Default::default() };
    let prov = ok(&mut k, &tj("JE", Date::new(2027, 3, 31), "INR", &[("510900", None, "50000", None), ("421200", None, "-50000", None)], h));
    assert_eq!(on(&prov, "387200"), dec("-1000"));
    assert_eq!(on(&prov, "421200"), dec("-49000"));
    assert_eq!(prov.wht_items[0].partner, "V-1");
}

#[test]
fn tax_160_recipient_type_and_missing_pan() {
    let mut k = kernel();
    simple_type(&mut k, "194C", WhtType { rate_individual: Some(dec("1")), no_pan_rate: Some(dec("20")), ..wtype("194C", "2") });
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht[0].recipient = Recipient::Individual;
    }
    let a = ok(&mut k, &bill(NOV10, "10000", "11800"));
    assert_eq!(on(&a, "387200"), dec("-100"));
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.pan = None;
    }
    let b = ok(&mut k, &bill(NOV10, "10000", "11800"));
    assert_eq!(on(&b, "387200"), dec("-2000"));
}

#[test]
fn tax_146_lower_deduction_certificate_with_limit() {
    let mut k = kernel();
    simple_type(&mut k, "194C", wtype("194C", "2"));
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht[0].exemption = Some(Exemption {
            number: s("LDC-0001"),
            rate: dec("0.5"),
            from: Date::new(2026, 4, 1),
            to: Date::new(2027, 3, 31),
            limit: Some(dec("40000")),
        });
    }
    // 60,000: 40,000 at 0.5 % = 200 + 20,000 at 2 % = 400.
    let a = ok(&mut k, &bill(NOV10, "60000", "70800"));
    assert_eq!(on(&a, "387200"), dec("-600"));
    assert_eq!((a.wht_items[0].certificate.as_deref(), a.wht_items[0].cert_base), (Some("LDC-0001"), dec("40000")));
    // Limit used up: full rate.
    let b = ok(&mut k, &bill(NOV10, "10000", "11800"));
    assert_eq!(on(&b, "387200"), dec("-200"));
}

#[test]
fn tax_148_153_grossing_up_with_surcharge_and_cess() {
    let mut k = kernel();
    simple_type(&mut k, "195", WhtType { posting: WhtPosting::GrossUp, unit: None, ..wtype("195", "10") });
    // We bear the tax: 10,000 x 10 / 90 = 1,111.11; vendor not reduced.
    let a = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("510900", None, "10000", None)]));
    assert_eq!(on(&a, "387200"), dec("-1111.11"));
    assert_eq!(on(&a, "605500"), dec("1111.11"));
    assert_eq!(on(&a, "220900"), dec("-10000"));
    // Reduce with a dependent cess of 4 % on the tax: 2,000 + 80.
    let mut k = kernel();
    simple_type(&mut k, "195", WhtType { unit: None, ..wtype("195", "20") });
    k.config.tax.withholding.types.insert(s("CESS4"), WhtType { depends_on: Some(s("195")), unit: None, ..wtype("195", "4") });
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht.push(pw("CESS4"));
    }
    let b = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("510900", None, "10000", None)]));
    assert_eq!(on(&b, "387200"), dec("-2080"));
    assert_eq!(on(&b, "220900"), dec("-7920"));
    assert_eq!(b.wht_items.len(), 2);
}

#[test]
fn tax_155_foreign_currency_at_the_set_rate_type() {
    let mut k = kernel();
    k.config.rates.push(Rate {
        rate_type: s("B"),
        from: s("USD"),
        to: s("INR"),
        valid_from: Date::new(2026, 4, 1),
        rate: dec("82.5"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
    k.config
        .tax
        .partners
        .insert(s("V-1"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, pan: Some(s("AAAFZ0000Z")), ..Default::default() });
    simple_type(&mut k, "195", WhtType { rate_type: Some(s("B")), ..wtype("195", "10") });
    // USD 1,000: base at the TT buying rate 82.5 = 82,500; TDS 8,250 = USD 100.
    let a = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1000", None), ("510900", None, "1000", None)]));
    assert_eq!(on_local(&a, "387200"), dec("-8250"));
    assert_eq!(on(&a, "387200"), dec("-100"));
    assert_eq!(on(&a, "220900"), dec("-900"));
    assert_eq!(a.lines.iter().map(|l| l.local).sum::<Decimal>(), dec("0"));
    let rows = quarterly_return(&k.config, &k.state, "27Q", 2026, 3).unwrap_or_default();
    assert_eq!(rows.len(), 1);
}

#[test]
fn tax_163_collection_at_source_on_sales() {
    let mut k = kernel();
    k.config.tax.withholding.types.insert(s("206C"), WhtType { collect: true, base: WhtBase::Gross, unit: None, ..wtype("206C", "1") });
    if let Some(p) = k.config.tax.partners.get_mut("C-1") {
        p.wht = vec![pw("206C")];
    }
    // Scrap 1,00,000 + CGST/SGST 18,000 = 1,18,000; TCS 1 % = 1,180 added to the customer.
    let doc = ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(on(&doc, "388100"), dec("-1180"));
    assert_eq!(on(&doc, "180300"), dec("119180"));
    assert!(doc.wht_items[0].collected);
    assert_eq!(quarterly_return(&k.config, &k.state, "27EQ", 2026, 3).unwrap_or_default().len(), 1);
}

#[test]
fn tax_149_tax_deducted_by_the_customer_and_certificate() {
    let mut k = kernel();
    k.config.tax.withholding.types.insert(s("CUST-194J"), WhtType { customer: true, ..wtype("194J", "10") });
    let inv = ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    let c = clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "118000", ClearingMode::Full);
    let cw = CustomerWht { wtype: s("CUST-194J"), amount: dec("10000"), base: Some(dec("100000")) };
    let p = ok(
        &mut k,
        &Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
            clearing: c,
            charges: vec![],
            withholding: false,
            wht_base: None,
            customer_wht: vec![cw],
        }))),
    );
    assert_eq!(on(&p, "389000"), dec("10000"));
    assert_eq!(on(&p, "111400"), dec("108000"));
    assert!(p.wht_items[0].receivable);
    let item = TaxRef { document: p.number.clone(), index: 0 };
    let cc = taxreq(TaxRequest::CustomerCertificate(Box::new(CustomerCertificate {
        date: NOV20,
        doc_type: s("TX"),
        items: vec![item.clone()],
        number: s("16A-CUST-1"),
    })));
    ok(&mut k, &cc);
    assert_eq!(k.state.tax.customer_certificates.get(&item).map(String::as_str), Some("16A-CUST-1"));
    assert!(matches!(tax_err(refuse(&mut k, &cc)), TaxRefusal::AlreadyDone(_)));
}

#[test]
fn tax_154_manual_base_or_amount_only_when_allowed() {
    let mut k = kernel();
    simple_type(&mut k, "194C", wtype("194C", "2"));
    let h = || TaxHeader { wht: vec![WhtManual { wtype: s("194C"), base: None, amount: Some(dec("150")) }], ..Default::default() };
    let lines = [("220900", Some("V-1"), "-11800", None), ("605000", None, "10000", code_of("P2"))];
    let e = tax_err(refuse(&mut k, &tj("PI", NOV10, "INR", &lines, h())));
    assert!(matches!(e, TaxRefusal::Withholding(_)), "{e:?}");
    if let Some(t) = k.config.tax.withholding.types.get_mut("194C") {
        t.manual_allowed = true;
    }
    let doc = ok(&mut k, &tj("PI", NOV10, "INR", &lines, h()));
    assert_eq!(on(&doc, "387200"), dec("-150"));
    assert!(doc.wht_items[0].manual);
}

fn wht_pay(c: Clearing) -> Request {
    Request::Tax(TaxRequest::Payment(Box::new(TaxPayment { clearing: c, charges: vec![], withholding: true, wht_base: None, customer_wht: vec![] })))
}

/// Professional fees invoice: net 10,000 + IGST 1,800 = 11,800 (194J at payment, 10 %).
fn fees_invoice(rule: PartialRule) -> (Kernel, Document) {
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { at: WhtTime::Payment, partial: rule, ..wtype("194J", "10") });
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    (k, inv)
}

#[test]
fn issue_173_partial_payment_withholding() {
    for (rule, first, last) in [(PartialRule::Proportional, "-500", "-500"), (PartialRule::FirstPayment, "-1000", "0")] {
        let (mut k, inv) = fees_invoice(rule);
        let it = partner_item(&inv, "220900");
        // Partial payment 5,900: proportional base 5,000 (TDS 500), or the whole 10,000 (1,000).
        let p1 = ok(&mut k, &wht_pay(clearing(NOV20, "INR", "220900", "V-1", vec![it.clone()], "5900", ClearingMode::Partial)));
        assert_eq!(on(&p1, "387200"), dec(first), "{rule:?}");
        // Final clearing of the invoice with the partial payment: only the base not yet
        // taxed (10,000 - 5,000, or nothing), the partial payment is no base of its own.
        let pp = partner_item(&p1, "220900");
        let p2 = ok(&mut k, &wht_pay(clearing(NOV20, "INR", "220900", "V-1", vec![it.clone(), pp], "5900", ClearingMode::Full)));
        assert_eq!(on(&p2, "387200"), dec(last), "{rule:?}");
        assert_eq!(on(&p1, "387200") + on(&p2, "387200"), dec("-1000"), "{rule:?}");
        assert!(p2.wht_items.iter().all(|w| w.invoice.as_ref() == Some(&it)));
    }
}

#[test]
fn issue_175_first_payment_rule_ignores_reversed_payments() {
    let (mut k, inv) = fees_invoice(PartialRule::FirstPayment);
    let it = partner_item(&inv, "220900");
    let part = || wht_pay(clearing(NOV20, "INR", "220900", "V-1", vec![it.clone()], "5900", ClearingMode::Partial));
    let p1 = ok(&mut k, &part());
    assert_eq!(on(&p1, "387200"), dec("-1000"));
    let rv = ok(&mut k, &ledger_kernel::sample::reverse(NOV20, &p1.number));
    assert_eq!(on(&rv, "387200"), dec("1000"));
    // No live deduction for the invoice: the new first payment takes the whole base again.
    let p2 = ok(&mut k, &part());
    assert_eq!(on(&p2, "387200"), dec("-1000"));
    assert_eq!(on(&p2, "111400"), dec("-4900"));
    // A further partial payment deducts nothing.
    assert_eq!(on(&ok(&mut k, &part()), "387200"), dec("0"));
}

#[test]
fn issue_177_credit_memo_gives_withholding_back() {
    // No accumulation: invoice 10,000 -> TDS 1,000; credit memo 2,000 net (2,360 gross)
    // gives back 200; vendor debited 2,160.
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { accumulation: Accumulation::None, ..wtype("194J", "10") });
    let inv = ok(&mut k, &bill(NOV10, "10000", "11800"));
    assert_eq!(on(&inv, "387200"), dec("-1000"));
    let cm = ok(&mut k, &jr("PI", NOV20, "INR", &[("220900", Some("V-1"), "2360", None), ("605000", None, "-2000", code_of("P2"))]));
    assert_eq!(on(&cm, "387200"), dec("200"));
    assert_eq!(on(&cm, "220900"), dec("2160"));
    // Quarterly accumulation with a single limit of 30,000: invoice 60,000 in Q2 taxed 1,200.
    // A credit memo in Q3 that names the invoice gives back 2 % of 10,000 = 200 although
    // the Q3 period has no taxed base.
    let mut k = kernel();
    simple_type(&mut k, "194C", WhtType { single_limit: Some(dec("30000")), accumulation: Accumulation::Quarter, ..wtype("194C", "2") });
    let inv = ok(&mut k, &bill(JUL1, "60000", "70800"));
    assert_eq!(on(&inv, "387200"), dec("-1200"));
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    let cm = ok(&mut k, &tj("PI", NOV10, "INR", &[("220900", Some("V-1"), "11800", None), ("605000", None, "-10000", code_of("P2"))], h));
    assert_eq!(on(&cm, "387200"), dec("200"));
    assert_eq!(on(&cm, "220900"), dec("11600"));
    assert_eq!(cm.wht_items[0].taxed_base, dec("-10000"));
}

#[test]
fn issue_179_gross_up_at_the_certificate_rate() {
    let mut k = kernel();
    simple_type(&mut k, "195", WhtType { posting: WhtPosting::GrossUp, unit: None, ..wtype("195", "10") });
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht[0].exemption = Some(Exemption {
            number: s("LDC-0195"),
            rate: dec("2"),
            from: Date::new(2026, 4, 1),
            to: Date::new(2027, 3, 31),
            limit: Some(dec("500000")),
        });
    }
    // 1,00,000 x 2 / 98 = 2,040.816... -> 2,040.82 borne by us; vendor not reduced.
    let a = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-100000", None), ("510900", None, "100000", None)]));
    assert_eq!(on(&a, "387200"), dec("-2040.82"));
    assert_eq!(on(&a, "605500"), dec("2040.82"));
    assert_eq!(on(&a, "220900"), dec("-100000"));
    assert_eq!((a.wht_items[0].certificate.as_deref(), a.wht_items[0].cert_base), (Some("LDC-0195"), dec("100000")));
    // Certificate limit 5,00,000 less 1,00,000 used: 4,00,000 at 2 % and 1,00,000 at 10 %:
    // 4,00,000 x 2 / 98 = 8,163.2653 + 1,00,000 x 10 / 90 = 11,111.1111 -> 19,274.38.
    let b = ok(&mut k, &jr("PI", NOV20, "INR", &[("220900", Some("V-1"), "-500000", None), ("510900", None, "500000", None)]));
    assert_eq!(b.wht_items[0].cert_base, dec("400000"));
    assert_eq!(on(&b, "387200"), dec("-19274.38"));
}

#[test]
fn issue_181_advance_covers_its_base_once() {
    let mut k = kernel();
    simple_type(&mut k, "194C", wtype("194C", "2"));
    let adv = ok(&mut k, &wht_pay(clearing(MAY1, "INR", "220900", "V-1", vec![], "50000", ClearingMode::OnAccount)));
    assert_eq!(on(&adv, "387200"), dec("-1000"));
    let h = || TaxHeader { wht_offsets: vec![adv.number.clone()], ..Default::default() };
    // Invoice A 30,000 net: covered by the advance (20,000 of its base left).
    let a = ok(&mut k, &tj("PI", JUN1, "INR", &[("220900", Some("V-1"), "-35400", None), ("605000", None, "30000", code_of("P2"))], h()));
    assert_eq!(on(&a, "387200"), dec("0"));
    assert_eq!(a.wht_items[0].offsets, vec![(adv.number.clone(), dec("30000"))]);
    // Invoice B 40,000 net: 20,000 covered, 20,000 taxed -> 400; vendor 47,200 - 400.
    let b = ok(&mut k, &tj("PI", JUN1, "INR", &[("220900", Some("V-1"), "-47200", None), ("605000", None, "40000", code_of("P2"))], h()));
    assert_eq!(on(&b, "387200"), dec("-400"));
    assert_eq!(on(&b, "220900"), dec("-46800"));
    // Reversing invoice A frees its 30,000 of the advance again.
    ok(&mut k, &ledger_kernel::sample::reverse(JUN1, &a.number));
    let c = ok(&mut k, &tj("PI", JUN1, "INR", &[("220900", Some("V-1"), "-47200", None), ("605000", None, "40000", code_of("P2"))], h()));
    assert_eq!(on(&c, "387200"), dec("-200"));
}

#[test]
fn tax_144_maximum_caps_a_credit_memo_too() {
    // 194J 10 %, no accumulation, at most 500 per document.
    let mut k = kernel();
    simple_type(&mut k, "194J", WhtType { accumulation: Accumulation::None, max_amount: Some(dec("500")), ..wtype("194J", "10") });
    let inv = ok(&mut k, &bill(NOV10, "10000", "11800"));
    assert_eq!(on(&inv, "387200"), dec("-500"));
    // Credit memo 8,000 net: 800 back, capped at 500; vendor debited 9,440 - 500 = 8,940.
    let cm = ok(&mut k, &jr("PI", NOV20, "INR", &[("220900", Some("V-1"), "9440", None), ("605000", None, "-8000", code_of("P2"))]));
    assert_eq!(on(&cm, "387200"), dec("500"));
    assert_eq!(on(&cm, "220900"), dec("8940"));
}

#[test]
fn tax_147_rounded_separately_in_document_and_company_currency() {
    let mut k = kernel();
    k.config.rates.push(Rate {
        rate_type: s("B"),
        from: s("USD"),
        to: s("INR"),
        valid_from: Date::new(2026, 4, 1),
        rate: dec("82.5"),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    });
    k.config
        .tax
        .partners
        .insert(s("V-1"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, pan: Some(s("AAAFZ0000Z")), ..Default::default() });
    simple_type(&mut k, "195", WhtType { rate_type: Some(s("B")), unit: Some(dec("10")), ..wtype("195", "10") });
    // USD 1,003 at 82.5 = 82,747.50; 10 % = 8,274.75 -> nearest 10 rupees 8,270; in USD
    // 100.30 on its own (not 8,270 / 82.5 = 100.24); vendor 1,003 - 100.30 = 902.70.
    let a = ok(&mut k, &jr("PI", NOV10, "USD", &[("220900", Some("V-1"), "-1003", None), ("510900", None, "1003", None)]));
    assert_eq!(on_local(&a, "387200"), dec("-8270"));
    assert_eq!(on(&a, "387200"), dec("-100.30"));
    assert_eq!(on(&a, "220900"), dec("-902.70"));
    assert_eq!(a.lines.iter().map(|l| l.local).sum::<Decimal>(), dec("0"));
}
