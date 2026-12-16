//! Tax P7: India statutory data: e-invoice reference with the 24-hour cancellation
//! rule, Input Service Distributor, job work and deemed supply, apportionment of common
//! credit (the tax spec, TAX-036, 181..183).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::tax::*;
use ledger_kernel::tax_gst::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

const JUL1: Date = Date::new(2026, 7, 1);
const JUL20: Date = Date::new(2026, 7, 20);
const AUG15: Date = Date::new(2026, 8, 15);
const NOV15: Date = Date::new(2026, 11, 15);
const NOV16: Date = Date::new(2026, 11, 16);
const NOV30: Date = Date::new(2026, 11, 30);

fn einv(doc: &str, action: EInvoiceAction) -> Request {
    taxreq(TaxRequest::EInvoice(Box::new(EInvoice { date: NOV16, doc_type: s("TX"), document: s(doc), action })))
}

#[test]
fn tax_181_e_invoice_cancellation_only_within_24_hours() {
    let mut k = kernel();
    let inv = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    let ack = Stamp { date: NOV15, minute: 600 };
    ok(&mut k, &einv(&inv.number, EInvoiceAction::Register { irn: s("a1b2c3"), ack }));
    // An invoice with an active IRN cannot be reversed.
    assert_eq!(tax_err(refuse(&mut k, &ledger_kernel::sample::reverse(NOV16, &inv.number))), TaxRefusal::EInvoiceActive(inv.number.clone()));
    assert!(matches!(tax_err(refuse(&mut k, &einv(&inv.number, EInvoiceAction::Register { irn: s("x"), ack }))), TaxRefusal::AlreadyDone(_)));
    // 22 h 20 min later: cancellation allowed, then the reversal.
    ok(&mut k, &einv(&inv.number, EInvoiceAction::Cancel { at: Stamp { date: NOV16, minute: 500 } }));
    ok(&mut k, &ledger_kernel::sample::reverse(NOV16, &inv.number));
    // Another invoice: 25 hours later only a credit note is possible.
    let inv2 = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    ok(&mut k, &einv(&inv2.number, EInvoiceAction::Register { irn: s("d4e5f6"), ack }));
    let late = einv(&inv2.number, EInvoiceAction::Cancel { at: Stamp { date: NOV16, minute: 700 } });
    assert_eq!(tax_err(refuse(&mut k, &late)), TaxRefusal::CancelWindowPassed { document: inv2.number.clone() });
    let h = TaxHeader { original: Some(inv2.number.clone()), ..Default::default() };
    let cn = ok(&mut k, &tj("SI", NOV16, "INR", &[("180300", Some("C-1"), "-1180", None), ("860500", None, "1000", Some(LineTax::default()))], h));
    assert_eq!(cn.tax_data.and_then(|t| t.doc_kind), Some(GstDocKind::CreditNote));
    assert_eq!(k.state.tax.einvoice.get(&inv2.number).map(|e| e.irn.clone()), Some(s("d4e5f6")));
}

