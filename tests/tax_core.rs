//! Tax P1: tax codes, calculation, rounding, tax items, plausibility checks
//! (the tax spec, TAX-001..016, 019, 110, 113, 127, 130, 170..175).

mod tax_common;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

const NOV15: Date = Date::new(2026, 11, 15);
const DEC5: Date = Date::new(2026, 12, 5);

/// Worked example: two revenue lines 5,000.50 and 5,000.75 with CGST 9 + SGST 9.
fn sale(customer: &str) -> Request {
    jr(
        "SI",
        NOV15,
        "INR",
        &[("180300", Some("C-1"), customer, None), ("860500", None, "-5000.50", code_of("S1")), ("860500", None, "-5000.75", code_of("S1"))],
    )
}

#[test]
fn tax_001_document_level_rounding_worked_example() {
    let mut k = kernel();
    k.config.tax.rounding_level = RoundingLevel::Document;
    // 9 % x 10,001.25 = 900.1125 -> 900.11 per component; customer 11,801.47.
    let doc = ok(&mut k, &sale("11801.47"));
    assert_eq!(on(&doc, "380900"), dec("-900.11"));
    assert_eq!(on(&doc, "381800"), dec("-900.11"));
    assert_eq!(on(&doc, "860500"), dec("-10001.25"));
    assert_eq!(doc.lines.iter().filter(|l| l.role == LineRole::Tax).count(), 2);
    assert_eq!(doc.tax_items.len(), 2);
    for (it, key) in doc.tax_items.iter().zip(["OUT-CGST", "OUT-SGST"]) {
        assert_eq!(it.key, key);
        assert_eq!(it.code, "S1");
        assert_eq!((it.base_doc, it.base_local), (dec("-10001.25"), dec("-10001.25")));
        assert_eq!((it.tax_doc, it.tax_local), (dec("-900.11"), dec("-900.11")));
        assert_eq!(it.rate, dec("9"));
        assert_eq!(it.kind, TaxKind::Output);
        assert_eq!(it.registration.as_deref(), Some("27AAACP1234A1Z5"));
        assert_eq!(it.tax_date, NOV15);
        assert_eq!(it.doc_kind, Some(GstDocKind::TaxInvoice));
    }
    // The customer total must match the calculated tax.
    let mut k2 = kernel();
    k2.config.tax.rounding_level = RoundingLevel::Document;
    let e = refuse(&mut k2, &sale("11801.49"));
    assert!(matches!(e, Rejection::Unbalanced { .. }), "{e:?}");
}

#[test]
fn tax_010_line_level_rounding_is_the_default() {
    let mut k = kernel();
    // 450.045 -> 450.05 and 450.0675 -> 450.07 per component: 900.12 each; customer 11,801.49.
    let doc = ok(&mut k, &sale("11801.49"));
    assert_eq!(on(&doc, "380900"), dec("-900.12"));
    assert_eq!(on(&doc, "381800"), dec("-900.12"));
    // One tax line per account (merged), one tax item per line and component.
    assert_eq!(doc.lines.iter().filter(|l| l.role == LineRole::Tax).count(), 2);
    let taxes: Vec<_> = doc.tax_items.iter().map(|t| (t.key.as_str(), t.base_doc, t.tax_doc)).collect();
    assert_eq!(
        taxes,
        vec![
            ("OUT-CGST", dec("-5000.50"), dec("-450.05")),
            ("OUT-SGST", dec("-5000.50"), dec("-450.05")),
            ("OUT-CGST", dec("-5000.75"), dec("-450.07")),
            ("OUT-SGST", dec("-5000.75"), dec("-450.07")),
        ]
    );
}

#[test]
fn tax_011_round_up_at_document_level() {
    let mut k = kernel();
    k.config.tax.rounding_level = RoundingLevel::Document;
    if let Some(c) = k.config.tax.codes.get_mut("S1") {
        for x in &mut c.components {
            x.rounding = TaxRounding::Up;
        }
    }
    let doc = ok(&mut k, &sale("11801.49"));
    assert_eq!(on(&doc, "380900"), dec("-900.12"));
    assert_eq!(on(&doc, "381800"), dec("-900.12"));
    // Rounding unit of one rupee, commercial: 900.1125 -> 900.
    let mut k = kernel();
    k.config.tax.rounding_level = RoundingLevel::Document;
    if let Some(c) = k.config.tax.codes.get_mut("S1") {
        for x in &mut c.components {
            x.unit = Some(dec("1"));
        }
    }
    let doc = ok(&mut k, &sale("11801.25"));
    assert_eq!(on(&doc, "380900"), dec("-900"));
}

