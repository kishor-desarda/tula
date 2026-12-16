//! Tax P4: cash discount and tax, payment differences and charges with tax, taxed
//! down payments, deferred tax, 180-day and GSTR-2B input credit rules, rate change on advances
//! (the tax spec, TAX-040, 041, 071..077, 080..085, 100..103).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

const NOV15: Date = Date::new(2026, 11, 15);
const NOV20: Date = Date::new(2026, 11, 20);
const DEC5: Date = Date::new(2026, 12, 5);

fn igst_customer(k: &mut Kernel) {
    k.config.tax.partners.insert(s("C-1"), PartnerTax { gstin: Some(s("29AABCC1111C1Z1")), state: Some(s("29")), ..Default::default() });
}

/// Invoice 1,00,000 + IGST 18 % = 1,18,000 on terms 2 % within 10 days.
fn discounted_invoice(k: &mut Kernel) -> Document {
    igst_customer(k);
    if let Some(p) = k.config.partners.get_mut("C-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    ok(k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S2"))]))
}

#[test]
fn tax_073_tax_adjustment_on_cash_discount() {
    let mut k = kernel();
    k.config.tax.discount_tax_adjustment = true;
    let inv = discounted_invoice(&mut k);
    // Discount 2 % of 1,18,000 = 2,360: 2,000 net discount + 360 output tax correction.
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "115640", ClearingMode::Full)));
    assert_eq!(on(&p, "564900"), dec("2000"));
    assert_eq!(on(&p, "382700"), dec("360"));
    assert_eq!(on(&p, "111400"), dec("115640"));
    let adj: Vec<_> = p.tax_items.iter().map(|t| (t.item, t.base_local, t.tax_local)).collect();
    assert_eq!(adj, vec![(ItemKind::DiscountAdjustment, dec("2000"), dec("360"))]);
    assert_eq!(balance(&k, "382700"), dec("-17640"));
}

fn clearing_ex(c: Clearing, extra: ledger_kernel::settle::ClearingExtra) -> Request {
    Request::Items(ledger_kernel::items::ItemRequest::ClearingEx(ledger_kernel::settle::ClearingEx { clearing: c, extra }))
}

/// Issue 126: a clearing with extensions gets the same tax as a plain clearing. The TAX-073
/// payment as a clearing with extensions: discount 2,000 + output tax correction 360; then the
/// TAX-076 short payment 1,180 split to reason sales (tax code S2): loss 1,000 + output tax 180.
#[test]
fn issue_126_clearing_with_extensions_corrects_tax() {
    let mut k = kernel();
    k.config.tax.discount_tax_adjustment = true;
    let inv = discounted_invoice(&mut k);
    let c = clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "115640", ClearingMode::Full);
    let p = ok(&mut k, &clearing_ex(c, Default::default()));
    assert_eq!(on(&p, "564900"), dec("2000"));
    assert_eq!(on(&p, "382700"), dec("360"));
    assert_eq!(on(&p, "111400"), dec("115640"));
    let adj: Vec<_> = p.tax_items.iter().map(|t| (t.item, t.base_local, t.tax_local)).collect();
    assert_eq!(adj, vec![(ItemKind::DiscountAdjustment, dec("2000"), dec("360"))]);
    assert_eq!(balance(&k, "382700"), dec("-17640"));

    let mut k = kernel();
    igst_customer(&mut k);
    k.config.tax.reason_codes.insert(s("SD"), s("S2"));
    k.config
        .difference_reasons
        .insert(s("SD"), DifferenceReason { text: s("Short payment written off"), account: Some(s("406400")), disputed: false });
    for g in k.config.user_tolerances.values_mut().chain(k.config.partner_tolerances.values_mut()) {
        g.max_per_document = Some(dec("1000000"));
        g.max_per_item = Some(dec("1000000"));
        g.loss_abs = Some(dec("5000"));
        g.loss_pct = Some(dec("10"));
    }
    let inv = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S2"))]));
    let c = clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "116820", ClearingMode::Full);
    let extra = ledger_kernel::settle::ClearingExtra { differences: vec![(s("SD"), dec("1180"))], ..Default::default() };
    let p = ok(&mut k, &clearing_ex(c, extra));
    let diff: Decimal = p.lines.iter().filter(|l| l.role == LineRole::PaymentDifference).map(|l| l.doc).sum();
    assert_eq!(diff, dec("1000"));
    assert_eq!(on(&p, "406400"), dec("1000"));
    assert_eq!(on(&p, "382700"), dec("180"));
    assert_eq!(p.tax_items.iter().map(|t| (t.base_local, t.tax_local)).collect::<Vec<_>>(), vec![(dec("1000"), dec("180"))]);
}