#[test]
fn tax_182_input_service_distributor() {
    let mut k = kernel();
    k.config.tax.registrations.insert(s("IS"), Registration { gstin: s("27AAACP1234A2Z4"), state: s("27"), isd: true });
    for (m, a) in [("ISD-CGST", "232010"), ("ISD-SGST", "235000"), ("ISD-IGST", "235500")] {
        k.config.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    // Services billed to the ISD registration: CGST 900 + SGST 900.
    let h = TaxHeader { business_place: Some(s("IS")), ..Default::default() };
    ok(&mut k, &tj("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P1"))], h));
    let r = taxreq(TaxRequest::Isd(Box::new(IsdDistribution {
        date: NOV30,
        doc_type: s("TX"),
        from: s("IS"),
        through: NOV30,
        shares: vec![(s("MH"), dec("60")), (s("KA"), dec("40"))],
    })));
    let doc = ok(&mut k, &r);
    // Maharashtra (same state) keeps CGST 540 + SGST 540; Karnataka receives IGST 360 + 360.
    let per = |gstin: &str, head: &str| -> Decimal {
        k.state
            .order
            .iter()
            .filter_map(|n| k.state.documents.get(n))
            .flat_map(|d| d.tax_items.iter())
            .filter(|t| t.registration.as_deref() == Some(gstin) && t.head.as_deref() == Some(head))
            .map(|t| t.tax_local)
            .sum()
    };
    assert_eq!(per("27AAACP1234A1Z5", "CGST"), dec("540"));
    assert_eq!(per("27AAACP1234A1Z5", "SGST"), dec("540"));
    assert_eq!(per("29AAACP1234A1Z3", "IGST"), dec("720"));
    assert_eq!(per("27AAACP1234A2Z4", "CGST") + per("27AAACP1234A2Z4", "SGST"), dec("0"));
    assert_eq!(doc.tax_data.and_then(|t| t.doc_kind), Some(GstDocKind::IsdInvoice));
    // A normal registration cannot distribute.
    let r = taxreq(TaxRequest::Isd(Box::new(IsdDistribution {
        date: NOV30,
        doc_type: s("TX"),
        from: s("MH"),
        through: NOV30,
        shares: vec![(s("KA"), dec("1"))],
    })));
    assert_eq!(tax_err(refuse(&mut k, &r)), TaxRefusal::DataRequired("an ISD registration"));
}

fn jw(date: Date, action: JobWorkAction) -> Request {
    taxreq(TaxRequest::JobWork(Box::new(JobWork { date, doc_type: s("TX"), action })))
}

#[test]
fn tax_183_job_work_not_returned_in_time_is_a_deemed_supply() {
    let mut k = kernel();
    k.config.tax.job_work_days = Some((30, 90));
    ok(&mut k, &jw(JUL1, JobWorkAction::Out { challan: s("JW-1"), material: s("M-100"), quantity: dec("10"), value: dec("50000"), capital: false }));
    ok(&mut k, &jw(JUL20, JobWorkAction::Back { challan: s("JW-1"), quantity: dec("4") }));
    assert!(job_work_due(&k.config, &k.state, JUL20).is_empty());
    let deemed = jw(AUG15, JobWorkAction::Deemed { challan: s("JW-1"), code: s("S1"), offset_account: s("510900"), business_place: None });
    assert!(matches!(
        tax_err(refuse(
            &mut k,
            &jw(JUL20, JobWorkAction::Deemed { challan: s("JW-1"), code: s("S1"), offset_account: s("510900"), business_place: None })
        )),
        TaxRefusal::Pending(_)
    ));
    let due = job_work_due(&k.config, &k.state, AUG15);
    assert_eq!(due.len(), 1);
    assert_eq!((due[0].outstanding, due[0].value), (dec("6"), dec("30000")));
    // 6 of 10 not back: output tax on 30,000 = CGST 2,700 + SGST 2,700 charged to cost.
    let doc = ok(&mut k, &deemed);
    assert_eq!(on(&doc, "380900"), dec("-2700"));
    assert_eq!(on(&doc, "381800"), dec("-2700"));
    assert_eq!(on(&doc, "510900"), dec("5400"));
    assert!(job_work_due(&k.config, &k.state, AUG15).is_empty());
    let _refused = refuse(&mut k, &jw(AUG15, JobWorkAction::Back { challan: s("JW-1"), quantity: dec("1") }));
}

#[test]
fn tax_036_apportionment_of_common_credit() {
    let mut k = kernel();
    if let Some(c) = k.config.tax.codes.get_mut("P2") {
        c.common_credit = true;
    }
    // Turnover 75,000 taxable + 25,000 exempt: 25 % of the common credit 1,800 is reversed.
    ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "88500", None), ("860500", None, "-75000", code_of("S1"))]));
    ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "25000", None), ("863000", None, "-25000", code_of("E0"))]));
    ok(&mut k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
    let r = taxreq(TaxRequest::Apportion(Box::new(Apportion {
        date: NOV30,
        doc_type: s("TX"),
        from: Date::new(2026, 11, 1),
        to: NOV30,
        business_place: None,
        expense_account: s("510900"),
    })));
    let doc = ok(&mut k, &r);
    assert_eq!(on(&doc, "235500"), dec("-450"));
    assert_eq!(on(&doc, "510900"), dec("450"));
}

