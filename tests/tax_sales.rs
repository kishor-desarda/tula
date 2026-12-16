//! Tax P3: output tax, GST determination, zero-rated exports, credit and debit notes,
//! GST document data (the tax spec, TAX-017, 018, 050, 052..059, 180).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::*;
use tax_common::*;

const NOV15: Date = Date::new(2026, 11, 15);
const NOV20: Date = Date::new(2026, 11, 20);

fn g18() -> Option<LineTax> {
    Some(LineTax::class("G18"))
}

fn foreign_customer(k: &mut Kernel) {
    let mut p = k.config.partners["C-1"].clone();
    p.name = s("Overseas buyer");
    k.config.partners.insert(s("C-9"), p);
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
}

#[test]
fn tax_052_intra_state_supply_determined_as_cgst_and_sgst() {
    let mut k = kernel();
    // Maharashtra company, customer in Maharashtra: CGST 9 + SGST 9 on 1,00,000.
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", g18())]));
    assert_eq!(on(&doc, "380900"), dec("-9000"));
    assert_eq!(on(&doc, "381800"), dec("-9000"));
    assert!(doc.tax_items.iter().all(|t| t.code == "S1"));
    let td = doc.tax_data.clone().unwrap_or_else(|| panic!("tax data"));
    assert_eq!(td.partner_gstin.as_deref(), Some("27AABCC1111C1Z1"));
    assert_eq!(td.place_of_supply.as_deref(), Some("27"));
    assert_eq!(td.registration.as_deref(), Some("27AAACP1234A1Z5"));
    assert_eq!(td.doc_kind, Some(GstDocKind::TaxInvoice));
}