/// Issue 127, as corrected by issue #247: reset only of a clearing with a cash-discount tax
/// correction posts nothing, so the discount (2,000) and its output tax correction (360) and
/// tax item stay booked (output tax stays 17,640) and the audit passes; the invoice and the
/// clearing's own customer line (-1,18,000) are open again. Reset and reverse takes the tax
/// item back with the rest: discount Cr 2,000, output tax Cr 360, tax item -2,000 / -360,
/// output tax back at 18,000.
#[test]
fn issue_127_reset_clearing_reverses_tax_items() {
    let mut k = kernel();
    k.config.tax.discount_tax_adjustment = true;
    let inv = discounted_invoice(&mut k);
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "115640", ClearingMode::Full)));
    let reset = ledger_kernel::settle::ResetClearing { date: DEC5, doc_type: s("AJ"), document: p.number.clone(), text: String::new() };
    let r = ok(&mut k, &Request::Items(ledger_kernel::items::ItemRequest::ResetClearing(reset)));
    assert!(r.lines.is_empty() && r.tax_items.is_empty());
    assert_eq!(balance(&k, "382700"), dec("-17640"));
    assert_eq!(balance(&k, "564900"), dec("2000"));
    assert!(k.state.open.contains(&partner_item(&inv, "180300")));
    assert_eq!(balance(&k, "180300"), dec("0"));

    let mut k = kernel();
    k.config.tax.discount_tax_adjustment = true;
    let inv = discounted_invoice(&mut k);
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "115640", ClearingMode::Full)));
    let reset = ledger_kernel::gl::model::ResetClearing { date: DEC5, document: p.number.clone(), reverse_reason: Some(s("02")) };
    let r = ok(&mut k, &Request::Gl(ledger_kernel::gl::model::GlRequest::ResetClearing(reset)));
    assert_eq!(on(&r, "564900"), dec("-2000"));
    assert_eq!(on(&r, "382700"), dec("-360"));
    let adj: Vec<_> = r.tax_items.iter().map(|t| (t.item, t.base_local, t.tax_local)).collect();
    assert_eq!(adj, vec![(ItemKind::DiscountAdjustment, dec("-2000"), dec("-360"))]);
    assert_eq!(balance(&k, "382700"), dec("-18000"));
    assert!(k.state.open.contains(&partner_item(&inv, "180300")));
}

#[test]
fn tax_070_gross_discount_without_adjustment_is_the_default() {
    let mut k = kernel();
    let inv = discounted_invoice(&mut k);
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "115640", ClearingMode::Full)));
    assert_eq!(on(&p, "564900"), dec("2360"));
    assert!(p.tax_items.is_empty());
}

#[test]
fn tax_071_discount_on_the_net_amount() {
    let mut k = kernel();
    k.config.tax.discount_base = DiscountBase::Net;
    let inv = discounted_invoice(&mut k);
    // 2 % of the net 1,00,000 = 2,000; payment 1,16,000.
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "116000", ClearingMode::Full)));
    assert_eq!(on(&p, "564900"), dec("2000"));
    assert_eq!(on(&p, "111400"), dec("116000"));
    // The adjustment needs the gross base.
    let mut k = kernel();
    k.config.tax.discount_base = DiscountBase::Net;
    k.config.tax.discount_tax_adjustment = true;
    let inv = discounted_invoice(&mut k);
    let e = tax_err(refuse(
        &mut k,
        &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "116000", ClearingMode::Full)),
    ));
    assert!(matches!(e, TaxRefusal::Unsupported(_)), "{e:?}");
}

#[test]
fn tax_072_tax_base_net_of_cash_discount() {
    let mut k = kernel();
    k.config.tax.tax_base_net_of_discount = true;
    igst_customer(&mut k);
    if let Some(p) = k.config.partners.get_mut("C-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    // Tax on 1,00,000 less 2 % = 98,000: 17,640.
    let doc = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "117640", None), ("860500", None, "-100000", code_of("S2"))]));
    assert_eq!(on(&doc, "382700"), dec("-17640"));
    assert_eq!(doc.tax_items[0].base_local, dec("-98000"));
}

