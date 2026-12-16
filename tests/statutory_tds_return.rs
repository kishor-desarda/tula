//! Statutory: TDS / TCS return data (the statutory spec STA-050..054): deductee
//! rows with reason and certificate, challan-wise layout, lower-deduction certificate use,
//! payable reconciliation and the specified-person rate.
#![allow(clippy::type_complexity)]

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::tds_return::*;
use ledger_kernel::tax::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

/// The sample company with TDS 194C (2 %, 20 % without PAN) for V-1 (PAN, nil-deduction
/// certificate LDC-0001 up to 30,000), V-2 (no PAN) and V-4 (PAN, a specified person), and
/// TCS 206C (1 % of the gross) for C-1.
fn kernel4() -> Kernel {
    let mut k = kernel();
    let t = &mut k.config.tax.withholding.types;
    t.insert(s("194C"), WhtType { no_pan_rate: Some(dec("20")), ..wtype("194C", "2") });
    t.insert(s("194J"), wtype("194J", "10"));
    // Type id 195 (its account rule exists) carries a section outside the rule.
    t.insert(s("195"), wtype("194N", "2"));
    t.insert(s("206C"), WhtType { collect: true, base: WhtBase::Gross, unit: None, ..wtype("206C", "1") });
    for v in ["V-2", "V-4"] {
        let p = k.config.partners["V-1"].clone();
        k.config.partners.insert(s(v), p);
    }
    let parts = &mut k.config.tax.partners;
    if let Some(p) = parts.get_mut("V-1") {
        p.wht = vec![PartnerWht {
            exemption: Some(Exemption {
                number: s("LDC-0001"),
                rate: Decimal::ZERO,
                from: Date::new(2026, 4, 1),
                to: Date::new(2027, 3, 31),
                limit: Some(dec("30000")),
            }),
            ..pw("194C")
        }];
    }
    if let Some(p) = parts.get_mut("C-1") {
        p.wht = vec![pw("206C")];
    }
    parts.insert(s("V-2"), PartnerTax { gstin: Some(s("27AABCW3333W1Z3")), state: Some(s("27")), wht: vec![pw("194C")], ..Default::default() });
    parts.insert(
        s("V-4"),
        PartnerTax {
            gstin: Some(s("27AAAPV5555V1Z3")),
            state: Some(s("27")),
            pan: Some(s("AAAPV5555V")),
            wht: vec![pw("194C")],
            ..Default::default()
        },
    );
    k.config.tax.withholding.specified.partners.insert(s("V-4"));
    // The rule as enacted, without the end date of current law (the default).
    k.config.tax.withholding.specified.until = None;
    let tcs = k.config.accounts.get("388100").cloned().map(|a| Account { open_items: true, ..a });
    if let Some(a) = tcs {
        k.config.accounts.insert(s("388100"), a);
    }
    k
}

fn bill(vendor: &str, date: Date, net: &str, gross: &str) -> Request {
    jr("PI", date, "INR", &[("220900", Some(vendor), &format!("-{gross}"), None), ("605000", None, net, code_of("P2"))])
}

fn challan(date: Date, docs: &[&Document], no: &str) -> Request {
    taxreq(TaxRequest::Challan(Box::new(Challan {
        date,
        doc_type: s("PY"),
        account: s("387200"),
        items: docs.iter().map(|d| TaxRef { document: d.number.clone(), index: 0 }).collect(),
        bank: s("111400"),
        challan: s(no),
        user_group: None,
    })))
}

/// Quarter 1 of 2026-27:
/// * a: V-1 10 May 20,000 under the nil certificate: tax 0 (nil row, reason A).
/// * b: V-1 20 May 20,000: 10,000 left on the certificate at 0 + 10,000 at 2 % = 200 (A).
/// * c: V-2 1 June 10,000 without PAN: 20 % = 2,000 (reason C).
/// * e: V-4 5 June 10,000, specified person: max(2 x 2 %, 5 %) = 5 % = 500.
/// * f: V-2 15 June 5,000 without PAN: 1,000, never deposited.
///
/// Quarter 2: d: V-1 2 July 50,000, certificate used up: 2 % = 1,000.
/// Challans: CH-1 7 June (b, c) 2,200; CH-2 10 July (e, d) 1,500.
struct Year {
    k: Kernel,
    a: Document,
    b: Document,
    c: Document,
    d: Document,
    e: Document,
    f: Document,
}

fn year() -> Year {
    let mut k = kernel4();
    let a = ok(&mut k, &bill("V-1", Date::new(2026, 5, 10), "20000", "23600"));
    let b = ok(&mut k, &bill("V-1", Date::new(2026, 5, 20), "20000", "23600"));
    let c = ok(&mut k, &bill("V-2", Date::new(2026, 6, 1), "10000", "11800"));
    let e = ok(&mut k, &bill("V-4", Date::new(2026, 6, 5), "10000", "11800"));
    let f = ok(&mut k, &bill("V-2", Date::new(2026, 6, 15), "5000", "5900"));
    let d = ok(&mut k, &bill("V-1", Date::new(2026, 7, 2), "50000", "59000"));
    ok(&mut k, &challan(Date::new(2026, 6, 7), &[&b, &c], "CH-1"));
    ok(&mut k, &challan(Date::new(2026, 7, 10), &[&e, &d], "CH-2"));
    Year { k, a, b, c, d, e, f }
}

