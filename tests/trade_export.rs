//! Trade T3: shipping bills, export incentives (accrual, receipt, recovery, scrips),
//! realisation of export proceeds, e-way bills (the trade spec, the statutory spec).

mod tax_common;
mod trade_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::trade::export::eway_days;
use ledger_kernel::trade::report::*;
use ledger_kernel::trade::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;
use trade_common::*;

const JUL1: Date = Date::new(2026, 7, 1);
const AUG1: Date = Date::new(2026, 8, 1);
const SEP1: Date = Date::new(2026, 9, 1);
const OCT1: Date = Date::new(2026, 10, 1);

fn accrued_sb(k: &mut Kernel) -> (Document, Document) {
    let inv = export_invoice(k, JUL1, "12000");
    let mut b = sb("SB-1", JUL1, vec![partner_item(&inv, "180300")], "12000");
    b.drawback_pct = Some(dec("1.5"));
    b.remission_pct = Some(dec("0.9"));
    b.remission_cap = Some(dec("8000"));
    let d = ok(k, &treq(TradeRequest::ShippingBill(b)));
    (inv, d)
}

fn receipt(kind: IncentiveKind, amount: &str, account: &str, partial: bool) -> Request {
    treq(TradeRequest::IncentiveReceipt(IncentiveReceipt {
        doc_type: s("IR"),
        date: AUG1,
        shipping_bill: s("SB-1"),
        kind,
        amount: dec(amount),
        account: s(account),
        partial,
    }))
}

#[test]
fn trd_056_incentives_accrued_at_export() {
    let mut k = trade_kernel();
    let (_, d) = accrued_sb(&mut k);
    // FOB 12,000 USD at 84 = 10,08,000: drawback 1.5 % = 15,120; remission 0.9 % = 9,072
    // capped at 8,000.
    assert_eq!(local_lines(&d), ll(&[("204400", "15120"), ("886000", "-15120"), ("204800", "8000"), ("882400", "-8000")]));
    assert!(d.lines.iter().all(|l| l.assignment.as_deref() == Some("SB-1")));
    let rows = exports(&k.state);
    assert_eq!(rows[0].fob_local, dec("1008000"));
    assert_eq!(rows[0].incentives.get(&IncentiveKind::Drawback), Some(&(dec("15120"), Decimal::ZERO, dec("15120"))));
}

#[test]
fn trd_058_receipt_clears_claim_difference_to_income() {
    let mut k = trade_kernel();
    let (_, sbd) = accrued_sb(&mut k);
    // Drawback received short by 120: the claim is cleared, the difference reduces income.
    let r = ok(&mut k, &receipt(IncentiveKind::Drawback, "15000", "111400", false));
    assert_eq!(local_lines(&r), ll(&[("111400", "15000"), ("204400", "-15120"), ("886000", "120")]));
    assert!(trade_err(refuse(&mut k, &receipt(IncentiveKind::Drawback, "10", "111400", false))).contains("nothing outstanding"));
    // Remission in two parts, credited as a scrip.
    let p1 = ok(&mut k, &receipt(IncentiveKind::Remission, "5000", "205600", true));
    assert_eq!(local_lines(&p1), ll(&[("205600", "5000"), ("204800", "-5000")]));
    assert!(trade_err(refuse(&mut k, &receipt(IncentiveKind::Remission, "3500", "205600", true))).contains("exceeds"));
    ok(&mut k, &receipt(IncentiveKind::Remission, "3000", "205600", false));
    assert_eq!(balance(&k, "204800"), Decimal::ZERO);
    assert_eq!(balance(&k, "205600"), dec("8000"));
    // Scrip sold at 96 %.
    let sale =
        treq(TradeRequest::ScripSale(ScripSale { doc_type: s("IR"), date: SEP1, face: dec("8000"), proceeds: dec("7680"), bank: s("111400") }));
    let sd = ok(&mut k, &sale);
    assert_eq!(local_lines(&sd), ll(&[("111400", "7680"), ("884800", "320"), ("205600", "-8000")]));
    // The shipping bill cannot be reversed once incentives were received.
    assert!(matches!(refuse(&mut k, &ledger_kernel::sample::reverse(SEP1, &sbd.number)), Rejection::ReversalBlocked { .. }));
}