#[test]
fn tax_075_reverse_charge_components_not_discount_relevant() {
    let mut k = kernel();
    k.config.tax.discount_tax_adjustment = true;
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("2-10N30"));
    }
    let inv = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-10000", None), ("672400", None, "10000", code_of("R5"))]));
    let p = ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "9800", ClearingMode::Full)));
    assert_eq!(on(&p, "952400"), dec("-200"));
    assert!(p.tax_items.is_empty());
}

#[test]
fn tax_076_payment_difference_with_tax_code() {
    let mut k = kernel();
    igst_customer(&mut k);
    k.config.tax.reason_codes.insert(s("SD"), s("S2"));
    k.config
        .difference_reasons
        .insert(s("SD"), DifferenceReason { text: s("Short payment written off"), account: Some(s("406400")), disputed: false });
    let inv = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S2"))]));
    // Short payment 1,180 written off with reason sales (tax-relevant): 1,000 loss + 180 output tax.
    let mut c = clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "116820", ClearingMode::Full);
    c.reason = Some(s("SD"));
    for g in k.config.user_tolerances.values_mut().chain(k.config.partner_tolerances.values_mut()) {
        g.max_per_document = Some(dec("1000000"));
        g.max_per_item = Some(dec("1000000"));
        g.loss_abs = Some(dec("5000"));
        g.loss_pct = Some(dec("10"));
    }
    let p = ok(&mut k, &pay(c));
    let diff: Decimal = p.lines.iter().filter(|l| l.role == LineRole::PaymentDifference).map(|l| l.doc).sum();
    assert_eq!(diff, dec("1000"));
    assert_eq!(on(&p, "382700"), dec("180"));
}

#[test]
fn tax_077_bank_charges_with_input_tax_in_the_payment() {
    let mut k = kernel();
    k.config.tax.accounts.insert(s("621100"), AccountTax { category: TaxCategory::InputOnly, code_optional: true });
    let inv = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
    let c = clearing(NOV20, "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "11800", ClearingMode::Full);
    let charge = CostLine { account: s("621100"), amount: dec("100"), code: s("P2"), cost_center: None, text: Some(s("bank charges")) };
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: c,
        charges: vec![charge],
        withholding: false,
        wht_base: None,
        customer_wht: vec![],
    })));
    let p = ok(&mut k, &r);
    // Bank pays 11,800 + 100 + 18 = 11,918.
    assert_eq!(on(&p, "621100"), dec("100"));
    assert_eq!(on(&p, "235500"), dec("18"));
    assert_eq!(on(&p, "111400"), dec("-11918"));
}

#[test]
fn tax_080_081_taxed_advance_reversed_at_the_final_invoice() {
    let mut k = kernel();
    igst_customer(&mut k);
    // Service advance 1,18,000 with IGST: tax 18,000 against the advance tax clearing account.
    let h = TaxHeader { down_payment: true, ..Default::default() };
    let adv = ok(&mut k, &tj("CR", NOV15, "INR", &[("111400", None, "118000", None), ("180300", Some("C-1"), "-118000", code_of("S2"))], h));
    assert_eq!(on(&adv, "382700"), dec("-18000"));
    assert_eq!(on(&adv, "234500"), dec("18000"));
    assert_eq!(on(&adv, "180300"), dec("-118000"));
    assert_eq!(adv.tax_items[0].item, ItemKind::DownPayment);
    // Final invoice 2,36,000: invoice tax 36,000, advance tax 18,000 reversed: net 18,000 more.
    let h = TaxHeader { advances: vec![adv.number.clone()], ..Default::default() };
    let inv = ok(&mut k, &tj("SI", DEC5, "INR", &[("180300", Some("C-1"), "236000", None), ("860500", None, "-200000", code_of("S2"))], h));
    assert_eq!(on(&inv, "382700"), dec("-18000"));
    assert_eq!(on(&inv, "234500"), dec("-18000"));
    assert_eq!(balance(&k, "382700"), dec("-36000"));
    assert_eq!(balance(&k, "234500"), dec("0"));
    let rev: Vec<_> = inv.tax_items.iter().filter(|t| t.item == ItemKind::AdvanceReversal).map(|t| t.tax_local).collect();
    assert_eq!(rev, vec![dec("18000")]);
    // The same advance cannot be reversed twice.
    let h = TaxHeader { advances: vec![adv.number.clone()], ..Default::default() };
    let e =
        tax_err(refuse(&mut k, &tj("SI", DEC5, "INR", &[("180300", Some("C-1"), "236000", None), ("860500", None, "-200000", code_of("S2"))], h)));
    assert!(matches!(e, TaxRefusal::AlreadyDone(_)), "{e:?}");
    // Reversing the final invoice restores the advance tax.
    ok(&mut k, &ledger_kernel::sample::reverse(DEC5, &inv.number));
    assert!(!k.state.tax.advances_reversed.contains_key(&adv.number));
    assert_eq!(balance(&k, "234500"), dec("18000"));
}