#[test]
fn tax_170_input_code_on_revenue_account_refused() {
    let mut k = kernel();
    let r = jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("P2"))]);
    let e = tax_err(refuse(&mut k, &r));
    assert!(matches!(e, TaxRefusal::CodeNotAllowed { ref account, ref code, .. } if account == "860500" && code == "P2"), "{e:?}");
    // No code on a revenue account that needs one.
    let r = jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1000", None), ("860500", None, "-1000", None)]);
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::CodeRequired { account: s("860500") });
    // Posting without a code allowed: the company's non-taxable output code applies (TAX-171).
    k.config.tax.accounts.insert(s("860500"), AccountTax { category: TaxCategory::OutputOnly, code_optional: true });
    k.config.tax.default_output_code = Some(s("E0"));
    let doc = ok(&mut k, &r);
    assert_eq!(doc.tax_items.len(), 1);
    let it = &doc.tax_items[0];
    assert_eq!((it.code.as_str(), it.base_doc, it.tax_doc, it.supply), ("E0", dec("-1000"), dec("0"), Supply::Exempt));
}

#[test]
fn tax_174_manual_line_on_tax_account_refused() {
    let mut k = kernel();
    let r =
        jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1360", None), ("860500", None, "-1000", code_of("S2")), ("382700", None, "-180", None)]);
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::ManualLineOnTaxAccount(s("382700")));
}

#[test]
fn tax_007_manual_tax_checked_against_tolerance() {
    let mut k = kernel();
    k.config.tax.rounding_level = RoundingLevel::Document;
    let lines = [("180300", Some("C-1"), "11805.97", None), ("860500", None, "-5000.50", code_of("S1")), ("860500", None, "-5000.75", code_of("S1"))];
    // 905.00 against 900.11: 0.54 % > 0.5 % tolerance.
    let h = TaxHeader { manual: vec![ManualTax { code: s("S1"), key: Some(s("OUT-CGST")), amount: dec("905.00") }], ..Default::default() };
    let e = tax_err(refuse(&mut k, &tj("SI", NOV15, "INR", &lines, h)));
    assert_eq!(e, TaxRefusal::Deviation { code: s("S1"), calculated: dec("900.11"), entered: dec("905.00") });
    // 900.50 accepted: CGST 900.50, SGST 900.11, customer 11,801.86.
    let lines = [("180300", Some("C-1"), "11801.86", None), ("860500", None, "-5000.50", code_of("S1")), ("860500", None, "-5000.75", code_of("S1"))];
    let h = TaxHeader { manual: vec![ManualTax { code: s("S1"), key: Some(s("OUT-CGST")), amount: dec("900.50") }], ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &lines, h));
    assert_eq!(on(&doc, "380900"), dec("-900.50"));
    assert_eq!(on(&doc, "381800"), dec("-900.11"));
    assert!(doc.tax_items.iter().all(|t| t.manual));
}

#[test]
fn tax_008_gross_entry_extracts_base_and_tax() {
    let mut k = kernel();
    // Cash sale typed gross 11,800 with CGST 9 + SGST 9: base 10,000, 900 + 900.
    let h = TaxHeader { gross: true, partner: Some(s("C-1")), ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &[("111400", None, "11800", None), ("860500", None, "-11800", code_of("S1"))], h));
    assert_eq!(on(&doc, "860500"), dec("-10000"));
    assert_eq!(on(&doc, "380900"), dec("-900"));
    assert_eq!(on(&doc, "381800"), dec("-900"));
    // Odd gross: 1,000 / 1.18 = 847.457... base 847.46, tax 76.27 + 76.27; remainder stays on base.
    let h = TaxHeader { gross: true, partner: Some(s("C-1")), ..Default::default() };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &[("111400", None, "1000", None), ("860500", None, "-1000", code_of("S1"))], h));
    assert_eq!(on(&doc, "380900") + on(&doc, "381800") + on(&doc, "860500"), dec("-1000"));
    assert_eq!(on(&doc, "380900"), dec("-76.27"));
    assert_eq!(on(&doc, "860500"), dec("-847.46"));
}