#[test]
fn trd_060_recovery_cancels_claim_then_repays() {
    let mut k = trade_kernel();
    accrued_sb(&mut k);
    ok(&mut k, &receipt(IncentiveKind::Drawback, "10000", "111400", true));
    // 15,120 recovered: 5,120 still claimed is cancelled, 10,000 is paid back.
    let rec = treq(TradeRequest::IncentiveRecovery(IncentiveRecovery {
        doc_type: s("IR"),
        date: SEP1,
        shipping_bill: s("SB-1"),
        kind: IncentiveKind::Drawback,
        amount: dec("15120"),
        account: s("111400"),
        partner: None,
    }));
    let d = ok(&mut k, &rec);
    assert_eq!(local_lines(&d), ll(&[("886000", "15120"), ("204400", "-5120"), ("111400", "-10000")]));
    assert_eq!(balance(&k, "886000"), Decimal::ZERO);
    assert!(trade_err(refuse(&mut k, &rec)).contains("exceeds"));
}

#[test]
fn trd_057_incentives_on_receipt_option() {
    let mut k = trade_kernel();
    k.config.trade.incentives_on_receipt = true;
    let (_, d) = accrued_sb(&mut k);
    assert!(d.lines.is_empty(), "recorded only");
    let r = ok(&mut k, &receipt(IncentiveKind::Drawback, "15000", "111400", false));
    assert_eq!(local_lines(&r), ll(&[("111400", "15000"), ("886000", "-15000")]));
}

#[test]
fn trd_062_realisation_of_export_proceeds() {
    let mut k = trade_kernel();
    let (inv, _) = accrued_sb(&mut k);
    let rows = realisation(&k.config, &k.state, OCT1);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].due, Some(Date::new(2027, 4, 1)));
    assert_eq!(rows[0].status, Realisation::Outstanding);
    let late = realisation(&k.config, &k.state, Date::new(2027, 4, 2));
    assert_eq!(late[0].status, Realisation::Overdue);
    // Paid in full.
    ok(&mut k, &Request::Clearing(clearing(SEP1, "USD", "180300", "C-1", vec![partner_item(&inv, "180300")], "12000", ClearingMode::Full)));
    let paid = realisation(&k.config, &k.state, OCT1);
    assert_eq!((paid[0].status, paid[0].realised_on), (Realisation::Realised, Some(SEP1)));
}

#[test]
fn sta_035_eway_bill_validity_and_cancellation() {
    assert_eq!((eway_days(1, false), eway_days(200, false), eway_days(201, false), eway_days(45, true)), (1, 1, 2, 3));
    let mut k = trade_kernel();
    let inv = export_invoice(&mut k, JUL1, "12000");
    let gen = Stamp { date: JUL1, minute: 600 };
    let e = EwayBill {
        doc_type: s("EW"),
        date: JUL1,
        number: s("EWB-1"),
        document: inv.number.clone(),
        generated: gen,
        distance_km: 450,
        vehicle: Some(s("MH12AB1234")),
        over_dimensional: false,
        value: dec("996000"),
    };
    let d = ok(&mut k, &treq(TradeRequest::EwayBill(e.clone())));
    let Some(TradeRecord::Eway(r)) = d.trade.as_deref() else { panic!("no record") };
    assert_eq!(r.valid_until, Date::new(2026, 7, 4));
    // A second active bill for the same document is refused.
    let mut e2 = e.clone();
    e2.number = s("EWB-2");
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::EwayBill(e2.clone())))).contains("active"));
    // Cancellation after 24 hours is refused; within it allowed, then a new bill.
    let late = EwayCancel { doc_type: s("EW"), date: AUG1, number: s("EWB-1"), at: Stamp { date: Date::new(2026, 7, 2), minute: 601 } };
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::EwayCancel(late)))).contains("24 hours"));
    let c = EwayCancel { doc_type: s("EW"), date: JUL1, number: s("EWB-1"), at: Stamp { date: Date::new(2026, 7, 2), minute: 600 } };
    ok(&mut k, &treq(TradeRequest::EwayCancel(c)));
    ok(&mut k, &treq(TradeRequest::EwayBill(e2)));
}