#[test]
fn tax_083_vendor_advance_with_input_tax_and_084_code_required() {
    let mut k = kernel();
    k.config.tax.partners.insert(s("V-1"), PartnerTax { gstin: Some(s("29AABCV2222V1Z2")), state: Some(s("29")), ..Default::default() });
    let h = TaxHeader { down_payment: true, ..Default::default() };
    let adv = ok(&mut k, &tj("VPY", NOV15, "INR", &[("111400", None, "-11800", None), ("220900", Some("V-1"), "11800", code_of("P2"))], h));
    assert_eq!(on(&adv, "235500"), dec("1800"));
    assert_eq!(on(&adv, "234500"), dec("-1800"));
    let h = TaxHeader { down_payment: true, ..Default::default() };
    let e = tax_err(refuse(&mut k, &tj("VPY", NOV15, "INR", &[("111400", None, "-11800", None), ("220900", Some("V-1"), "11800", None)], h)));
    assert_eq!(e, TaxRefusal::DataRequired("tax code on the advance (partner line)"));
}

#[test]
fn tax_085_rate_change_on_an_open_advance() {
    let mut k = kernel();
    igst_customer(&mut k);
    k.config.tax.codes.insert(s("S3"), code("Output IGST 12", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "12")]));
    let h = TaxHeader { down_payment: true, ..Default::default() };
    let adv = ok(&mut k, &tj("CR", NOV15, "INR", &[("111400", None, "118000", None), ("180300", Some("C-1"), "-118000", code_of("S2"))], h));
    let rc = ok(
        &mut k,
        &taxreq(TaxRequest::RateChange(Box::new(RateChange { date: DEC5, doc_type: s("TX"), advance: adv.number.clone(), new_code: s("S3") }))),
    );
    // 1,18,000 at 12 %: base 1,05,357.14, tax 12,642.86; 18,000 reversed.
    assert_eq!(on(&rc, "382700"), dec("18000") - dec("12642.86"));
    assert_eq!(balance(&k, "382700"), dec("-12642.86"));
    // The final invoice reverses the advance tax as it stands now (12 %).
    let h = TaxHeader { advances: vec![adv.number.clone()], ..Default::default() };
    let inv = ok(&mut k, &tj("SI", DEC5, "INR", &[("180300", Some("C-1"), "224000", None), ("860500", None, "-200000", code_of("S3"))], h));
    assert_eq!(on(&inv, "234500"), dec("-12642.86"));
    assert_eq!(balance(&k, "234500"), dec("0"));
}

fn deferred_setup(k: &mut Kernel) -> Document {
    igst_customer(k);
    k.config.accounts.insert(s("275390"), Account::new("Output IGST not yet due", AccountKind::Gl, false));
    k.config.tax.accounts.insert(s("275390"), AccountTax { category: TaxCategory::OutputTax, code_optional: false });
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("275390"),
        credit_account: None,
        modifier: Some(s("OUT-IGST:DEF")),
    });
    k.config
        .tax
        .codes
        .insert(s("SD"), TaxCode { deferred: true, ..code("Output IGST 18 due on payment", TaxKind::Output, vec![comp("OUT-IGST", "IGST", "18")]) });
    ok(k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("SD"))]))
}