#[test]
fn sta_050_deductee_rows_with_reason_and_certificate() {
    let y = year();
    assert_eq!(on(&y.a, "387200"), Decimal::ZERO);
    assert_eq!(on(&y.b, "387200"), dec("-200"));
    assert_eq!(on(&y.c, "387200"), dec("-2000"));
    assert_eq!(on(&y.d, "387200"), dec("-1000"));
    let rows = deductee_rows(&y.k.config, &y.k.state, "26Q", 2026, 1);
    let got: Vec<(String, Decimal, Decimal, Option<Reason>, Option<&str>, Option<String>, Option<String>)> = rows
        .iter()
        .map(|r| (r.item.document.clone(), r.paid, r.tax, r.reason, r.reason.and_then(Reason::code), r.certificate.clone(), r.challan.clone()))
        .collect();
    let ldc = Some(s("LDC-0001"));
    assert_eq!(
        got,
        vec![
            (y.a.number.clone(), dec("20000"), Decimal::ZERO, Some(Reason::Certificate), Some("A"), ldc.clone(), None),
            (y.b.number.clone(), dec("20000"), dec("200"), Some(Reason::Certificate), Some("A"), ldc, Some(s("CH-1"))),
            (y.c.number.clone(), dec("10000"), dec("2000"), Some(Reason::NoPan), Some("C"), None, Some(s("CH-1"))),
            (y.e.number.clone(), dec("10000"), dec("500"), Some(Reason::SpecifiedPerson), None, None, Some(s("CH-2"))),
            (y.f.number.clone(), dec("5000"), dec("1000"), Some(Reason::NoPan), Some("C"), None, None),
        ]
    );
    // Quarter 2: the July deduction at the normal rate, no reason.
    let q2 = deductee_rows(&y.k.config, &y.k.state, "26Q", 2026, 2);
    assert_eq!(q2.len(), 1);
    assert_eq!((q2[0].tax, q2[0].reason, q2[0].challan_date), (dec("1000"), None, Some(Date::new(2026, 7, 10))));
}

#[test]
fn sta_051_challan_wise_return_layout() {
    let y = year();
    let l = challan_layout(&y.k.config, &y.k.state, "26Q", 2026, 1);
    let blocks: Vec<(String, Date, Decimal, Decimal, Decimal, usize)> =
        l.challans.iter().map(|c| (c.challan.clone(), c.date, c.deposited, c.rows_tax, c.unconsumed, c.rows.len())).collect();
    assert_eq!(
        blocks,
        vec![
            (s("CH-1"), Date::new(2026, 6, 7), dec("2200"), dec("2200"), Decimal::ZERO, 2),
            // CH-2 also pays the July deduction of quarter 2 (1,000).
            (s("CH-2"), Date::new(2026, 7, 10), dec("1500"), dec("500"), dec("1000"), 1),
        ]
    );
    assert_eq!(l.nil_rows.iter().map(|r| r.item.document.clone()).collect::<Vec<_>>(), vec![y.a.number.clone()]);
    assert_eq!(l.without_challan.iter().map(|r| (r.item.document.clone(), r.tax)).collect::<Vec<_>>(), vec![(y.f.number.clone(), dec("1000"))]);
    assert_eq!((l.total_tax, l.total_deposited), (dec("3700"), dec("3700")));
}

#[test]
fn sta_052_lower_deduction_certificate_use() {
    let y = year();
    let at = |date: Date| certificate_use(&y.k.config, &y.k.state, date);
    // 15 May: 20,000 used of 30,000; 400 of tax not deducted (2 % of 20,000).
    let u = at(Date::new(2026, 5, 15));
    assert_eq!(u.len(), 1);
    let x = &u[0];
    assert_eq!((x.number.as_str(), x.partner.as_str(), x.section.as_str()), ("LDC-0001", "V-1", "194C"));
    assert_eq!(
        (x.used, x.remaining, x.tax, x.tax_forgone, x.expired, x.exhausted),
        (dec("20000"), Some(dec("10000")), dec("0"), dec("400"), false, false)
    );
    // 30 June: limit used up (20,000 + 10,000), 600 forgone.
    let x = &at(Date::new(2026, 6, 30))[0];
    assert_eq!((x.used, x.remaining, x.tax_forgone, x.exhausted), (dec("30000"), Some(Decimal::ZERO), dec("600"), true));
    // After 31 March 2027 the certificate has expired.
    assert!(at(Date::new(2027, 4, 30))[0].expired);
}

