//! Tax P5: return with reported mark and form boxes, settlement with the GST set-off
//! order, tax exchange rate, code correction (the tax spec, TAX-063, 111, 112, 120..129).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

const NOV10: Date = Date::new(2026, 11, 10);
const NOV15: Date = Date::new(2026, 11, 15);
const NOV30: Date = Date::new(2026, 11, 30);
const DEC5: Date = Date::new(2026, 12, 5);

fn c2(k: &mut Kernel) {
    let mut p = k.config.partners["C-1"].clone();
    p.name = s("Customer Bengaluru");
    k.config.partners.insert(s("C-2"), p);
    k.config.tax.partners.insert(s("C-2"), PartnerTax { gstin: Some(s("29AABCC3333C1Z3")), state: Some(s("29")), ..Default::default() });
}

/// Output IGST 36,000, CGST 9,000, SGST 9,000; input IGST 20,000, CGST 4,500, SGST 2,000.
fn period(k: &mut Kernel) {
    c2(k);
    ok(k, &jr("SI", NOV10, "INR", &[("180300", Some("C-2"), "236000", None), ("860500", None, "-200000", code_of("S2"))]));
    ok(k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    ok(
        k,
        &jr(
            "JE",
            NOV15,
            "INR",
            &[
                ("235500", None, "20000", Some(LineTax::only("P2", dec("111111.11")))),
                ("232010", None, "4500", Some(LineTax::only("P1", dec("50000")))),
                ("235000", None, "2000", Some(LineTax::only("P1", dec("22222.22")))),
                ("111400", None, "-26500", None),
            ],
        ),
    );
}

fn settle(manual: Vec<SetOff>) -> Settlement {
    Settlement { date: DEC5, doc_type: s("TX"), business_place: None, through: NOV30, manual }
}

#[test]
fn tax_123_gst_set_off_in_the_legal_order() {
    let mut k = kernel();
    period(&mut k);
    let plan = setoff(&k.config, &k.state, &settle(vec![])).unwrap_or_else(|e| panic!("{e:?}"));
    let so: Vec<_> = plan.setoffs.iter().map(|x| (x.credit.as_str(), x.liability.as_str(), x.amount)).collect();
    assert_eq!(so, vec![("IGST", "IGST", dec("20000")), ("CGST", "CGST", dec("4500")), ("SGST", "SGST", dec("2000"))]);
    let cash: Vec<_> = plan.cash.iter().map(|(h, v)| (h.as_str(), *v)).collect();
    assert_eq!(cash, vec![("CGST", dec("4500")), ("IGST", dec("16000")), ("SGST", dec("7000"))]);
    // Settlement posting (TAX-122): every tax account cleared, cash 27,500 to the cash ledger.
    let doc = ok(&mut k, &taxreq(TaxRequest::Settlement(Box::new(settle(vec![])))));
    assert_eq!(on(&doc, "384500"), dec("-27500"));
    for a in ["232010", "235000", "235500", "380900", "381800", "382700"] {
        assert_eq!(balance(&k, a), dec("0"), "{a}");
    }
    assert!(doc.tax_items.iter().all(|t| t.item == ItemKind::Settlement));
}

#[test]
fn tax_123_illegal_manual_set_off_refused() {
    let mut k = kernel();
    period(&mut k);
    let e = tax_err(refuse(
        &mut k,
        &taxreq(TaxRequest::Settlement(Box::new(settle(vec![SetOff { credit: s("CGST"), liability: s("SGST"), amount: dec("1000") }])))),
    ));
    assert!(matches!(e, TaxRefusal::IllegalSetOff { .. }), "{e:?}");
    // CGST credit against IGST before the IGST credit is used up (rule 88A).
    let e = tax_err(refuse(
        &mut k,
        &taxreq(TaxRequest::Settlement(Box::new(settle(vec![SetOff { credit: s("CGST"), liability: s("IGST"), amount: dec("1000") }])))),
    ));
    assert!(matches!(e, TaxRefusal::IllegalSetOff { reason: "IGST credit must be used first", .. }), "{e:?}");
    // A legal manual order: IGST credit 9,000 against CGST, 11,000 against IGST.
    let m = vec![
        SetOff { credit: s("IGST"), liability: s("CGST"), amount: dec("9000") },
        SetOff { credit: s("IGST"), liability: s("IGST"), amount: dec("11000") },
        SetOff { credit: s("SGST"), liability: s("SGST"), amount: dec("2000") },
    ];
    let plan = setoff(&k.config, &k.state, &settle(m)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(plan.cash.get("IGST"), Some(&dec("25000")));
    assert_eq!(plan.cash.get("CGST"), None);
    assert_eq!(plan.credit_left.get("CGST"), Some(&dec("4500")));
}

#[test]
fn tax_063_reverse_charge_liability_paid_in_cash() {
    let mut k = kernel();
    ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-10000", None), ("672400", None, "10000", code_of("R5"))]));
    let plan = setoff(&k.config, &k.state, &settle(vec![])).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(plan.setoffs.is_empty());
    assert_eq!(plan.cash.get("IGST"), Some(&dec("500")));
    assert_eq!(plan.credit_left.get("IGST"), Some(&dec("500")));
    let doc = ok(&mut k, &taxreq(TaxRequest::Settlement(Box::new(settle(vec![])))));
    assert_eq!(on(&doc, "385400"), dec("500"));
    assert_eq!(on(&doc, "384500"), dec("-500"));
    assert_eq!(balance(&k, "235500"), dec("500"));
}

#[test]
fn tax_125_settlement_rounded_to_the_rupee_remainder_carried() {
    let mut k = kernel();
    c2(&mut k);
    k.config.tax.settlement_unit = Some(dec("1"));
    // 1,002.22 x 18 % = 180.40: 180 paid, 0.40 stays on the account.
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-2"), "1182.62", None), ("860500", None, "-1002.22", code_of("S2"))]));
    let doc = ok(&mut k, &taxreq(TaxRequest::Settlement(Box::new(settle(vec![])))));
    assert_eq!(on(&doc, "384500"), dec("-180"));
    assert_eq!(balance(&k, "382700"), dec("-0.40"));
}

#[test]
fn tax_120_121_return_with_boxes_and_reported_mark() {
    let mut k = kernel();
    period(&mut k);
    k.config.tax.boxes = vec![
        BoxRule {
            box_id: s("3.1(a)"),
            kind: Some(TaxKind::Output),
            code: None,
            key: None,
            supply: Some(Supply::Taxable),
            doc_kind: None,
            reverse_charge: None,
        },
        BoxRule { box_id: s("4A(5)"), kind: Some(TaxKind::Input), code: None, key: None, supply: None, doc_kind: None, reverse_charge: None },
    ];
    let sel = ReturnSelection { to: NOV30, period: s("2026-11"), ..Default::default() };
    let rep = return_report(&k.config, &k.state, &sel);
    assert_eq!(rep.boxes.get("3.1(a)"), Some(&(dec("-300000"), dec("-54000"))));
    assert_eq!(rep.boxes.get("4A(5)"), Some(&(dec("161111.11"), dec("26500"))));
    let n: usize = rep.rows.iter().map(|r| r.items.len()).sum();
    assert_eq!(n, 6);
    let r = taxreq(TaxRequest::Return(Box::new(TaxReturn { date: DEC5, doc_type: s("TX"), selection: sel.clone() })));
    let doc = ok(&mut k, &r);
    assert_eq!(doc.tax_events.len(), 6);
    assert!(doc.lines.is_empty());
    // Rerun shows no items; a late invoice appears in the next run.
    assert!(return_report(&k.config, &k.state, &sel).rows.is_empty());
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::Nothing);
    ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    let late = return_report(&k.config, &k.state, &sel);
    assert_eq!(late.boxes.get("3.1(a)"), Some(&(dec("-1000"), dec("-180"))));
    // Reprint with reported items.
    let all = return_report(&k.config, &k.state, &ReturnSelection { include_reported: true, ..sel });
    assert_eq!(all.boxes.get("3.1(a)"), Some(&(dec("-301000"), dec("-54180"))));
    // Reversing the return document unmarks the items.
    ok(&mut k, &ledger_kernel::sample::reverse(DEC5, &doc.number));
    assert!(k.state.tax.reported.is_empty());
}

#[test]
fn tax_126_return_per_registration() {
    let mut k = kernel();
    c2(&mut k);
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    let h = TaxHeader { business_place: Some(s("KA")), ..Default::default() };
    ok(&mut k, &tj("SI", NOV10, "INR", &[("180300", Some("C-2"), "2360", None), ("860500", None, "-2000", code_of("S1"))], h));
    let ka = return_report(&k.config, &k.state, &ReturnSelection { registrations: vec![s("29AAACP1234A1Z3")], to: NOV30, ..Default::default() });
    let tax: Decimal = ka.rows.iter().map(|r| r.tax).sum();
    assert_eq!(tax, dec("-360"));
    let all = return_report(&k.config, &k.state, &ReturnSelection { to: NOV30, ..Default::default() });
    assert_eq!(all.rows.iter().map(|r| r.tax).sum::<Decimal>(), dec("-540"));
    // Settlement for one registration only.
    let doc = ok(&mut k, &taxreq(TaxRequest::Settlement(Box::new(Settlement { business_place: Some(s("KA")), ..settle(vec![]) }))));
    assert_eq!(on(&doc, "384500"), dec("-360"));
    assert_eq!(balance(&k, "380900"), dec("-90"));
}

#[test]
fn tax_127_audit_proves_tax_accounts_equal_tax_items() {
    let mut k = kernel();
    period(&mut k);
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // A tampered tax item breaks the audit.
    let n = k.state.order[0].clone();
    if let Some(d) = k.state.documents.get_mut(&n) {
        d.tax_items[0].tax_local += dec("1");
    }
    assert!(check::audit(&k.config, &k.state).is_err());
}

#[test]
fn tax_129_code_correction_moves_base_and_tax() {
    let mut k = kernel();
    // Inter-state sale booked with CGST + SGST: moved to IGST.
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "11800", None), ("860500", None, "-10000", code_of("S1"))]));
    let r = taxreq(TaxRequest::Transfer(Box::new(CodeTransfer {
        date: NOV15,
        doc_type: s("TX"),
        from_code: s("S1"),
        to_code: s("S2"),
        base: dec("-10000"),
        business_place: None,
        offset_account: None,
    })));
    let doc = ok(&mut k, &r);
    assert_eq!(on(&doc, "380900"), dec("900"));
    assert_eq!(on(&doc, "381800"), dec("900"));
    assert_eq!(on(&doc, "382700"), dec("-1800"));
    let rep = return_report(&k.config, &k.state, &ReturnSelection { to: NOV30, ..Default::default() });
    let s1: Decimal = rep.rows.iter().filter(|r| r.code == "S1").map(|r| r.tax).sum();
    let s2: Decimal = rep.rows.iter().filter(|r| r.code == "S2").map(|r| r.tax).sum();
    assert_eq!((s1, s2), (dec("0"), dec("-1800")));
}

