//! Statutory, part 2 of the GST returns: amendments of reported invoices, input credit
//! by origin with ISD credit and reversals, e-invoice item data, annual return
//! (the statutory spec STA-010, 012, 018, 032).

mod tax_common;
mod trade_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::amend::*;
use ledger_kernel::statutory::annual::*;
use ledger_kernel::statutory::einv::*;
use ledger_kernel::statutory::gst::*;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::trade::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;
use trade_common::*;

const MH: &str = "27AAACP1234A1Z5";

fn hsn(code: &str, h: &str) -> Option<LineTax> {
    Some(LineTax { hsn: Some(s(h)), ..LineTax::code(code) })
}

fn hsn_q(code: &str, h: &str, q: &str) -> Option<LineTax> {
    Some(LineTax { hsn: Some(s(h)), quantity: Some(dec(q)), ..LineTax::code(code) })
}

fn month(y: i32, m: u32, last: u32) -> Period {
    Period { registration: None, from: Date::new(y, m, 1), to: Date::new(y, m, last) }
}

fn file_return(k: &mut Kernel, date: Date, to: Date, label: &str) {
    let sel = ReturnSelection { to, period: s(label), ..Default::default() };
    ok(k, &taxreq(TaxRequest::Return(Box::new(TaxReturn { date, doc_type: s("TX"), selection: sel }))));
}

fn heads(taxable: &str, cgst: &str, sgst: &str) -> Heads {
    Heads { taxable: dec(taxable), cgst: dec(cgst), sgst: dec(sgst), ..Heads::default() }
}