#[test]
fn sta_053_withholding_payable_reconciliation() {
    let mut y = year();
    // A payment of 300 booked straight to the payable account, outside a challan.
    ok(&mut y.k, &jr("JE", Date::new(2026, 6, 20), "INR", &[("387200", None, "300", None), ("111400", None, "-300", None)]));
    let r = payable_reconciliation(&y.k.config, &y.k.state, Date::new(2026, 6, 30));
    let x = r.iter().find(|x| x.account == "387200").unwrap_or_else(|| panic!("no row"));
    // Credits 200 + 2,000 + 500 + 1,000 = 3,700 less CH-1 2,200 less 300 = 1,200; open: e 500
    // (deposited 10 July) and f 1,000.
    assert_eq!((x.ledger, x.open, x.difference), (dec("1200"), dec("1500"), dec("-300")));
    assert_eq!(x.open_by_section.get("194C"), Some(&dec("1500")));
    // 31 July: 3,700 + 1,000 - 2,200 - 1,500 - 300 = 700; open f 1,000.
    let r = payable_reconciliation(&y.k.config, &y.k.state, Date::new(2026, 7, 31));
    let x = r.iter().find(|x| x.account == "387200").unwrap_or_else(|| panic!("no row"));
    assert_eq!((x.ledger, x.open, x.difference), (dec("700"), dec("1000"), dec("-300")));
}

/// STA-054: specified persons. V-4 194C 2 % -> 5 % (the floor; twice the rate is 4 %);
/// 194J 10 % -> 20 %; V-2 without PAN and specified: 20 % (the higher of the two); a section
/// outside the rule (194N) keeps 2 %; TCS on a sale of 1,18,000 to C-1: 1 % -> 5 % = 5,900;
/// with the rule ending 31 March 2025 (the default, current law) the normal rate applies.
#[test]
fn sta_054_specified_person_higher_rate() {
    let mut k = kernel4();
    let sp = &mut k.config.tax.withholding.specified.partners;
    sp.insert(s("V-2"));
    sp.insert(s("C-1"));
    let a = ok(&mut k, &bill("V-4", Date::new(2026, 5, 10), "10000", "11800"));
    assert_eq!(on(&a, "387200"), dec("-500"));
    assert_eq!(a.wht_items[0].rate, dec("5"));
    let b = ok(&mut k, &bill("V-2", Date::new(2026, 5, 10), "10000", "11800"));
    assert_eq!(on(&b, "387200"), dec("-2000"));
    if let Some(p) = k.config.tax.partners.get_mut("V-4") {
        p.wht = vec![pw("194J")];
    }
    let c = ok(&mut k, &bill("V-4", Date::new(2026, 5, 11), "10000", "11800"));
    assert_eq!(on(&c, "387200"), dec("-2000"));
    if let Some(p) = k.config.tax.partners.get_mut("V-4") {
        p.wht = vec![pw("195")];
    }
    let d = ok(&mut k, &bill("V-4", Date::new(2026, 5, 12), "10000", "11800"));
    assert_eq!(on(&d, "387200"), dec("-200"));
    let sale =
        ok(&mut k, &jr("SI", Date::new(2026, 5, 13), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(on(&sale, "388100"), dec("-5900"));
    k.config.tax.withholding.specified.until = SpecifiedPersons::default().until;
    if let Some(p) = k.config.tax.partners.get_mut("V-4") {
        p.wht = vec![pw("194C")];
    }
    let e = ok(&mut k, &bill("V-4", Date::new(2026, 5, 14), "10000", "11800"));
    assert_eq!(on(&e, "387200"), dec("-200"));
}

/// STA-054 exclusions (Finance Act 2022 and 2023 amendments): a specified person's
/// deduction under 194-IA (1 %) stays 1 % = 100 on 10,000; a non-resident specified person
/// without a permanent establishment in India keeps 10 % = 1,000 under 194J; with one, 20 %
/// = 2,000.
#[test]
fn sta_054_excluded_sections_and_non_residents_without_establishment() {
    let mut k = kernel4();
    k.config.tax.withholding.specified.until = None;
    if let Some(t) = k.config.tax.withholding.types.get_mut("195") {
        t.section = s("194-IA");
        t.rate = dec("1");
    }
    let plain = |date: Date| jr("PI", date, "INR", &[("220900", Some("V-4"), "-10000", None), ("510900", None, "10000", None)]);
    if let Some(p) = k.config.tax.partners.get_mut("V-4") {
        p.wht = vec![pw("195")];
    }
    let a = ok(&mut k, &plain(Date::new(2026, 5, 10)));
    assert_eq!(on(&a, "387200"), dec("-100"));
    if let Some(p) = k.config.tax.partners.get_mut("V-4") {
        p.wht = vec![pw("194J")];
        p.country = Some(s("DE"));
        p.class = PartnerClass::Overseas;
        p.gstin = None;
        p.state = None;
    }
    let b = ok(&mut k, &plain(Date::new(2026, 5, 11)));
    assert_eq!(on(&b, "387200"), dec("-1000"));
    k.config.tax.withholding.specified.non_resident_with_pe.insert(s("V-4"));
    let c = ok(&mut k, &plain(Date::new(2026, 5, 12)));
    assert_eq!(on(&c, "387200"), dec("-2000"));
}