#[test]
fn tax_100_101_deferred_tax_transferred_on_payment() {
    let mut k = kernel();
    let inv = deferred_setup(&mut k);
    assert_eq!(on(&inv, "275390"), dec("-18000"));
    let run = || taxreq(TaxRequest::Deferred(Box::new(DeferredRun { date: DEC5, doc_type: s("TX"), payment_rate: false, per_code: false })));
    // Nothing paid: nothing to transfer.
    assert_eq!(tax_err(refuse(&mut k, &run())), TaxRefusal::Nothing);
    // Half paid: 9,000 moves to the output tax account.
    ok(&mut k, &Request::Clearing(clearing(NOV20, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "59000", ClearingMode::Partial)));
    let t1 = ok(&mut k, &run());
    assert_eq!(on(&t1, "275390"), dec("9000"));
    assert_eq!(on(&t1, "382700"), dec("-9000"));
    assert!(t1.tax_items.iter().all(|t| t.item == ItemKind::DeferredTransfer && t.source.is_some()));
    // Deferred tax is not in the return until transferred.
    let rep = return_report(&k.config, &k.state, &ReturnSelection { to: DEC5, ..Default::default() });
    let igst: Decimal = rep.rows.iter().filter(|r| r.key == "OUT-IGST").map(|r| r.tax).sum();
    assert_eq!(igst, dec("-9000"));
    assert_eq!(tax_err(refuse(&mut k, &run())), TaxRefusal::Nothing);
}

#[test]
fn tax_040_input_credit_reversed_after_180_days_and_reclaimed() {
    let mut k = kernel();
    k.config.accounts.insert(s("386300"), Account::new("Input credit reversed (payable)", AccountKind::Gl, false));
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("386300"),
        credit_account: None,
        modifier: Some(s("ITC-REV")),
    });
    let inv = ok(
        &mut k,
        &jr(
            "PI",
            Date::new(2026, 5, 10),
            "INR",
            &[("220900", Some("V-1"), "-11800", None), ("600500", None, "1000", code_of("P2")), ("600500", None, "9000", code_of("P2"))],
        ),
    );
    assert_eq!(itc_due(&k.config, &k.state, Date::new(2026, 11, 6)), Vec::<String>::new());
    assert_eq!(itc_due(&k.config, &k.state, Date::new(2026, 11, 7)), vec![inv.number.clone()]);
    // Settlement refused while due reversals are pending (enforcement flag, owner D11).
    k.config.tax.enforce_itc_days = true;
    let st = taxreq(TaxRequest::Settlement(Box::new(Settlement {
        date: DEC5,
        doc_type: s("TX"),
        business_place: None,
        through: Date::new(2026, 11, 30),
        manual: vec![],
    })));
    assert!(matches!(tax_err(refuse(&mut k, &st)), TaxRefusal::Pending(_)));
    let r = ok(&mut k, &taxreq(TaxRequest::Itc180(Box::new(ItcRun { date: DEC5, doc_type: s("TX"), reclaim: false }))));
    assert_eq!(on(&r, "235500"), dec("-1800"));
    assert_eq!(on(&r, "386300"), dec("1800"));
    assert!(itc_due(&k.config, &k.state, DEC5).is_empty());
    // Paid later: credit re-claimed.
    ok(
        &mut k,
        &Request::Clearing(clearing(Date::new(2026, 12, 8), "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "11800", ClearingMode::Full)),
    );
    let rc = ok(&mut k, &taxreq(TaxRequest::Itc180(Box::new(ItcRun { date: Date::new(2026, 12, 9), doc_type: s("TX"), reclaim: true }))));
    assert_eq!(on(&rc, "235500"), dec("1800"));
    assert_eq!(balance(&k, "235500"), dec("1800"));
    assert_eq!(rc.tax_items.iter().map(|t| t.item).collect::<Vec<_>>(), vec![ItemKind::Reclaim180, ItemKind::Reclaim180]);
}

#[test]
fn tax_041_input_credit_waits_for_gstr2b_when_enforced() {
    let mut k = kernel();
    if let Some(c) = k.config.tax.codes.get_mut("P2") {
        c.components[0].itc_2b = true;
    }
    // Flag off (default): credit at once.
    let a = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("P2"))]));
    assert_eq!(on(&a, "235500"), dec("180"));
    k.config.tax.enforce_gstr2b = true;
    let mut j = journal("PI", NOV15, "INR", &[("220900", Some("V-1"), "-1180", None), ("600500", None, "1000", code_of("P2"))]);
    j.reference = Some(s("V-INV-9"));
    let b = ok(&mut k, &Request::Journal(j));
    assert_eq!(on(&b, "236010"), dec("180"));
    assert_eq!(gstr2b_pending(&k.state), vec![b.number.clone()]);
    let (matched, missing) = match_2b(&k.config, &k.state, &[(s("27AABCV2222V1Z2"), s("V-INV-9"))]);
    assert_eq!((matched, missing), (vec![b.number.clone()], vec![a.number.clone()]));
    let m = ok(&mut k, &taxreq(TaxRequest::Gstr2b(Box::new(Gstr2bMatch { date: DEC5, doc_type: s("TX"), documents: vec![b.number.clone()] }))));
    assert_eq!(on(&m, "236010"), dec("-180"));
    assert_eq!(on(&m, "235500"), dec("180"));
    assert!(gstr2b_pending(&k.state).is_empty());
}