/// Overseas customer C-9 and code SR: export with IGST paid, the refund receivable posted by
/// the invoice to the trade refund account 205200 (TAX-054).
fn igst_export(k: &mut Kernel) {
    let mut p = k.config.partners["C-1"].clone();
    p.name = s("Overseas buyer");
    k.config.partners.insert(s("C-9"), p);
    k.config.tax.partners.insert(s("C-9"), PartnerTax { country: Some(s("US")), class: PartnerClass::Overseas, ..Default::default() });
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
}

fn igst_invoice(k: &mut Kernel) -> Document {
    ok(k, &jr("SI", JUL1, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", code_of("SR"))]))
}

fn igst_sb(number: &str, inv: &Document) -> Request {
    let mut b = sb(number, JUL1, vec![partner_item(inv, "180300")], "10000");
    b.igst_refund = dec("149400");
    treq(TradeRequest::ShippingBill(b))
}

fn refund(sbn: &str, amount: &str, partial: bool) -> Request {
    treq(TradeRequest::IncentiveReceipt(IncentiveReceipt {
        doc_type: s("IR"),
        date: AUG1,
        shipping_bill: s(sbn),
        kind: IncentiveKind::IgstRefund,
        amount: dec(amount),
        account: s("111400"),
        partial,
    }))
}

#[test]
fn trd_052_053_export_with_igst_paid_and_refund() {
    let mut k = trade_kernel();
    igst_export(&mut k);
    let inv = igst_invoice(&mut k);
    // USD 10,000 at the ledger rate 83: IGST 18 % = 1,49,400 payable and receivable as refund.
    assert_eq!(on_local(&inv, "382700"), dec("-149400"));
    assert_eq!(on_local(&inv, "205200"), dec("149400"));
    // The shipping bill records the refund claim; nothing is posted twice.
    let d = ok(&mut k, &igst_sb("SB-R1", &inv));
    assert!(d.lines.is_empty());
    let Some(TradeRecord::ShippingBill(r)) = d.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.fob_local, r.igst_refund), (dec("840000"), dec("149400")));
    // Refund paid in two parts, the second 400 short: the claim is cleared, the shortfall
    // goes to refund differences.
    let p1 = ok(&mut k, &refund("SB-R1", "100000", true));
    assert_eq!(local_lines(&p1), ll(&[("111400", "100000"), ("205200", "-100000")]));
    let p2 = ok(&mut k, &refund("SB-R1", "49000", false));
    assert_eq!(local_lines(&p2), ll(&[("111400", "49000"), ("205200", "-49400"), ("883600", "400")]));
    assert_eq!(balance(&k, "205200"), Decimal::ZERO);
    let rows = exports(&k.state);
    assert_eq!(rows[0].incentives.get(&IncentiveKind::IgstRefund), Some(&(dec("149400"), dec("149000"), Decimal::ZERO)));
    assert!(trade_err(refuse(&mut k, &refund("SB-R1", "1", false))).contains("nothing outstanding"));
}

#[test]
fn trd_053_igst_refund_rejected() {
    let mut k = trade_kernel();
    igst_export(&mut k);
    let inv = igst_invoice(&mut k);
    ok(&mut k, &igst_sb("SB-R2", &inv));
    // Refund rejected: the receivable is written off to refund differences.
    let rec = treq(TradeRequest::IncentiveRecovery(IncentiveRecovery {
        doc_type: s("IR"),
        date: SEP1,
        shipping_bill: s("SB-R2"),
        kind: IncentiveKind::IgstRefund,
        amount: dec("149400"),
        account: s("111400"),
        partner: None,
    }));
    let d = ok(&mut k, &rec);
    assert_eq!(local_lines(&d), ll(&[("883600", "149400"), ("205200", "-149400")]));
    assert_eq!(balance(&k, "205200"), Decimal::ZERO);
    assert!(trade_err(refuse(&mut k, &rec)).contains("exceeds"));
}