#[test]
fn tax_111_tax_exchange_rate() {
    let mut k = kernel();
    c2(&mut k);
    // Typed rate required by configuration.
    k.config.tax.rate_rule = TaxRateRule::Typed;
    let lines = [("180300", Some("C-2"), "1180", None), ("860500", None, "-1000", code_of("S2"))];
    assert_eq!(tax_err(refuse(&mut k, &jr("SI", NOV10, "USD", &lines))), TaxRefusal::DataRequired("tax exchange rate"));
    // Document at 83, tax at the notified 82: tax 180 USD = 14,760; difference 180 to exchange.
    let doc = ok(&mut k, &tj("SI", NOV10, "USD", &lines, TaxHeader { tax_rate: Some(dec("82")), ..Default::default() }));
    assert_eq!(on_local(&doc, "382700"), dec("-14760"));
    assert_eq!(on_local(&doc, "180300"), dec("97940"));
    assert_eq!(on_local(&doc, "860500"), dec("-83000"));
    assert_eq!(doc.lines.iter().map(|l| l.local).sum::<Decimal>(), dec("0"));
    assert_eq!(doc.lines.iter().filter(|l| l.account == "330300").map(|l| l.local).sum::<Decimal>(), dec("-180"));
    // Rate at the tax date: December 84.
    k.config.tax.rate_rule = TaxRateRule::TaxDate;
    let doc = ok(&mut k, &tj("SI", NOV10, "USD", &lines, TaxHeader { tax_date: Some(DEC5), ..Default::default() }));
    assert_eq!(on_local(&doc, "382700"), dec("-15120"));
}