#[test]
fn tax_009_tax_only_line_with_stated_base() {
    let mut k = kernel();
    // Import IGST paid to customs on assessable value + duty 1,00,000: tax 18,000.
    let doc =
        ok(&mut k, &jr("JE", NOV15, "INR", &[("235500", None, "18000", Some(LineTax::only("P2", dec("100000")))), ("111400", None, "-18000", None)]));
    assert_eq!(doc.tax_items.len(), 1);
    let it = &doc.tax_items[0];
    assert_eq!((it.base_local, it.tax_local, it.account.as_deref()), (dec("100000"), dec("18000"), Some("235500")));
    assert_eq!(doc.lines[0].role, LineRole::Tax);
    // A tax amount that is not the code's tax on the base is refused.
    let e = tax_err(refuse(
        &mut k,
        &jr("JE", NOV15, "INR", &[("235500", None, "18500", Some(LineTax::only("P2", dec("100000")))), ("111400", None, "-18500", None)]),
    ));
    assert!(matches!(e, TaxRefusal::Deviation { .. }), "{e:?}");
}

#[test]
fn tax_014_several_codes_and_exempt_base_in_one_document() {
    let mut k = kernel();
    let doc = ok(
        &mut k,
        &jr(
            "SI",
            NOV15,
            "INR",
            &[("180300", Some("C-1"), "1680", None), ("860500", None, "-1000", code_of("S1")), ("863000", None, "-500", code_of("E0"))],
        ),
    );
    assert_eq!(on(&doc, "380900"), dec("-90"));
    assert_eq!(on(&doc, "381800"), dec("-90"));
    // Exempt: tax item with base and zero tax, no tax line (TAX-015).
    let ex: Vec<_> = doc.tax_items.iter().filter(|t| t.code == "E0").collect();
    assert_eq!(ex.len(), 1);
    assert_eq!((ex[0].base_doc, ex[0].tax_doc, ex[0].account.clone()), (dec("-500"), dec("0"), None));
    assert_eq!(doc.lines.iter().filter(|l| l.role == LineRole::Tax).count(), 2);
}

#[test]
fn tax_004_rate_valid_by_tax_date() {
    let mut k = kernel();
    if let Some(c) = k.config.tax.codes.get_mut("S2") {
        c.components[0].rates.push((Date::new(2026, 12, 1), dec("12")));
    }
    k.config.tax.partners.insert(s("C-2"), PartnerTax { gstin: Some(s("29AABCC3333C1Z3")), state: Some(s("29")), ..Default::default() });
    let mut p = k.config.partners["C-1"].clone();
    p.name = s("Customer Bengaluru");
    k.config.partners.insert(s("C-2"), p);
    let a = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-2"), "1180", None), ("860500", None, "-1000", code_of("S2"))]));
    let b = ok(&mut k, &jr("SI", DEC5, "INR", &[("180300", Some("C-2"), "1120", None), ("860500", None, "-1000", code_of("S2"))]));
    assert_eq!(on(&a, "382700"), dec("-180"));
    assert_eq!(on(&b, "382700"), dec("-120"));
    // The rate is the one in force at the posting date: a November tax reporting date on a
    // December posting reports in November at the December rate (12 % of 1,000 = 120).
    let h = TaxHeader { tax_date: Some(NOV15), ..Default::default() };
    let c = ok(&mut k, &tj("SI", DEC5, "INR", &[("180300", Some("C-2"), "1120", None), ("860500", None, "-1000", code_of("S2"))], h));
    assert_eq!(c.tax_items[0].rate, dec("12"));
    assert_eq!(c.tax_items[0].tax_date, NOV15);
    // Closed tax period (TAX-113).
    k.config.tax.closed_through = Some(Date::new(2026, 11, 30));
    let h = TaxHeader { tax_date: Some(NOV15), ..Default::default() };
    let e = tax_err(refuse(&mut k, &tj("SI", DEC5, "INR", &[("180300", Some("C-2"), "1180", None), ("860500", None, "-1000", code_of("S2"))], h)));
    assert_eq!(e, TaxRefusal::PeriodClosed(NOV15));
}