#[test]
fn trd_051_export_under_lut_shipping_bill() {
    let mut k = trade_kernel();
    igst_export(&mut k);
    let h = TaxHeader { lut: Some(s("AD2703260012345")), ..Default::default() };
    let inv = ok(&mut k, &tj("SI", JUL1, "USD", &[("180300", Some("C-9"), "10000", None), ("864500", None, "-10000", code_of("S0"))], h));
    assert_eq!(inv.lines.iter().filter(|l| l.role == LineRole::Tax).count(), 0);
    let d = ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-U1", JUL1, vec![partner_item(&inv, "180300")], "10000"))));
    assert!(d.lines.is_empty());
    // No refund claimed under LUT: nothing outstanding.
    assert!(trade_err(refuse(&mut k, &refund("SB-U1", "1", false))).contains("nothing outstanding"));
}

#[test]
fn trd_066_067_068_services_sez_and_deemed_exports() {
    let mut k = trade_kernel();
    // Export of services: the invoice is the evidence; realisation is tracked from it.
    let svc = export_invoice(&mut k, JUL1, "5000");
    let mut a = sb("INV-S1", JUL1, vec![partner_item(&svc, "180300")], "5000");
    a.destination = Destination::Services;
    a.port = String::new();
    ok(&mut k, &treq(TradeRequest::ShippingBill(a)));
    // Supply to an SEZ unit invoiced in rupees: recorded, no realisation tracking.
    let sez = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "420000", None), ("864000", None, "-420000", None)]));
    let mut b = sb("BOX-1", JUL1, vec![partner_item(&sez, "180300")], "420000");
    b.destination = Destination::Sez;
    b.currency = s("INR");
    b.rate = None;
    ok(&mut k, &treq(TradeRequest::ShippingBill(b)));
    // Deemed export to a licence holder with deemed-export drawback 2 % of 4,20,000 = 8,400.
    let de = ok(&mut k, &jr("SI", JUL1, "INR", &[("180300", Some("C-1"), "420000", None), ("864000", None, "-420000", None)]));
    let mut c = sb("DE-1", JUL1, vec![partner_item(&de, "180300")], "420000");
    c.destination = Destination::DeemedExport;
    c.currency = s("INR");
    c.rate = None;
    c.drawback_pct = Some(dec("2"));
    let dd = ok(&mut k, &treq(TradeRequest::ShippingBill(c)));
    assert_eq!(local_lines(&dd), ll(&[("204400", "8400"), ("886000", "-8400")]));
    let rows = exports(&k.state);
    let dest: Vec<(String, Destination, Decimal)> = rows.iter().map(|r| (r.shipping_bill.clone(), r.destination, r.fob_local)).collect();
    assert_eq!(
        dest,
        vec![
            (s("BOX-1"), Destination::Sez, dec("420000")),
            (s("DE-1"), Destination::DeemedExport, dec("420000")),
            (s("INV-S1"), Destination::Services, dec("420000"))
        ]
    );
    let real = realisation(&k.config, &k.state, OCT1);
    assert_eq!(real.iter().map(|r| r.shipping_bill.clone()).collect::<Vec<_>>(), vec![s("INV-S1")]);
}

#[test]
fn trd_070_shipping_bill_reversal_before_receipt() {
    let mut k = trade_kernel();
    let (_, d) = accrued_sb(&mut k);
    ok(&mut k, &ledger_kernel::sample::reverse(AUG1, &d.number));
    for acc in ["204400", "204800", "886000", "882400"] {
        assert_eq!(balance(&k, acc), Decimal::ZERO, "{acc}");
    }
    assert!(exports(&k.state).is_empty());
    assert!(trade_err(refuse(&mut k, &receipt(IncentiveKind::Drawback, "15000", "111400", false))).contains("not found"));
}