fn apportion_req(date: Date) -> Request {
    taxreq(TaxRequest::Apportion(Box::new(Apportion {
        date,
        doc_type: s("TX"),
        from: Date::new(2026, 11, 1),
        to: NOV30,
        business_place: None,
        expense_account: s("510900"),
    })))
}

fn common_credit(k: &mut Kernel) {
    if let Some(c) = k.config.tax.codes.get_mut("P2") {
        c.common_credit = true;
    }
    // Common credit IGST 1,800.
    ok(k, &jr("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11800", None), ("600500", None, "10000", code_of("P2"))]));
}

/// Rule 42: taxable sale 1,000, credit note on it 200, exempt sale 800: total turnover
/// 1,000 - 200 + 800 = 1,600, exempt 800; reversal 1,800 x 800 / 1,600 = 900 (not 720).
#[test]
fn issue_182_apportionment_credit_note_reduces_turnover() {
    let mut k = kernel();
    common_credit(&mut k);
    let inv = ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "1180", None), ("860500", None, "-1000", code_of("S1"))]));
    let h = TaxHeader { original: Some(inv.number.clone()), ..Default::default() };
    ok(&mut k, &tj("SI", NOV16, "INR", &[("180300", Some("C-1"), "-236", None), ("860500", None, "200", Some(LineTax::default()))], h));
    ok(&mut k, &jr("SI", NOV16, "INR", &[("180300", Some("C-1"), "800", None), ("863000", None, "-800", code_of("E0"))]));
    let doc = ok(&mut k, &apportion_req(NOV30));
    assert_eq!(on(&doc, "235500"), dec("-900"));
    assert_eq!(on(&doc, "510900"), dec("900"));
}

/// The November apportionment (75,000 taxable, 25,000 exempt: 450 of 1,800) run again is
/// refused; after a further exempt sale of 25,000 the re-run reverses only the difference:
/// 1,800 x 50,000 / 1,25,000 = 720 less 450 = 270. A run dated after the period keeps the
/// period end as tax date so that it is found again.
#[test]
fn issue_184_apportionment_rerun_posts_only_the_difference() {
    let mut k = kernel();
    common_credit(&mut k);
    ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "88500", None), ("860500", None, "-75000", code_of("S1"))]));
    ok(&mut k, &jr("SI", NOV15, "INR", &[("180300", Some("C-1"), "25000", None), ("863000", None, "-25000", code_of("E0"))]));
    let doc = ok(&mut k, &apportion_req(NOV30));
    assert_eq!(on(&doc, "235500"), dec("-450"));
    assert!(matches!(tax_err(refuse(&mut k, &apportion_req(NOV30))), TaxRefusal::AlreadyDone(_)));
    ok(&mut k, &jr("SI", NOV16, "INR", &[("180300", Some("C-1"), "25000", None), ("863000", None, "-25000", code_of("E0"))]));
    let dec5 = Date::new(2026, 12, 5);
    let doc = ok(&mut k, &apportion_req(dec5));
    assert_eq!(on(&doc, "235500"), dec("-270"));
    assert_eq!(on(&doc, "510900"), dec("270"));
    assert_eq!(doc.tax_items.iter().map(|t| t.tax_date).collect::<Vec<_>>(), vec![NOV30]);
    assert!(matches!(tax_err(refuse(&mut k, &apportion_req(dec5))), TaxRefusal::AlreadyDone(_)));
    assert_eq!(balance(&k, "235500"), dec("1080"));
}

