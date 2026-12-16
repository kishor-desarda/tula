//! Statutory S1-S3: outward statement tables, summary return, their reconciliation
//! with the ledger, supplier statement matching, input-credit reconciliation, interest,
//! e-invoice and e-way bill gaps (the statutory spec).

mod tax_common;
mod trade_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::einv::*;
use ledger_kernel::statutory::gst::*;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::{EInvoice, EInvoiceAction};
use ledger_kernel::trade::*;
use ledger_kernel::*;
use tax_common::*;
use trade_common::*;
use rust_decimal::Decimal;

const JUL1: Date = Date::new(2026, 7, 1);
const JUL5: Date = Date::new(2026, 7, 5);
const JUL31: Date = Date::new(2026, 7, 31);

fn gl_kernel() -> Kernel {
    let mut c = trade_cfg();
    let mut p = c.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    p.name = s("Retail buyer, Karnataka");
    c.partners.insert(s("C-2"), p);
    c.tax.partners.insert(s("C-2"), PartnerTax { state: Some(s("29")), class: PartnerClass::Unregistered, ..Default::default() });
    Kernel::new(c)
}

fn hsn(code: &str, h: &str) -> Option<LineTax> {
    Some(LineTax { hsn: Some(s(h)), ..LineTax::code(code) })
}

fn period() -> Period {
    Period { registration: None, from: JUL1, to: JUL31 }
}

#[test]
fn sta_001_outward_tables_summary_and_ledger_agree() {
    let mut k = gl_kernel();
    // B2B intra-state, B2C large inter-state, B2C small inter-state.
    let b2b = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", hsn("S1", "84399100"))]));
    let large = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-2"), "177000", None), ("860500", None, "-150000", hsn("S2", "84399100"))]));
    ok(&mut k, &jr("SI", JUL5, "INR", &[("180300", Some("C-2"), "11800", None), ("860500", None, "-10000", hsn("S2", "84399100"))]));
    let o = outward(&k.config, &k.state, &period());
    assert_eq!(o.b2b.len(), 1);
    assert_eq!(o.b2b[0].document, b2b.number);
    let t = o.b2b[0].total();
    assert_eq!((t.taxable, t.cgst, t.sgst), (dec("1000"), dec("90"), dec("90")));
    assert_eq!(o.b2cl.len(), 1);
    assert_eq!((o.b2cl[0].document.clone(), o.b2cl[0].value), (large.number.clone(), dec("177000")));
    assert_eq!(o.b2cs.len(), 1);
    assert_eq!((o.b2cs[0].place_of_supply.clone(), o.b2cs[0].heads.taxable, o.b2cs[0].heads.igst), (Some(s("29")), dec("10000"), dec("1800")));
    assert_eq!(o.hsn.len(), 1);
    assert_eq!((o.hsn[0].hsn.clone(), o.hsn[0].heads.taxable), (s("843991"), dec("161000")));
    let l = o.liability();
    assert_eq!((l.igst, l.cgst, l.sgst), (dec("28800"), dec("90"), dec("90")));
    let sm = summary(&k.config, &k.state, &period());
    assert_eq!((sm.outward_taxable.taxable, sm.outward_taxable.igst), (dec("161000"), dec("28800")));
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
    // Document summary: one legal series, three invoices; a reversal counts as cancelled.
    ok(&mut k, &ledger_kernel::sample::reverse(JUL5, &large.number));
    let o = outward(&k.config, &k.state, &period());
    assert!(o.b2cl.is_empty());
    let rv = o.documents.iter().find(|r| r.series == "SI").unwrap_or_else(|| panic!("no RV series"));
    assert_eq!((rv.total, rv.cancelled), (3, 1));
}