#[test]
fn tax_112_tax_accounts_are_not_revalued() {
    let mut k = kernel();
    let r = Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: NOV30,
        posting_date: None,
        reversal_date: None,
        account: s("382700"),
        currency: s("USD"),
    });
    assert!(matches!(tax_err(refuse(&mut k, &r)), TaxRefusal::Unsupported(_)));
}

#[test]
fn tax_128_open_item_tax_list() {
    let mut k = kernel();
    c2(&mut k);
    let inv = ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-2"), "1180", None), ("860500", None, "-1000", code_of("S2"))]));
    let list = open_item_tax(&k.config, &k.state).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(list, vec![(partner_item(&inv, "180300"), dec("180"))]);
}

/// Input credit by tax-only lines: IGST on 235500 and CGST / SGST on 232010 / 235000.
fn credit(k: &mut Kernel, igst: &str, cgst: &str, sgst: &str) {
    let neg = format!("-{}", dec(igst) + dec(cgst) + dec(sgst));
    let mut lines: Vec<L> = vec![];
    // 18 % IGST, 9 % CGST / SGST: base 1,000 per 180 IGST, 1,000 per 90 CGST / SGST.
    let base = |tax: &str, rate: &str| (dec(tax) * Decimal::ONE_HUNDRED / dec(rate)).round_dp(2);
    for (acc, code, amt, rate) in [("235500", "P2", igst, "18"), ("232010", "P1", cgst, "9"), ("235000", "P1", sgst, "9")] {
        if dec(amt) > Decimal::ZERO {
            lines.push((acc, None, amt, Some(LineTax::only(code, base(amt, rate)))));
        }
    }
    lines.push(("111400", None, neg.as_str(), None));
    ok(k, &jr("JE", NOV15, "INR", &lines));
}