#[test]
fn tax_110_foreign_currency_tax_in_three_currencies() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    // USD 1,000 at 83 with IGST 18: tax USD 180 = INR 14,940; group (USD) 180.
    let doc = ok(&mut k, &jr("SI", NOV15, "USD", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S2"))]));
    let it = &doc.tax_items[0];
    assert_eq!((it.tax_doc, it.tax_local, it.tax_group), (dec("-180"), dec("-14940"), dec("-180")));
    assert_eq!((it.base_doc, it.base_local, it.base_group), (dec("-1000"), dec("-83000"), dec("-1000")));
    assert_eq!(on_local(&doc, "382700"), dec("-14940"));
}

/// Issue 218 (TAX-012, TAX-110): the company-currency tax is the document tax translated at
/// the document rate, not the rate times the company-currency base.
#[test]
fn issue_218_tax_translated_at_document_rate() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    // USD 1,000.01 at a typed 83.3333 with IGST 18: tax USD 180.0018 -> 180.00.
    // Base INR 1,000.01 x 83.3333 = 83,334.133333 -> 83,334.13.
    // Translated tax 180.00 x 83.3333 = 14,999.994 -> 14,999.99; spread by the base
    // 180.00 x 83,334.13 / 1,000.01 = 14,999.9934 -> 14,999.99: within one rupee, so 14,999.99
    // (18 % of the INR base, 15,000.14, is no longer posted). Group (USD) 180.00.
    let mut j = journal("SI", NOV15, "USD", &[("180300", Some("C-1"), "1180.01", None), ("860500", None, "-1000.01", code_of("S2"))]);
    j.rate = Some(dec("83.3333"));
    let doc = ok(&mut k, &Request::Journal(j));
    let it = &doc.tax_items[0];
    assert_eq!((it.tax_doc, it.tax_local, it.tax_group), (dec("-180.00"), dec("-14999.99"), dec("-180.00")));
    assert_eq!((it.base_doc, it.base_local), (dec("-1000.01"), dec("-83334.13")));
    assert_eq!(on_local(&doc, "382700"), dec("-14999.99"));
}

/// Issue 218: the group-currency tax is the tax translated to group currency.
#[test]
fn issue_218_group_tax_translated() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    // INR 1,002.92 with IGST 18: tax 180.5256 -> 180.53. Group (USD at 1/83):
    // base 1,002.92 / 83 = 12.0834 -> 12.08; tax 180.53 / 83 = 2.17506 -> 2.18; spread
    // 180.53 x 12.08 / 1,002.92 = 2.17446 -> 2.17, within one unit, so 2.18
    // (18 % of the group base, 2.1744 -> 2.17, is no longer posted).
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1183.45", None), ("860500", None, "-1002.92", code_of("S2"))]));
    let it = &doc.tax_items[0];
    assert_eq!((it.tax_doc, it.tax_local, it.tax_group), (dec("-180.53"), dec("-180.53"), dec("-2.18")));
    assert_eq!(it.base_group, dec("-12.08"));
}

/// Issue 219 (TAX-004, TAX-113): the tax percentage is taken at the posting date, or at the
/// document date when the company sets it; the tax reporting date only picks the period.
#[test]
fn issue_219_rate_date_posting_or_document_date() {
    let mut k = kernel();
    if let Some(c) = k.config.tax.codes.get_mut("S2") {
        c.components[0].rates.push((Date::new(2026, 12, 1), dec("12")));
    }
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    let rows = |cust: &'static str| [("180300", Some("C-1"), cust, None), ("860500", None, "-1000", code_of("S2"))];
    // Posting 5 December, reporting date 15 November: 12 % of 1,000 = 120, reported in November.
    let h = TaxHeader { tax_date: Some(NOV15), ..Default::default() };
    let a = ok(&mut k, &tj("SI", DEC5, "INR", &rows("1120"), h));
    assert_eq!((a.tax_items[0].rate, a.tax_items[0].tax_doc, a.tax_items[0].tax_date), (dec("12"), dec("-120"), NOV15));
    assert_eq!(a.tax_data.as_ref().and_then(|t| t.rate_date), Some(DEC5));
    // Company setting: the document date. Invoice dated 20 November, posted 5 December:
    // 18 % of 1,000 = 180, reported at the posting date.
    k.config.tax.rate_date = TaxRateDate::DocumentDate;
    let nov20 = Date::new(2026, 11, 20);
    let h = TaxHeader { document_date: Some(nov20), ..Default::default() };
    let b = ok(&mut k, &tj("SI", DEC5, "INR", &rows("1180"), h));
    assert_eq!((b.tax_items[0].rate, b.tax_items[0].tax_doc, b.tax_items[0].tax_date), (dec("18"), dec("-180"), DEC5));
    // Without the document date the posting is refused.
    let e = tax_err(refuse(&mut k, &tj("SI", DEC5, "INR", &rows("1180"), TaxHeader::default())));
    assert_eq!(e, TaxRefusal::DataRequired("document date"));
}