#[test]
fn sta_011_import_igst_in_summary_and_matching() {
    let mut k = gl_kernel();
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-1001", JUL1, vec![boe_item()]))));
    let mut j = journal("PI", JUL5, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P1"))]);
    j.reference = Some(s("SS/0042"));
    let pi = ok(&mut k, &Request::Journal(j));
    let sm = summary(&k.config, &k.state, &period());
    assert_eq!((sm.itc_import_goods.taxable, sm.itc_import_goods.igst), (dec("1129370"), dec("203287")));
    assert_eq!((sm.itc_other.cgst, sm.itc_other.sgst), (dec("900"), dec("900")));
    // Supplier statement: the invoice under another spelling of its number, the bill of
    // entry from customs data, and an invoice not in the books.
    let gstin = s("27AABCV2222V1Z2");
    let heads =
        |taxable: &str, igst: &str, c: &str| Heads { taxable: dec(taxable), igst: dec(igst), cgst: dec(c), sgst: dec(c), cess: Decimal::ZERO };
    let lines = vec![
        StatementLine { gstin: gstin.clone(), number: s("ss-42"), date: JUL5, bill_of_entry: false, heads: heads("10000", "0", "900") },
        StatementLine { gstin: String::new(), number: s("BE-1001"), date: JUL1, bill_of_entry: true, heads: heads("1129370", "203287", "0") },
        StatementLine { gstin, number: s("SS/0050"), date: JUL5, bill_of_entry: false, heads: heads("500", "0", "45") },
    ];
    let rows = match_statement(&k.config, &k.state, &period(), &lines, Decimal::ONE);
    let status = |n: &str| rows.iter().find(|r| r.number == n).map(|r| r.status);
    assert_eq!(status("ss-42"), Some(MatchStatus::Matched));
    assert_eq!(rows.iter().find(|r| r.number == "ss-42").and_then(|r| r.document.clone()), Some(pi.number.clone()));
    assert_eq!(status("BE-1001"), Some(MatchStatus::Matched));
    assert_eq!(status("SS/0050"), Some(MatchStatus::StatementOnly));
    assert_eq!(normalise("inv/001"), normalise("INV-1"));
    // Input credit: every head agrees with the input tax accounts.
    for r in itc_reconciliation(&k.config, &k.state, JUL31) {
        assert!(r.agrees(), "{r:?}");
    }
    let igst = itc_reconciliation(&k.config, &k.state, JUL31).into_iter().find(|r| r.head == "IGST").unwrap_or_else(|| panic!("no IGST"));
    assert_eq!(igst.taken, dec("203287"));
}

#[test]
fn sta_019_interest_on_late_payment() {
    // 18 % a year on 1,00,000 paid 10 days late = 493.15 -> 493.
    assert_eq!(interest(dec("100000"), Date::new(2026, 8, 20), Date::new(2026, 8, 30), dec("18")), dec("493"));
    assert_eq!(interest(dec("100000"), Date::new(2026, 8, 20), Date::new(2026, 8, 20), dec("18")), Decimal::ZERO);
}

#[test]
fn sta_031_e_invoice_and_e_way_gaps() {
    let mut k = gl_kernel();
    k.config.statutory.einvoice = true;
    k.config.statutory.einvoice_30_days = true;
    let a = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let b = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", hsn("S1", "99"))]));
    // B2C invoices need no reference.
    ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-2"), "11800", None), ("860500", None, "-10000", hsn("S2", "84399100"))]));
    let late = Stamp { date: Date::new(2026, 8, 5), minute: 600 };
    ok(
        &mut k,
        &taxreq(TaxRequest::EInvoice(Box::new(EInvoice {
            date: Date::new(2026, 8, 5),
            doc_type: s("TX"),
            document: a.number.clone(),
            action: EInvoiceAction::Register { irn: s("irn-a"), ack: late },
        }))),
    );
    let gaps = einvoice_gaps(&k.config, &k.state, JUL1, JUL31);
    assert_eq!(gaps.len(), 2);
    let of = |n: &str| gaps.iter().find(|g| g.document == n).map(|g| g.gaps.clone());
    assert_eq!(of(&a.number), Some(vec![Gap::LateReference { days: 35 }]));
    assert_eq!(of(&b.number), Some(vec![Gap::NoReference, Gap::Hsn]));
    // E-way bill: the goods invoice over 50,000 needs one; then it expires.
    let eg = eway_gaps(&k.config, &k.state, JUL1, JUL31, JUL1);
    assert_eq!(eg.iter().map(|g| (g.document.clone(), g.gaps.clone())).collect::<Vec<_>>(), vec![(a.number.clone(), vec![Gap::NoEwayBill])]);
    let e = EwayBill {
        doc_type: s("EW"),
        date: JUL1,
        number: s("EWB-9"),
        document: a.number.clone(),
        generated: Stamp { date: JUL1, minute: 60 },
        distance_km: 150,
        vehicle: None,
        over_dimensional: false,
        value: dec("118000"),
    };
    ok(&mut k, &treq(TradeRequest::EwayBill(e)));
    assert!(eway_gaps(&k.config, &k.state, JUL1, JUL31, Date::new(2026, 7, 2)).is_empty());
    let expired = eway_gaps(&k.config, &k.state, JUL1, JUL31, JUL5);
    assert_eq!(expired[0].gaps, vec![Gap::EwayExpired { valid_until: Date::new(2026, 7, 2) }]);
}

/// Overseas buyer C-9; SEZ unit C-5 (Maharashtra GSTIN); code SR: export with IGST paid,
/// refund receivable on the plain account 205200 (TAX-054).
fn export_kernel() -> Kernel {
    let mut k = gl_kernel();
    let base = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    for (no, name) in [("C-9", "Overseas buyer"), ("C-5", "SEZ unit")] {
        let mut p = base.clone();
        p.name = s(name);
        k.config.partners.insert(s(no), p);
    }
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    k.config
        .tax
        .partners
        .insert(s("C-5"), PartnerTax { gstin: Some(s("27AABCS5555S1Z5")), state: Some(s("27")), class: PartnerClass::Sez, ..Default::default() });
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("205200"),
        credit_account: None,
        modifier: Some(s("REF-IGST")),
    });
    let mut refund = comp("REF-IGST", "IGST", "18");
    refund.negative = true;
    k.config.tax.codes.insert(
        s("SR"),
        TaxCode { supply: Supply::ZeroRated, ..code("Export with IGST paid", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18"), refund]) },
    );
    k
}

fn lut() -> TaxHeader {
    TaxHeader { lut: Some(s("AD2703260012345")), ..Default::default() }
}

#[test]
fn sta_003_004_exports_and_sez_with_and_without_payment() {
    let mut k = export_kernel();
    // Export under LUT and export with IGST, USD 10,000 each at 83 = 8,30,000.
    let a = ok(&mut k, &tj("SI", JUL1, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", hsn("S0", "84399100"))], lut()));
    let b = ok(&mut k, &jr("SI", JUL5, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", hsn("SR", "84399100"))]));
    // Supply to the SEZ unit under LUT, 5,00,000.
    let c = ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-5"), "500000", None), ("864500", None, "-500000", hsn("S0", "84399100"))], lut()));
    // Supply to the SEZ unit with IGST paid (inter-state by law), 1,00,000 + 18,000.
    let e = ok(&mut k, &jr("SI", JUL5, "INR", &[("180300", Some("C-5"), "118000", None), ("864500", None, "-100000", hsn("S2", "84399100"))]));
    let mut sa = sb("SB-1", JUL1, vec![partner_item(&a, "180300")], "10000");
    sa.port = s("INNSA1");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sa)));
    let mut sbb = sb("SB-2", JUL5, vec![partner_item(&b, "180300")], "10000");
    sbb.igst_refund = dec("149400");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sbb)));
    let o = outward(&k.config, &k.state, &period());
    assert_eq!(o.exports.len(), 2);
    let row = |n: &str| o.exports.iter().find(|r| r.document == n).cloned().unwrap_or_else(|| panic!("no row {n}"));
    let (ra, rb) = (row(&a.number), row(&b.number));
    assert_eq!((ra.with_payment, ra.total().taxable, ra.total().igst), (false, dec("830000"), Decimal::ZERO));
    assert_eq!(ra.shipping_bill, Some((s("SB-1"), JUL1, s("INNSA1"))));
    assert_eq!((rb.with_payment, rb.total().taxable, rb.total().igst), (true, dec("830000"), dec("149400")));
    assert_eq!(rb.shipping_bill.as_ref().map(|x| x.0.clone()), Some(s("SB-2")));
    let sez: Vec<(String, bool, Decimal, Decimal)> =
        o.sez.iter().map(|r| (r.document.clone(), r.with_payment, r.total().taxable, r.total().igst)).collect();
    assert_eq!(sez, vec![(c.number.clone(), false, dec("500000"), Decimal::ZERO), (e.number.clone(), true, dec("100000"), dec("18000"))]);
    assert!(o.b2b.is_empty());
    // Summary return 3.1(b): zero-rated 22,60,000 with IGST 1,67,400; all three agree.
    let sm = summary(&k.config, &k.state, &period());
    assert_eq!((sm.outward_zero.taxable, sm.outward_zero.igst), (dec("2260000"), dec("167400")));
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
}