#[test]
fn tax_102_deferred_transfer_at_the_payment_rate() {
    let mut k = kernel();
    deferred_setup(&mut k);
    // USD 1,000 + 180 deferred at 83 (14,940); paid in December at 84: transfer at 84 = 15,120,
    // the 180 difference to realised exchange.
    let inv = ok(&mut k, &jr("SI", NOV15, "USD", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("SD"))]));
    assert_eq!(on_local(&inv, "275390"), dec("-14940"));
    ok(&mut k, &Request::Clearing(clearing(DEC5, "USD", "180300", "C-1", vec![partner_item(&inv, "180300")], "1180", ClearingMode::Full)));
    let t = ok(&mut k, &taxreq(TaxRequest::Deferred(Box::new(DeferredRun { date: DEC5, doc_type: s("TX"), payment_rate: true, per_code: true }))));
    assert_eq!(on_local(&t, "275390"), dec("14940"));
    assert_eq!(on_local(&t, "382700"), dec("-15120"));
    assert_eq!(t.lines.iter().filter(|l| l.role == LineRole::ExchangeRealised).map(|l| l.local).sum::<Decimal>(), dec("180"));
}

fn itc_rev_account(k: &mut Kernel) {
    k.config.accounts.insert(s("386300"), Account::new("Input credit reversed (payable)", AccountKind::Gl, false));
    k.config.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("386300"),
        credit_account: None,
        modifier: Some(s("ITC-REV")),
    });
}

fn itc(date: Date, reclaim: bool) -> Request {
    taxreq(TaxRequest::Itc180(Box::new(ItcRun { date, doc_type: s("TX"), reclaim })))
}