#[test]
fn tax_130_reversal_mirrors_tax_items() {
    let mut k = kernel();
    let inv = ok(&mut k, &sale("11801.49"));
    let cn = ok(&mut k, &sample::reverse(NOV15, &inv.number));
    assert_eq!(cn.doc_type, "CN");
    assert_eq!(cn.tax_items.len(), inv.tax_items.len());
    for (a, b) in inv.tax_items.iter().zip(cn.tax_items.iter()) {
        assert_eq!((a.tax_doc, a.base_doc, &a.code, &a.key), (-b.tax_doc, -b.base_doc, &b.code, &b.key));
        assert_eq!(a.registration, b.registration);
    }
    assert_eq!(balance(&k, "380900"), dec("0"));
}

#[test]
fn tax_005_account_determination_by_key_and_code() {
    let mut k = kernel();
    // Key + code rule wins over the key rule: IGST of code S2 to a separate account.
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("383600"),
        credit_account: None,
        modifier: Some(s("OUT-IGST/S2")),
    });
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S2"))]));
    assert_eq!(on(&doc, "383600"), dec("-180"));
    assert_eq!(on(&doc, "382700"), dec("0"));
    assert_eq!(tax_account(&k.config, "OUT-IGST", "S2", true).ok(), Some(s("383600")));
    assert_eq!(tax_account(&k.config, "OUT-IGST", "S0", true).ok(), Some(s("382700")));
}