#[test]
fn sta_005_006_credit_notes_and_exempt_supplies() {
    let mut k = gl_kernel();
    // B2B invoice and a credit note against it; B2C large inter-state invoice and its note.
    let inv = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    let cn = ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-1"), "-11800", None), ("860500", None, "10000", hsn("S1", "84399100"))], h));
    let big = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-2"), "177000", None), ("860500", None, "-150000", hsn("S2", "84399100"))]));
    let h = TaxHeader { original: Some(big.number.clone()), ..Default::default() };
    let cn2 = ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-2"), "-5900", None), ("860500", None, "5000", hsn("S2", "84399100"))], h));
    // Exempt intra-state sale to the registered C-1: 5,000.
    ok(&mut k, &jr("SI", JUL5, "INR", &[("180300", Some("C-1"), "5000", None), ("863000", None, "-5000", hsn("E0", "84399100"))]));
    let o = outward(&k.config, &k.state, &period());
    assert_eq!(o.cdnr.len(), 1);
    let r = &o.cdnr[0];
    assert_eq!((r.document.clone(), r.original.clone(), r.value), (cn.number.clone(), Some(inv.number.clone()), dec("11800")));
    let t = r.total();
    assert_eq!((t.taxable, t.cgst, t.sgst), (dec("-10000"), dec("-900"), dec("-900")));
    assert_eq!(o.cdnur.len(), 1);
    assert_eq!((o.cdnur[0].document.clone(), o.cdnur[0].total().taxable, o.cdnur[0].total().igst), (cn2.number.clone(), dec("-5000"), dec("-900")));
    assert_eq!(o.nil, vec![NilRow { inter_state: false, registered: true, nil: Decimal::ZERO, exempt: dec("5000"), non_gst: Decimal::ZERO }]);
    let sm = summary(&k.config, &k.state, &period());
    assert_eq!(sm.outward_nil.taxable, dec("5000"));
    // Liability: IGST 27,000 - 900; CGST and SGST 9,000 - 900 each.
    let l = o.liability();
    assert_eq!((l.igst, l.cgst, l.sgst), (dec("26100"), dec("8100"), dec("8100")));
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
}