#[test]
fn trd_062_realisation_partly_and_late() {
    let mut k = trade_kernel();
    // Realisation period shortened to two months (setting, T-D3): due 1 September.
    k.config.trade.realisation_months = Some(2);
    let (inv, _) = accrued_sb(&mut k);
    assert_eq!(realisation(&k.config, &k.state, AUG1)[0].due, Some(SEP1));
    // 5,000 received on account of the invoice: partly realised.
    ok(&mut k, &Request::Clearing(clearing(SEP1, "USD", "180300", "C-1", vec![partner_item(&inv, "180300")], "5000", ClearingMode::Partial)));
    let rows = realisation(&k.config, &k.state, SEP1);
    assert_eq!((rows[0].status, rows[0].open), (Realisation::PartlyRealised, dec("7000")));
    // Still open after the due date: overdue; the rest received on 1 October: realised late.
    assert_eq!(realisation(&k.config, &k.state, Date::new(2026, 9, 2))[0].status, Realisation::Overdue);
    let late = OCT1;
    let open: Vec<ItemRef> = k
        .state
        .open
        .iter()
        .filter(|i| k.state.documents.get(&i.document).is_some_and(|d| d.lines.iter().any(|l| l.no == i.line && l.account == "180300")))
        .cloned()
        .collect();
    ok(&mut k, &Request::Clearing(clearing(late, "USD", "180300", "C-1", open, "7000", ClearingMode::Full)));
    let rows = realisation(&k.config, &k.state, late);
    assert_eq!((rows[0].status, rows[0].realised_on), (Realisation::RealisedLate, Some(late)));
}

#[test]
fn trd_055_incentives_on_fob_not_invoice_value() {
    let mut k = trade_kernel();
    // CIF invoice USD 12,500 (freight and insurance 500 included); FOB on the shipping bill
    // 12,000 at 84 = 10,08,000: drawback 1.5 % = 15,120 on FOB only.
    let inv = export_invoice(&mut k, JUL1, "12500");
    let mut b = sb("SB-F1", JUL1, vec![partner_item(&inv, "180300")], "12000");
    b.drawback_pct = Some(dec("1.5"));
    let d = ok(&mut k, &treq(TradeRequest::ShippingBill(b)));
    assert_eq!(local_lines(&d), ll(&[("204400", "15120"), ("886000", "-15120")]));
    // The realisation row follows the invoice amount, not the FOB.
    assert_eq!(realisation(&k.config, &k.state, OCT1)[0].amount, dec("12500"));
}

#[test]
fn trd_075_audit_detects_a_record_that_disagrees_with_its_lines() {
    let mut k = trade_kernel();
    let (_, d) = accrued_sb(&mut k);
    assert!(ledger_kernel::check::audit(&k.config, &k.state).is_ok());
    let Some(doc) = k.state.documents.get_mut(&d.number) else { panic!("no document") };
    if let Some(TradeRecord::ShippingBill(r)) = doc.trade.as_deref_mut() {
        r.drawback += Decimal::ONE;
    }
    // The document hash already gives the change away; the trade check names the record.
    assert!(ledger_kernel::check::audit(&k.config, &k.state).is_err());
    let e = ledger_kernel::trade::audit(&k.config, &k.state).err().unwrap_or_default();
    assert!(e.contains("incentive lines"), "{e}");
}