fn plan(k: &Kernel, manual: Vec<SetOff>) -> Result<SetOffPlan, Rejection> {
    setoff(&k.config, &k.state, &settle(manual))
}

fn so(c: &str, l: &str, amount: &str) -> SetOff {
    SetOff { credit: s(c), liability: s(l), amount: dec(amount) }
}

/// Rule 88A (always): credit IGST 180 and CGST 90, liability CGST 90 / SGST 90 (sale
/// 1,000 intra-state). CGST credit used while IGST credit is left is refused; IGST 90 to CGST
/// and 90 to SGST is legal and carries CGST 90 forward. Section 49(5): credit CGST 90 / SGST
/// 90 against IGST 180: SGST against IGST while CGST credit is left is refused.
#[test]
fn issue_176_manual_set_off_igst_first_and_cgst_before_sgst() {
    let mut k = kernel();
    c2(&mut k);
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    credit(&mut k, "180", "90", "0");
    let e = plan(&k, vec![so("CGST", "CGST", "90")]).map(|_| ()).map_err(tax_err);
    assert!(matches!(e, Err(TaxRefusal::IllegalSetOff { reason: "IGST credit must be used first", .. })), "{e:?}");
    let p = plan(&k, vec![so("IGST", "CGST", "90"), so("IGST", "SGST", "90")]).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(p.cash.is_empty());
    assert_eq!(p.credit_left.get("CGST"), Some(&dec("90")));
    assert_eq!(p.credit_left.get("IGST"), None);

    let mut k = kernel();
    c2(&mut k);
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-2"), "1180", None), ("860500", None, "-1000", code_of("S2"))]));
    credit(&mut k, "0", "90", "90");
    let e = plan(&k, vec![so("SGST", "IGST", "90")]).map(|_| ()).map_err(tax_err);
    assert!(matches!(e, Err(TaxRefusal::IllegalSetOff { reason: "CGST credit must pay IGST before SGST credit", .. })), "{e:?}");
    let p = plan(&k, vec![so("CGST", "IGST", "90"), so("SGST", "IGST", "90")]).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(p.cash.is_empty());
    assert!(p.credit_left.is_empty());
}

/// Rule 88A (setting on): credit IGST 180 and CGST 180, liability CGST 180 / SGST 180 (sale
/// 2,000 intra-state). The IGST credit goes to SGST, where no own credit is, and CGST credit
/// pays CGST: no cash. The fixed order (setting off) pays IGST to CGST and leaves SGST 180 in
/// cash with CGST 180 carried forward.
#[test]
fn issue_178_igst_credit_split_to_avoid_cash() {
    let mut k = kernel();
    ok(&mut k, &jr("SI", NOV10, "INR", &[("180300", Some("C-1"), "2360", None), ("860500", None, "-2000", code_of("S1"))]));
    credit(&mut k, "180", "180", "0");
    let p = plan(&k, vec![]).unwrap_or_else(|e| panic!("{e:?}"));
    let rows = |p: &SetOffPlan| p.setoffs.iter().map(|x| (x.credit.clone(), x.liability.clone(), x.amount)).collect::<Vec<_>>();
    assert_eq!(rows(&p), vec![(s("IGST"), s("CGST"), dec("180"))]);
    assert_eq!(p.cash.get("SGST"), Some(&dec("180")));
    k.config.tax.setoff_rule_88a = true;
    let p = plan(&k, vec![]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(rows(&p), vec![(s("IGST"), s("SGST"), dec("180")), (s("CGST"), s("CGST"), dec("180"))]);
    assert!(p.cash.is_empty());
    assert!(p.credit_left.is_empty());
    // The settlement posts no cash line.
    let doc = ok(&mut k, &taxreq(TaxRequest::Settlement(Box::new(settle(vec![])))));
    assert_eq!(on(&doc, "384500"), dec("0"));
    for a in ["232010", "235500", "380900", "381800"] {
        assert_eq!(balance(&k, a), dec("0"), "{a}");
    }
}