#[test]
fn sta_007_advances_received_and_adjusted() {
    let mut k = gl_kernel();
    // Advance 1,18,000 from the Karnataka buyer with IGST 18,000; final invoice 2,36,000.
    let h = TaxHeader { down_payment: true, ..Default::default() };
    let adv = ok(&mut k, &tj("CR", JUL1, "INR", &[("111400", None, "118000", None), ("180300", Some("C-2"), "-118000", code_of("S2"))], h));
    let h = TaxHeader { advances: vec![adv.number.clone()], ..Default::default() };
    ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-2"), "236000", None), ("860500", None, "-200000", hsn("S2", "84399100"))], h));
    let o = outward(&k.config, &k.state, &period());
    let row = |taxable: &str, igst: &str| SummaryRow {
        place_of_supply: Some(s("29")),
        rate: dec("18"),
        heads: Heads { taxable: dec(taxable), igst: dec(igst), ..Heads::default() },
    };
    assert_eq!(o.advances, vec![row("100000", "18000")]);
    assert_eq!(o.advances_adjusted, vec![row("100000", "18000")]);
    assert_eq!(o.b2cl.len(), 1);
    // Liability 18,000 on the advance + 36,000 on the invoice - 18,000 adjusted = 36,000.
    assert_eq!(o.liability().igst, dec("36000"));
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
}