#[test]
fn tax_053_ship_to_another_state_gives_igst() {
    let mut k = kernel();
    let h = TaxHeader { place_of_supply: Some(s("29")), ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", g18())], h));
    assert_eq!(on(&doc, "382700"), dec("-18000"));
    assert_eq!(on(&doc, "380900"), dec("0"));
    assert_eq!(doc.tax_data.and_then(|t| t.place_of_supply), Some(s("29")));
    // The same sale from the Karnataka registration is intra-state there.
    let h = TaxHeader { place_of_supply: Some(s("29")), business_place: Some(s("KA")), ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", g18())], h));
    assert_eq!(on(&doc, "380900"), dec("-9000"));
    assert!(doc.tax_items.iter().all(|t| t.registration.as_deref() == Some("29AAACP1234A1Z3")));
}

#[test]
fn tax_018_no_determination_rule_refused() {
    let mut k = kernel();
    let e = tax_err(refuse(
        &mut k,
        &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1050", None), ("860500", None, "-1000", Some(LineTax::class("G05")))]),
    ));
    assert!(matches!(e, TaxRefusal::NoDetermination { kind: TaxKind::Output, supply: SupplyType::Intra, .. }), "{e:?}");
}

#[test]
fn tax_017_export_under_lut_zero_rated() {
    let mut k = kernel();
    foreign_customer(&mut k);
    // USD 10,000 at 83: base 8,30,000 zero-rated, no tax line; LUT reference stored.
    let lines = [("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", Some(LineTax::class("G18")))];
    let e = tax_err(refuse(&mut k, &jr("SI", NOV15, "USD", &lines)));
    assert!(matches!(e, TaxRefusal::NoDetermination { supply: SupplyType::Export, .. }), "{e:?}");
    let h = TaxHeader { lut: Some(s("AD2703260012345")), ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "USD", &lines, h));
    assert_eq!(doc.lines.iter().filter(|l| l.role == LineRole::Tax).count(), 0);
    assert_eq!(doc.tax_items.len(), 1);
    let it = &doc.tax_items[0];
    assert_eq!((it.code.as_str(), it.supply, it.base_local, it.tax_local), ("S0", Supply::ZeroRated, dec("-830000"), dec("0")));
    let td = doc.tax_data.unwrap_or_else(|| panic!("tax data"));
    assert_eq!((td.doc_kind, td.lut.as_deref()), (Some(GstDocKind::ExportInvoice), Some("AD2703260012345")));
    // A zero-rated code without the LUT reference is refused.
    let e = tax_err(refuse(&mut k, &jr("SI", NOV15, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", code_of("S0"))])));
    assert_eq!(e, TaxRefusal::DataRequired("LUT / bond reference"));
}

#[test]
fn tax_054_export_with_tax_paid_and_refund_receivable() {
    let mut k = kernel();
    foreign_customer(&mut k);
    k.config.accounts.insert(s("178000"), Account::new("IGST refund receivable", AccountKind::Gl, false));
    k.config.tax.accounts.insert(s("178000"), AccountTax { category: TaxCategory::InputTax, code_optional: false });
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("178000"),
        credit_account: None,
        modifier: Some(s("REF-IGST")),
    });
    let mut refund = comp("REF-IGST", "IGST", "18");
    refund.negative = true;
    k.config.tax.codes.insert(
        s("SR"),
        TaxCode { supply: Supply::ZeroRated, ..code("Export with IGST paid", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18"), refund]) },
    );
    let doc = ok(&mut k, &jr("SI", NOV15, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", code_of("SR"))]));
    // IGST USD 1,800 = 1,49,400 payable and the same amount receivable as refund.
    assert_eq!(on_local(&doc, "382700"), dec("-149400"));
    assert_eq!(on_local(&doc, "178000"), dec("149400"));
    assert_eq!(on(&doc, "180300"), dec("10000"));
}

#[test]
fn tax_055_credit_and_debit_notes_follow_the_original_invoice() {
    let mut k = kernel();
    let inv = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", g18())]));
    // Credit note without an original is refused.
    let e = tax_err(refuse(&mut k, &jr("SI", NOV20, "INR", &[("180300", Some("C-1"), "-11800", None), ("860500", None, "10000", code_of("S1"))])));
    assert_eq!(e, TaxRefusal::DataRequired("original invoice of the credit note"));
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    let cn = ok(&mut k, &tj("SI", NOV20, "INR", &[("180300", Some("C-1"), "-11800", None), ("860500", None, "10000", Some(LineTax::default()))], h));
    assert_eq!(on(&cn, "380900"), dec("900"));
    assert_eq!(on(&cn, "381800"), dec("900"));
    let td = cn.tax_data.clone().unwrap_or_else(|| panic!("tax data"));
    assert_eq!((td.doc_kind, td.original.clone()), (Some(GstDocKind::CreditNote), Some(inv.number.clone())));
    assert!(cn.tax_items.iter().all(|t| t.code == "S1" && t.doc_kind == Some(GstDocKind::CreditNote)));
    // Debit note: more value on the same invoice.
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    let dn = ok(&mut k, &tj("SI", NOV20, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", Some(LineTax::default()))], h));
    assert_eq!(dn.tax_data.and_then(|t| t.doc_kind), Some(GstDocKind::DebitNote));
}

#[test]
fn tax_056_interest_billed_with_tax() {
    let mut k = kernel();
    k.config.accounts.insert(s("820800"), Account::new("Interest income", AccountKind::Gl, false));
    k.config.tax.accounts.insert(s("820800"), AccountTax { category: TaxCategory::OutputOnly, code_optional: false });
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "2360", None), ("820800", None, "-2000", code_of("S1"))]));
    assert_eq!(on(&doc, "380900") + on(&doc, "381800"), dec("-360"));
}

#[test]
fn tax_058_deemed_supply_tax_without_revenue() {
    let mut k = kernel();
    // Free samples valued 10,000: output IGST 1,800 charged to the expense, no revenue.
    let h = TaxHeader { place_of_supply: Some(s("29")), ..Default::default() };
    let doc = ok(
        &mut k,
        &tj("JE", NOV15, "INR", &[("510900", None, "1800", None), ("382700", None, "-1800", Some(LineTax::only("S2", dec("-10000"))))], h),
    );
    assert_eq!(doc.tax_items.len(), 1);
    assert_eq!((doc.tax_items[0].base_local, doc.tax_items[0].tax_local), (dec("-10000"), dec("-1800")));
}

#[test]
fn tax_059_supply_between_own_registrations() {
    let mut k = kernel();
    // Maharashtra sends goods to its Karnataka branch: output IGST at MH, input IGST at KA.
    let out = LineTax { code: Some(s("S2")), business_place: Some(s("MH")), ..Default::default() };
    let inp = LineTax { code: Some(s("P2")), business_place: Some(s("KA")), ..Default::default() };
    let h = TaxHeader { place_of_supply: Some(s("29")), ..Default::default() };
    let doc = ok(&mut k, &tj("JE", NOV15, "INR", &[("860500", None, "-10000", Some(out)), ("600500", None, "10000", Some(inp))], h));
    let regs: Vec<_> = doc.tax_items.iter().map(|t| (t.code.as_str(), t.registration.clone().unwrap_or_default(), t.tax_local)).collect();
    assert_eq!(regs, vec![("S2", s("27AAACP1234A1Z5"), dec("-1800")), ("P2", s("29AAACP1234A1Z3"), dec("1800"))]);
}

#[test]
fn tax_180_gst_document_data_checks() {
    let mut k = kernel();
    k.config.tax.hsn_required = true;
    let e = tax_err(refuse(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))])));
    assert_eq!(e, TaxRefusal::DataRequired("HSN / SAC code"));
    let t = LineTax { code: Some(s("S1")), hsn: Some(s("8439")), ..Default::default() };
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", Some(t))]));
    assert!(doc.tax_items.iter().all(|i| i.hsn.as_deref() == Some("8439")));
    // A registered customer without GSTIN.
    k.config.tax.hsn_required = false;
    k.config.tax.partners.insert(s("C-1"), PartnerTax { state: Some(s("27")), ..Default::default() });
    let e = tax_err(refuse(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))])));
    assert_eq!(e, TaxRefusal::DataRequired("partner GSTIN"));
    // Unregistered customer: no GSTIN needed; bill of supply for an exempt sale.
    k.config.tax.partners.insert(s("C-1"), PartnerTax { state: Some(s("27")), class: PartnerClass::Unregistered, ..Default::default() });
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1000", None), ("863000", None, "-1000", code_of("E0"))]));
    assert_eq!(doc.tax_data.and_then(|t| t.doc_kind), Some(GstDocKind::BillOfSupply));
}