#[test]
fn trd_064_export_advance_not_shipped_in_time() {
    use ledger_kernel::items::{SpecialClass, SpecialLedger};
    let mut k = trade_kernel();
    k.config.accounts.insert(s("181500"), Account::new("Advances from customers", AccountKind::Customer, false));
    k.config.apar.special_ledger.push(SpecialLedger {
        kind: AccountKind::Customer,
        indicator: s("A"),
        description: String::new(),
        class: SpecialClass::DownPayment,
        accounts: [(s("180300"), s("181500"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    // Advance of USD 3,000 received on 1 July (special-ledger down payment).
    let mut j = journal("CR", JUL1, "USD", &[("111400", None, "3000", None), ("180300", Some("C-1"), "-3000", None)]);
    if let Some(l) = j.lines.get_mut(1) {
        l.special = Some(s("A"));
    }
    let adv = ok(&mut k, &Request::Journal(j));
    // Received before 1 October 2026: shipment due within three years (regulations as amended
    // from 14 November 2025; the earlier test asserted the old one year): nothing to report
    // until 1 July 2029.
    assert!(export_advances(&k.config, &k.state, Date::new(2029, 7, 1)).is_empty());
    let late = export_advances(&k.config, &k.state, Date::new(2029, 7, 2));
    assert_eq!(late, vec![(partner_item(&adv, "181500"), Some(s("C-1")), dec("3000"), JUL1, Date::new(2029, 7, 1))]);
    // Advances in rupees are not foreign-exchange advances.
    let mut j = journal("CR", JUL1, "INR", &[("111400", None, "5000", None), ("180300", Some("C-1"), "-5000", None)]);
    if let Some(l) = j.lines.get_mut(1) {
        l.special = Some(s("A"));
    }
    ok(&mut k, &Request::Journal(j));
    assert_eq!(export_advances(&k.config, &k.state, Date::new(2029, 7, 2)).len(), 1);
}

fn reexport_sb(k: &mut Kernel, number: &str, sb_date: Date, share: &str, used: bool, pct: Option<&str>) -> Result<Document, Rejection> {
    let inv = export_invoice(k, OCT1, "5000");
    let mut b = sb(number, OCT1, vec![partner_item(&inv, "180300")], "5000");
    b.sb_date = sb_date;
    b.reexport = Some(ReExportClaim { bill: s("BE-3001"), share_pct: dec(share), used, drawback_pct: pct.map(dec) });
    k.execute(&treq(TradeRequest::ShippingBill(b)))
}

/// TRD-024: imported goods re-exported with drawback of the duty paid on their import
/// (Customs Act s. 74). Bill of entry BE-3001 of 1 July 2026 paid cost duty 1,11,920 (basic
/// duty 1,01,745 + surcharge 10,175; the IGST was taken as input credit and is not refunded).
/// * 40 % of the goods leave unused: 1,11,920 x 40 % x 98 % = 43,872.64 -> 43,873, accrued
///   Dr drawback receivable / Cr drawback income, then received.
/// * 50 % leave after use at the notified rate 85 %: 1,11,920 x 50 % x 85 % = 47,566.
/// * Another 20 % would pass 100 % of the bill: refused; used goods without a rate, a share
///   of 0, goods leaving more than 24 months after the bill and a warehousing bill (no duty
///   paid) are refused too.
#[test]
fn trd_024_reexport_drawback_of_import_duty() {
    let mut k = trade_kernel();
    ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-3001", JUL1, vec![boe_item()]))));
    let a = reexport_sb(&mut k, "SB-3001", OCT1, "40", false, None).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(local_lines(&a), ll(&[("204400", "43873"), ("886000", "-43873")]));
    let Some(TradeRecord::ShippingBill(r)) = a.trade.as_deref() else { panic!("no record") };
    assert_eq!((r.reexport, r.reexport_of.clone(), r.drawback), (dec("43873"), Some((s("BE-3001"), dec("40"))), Decimal::ZERO));
    let b = reexport_sb(&mut k, "SB-3002", OCT1, "50", true, Some("85")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(local_lines(&b), ll(&[("204400", "47566"), ("886000", "-47566")]));
    let e = |r: Result<Document, Rejection>| trade_err(r.err().unwrap_or_else(|| panic!("must be refused")));
    assert!(e(reexport_sb(&mut k, "SB-3003", OCT1, "20", false, None)).contains("more than the goods"));
    assert!(e(reexport_sb(&mut k, "SB-3004", OCT1, "5", true, None)).contains("used goods"));
    assert!(e(reexport_sb(&mut k, "SB-3005", OCT1, "0", false, None)).contains("share"));
    assert!(e(reexport_sb(&mut k, "SB-3006", Date::new(2028, 7, 2), "5", false, None)).contains("24 months"));
    // Received in full: the claim is cleared.
    let rcv = ok(
        &mut k,
        &treq(TradeRequest::IncentiveReceipt(IncentiveReceipt {
            doc_type: s("IR"),
            date: Date::new(2026, 11, 2),
            shipping_bill: s("SB-3001"),
            kind: IncentiveKind::ReExport,
            amount: dec("43873"),
            account: s("111400"),
            partial: false,
        })),
    );
    assert_eq!(local_lines(&rcv), ll(&[("111400", "43873"), ("204400", "-43873")]));
    let reg = register(&k.state);
    let rec = |n: &str| reg.sbs.get(n).map(|x| x.2.clone()).unwrap_or_else(|| panic!("{n}"));
    assert_eq!(outstanding(&reg, &rec("SB-3001"), IncentiveKind::ReExport), Decimal::ZERO);
    assert_eq!(outstanding(&reg, &rec("SB-3002"), IncentiveKind::ReExport), dec("47566"));
    // A warehousing bill paid no duty.
    let mut w = boe("BE-3002", JUL1, vec![boe_item()]);
    w.kind = BoeKind::Warehousing;
    ok(&mut k, &treq(TradeRequest::BillOfEntry(w)));
    let inv = export_invoice(&mut k, OCT1, "100");
    let mut x = sb("SB-3007", OCT1, vec![partner_item(&inv, "180300")], "100");
    x.reexport = Some(ReExportClaim { bill: s("BE-3002"), share_pct: dec("10"), used: false, drawback_pct: None });
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::ShippingBill(x)))).contains("warehousing"));
}

#[test]
fn issue_226_realisation_dated_by_regime() {
    use ledger_kernel::trade::fema;
    // The regulations in force when the period starts.
    assert_eq!(fema::realisation_months(Date::new(2025, 11, 13), false), 9);
    assert_eq!(fema::realisation_months(Date::new(2025, 11, 14), false), 15);
    assert_eq!(fema::realisation_months(Date::new(2026, 6, 4), true), 15);
    assert_eq!(fema::realisation_months(Date::new(2026, 6, 5), false), 9);
    assert_eq!(fema::realisation_months(Date::new(2026, 9, 30), true), 9);
    assert_eq!((fema::realisation_months(OCT1, false), fema::realisation_months(OCT1, true)), (9, 12));
    assert_eq!(fema::export_advance_months(Date::new(2025, 11, 13)), Some(12));
    assert_eq!(fema::export_advance_months(Date::new(2025, 11, 14)), Some(36));
    assert_eq!(fema::export_advance_months(OCT1), None);

    let mut k = trade_kernel();
    // Goods shipped 15 January 2026 (fifteen months): due 15 April 2027.
    let a = export_invoice(&mut k, JUL1, "1000");
    let mut s1 = sb("SB-R1", JUL1, vec![partner_item(&a, "180300")], "1000");
    s1.sb_date = Date::new(2026, 1, 15);
    ok(&mut k, &treq(TradeRequest::ShippingBill(s1)));
    // Goods shipped 15 October 2026 in dollars: nine months, due 15 July 2027.
    let oct15 = Date::new(2026, 10, 15);
    let b = export_invoice(&mut k, oct15, "2000");
    ok(&mut k, &treq(TradeRequest::ShippingBill(sb("SB-R2", oct15, vec![partner_item(&b, "180300")], "2000"))));
    // Goods shipped 15 October 2026 invoiced in rupees (1,68,000): twelve months, due 15
    // October 2027.
    let c = ok(&mut k, &jr("SI", oct15, "INR", &[("180300", Some("C-1"), "168000", None), ("864000", None, "-168000", None)]));
    let mut s3 = sb("SB-R3", oct15, vec![partner_item(&c, "180300")], "168000");
    s3.currency = s("INR");
    s3.rate = None;
    ok(&mut k, &treq(TradeRequest::ShippingBill(s3)));
    // Services invoiced 10 October 2026, declared 20 October: due from the invoice, 10 July 2027.
    let oct10 = Date::new(2026, 10, 10);
    let svc = export_invoice(&mut k, oct10, "500");
    let mut s4 = sb("SB-R4", Date::new(2026, 10, 20), vec![partner_item(&svc, "180300")], "500");
    s4.destination = Destination::Services;
    ok(&mut k, &treq(TradeRequest::ShippingBill(s4)));
    let rows = realisation(&k.config, &k.state, Date::new(2026, 12, 1));
    let due: Vec<(String, Option<Date>, Decimal)> = rows.iter().map(|r| (r.shipping_bill.clone(), r.due, r.amount)).collect();
    assert_eq!(
        due,
        vec![
            (s("SB-R1"), Some(Date::new(2027, 4, 15)), dec("1000")),
            (s("SB-R2"), Some(Date::new(2027, 7, 15)), dec("2000")),
            (s("SB-R3"), Some(Date::new(2027, 10, 15)), dec("168000")),
            (s("SB-R4"), Some(Date::new(2027, 7, 10)), dec("500")),
        ]
    );
    // The setting still replaces the regulations for every date.
    k.config.trade.realisation_months = Some(6);
    assert_eq!(realisation(&k.config, &k.state, Date::new(2026, 12, 1))[2].due, Some(Date::new(2027, 4, 15)));
}

#[test]
fn issue_226_export_advance_after_1_october_2026_has_no_period() {
    use ledger_kernel::items::{SpecialClass, SpecialLedger};
    let mut k = trade_kernel();
    k.config.accounts.insert(s("181500"), Account::new("Advances from customers", AccountKind::Customer, false));
    k.config.apar.special_ledger.push(SpecialLedger {
        kind: AccountKind::Customer,
        indicator: s("A"),
        description: String::new(),
        class: SpecialClass::DownPayment,
        accounts: [(s("180300"), s("181500"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    let oct15 = Date::new(2026, 10, 15);
    let mut j = journal("CR", oct15, "USD", &[("111400", None, "3000", None), ("180300", Some("C-1"), "-3000", None)]);
    if let Some(l) = j.lines.get_mut(1) {
        l.special = Some(s("A"));
    }
    let adv = ok(&mut k, &Request::Journal(j));
    assert!(export_advances(&k.config, &k.state, Date::new(2036, 1, 1)).is_empty());
    // A period set by the company applies: one year, due 15 October 2027.
    k.config.trade.advance_months = Some(12);
    assert_eq!(
        export_advances(&k.config, &k.state, Date::new(2027, 10, 16)),
        vec![(partner_item(&adv, "181500"), Some(s("C-1")), dec("3000"), oct15, Date::new(2027, 10, 15))]
    );
}

/// Issue 144: a bill of entry whose goods were re-exported with drawback cannot be reversed.
/// BE-3001 paid cost duty 1,11,920; SB-R re-exports all of it unused: 98 % = 1,09,681.60
/// -> 1,09,682 accrued. Reversing BE-3001 is blocked; once the shipping bill is reversed the
/// bill of entry can be reversed.
#[test]
fn issue_144_bill_of_entry_with_reexport_drawback_not_reversible() {
    let mut k = trade_kernel();
    let be = ok(&mut k, &treq(TradeRequest::BillOfEntry(boe("BE-3001", JUL1, vec![boe_item()]))));
    let r = reexport_sb(&mut k, "SB-R", OCT1, "100", false, None).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(local_lines(&r), ll(&[("204400", "109682"), ("886000", "-109682")]));
    let e = refuse(&mut k, &ledger_kernel::sample::reverse(OCT1, &be.number));
    assert!(matches!(e, Rejection::ReversalBlocked { reason, .. } if reason.contains("re-exported")), "{e:?}");
    ok(&mut k, &ledger_kernel::sample::reverse(OCT1, &r.number));
    ok(&mut k, &ledger_kernel::sample::reverse(OCT1, &be.number));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// Issue 146: a negative incentive cap is refused (FOB 12,000 USD at 84 = 10,08,000, drawback
/// 2 % = 20,160 capped at -500 would credit the receivable).
#[test]
fn issue_146_negative_incentive_cap_refused() {
    let mut k = trade_kernel();
    let inv = export_invoice(&mut k, JUL1, "12000");
    let mut b = sb("SB-N1", JUL1, vec![partner_item(&inv, "180300")], "12000");
    b.drawback_pct = Some(dec("2"));
    b.drawback_cap = Some(dec("-500"));
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::ShippingBill(b.clone())))).contains("negative"));
    b.drawback_cap = None;
    b.remission_pct = Some(dec("1"));
    b.remission_cap = Some(dec("-1"));
    assert!(trade_err(refuse(&mut k, &treq(TradeRequest::ShippingBill(b)))).contains("negative"));
}