/// STA-010: July invoices A (1,00,000 + CGST 9,000 + SGST 9,000) and B (10,000 + 900 + 900)
/// are reported in the July return. In August A is replaced by a revised invoice of 1,20,000
/// (+ 10,800 + 10,800) that names it, and B is cancelled. The August statement shows both
/// amendments against the reported values (differences +20,000 / +1,800 / +1,800 and
/// -10,000 / -900 / -900); the revised invoice is not in the B2B table; the August liability is
/// the net change +900 per head in statement and summary alike; a July invoice that was never
/// reported and is reversed in August is no amendment and is the only difference to the
/// output tax accounts as posted in August.
#[test]
fn sta_010_amendments_of_reported_invoices() {
    let mut k = kernel();
    let jul = Date::new(2026, 7, 1);
    let aug10 = Date::new(2026, 8, 10);
    let a = ok(&mut k, &jr("SI", jul, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let b = ok(&mut k, &jr("SI", jul, "INR", &[("180300", Some("C-1"), "11800", None), ("860500", None, "-10000", hsn("S1", "84399100"))]));
    file_return(&mut k, Date::new(2026, 8, 5), Date::new(2026, 7, 31), "2026-07");
    let late = ok(
        &mut k,
        &jr("SI", Date::new(2026, 7, 20), "INR", &[("180300", Some("C-1"), "5900", None), ("860500", None, "-5000", hsn("S1", "84399100"))]),
    );
    let h = TaxHeader { original: Some(a.number.clone()), doc_kind: Some(GstDocKind::TaxInvoice), ..Default::default() };
    let revised =
        ok(&mut k, &tj("SI", aug10, "INR", &[("180300", Some("C-1"), "141600", None), ("860500", None, "-120000", hsn("S1", "84399100"))], h));
    for n in [&a.number, &b.number, &late.number] {
        ok(&mut k, &ledger_kernel::sample::reverse(aug10, n));
    }
    let aug = month(2026, 8, 31);
    let rows = amendments(&k.config, &k.state, &aug);
    assert_eq!(rows.len(), 2);
    let ra = rows.iter().find(|r| r.original == a.number).unwrap_or_else(|| panic!("no amendment of A"));
    assert_eq!((ra.table, ra.original_date, ra.revised.clone()), (AmendedTable::B2b, jul, Some(revised.number.clone())));
    assert_eq!(ra.gstin, Some(s("27AABCC1111C1Z1")));
    assert_eq!(ra.reported, heads("100000", "9000", "9000"));
    assert_eq!(ra.revised_heads, heads("120000", "10800", "10800"));
    assert_eq!(ra.difference, heads("20000", "1800", "1800"));
    let rb = rows.iter().find(|r| r.original == b.number).unwrap_or_else(|| panic!("no amendment of B"));
    assert_eq!((rb.revised.clone(), rb.difference.clone()), (None, heads("-10000", "-900", "-900")));
    let o = outward(&k.config, &k.state, &aug);
    assert!(o.b2b.is_empty());
    assert_eq!(o.amendments, rows);
    // The August liability is the net change: +1,800 on A less 900 for the cancelled B.
    let l = o.liability();
    assert_eq!((l.cgst, l.sgst, l.igst), (dec("900"), dec("900"), Decimal::ZERO));
    let sm = summary(&k.config, &k.state, &aug);
    assert_eq!((sm.outward_taxable.taxable, sm.outward_taxable.cgst, sm.outward_taxable.sgst), (dec("10000"), dec("900"), dec("900")));
    // The output tax accounts as posted in August: revised 10,800 less the reversals of A
    // (9,000), B (900) and the late July invoice (450). The late invoice was posted in the
    // July books after the July return and never reported, so its reversal is no amendment:
    // the 450 is the reconciling item between the August return and the August ledger.
    let rec: Vec<(String, Decimal, Decimal, Decimal)> = reconcile(&k.config, &k.state, &aug);
    let of = |h: &str| rec.iter().find(|r| r.0 == h).map(|r| (r.1, r.2, r.3));
    assert_eq!(of("CGST"), Some((dec("900"), dec("900"), dec("450"))));
    assert_eq!(of("SGST"), Some((dec("900"), dec("900"), dec("450"))));
    assert_eq!(of("IGST"), Some((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)));
    // Nothing to amend in July itself.
    assert!(amendments(&k.config, &k.state, &month(2026, 7, 31)).is_empty());
}

/// STA-012: input credit by origin for the Maharashtra registration in November: other credit
/// IGST 1,800 (10,000 at 18 %), ISD credit CGST 540 + SGST 540 (60 % of 1,800 distributed by
/// the ISD registration), common credit reversed by apportionment IGST 450 (25 % exempt
/// turnover); net IGST 1,350. December: credit of a May invoice unpaid after 180 days
/// reversed, IGST 1,800, in "reversed, others".
#[test]
fn sta_012_isd_credit_and_reversals_in_the_summary() {
    let mut k = kernel();
    k.config.tax.registrations.insert(s("IS"), Registration { gstin: s("27AAACP1234A2Z4"), state: s("27"), isd: true });
    k.config.accounts.insert(s("239010"), Account::new("Input credit reversed (payable)", AccountKind::Gl, false));
    for (m, a) in [("ISD-CGST", "232010"), ("ISD-SGST", "235000"), ("ISD-IGST", "235500"), ("ITC-REV", "239010")] {
        k.config.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    let nov15 = Date::new(2026, 11, 15);
    let nov30 = Date::new(2026, 11, 30);
    ok(&mut k, &jr("PI", Date::new(2026, 5, 10), "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
    if let Some(c) = k.config.tax.codes.get_mut("P2") {
        c.common_credit = true;
    }
    let h = TaxHeader { business_place: Some(s("IS")), ..Default::default() };
    ok(&mut k, &tj("PI", nov15, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P1"))], h));
    ok(
        &mut k,
        &taxreq(TaxRequest::Isd(Box::new(IsdDistribution {
            date: nov30,
            doc_type: s("TX"),
            from: s("IS"),
            through: nov30,
            shares: vec![(s("MH"), dec("60")), (s("KA"), dec("40"))],
        }))),
    );
    ok(&mut k, &jr("SI", nov15, "INR", &[("180300", Some("C-1"), "88500", None), ("860500", None, "-75000", code_of("S1"))]));
    ok(&mut k, &jr("SI", nov15, "INR", &[("180300", Some("C-1"), "25000", None), ("863000", None, "-25000", code_of("E0"))]));
    ok(&mut k, &jr("PI", nov15, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
    ok(
        &mut k,
        &taxreq(TaxRequest::Apportion(Box::new(Apportion {
            date: nov30,
            doc_type: s("TX"),
            from: Date::new(2026, 11, 1),
            to: nov30,
            business_place: None,
            expense_account: s("510900"),
        }))),
    );
    let nov = Period { registration: Some(s(MH)), from: Date::new(2026, 11, 1), to: nov30 };
    let sm = summary(&k.config, &k.state, &nov);
    assert_eq!((sm.itc_other.taxable, sm.itc_other.igst), (dec("10000"), dec("1800")));
    assert_eq!((sm.itc_isd.cgst, sm.itc_isd.sgst, sm.itc_isd.igst), (dec("540"), dec("540"), Decimal::ZERO));
    assert_eq!(sm.itc_reversed_rules.igst, dec("450"));
    assert_eq!(sm.itc_reversed_other, Heads::default());
    let net = sm.net_itc();
    assert_eq!((net.igst, net.cgst, net.sgst), (dec("1350"), dec("540"), dec("540")));
    ok(&mut k, &taxreq(TaxRequest::Itc180(Box::new(ItcRun { date: Date::new(2026, 12, 5), doc_type: s("TX"), reclaim: false }))));
    let dec_p = Period { registration: Some(s(MH)), from: Date::new(2026, 12, 1), to: Date::new(2026, 12, 31) };
    let sd = summary(&k.config, &k.state, &dec_p);
    assert_eq!(sd.itc_reversed_other.igst, dec("1800"));
    assert_eq!(sd.net_itc().igst, dec("-1800"));
}

/// STA-032: with the item data checked, a goods item without quantity and an export of goods
/// without shipping bill are e-invoice gaps; quantity on the item and the shipping bill (port
/// INNSA1) close them.
#[test]
fn sta_032_e_invoice_quantity_and_export_details() {
    let mut k = Kernel::new(trade_cfg());
    let base = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    k.config.partners.insert(s("C-9"), base);
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
    k.config.statutory.einvoice = true;
    let jul = Date::new(2026, 7, 1);
    let no_qty = ok(&mut k, &jr("SI", jul, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn("S1", "84399100"))]));
    let with_qty =
        ok(&mut k, &jr("SI", jul, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", hsn_q("S1", "84399100", "2"))]));
    let lut = TaxHeader { lut: Some(s("AD2703260012345")), ..Default::default() };
    let export =
        ok(&mut k, &tj("SI", jul, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", hsn_q("S0", "84399100", "1"))], lut));
    let gaps = |k: &Kernel| -> Vec<(String, Vec<Gap>)> {
        einvoice_gaps(&k.config, &k.state, jul, Date::new(2026, 7, 31)).into_iter().map(|g| (g.document, g.gaps)).collect()
    };
    // Without the setting the item data are not checked (behaviour as before).
    assert!(gaps(&k).iter().all(|(_, g)| *g == vec![Gap::NoReference]));
    k.config.statutory.einvoice_item_data = true;
    let g = gaps(&k);
    let of = |n: &str| g.iter().find(|x| x.0 == n).map(|x| x.1.clone());
    assert_eq!(of(&no_qty.number), Some(vec![Gap::NoReference, Gap::Quantity]));
    assert_eq!(of(&with_qty.number), Some(vec![Gap::NoReference]));
    assert_eq!(of(&export.number), Some(vec![Gap::NoReference, Gap::ExportDetails]));
    ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-32", jul, vec![partner_item(&export, "180300")], "10000"))));
    let g = gaps(&k);
    assert_eq!(g.iter().find(|x| x.0 == export.number).map(|x| x.1.clone()), Some(vec![Gap::NoReference]));
}

/// STA-018: fiscal year 2026: a taxable sale of 1,00,000 (+ CGST 9,000 + SGST 9,000), an
/// exempt sale of 25,000 and an export of USD 1,000 (83,000) booked without a tax code. The
/// year in the summary layout shows taxable 1,00,000 and nil / exempt 25,000; turnover in the
/// returns 1,25,000 against 2,08,000 in the books; the export document is the 83,000
/// difference.
#[test]
fn sta_018_annual_return_and_turnover_reconciliation() {
    let mut k = Kernel::new(trade_cfg());
    // The next fiscal year is open for the April sale that must stay out of the return.
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    ok(&mut k, &jr("SI", Date::new(2026, 7, 1), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    ok(&mut k, &jr("SI", Date::new(2026, 8, 1), "INR", &[("180300", Some("C-1"), "25000", None), ("863000", None, "-25000", code_of("E0"))]));
    let export = export_invoice(&mut k, Date::new(2026, 9, 1), "1000");
    // Next year's sale stays out.
    ok(&mut k, &jr("SI", Date::new(2027, 4, 1), "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    let accounts: std::collections::BTreeSet<String> = [s("860500"), s("863000"), s("864000")].into_iter().collect();
    let a = annual_return(&k.config, &k.state, None, Date::new(2026, 4, 1), &accounts);
    assert_eq!(a.year.outward_taxable, heads("100000", "9000", "9000"));
    assert_eq!(a.year.outward_nil.taxable, dec("25000"));
    assert_eq!((a.return_turnover, a.books_turnover, a.difference), (dec("125000"), dec("208000"), dec("83000")));
    assert_eq!(a.unreconciled, vec![(export.number.clone(), dec("83000"), Decimal::ZERO)]);
}