/// Vendor invoice 10 May 2026: 10,000 + IGST 1,800 = 11,800.
fn may_invoice(k: &mut Kernel) -> Document {
    ok(k, &jr("PI", Date::new(2026, 5, 10), "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]))
}

/// Rule 37(1) as amended: 10,000 of 11,800 paid in part on 1 June; on the 181st day the credit
/// reversed is 1,800 x 1,800 / 11,800 = 274.58 (the default), and re-claimed when the rest is
/// paid. With the pre-amendment setting the whole 1,800 is reversed.
#[test]
fn issue_174_partial_payment_reverses_the_unpaid_share() {
    let mut k = kernel();
    itc_rev_account(&mut k);
    let inv = may_invoice(&mut k);
    let pmt = ok(
        &mut k,
        &Request::Clearing(clearing(
            Date::new(2026, 6, 1),
            "INR",
            "220900",
            "V-1",
            vec![partner_item(&inv, "220900")],
            "10000",
            ClearingMode::Partial,
        )),
    );
    let mut old = k.clone();
    old.config.tax.itc_pre_amendment = true;
    let r = ok(&mut old, &itc(DEC5, false));
    assert_eq!(on(&r, "235500"), dec("-1800"));
    assert_eq!(itc_due(&k.config, &k.state, Date::new(2026, 11, 7)), vec![inv.number.clone()]);
    let r = ok(&mut k, &itc(DEC5, false));
    assert_eq!(on(&r, "235500"), dec("-274.58"));
    assert_eq!(on(&r, "386300"), dec("274.58"));
    assert!(itc_due(&k.config, &k.state, DEC5).is_empty());
    // Nothing paid since: nothing to re-claim.
    assert_eq!(tax_err(refuse(&mut k, &itc(Date::new(2026, 12, 6), true))), TaxRefusal::Nothing);
    // The rest paid: the reversed 274.58 comes back.
    ok(
        &mut k,
        &Request::Clearing(clearing(
            Date::new(2026, 12, 8),
            "INR",
            "220900",
            "V-1",
            vec![partner_item(&inv, "220900"), partner_item(&pmt, "220900")],
            "1800",
            ClearingMode::Full,
        )),
    );
    let rc = ok(&mut k, &itc(Date::new(2026, 12, 9), true));
    assert_eq!(on(&rc, "235500"), dec("274.58"));
    assert_eq!(balance(&k, "235500"), dec("1800"));
    assert!(k.state.tax.itc180_reclaimed.contains_key(&inv.number));
}

/// A payment of 1,000 clearing the invoice with a residual item of 10,800: the residual is
/// followed back to the invoice, 1,800 x 10,800 / 11,800 = 1,647.46 is reversed. A part payment
/// of 5,400 of the residual re-claims 1,647.46 - 1,800 x 5,400 / 11,800 (823.73) = 823.73; the
/// last 5,400 re-claims the other 823.73.
#[test]
fn issue_174_residual_item_followed_back_to_the_invoice() {
    let mut k = kernel();
    itc_rev_account(&mut k);
    let inv = may_invoice(&mut k);
    let pmt = ok(
        &mut k,
        &Request::Clearing(clearing(
            Date::new(2026, 6, 1),
            "INR",
            "220900",
            "V-1",
            vec![partner_item(&inv, "220900")],
            "1000",
            ClearingMode::Residual,
        )),
    );
    let res = pmt
        .lines
        .iter()
        .find(|l| l.account == "220900" && l.invoice_ref.is_some() && l.role != LineRole::Clearing)
        .map(|l| ItemRef { document: pmt.number.clone(), line: l.no })
        .unwrap_or_else(|| panic!("no residual item"));
    assert_eq!(itc_due(&k.config, &k.state, Date::new(2026, 11, 7)), vec![inv.number.clone()]);
    let r = ok(&mut k, &itc(DEC5, false));
    assert_eq!(on(&r, "235500"), dec("-1647.46"));
    let part =
        ok(&mut k, &Request::Clearing(clearing(Date::new(2026, 12, 8), "INR", "220900", "V-1", vec![res.clone()], "5400", ClearingMode::Partial)));
    let rc = ok(&mut k, &itc(Date::new(2026, 12, 9), true));
    assert_eq!(on(&rc, "235500"), dec("823.73"));
    assert!(!k.state.tax.itc180_reclaimed.contains_key(&inv.number));
    assert_eq!(tax_err(refuse(&mut k, &itc(Date::new(2026, 12, 9), true))), TaxRefusal::Nothing);
    ok(
        &mut k,
        &Request::Clearing(clearing(
            Date::new(2026, 12, 10),
            "INR",
            "220900",
            "V-1",
            vec![res, partner_item(&part, "220900")],
            "5400",
            ClearingMode::Full,
        )),
    );
    let rc = ok(&mut k, &itc(Date::new(2026, 12, 11), true));
    assert_eq!(on(&rc, "235500"), dec("823.73"));
    assert_eq!(balance(&k, "235500"), dec("1800"));
    assert!(k.state.tax.itc180_reclaimed.contains_key(&inv.number));
}

/// A reversed invoice whose credit waited for GSTR-2B: matching it (or its reversal) is
/// refused; the interim account stays at 0.
#[test]
fn issue_180_gstr2b_match_of_a_reversed_invoice_refused() {
    let mut k = kernel();
    if let Some(c) = k.config.tax.codes.get_mut("P2") {
        c.components[0].itc_2b = true;
    }
    k.config.tax.enforce_gstr2b = true;
    let b = ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
    assert_eq!(on(&b, "236010"), dec("1800"));
    let rev = ok(&mut k, &ledger_kernel::sample::reverse(NOV20, &b.number));
    assert_eq!(balance(&k, "236010"), dec("0"));
    let m = |n: &str| taxreq(TaxRequest::Gstr2b(Box::new(Gstr2bMatch { date: DEC5, doc_type: s("TX"), documents: vec![s(n)] })));
    assert_eq!(refuse(&mut k, &m(&b.number)), Rejection::AlreadyReversed(b.number.clone()));
    assert_eq!(refuse(&mut k, &m(&rev.number)), Rejection::AlreadyReversed(rev.number.clone()));
    assert_eq!(balance(&k, "236010"), dec("0"));
    assert_eq!(balance(&k, "235500"), dec("0"));
}