/// Rule 39 / cess: the ISD registration's cess credit of 1,000 goes to a recipient in
/// another state as cess (ISD-CESS account), not as IGST.
#[test]
fn issue_185_isd_cess_stays_cess_across_states() {
    let mut k = kernel();
    k.config.tax.registrations.insert(s("IS"), Registration { gstin: s("27AAACP1234A2Z4"), state: s("27"), isd: true });
    for (no, name) in [("175600", "Input cess"), ("175610", "Input cess (ISD)")] {
        k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
        k.config.tax.accounts.insert(s(no), AccountTax { category: TaxCategory::InputTax, code_optional: false });
    }
    for (m, a) in [("IN-CESS", "175600"), ("ISD-CESS", "175610"), ("ISD-IGST", "235500")] {
        k.config.account_determination.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: s(a),
            credit_account: None,
            modifier: Some(s(m)),
        });
    }
    k.config.tax.codes.insert(s("PC"), code("Input cess 10", TaxKind::Input, vec![comp("IN-CESS", "CESS", "10")]));
    let h = TaxHeader { business_place: Some(s("IS")), ..Default::default() };
    ok(&mut k, &tj("PI", NOV15, "INR", &[("220900", Some("V-1"), "-11000", None), ("607500", None, "10000", code_of("PC"))], h));
    let r = taxreq(TaxRequest::Isd(Box::new(IsdDistribution {
        date: NOV30,
        doc_type: s("TX"),
        from: s("IS"),
        through: NOV30,
        shares: vec![(s("KA"), dec("1"))],
    })));
    let doc = ok(&mut k, &r);
    assert_eq!(on(&doc, "175600"), dec("-1000"));
    assert_eq!(on(&doc, "175610"), dec("1000"));
    assert_eq!(on(&doc, "235500"), dec("0"));
    let ka: Vec<(Option<String>, Decimal)> =
        doc.tax_items.iter().filter(|t| t.registration.as_deref() == Some("29AAACP1234A1Z3")).map(|t| (t.head.clone(), t.tax_local)).collect();
    assert_eq!(ka, vec![(Some(s("CESS")), dec("1000"))]);
}

/// Section 143(3): goods sent 1 July (CGST / SGST 6 %, 9 % from 1 August), not returned: the
/// deemed supply posted on 15 August is taxed on the day sent: 30,000 x 6 % = 1,800 each,
/// tax date 1 July.
#[test]
fn issue_186_job_work_deemed_supply_on_the_day_sent() {
    let mut k = kernel();
    k.config.tax.job_work_days = Some((30, 90));
    let mut cg = comp("OUT-CGST", "CGST", "6");
    cg.rates.push((d(2026, 8, 1), dec("9")));
    let mut sg = comp("OUT-SGST", "SGST", "6");
    sg.rates.push((d(2026, 8, 1), dec("9")));
    k.config.tax.codes.insert(s("SJ"), code("Output CGST + SGST, rate changed 1 Aug", TaxKind::Output, vec![cg, sg]));
    ok(&mut k, &jw(JUL1, JobWorkAction::Out { challan: s("JW-2"), material: s("M-100"), quantity: dec("10"), value: dec("30000"), capital: false }));
    let doc = ok(&mut k, &jw(AUG15, JobWorkAction::Deemed { challan: s("JW-2"), code: s("SJ"), offset_account: s("510900"), business_place: None }));
    assert_eq!(doc.date, AUG15);
    assert_eq!(on(&doc, "380900"), dec("-1800"));
    assert_eq!(on(&doc, "381800"), dec("-1800"));
    assert_eq!(on(&doc, "510900"), dec("3600"));
    assert!(doc.tax_items.iter().all(|t| t.tax_date == JUL1));
}

/// A challan whose value x quantity overflows is refused at dispatch instead of crashing the
/// outstanding-value report later.
#[test]
fn issue_187_job_work_value_overflow_refused() {
    let mut k = kernel();
    let out = JobWorkAction::Out {
        challan: s("JW-3"),
        material: s("M-100"),
        quantity: dec("10000000000"),
        value: dec("10000000000000000000"),
        capital: false,
    };
    assert_eq!(refuse(&mut k, &jw(JUL1, out)), Rejection::Overflow);
    assert!(job_work_due(&k.config, &k.state, AUG15).is_empty());
}