#[test]
fn sta_012_input_credit_by_origin() {
    let mut k = gl_kernel();
    let mut v = k.config.partners.get("V-1").cloned().unwrap_or_else(|| panic!("no V-1"));
    v.name = s("Overseas consultant");
    k.config.partners.insert(s("V-9"), v);
    k.config.tax.partners.insert(s("V-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    // Import of services under reverse charge: 1,000 USD at 83 = 83,000, IGST 5 % = 4,150.
    ok(&mut k, &jr("PI", JUL1, "USD", &[("220900", Some("V-9"), "-1000", None), ("607500", None, "1000", code_of("R5"))]));
    // Domestic purchase with credit 900 + 900, and one with blocked credit (not deductible).
    ok(&mut k, &jr("PI", JUL1, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P1"))]));
    ok(&mut k, &jr("PI", JUL5, "INR", &[("220900", Some("V-1"), "-5900", None), ("600500", None, "5000", code_of("PN"))]));
    let sm = summary(&k.config, &k.state, &period());
    assert_eq!((sm.itc_import_services.taxable, sm.itc_import_services.igst), (dec("83000"), dec("4150")));
    assert_eq!(sm.inward_reverse_charge.igst, dec("4150"));
    assert_eq!((sm.itc_other.cgst, sm.itc_other.sgst), (dec("900"), dec("900")));
    assert_eq!((sm.itc_ineligible.taxable, sm.itc_ineligible.igst), (dec("5000"), dec("900")));
    assert!(sm.itc_import_goods.tax().is_zero() && sm.itc_reverse_charge.tax().is_zero());
    let net = sm.net_itc();
    assert_eq!((net.igst, net.cgst, net.sgst), (dec("4150"), dec("900"), dec("900")));
}

#[test]
fn sta_015_amount_differs_probable_and_books_only() {
    let mut k = gl_kernel();
    let post = |k: &mut Kernel, reference: &str, gross: &str, net: &str| {
        let neg = format!("-{gross}");
        let mut j = journal("PI", JUL5, "INR", &[("220900", Some("V-1"), &neg, None), ("600500", None, net, code_of("P1"))]);
        j.reference = Some(s(reference));
        ok(k, &Request::Journal(j))
    };
    let a = post(&mut k, "INV/001", "118000", "100000");
    let b = post(&mut k, "INV/002", "11800", "10000");
    let c = post(&mut k, "INV/003", "5900", "5000");
    let gstin = s("27AABCV2222V1Z2");
    let heads = |taxable: &str, c: &str| Heads { taxable: dec(taxable), cgst: dec(c), sgst: dec(c), ..Heads::default() };
    let lines = vec![
        // Same invoice, tax 8,950 per head instead of 9,000: amount differs by 50.
        StatementLine { gstin: gstin.clone(), number: s("INV-1"), date: JUL5, bill_of_entry: false, heads: heads("100000", "8950") },
        // Supplier typed another number, amounts agree: probable.
        StatementLine { gstin: gstin.clone(), number: s("2026/77"), date: JUL5, bill_of_entry: false, heads: heads("10000", "900") },
    ];
    let rows = match_statement(&k.config, &k.state, &period(), &lines, Decimal::ONE);
    let of = |doc: &str| rows.iter().find(|r| r.document.as_deref() == Some(doc)).map(|r| r.status);
    assert_eq!(of(&a.number), Some(MatchStatus::AmountDiffers));
    assert_eq!(of(&b.number), Some(MatchStatus::Probable));
    // Not in the statement: books only (credit to be held back).
    assert_eq!(of(&c.number), Some(MatchStatus::BooksOnly));
    // Within a tolerance of 50 per head the first one matches.
    let rows = match_statement(&k.config, &k.state, &period(), &lines, dec("50"));
    assert_eq!(rows.iter().find(|r| r.document.as_deref() == Some(a.number.as_str())).map(|r| r.status), Some(MatchStatus::Matched));
}

/// STA-008: the HSN summary split into supplies to registered recipients and to others. B2B
/// to C-1 1,000 (CGST 90, SGST 90); B2C large 1,50,000 and B2C small 10,000 to the unregistered
/// C-2 (IGST 27,000 + 1,800); the combined summary keeps all 1,61,000.
#[test]
fn sta_008_hsn_summary_split_b2b_and_b2c() {
    let mut k = gl_kernel();
    ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", hsn("S1", "84399100"))]));
    ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-2"), "177000", None), ("860500", None, "-150000", hsn("S2", "84399100"))]));
    ok(&mut k, &jr("SI", JUL5, "INR", &[("180300", Some("C-2"), "11800", None), ("860500", None, "-10000", hsn("S2", "84399100"))]));
    let o = outward(&k.config, &k.state, &period());
    let row = |r: &HsnRow| (r.hsn.clone(), r.heads.taxable, r.heads.igst, r.heads.cgst, r.heads.sgst);
    assert_eq!(o.hsn_b2b.iter().map(row).collect::<Vec<_>>(), vec![(s("843991"), dec("1000"), Decimal::ZERO, dec("90"), dec("90"))]);
    assert_eq!(o.hsn_b2c.iter().map(row).collect::<Vec<_>>(), vec![(s("843991"), dec("160000"), dec("28800"), Decimal::ZERO, Decimal::ZERO)]);
    assert_eq!(o.hsn.iter().map(row).collect::<Vec<_>>(), vec![(s("843991"), dec("161000"), dec("28800"), dec("90"), dec("90"))]);
}

/// STA-004: a supply to the registered C-1 (an export-oriented unit) of 1,00,000 + CGST / SGST
/// 18,000 covered by a shipping bill with destination "deemed export" leaves the B2B table for
/// the deemed-exports table; a supply without it stays B2B. Both count as registered in the
/// HSN split.
#[test]
fn sta_004_deemed_exports_table() {
    let mut k = gl_kernel();
    let a = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let b = ok(&mut k, &jr("SI", JUL5, "INR", &[("180300", Some("C-1"), "11800", None), ("860500", None, "-10000", hsn("S1", "84399100"))]));
    let mut x = sb("ARE3-0001", JUL1, vec![partner_item(&a, "180300")], "111400");
    x.currency = s("INR");
    x.rate = None;
    x.destination = Destination::DeemedExport;
    ok(&mut k, &treq(TradeRequest::ShippingBill(x)));
    let o = outward(&k.config, &k.state, &period());
    let rows = |v: &[InvoiceRow]| v.iter().map(|r| (r.document.clone(), r.total().taxable, r.total().cgst, r.total().sgst)).collect::<Vec<_>>();
    assert_eq!(rows(&o.deemed), vec![(a.number.clone(), dec("100000"), dec("9000"), dec("9000"))]);
    assert_eq!(rows(&o.b2b), vec![(b.number.clone(), dec("10000"), dec("900"), dec("900"))]);
    assert_eq!(o.hsn_b2b.iter().map(|r| r.heads.taxable).sum::<Decimal>(), dec("110000"));
    assert!(o.hsn_b2c.is_empty());
}

/// STA-019 (late fee): return due 20 August filed 9 September, 20 days: 50 a day = 1,000, CGST
/// 500 / SGST 500; a nil return 20 a day = 400; 60 days late with the turnover cap of 2,000:
/// 2,000; filed on time: nothing.
#[test]
fn sta_019_late_fee() {
    let due = Date::new(2026, 8, 20);
    assert_eq!(late_fee(due, Date::new(2026, 9, 9), false, None), (dec("500"), dec("500")));
    assert_eq!(late_fee(due, Date::new(2026, 9, 9), true, None), (dec("200"), dec("200")));
    assert_eq!(late_fee(due, Date::new(2026, 10, 19), false, Some(dec("2000"))), (dec("1000"), dec("1000")));
    assert_eq!(late_fee(due, due, false, None), (Decimal::ZERO, Decimal::ZERO));
}

/// The deemed-export supply of 1,00,000 + CGST 9,000 + SGST 9,000 is in the statement's
/// liability: statement, summary return and ledger agree (9,000 each).
#[test]
fn issue_188_deemed_exports_in_the_statement_liability() {
    let mut k = gl_kernel();
    let a = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let mut x = sb("ARE3-0002", JUL1, vec![partner_item(&a, "180300")], "111400");
    x.currency = s("INR");
    x.rate = None;
    x.destination = Destination::DeemedExport;
    ok(&mut k, &treq(TradeRequest::ShippingBill(x)));
    let o = outward(&k.config, &k.state, &period());
    assert_eq!(o.deemed.len(), 1);
    let l = o.liability();
    assert_eq!((l.taxable, l.cgst, l.sgst), (dec("100000"), dec("9000"), dec("9000")));
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
}

/// Intra-state sale of 5,000 + 18 % to an unregistered customer and a credit note of 1,000 on
/// it: the note is netted in the B2CS row (place 27, rate 18): 4,000, CGST 360, SGST 360; the
/// unregistered-notes table stays empty. A note on a large inter-state invoice stays there
/// (sta_005_006).
#[test]
fn issue_189_note_to_small_b2c_supply_netted_in_b2cs() {
    let mut k = gl_kernel();
    let mut p = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    p.name = s("Retail buyer, Maharashtra");
    k.config.partners.insert(s("C-3"), p);
    k.config.tax.partners.insert(s("C-3"), PartnerTax { state: Some(s("27")), class: PartnerClass::Unregistered, ..Default::default() });
    let inv = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-3"), "5900", None), ("860500", None, "-5000", hsn("S1", "84399100"))]));
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    let note = Some(LineTax { hsn: Some(s("84399100")), ..LineTax::default() });
    ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-3"), "-1180", None), ("860500", None, "1000", note)], h));
    let o = outward(&k.config, &k.state, &period());
    assert!(o.cdnur.is_empty());
    let rows: Vec<_> = o.b2cs.iter().map(|r| (r.place_of_supply.clone(), r.rate, r.heads.taxable, r.heads.cgst, r.heads.sgst)).collect();
    assert_eq!(rows, vec![(Some(s("27")), dec("18"), dec("4000"), dec("360"), dec("360"))]);
    for (head, statement, summ, ledger) in reconcile(&k.config, &k.state, &period()) {
        assert_eq!((statement, summ), (ledger, ledger), "{head}");
    }
}

/// Rule 138(1): an e-way bill is required where the consignment value exceeds 50,000. A goods
/// invoice of exactly 50,000 has no gap, one of 60,000 has; a credit note of 60,000 on it moves
/// no goods and has none.
#[test]
fn issue_190_eway_bill_only_above_the_limit() {
    let mut k = gl_kernel();
    ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "50000", None), ("863000", None, "-50000", hsn("E0", "84399100"))]));
    let big = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "60000", None), ("863000", None, "-60000", hsn("E0", "84399100"))]));
    let h = TaxHeader { original: Some(big.number.clone()), ..Default::default() };
    let note = Some(LineTax { hsn: Some(s("84399100")), ..LineTax::default() });
    ok(&mut k, &tj("SI", JUL5, "INR", &[("180300", Some("C-1"), "-60000", None), ("863000", None, "60000", note)], h));
    let eg = eway_gaps(&k.config, &k.state, JUL1, JUL31, JUL5);
    assert_eq!(eg.iter().map(|g| (g.document.clone(), g.gaps.clone())).collect::<Vec<_>>(), vec![(big.number.clone(), vec![Gap::NoEwayBill])]);
}