#[test]
fn tax_003_calculation_types_and_tax_on_tax() {
    let mut k = kernel();
    let mut cess = comp("OUT-CESS", "CESS", "400");
    cess.calc = Calc::PerUnit; // 400 per tonne
    let mut on_tax = comp("OUT-CESS2", "CESS", "1");
    on_tax.on_steps = vec![0];
    let mut fixed = comp("OUT-CESS3", "CESS", "25");
    fixed.calc = Calc::Fixed;
    k.config.tax.codes.insert(s("SX"), code("IGST 18 + cess per tonne", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18"), cess, on_tax, fixed]));
    for m in ["OUT-CESS", "OUT-CESS2", "OUT-CESS3"] {
        k.config.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s("382700"),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    let base = dec("-10000");
    let a = compute(&k.config, "SX", NOV15, base, Some(dec("-2.5")), 2).unwrap_or_default();
    let taxes: Vec<_> = a.iter().map(|x| (x.key.as_str(), x.tax)).collect();
    // IGST 1,800; 2.5 t x 400 = 1,000; 1 % of the IGST = 18; fixed 25 per line.
    assert_eq!(taxes, vec![("OUT-IGST", dec("-1800")), ("OUT-CESS", dec("-1000")), ("OUT-CESS2", dec("-18")), ("OUT-CESS3", dec("-25"))]);
    // Included: 1,180 gross -> base 1,000, tax 180.
    let (b, t) = extract(&k.config, "S2", NOV15, dec("1180"), None, 2).unwrap_or_default();
    assert_eq!((b, t.first().map(|x| x.tax)), (dec("1000"), Some(dec("180"))));
}

#[test]
fn tax_173_code_of_another_country_and_validity() {
    let mut k = kernel();
    let mut de = code("German VAT 19", TaxKind::Output, vec![comp("OUT-IGST", "", "19")]);
    de.country = Some(s("DE"));
    de.gst = false;
    k.config.tax.codes.insert(s("D1"), de);
    let r = jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1190", None), ("860500", None, "-1000", code_of("D1"))]);
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::ForeignCode { code: s("D1") });
    if let Some(c) = k.config.tax.codes.get_mut("S2") {
        c.valid_to = Some(Date::new(2026, 10, 31));
    }
    let r = jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S2"))]);
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::CodeNotValid { code: s("S2"), date: NOV15 });
    assert!(matches!(
        tax_err(refuse(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1", None), ("860500", None, "-1", code_of("ZZ"))]))),
        TaxRefusal::UnknownCode(_)
    ));
}

#[test]
fn tax_172_swapped_code_on_partner_document_warns() {
    let mut k = kernel();
    k.config.tax.accounts.insert(s("600500"), AccountTax { category: TaxCategory::Any, code_optional: false });
    let p = post(&k.config, &k.state, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("600500", None, "-1000", code_of("P2"))]))
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(p.messages.iter().any(|m| m.rule == "TAX172"), "{:?}", p.messages);
}

#[test]
fn tax_175_field_status_tax_code() {
    let mut k = kernel();
    k.config.tax.accounts.insert(s("600500"), AccountTax { category: TaxCategory::Fixed(s("P2")), code_optional: false });
    // Fixed code: the line takes it without typing.
    let doc = ok(&mut k, &jr("JE", NOV15, "INR", &[("600500", None, "1000", None), ("111400", None, "-1180", None)]));
    assert_eq!(on(&doc, "235500"), dec("180"));
    // Another code on a fixed-code account is refused.
    let e = tax_err(refuse(&mut k, &jr("JE", NOV15, "INR", &[("600500", None, "1000", code_of("P5")), ("111400", None, "-1050", None)])));
    assert!(matches!(e, TaxRefusal::CodeNotAllowed { .. }), "{e:?}");
    // Field status of the tax code per account group: required, hidden.
    let mut fs = std::collections::BTreeMap::new();
    fs.insert(LineField::TaxCode, FieldStatus::Required);
    k.config.field_status_groups.insert(s("TAXREQ"), fs);
    let mut fh = std::collections::BTreeMap::new();
    fh.insert(LineField::TaxCode, FieldStatus::Hidden);
    k.config.field_status_groups.insert(s("TAXHID"), fh);
    if let Some(a) = k.config.accounts.get_mut("510900") {
        a.field_status_group = Some(s("TAXREQ"));
    }
    let e = refuse(&mut k, &jr("JE", NOV15, "INR", &[("111400", None, "-1000", None), ("510900", None, "1000", None)]));
    assert_eq!(e, Rejection::FieldRequired { line: 2, field: LineField::TaxCode });
    if let Some(a) = k.config.accounts.get_mut("672400") {
        a.field_status_group = Some(s("TAXHID"));
    }
    let e = tax_err(refuse(&mut k, &jr("JE", NOV15, "INR", &[("111400", None, "-1180", None), ("672400", None, "1000", code_of("P2"))])));
    assert!(matches!(e, TaxRefusal::CodeNotAllowed { reason: "tax code hidden by field status", .. }), "{e:?}");
}

#[test]
fn issue_183_manual_tax_on_a_gross_entry_comes_off_the_base() {
    let mut k = kernel();
    // Cash sale typed gross 11,800 with CGST 9 + SGST 9; CGST entered 900.01 (calculated
    // 900.00, inside the 0.5 % tolerance): the base gives up the 0.01, the gross stays.
    let h = TaxHeader {
        gross: true,
        partner: Some(s("C-1")),
        manual: vec![ManualTax { code: s("S1"), key: Some(s("OUT-CGST")), amount: dec("900.01") }],
        ..Default::default()
    };
    let doc = ok(&mut k, &tj("SI", NOV15, "INR", &[("111400", None, "11800", None), ("860500", None, "-11800", code_of("S1"))], h));
    assert_eq!(on(&doc, "111400"), dec("11800"));
    assert_eq!(on(&doc, "860500"), dec("-9999.99"));
    assert_eq!(on(&doc, "380900"), dec("-900.01"));
    assert_eq!(on(&doc, "381800"), dec("-900"));
    assert_eq!(doc.lines.iter().map(|l| l.local).sum::<Decimal>(), dec("0"));
    let cgst = doc.tax_items.iter().find(|t| t.key == "OUT-CGST").map(|t| (t.base_doc.abs(), t.tax_doc.abs()));
    assert_eq!(cgst, Some((dec("9999.99"), dec("900.01"))));
}
