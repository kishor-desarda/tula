//! Statutory S4: TDS / TCS deposit, return and certificate due dates, the late-filing
//! fee, interest for late deduction and late deposit, return defects and the expense
//! disallowance (the statutory spec STA-042..046, 048).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::tds::*;
use ledger_kernel::tax::*;
use ledger_kernel::withholding::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

#[test]
fn sta_042_deposit_due_dates() {
    let c = cfg();
    // Deducted in May: 7 June; in December: 7 January; in March (last month of the year
    // starting in April): 30 April.
    assert_eq!(deposit_due(&c, Date::new(2026, 5, 10)), Date::new(2026, 6, 7));
    assert_eq!(deposit_due(&c, Date::new(2026, 12, 31)), Date::new(2027, 1, 7));
    assert_eq!(deposit_due(&c, Date::new(2027, 3, 31)), Date::new(2027, 4, 30));
}

#[test]
fn sta_044_045_return_and_certificate_due_dates_and_late_fee() {
    let q: Vec<Date> = (1..=4).map(|x| return_due(2026, x)).collect();
    assert_eq!(q, vec![Date::new(2026, 7, 31), Date::new(2026, 10, 31), Date::new(2027, 1, 31), Date::new(2027, 5, 31)]);
    // Certificates 15 days after the return due date.
    assert_eq!(certificate_due(2026, 1), Date::new(2026, 8, 15));
    assert_eq!(certificate_due(2026, 4), Date::new(2027, 6, 15));
    // Filed 10 days late: 200 x 10 = 2,000; capped at the tax of the return; nothing on time.
    assert_eq!(late_fee(dec("50000"), Date::new(2026, 7, 31), Date::new(2026, 8, 10)), dec("2000"));
    assert_eq!(late_fee(dec("1500"), Date::new(2026, 7, 31), Date::new(2026, 8, 10)), dec("1500"));
    assert_eq!(late_fee(dec("50000"), Date::new(2026, 7, 31), Date::new(2026, 7, 31)), Decimal::ZERO);
    assert_eq!(late_fee(dec("-5"), Date::new(2026, 7, 31), Date::new(2026, 8, 10)), Decimal::ZERO);
}

const MAY10: Date = Date::new(2026, 5, 10);

/// The sample company with TDS 194C (2 %, no threshold) and TDS 194J at payment (10 %) for
/// V-1, TCS 206C (1 % of the gross) for C-1, and two more vendors: V-2 without PAN and V-3
/// abroad (section 195, 10 %).
fn tds_kernel() -> Kernel {
    let mut k = kernel();
    let t = &mut k.config.tax.withholding.types;
    t.insert(s("194C"), wtype("194C", "2"));
    t.insert(s("194J"), WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
    t.insert(s("206C"), WhtType { collect: true, base: WhtBase::Gross, unit: None, ..wtype("206C", "1") });
    t.insert(s("195"), WhtType { unit: None, ..wtype("195", "10") });
    for v in ["V-2", "V-3"] {
        let p = k.config.partners["V-1"].clone();
        k.config.partners.insert(s(v), p);
    }
    let parts = &mut k.config.tax.partners;
    if let Some(p) = parts.get_mut("V-1") {
        p.wht = vec![pw("194C")];
    }
    if let Some(p) = parts.get_mut("C-1") {
        p.wht = vec![pw("206C")];
    }
    parts.insert(s("V-2"), PartnerTax { gstin: Some(s("27AABCW3333W1Z3")), state: Some(s("27")), wht: vec![pw("194C")], ..Default::default() });
    parts.insert(
        s("V-3"),
        PartnerTax { country: Some(s("DE")), class: PartnerClass::Overseas, pan: Some(s("AAACG4444G")), wht: vec![pw("195")], ..Default::default() },
    );
    // The next fiscal year is open too (the return due date falls in it).
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    let tcs = k.config.accounts.get("388100").cloned().map(|a| Account { open_items: true, ..a });
    if let Some(a) = tcs {
        k.config.accounts.insert(s("388100"), a);
    }
    k
}

/// Contract invoice of a domestic vendor: net amount with IGST 18 %.
fn bill(vendor: &str, date: Date, net: &str, gross: &str) -> Request {
    jr("PI", date, "INR", &[("220900", Some(vendor), &format!("-{gross}"), None), ("605000", None, net, code_of("P2"))])
}

fn challan(date: Date, account: &str, doc: &Document, no: &str) -> Request {
    taxreq(TaxRequest::Challan(Box::new(Challan {
        date,
        doc_type: s("PY"),
        account: s(account),
        items: vec![TaxRef { document: doc.number.clone(), index: 0 }],
        bank: s("111400"),
        challan: s(no),
        user_group: None,
    })))
}

fn interest_of(rows: &[InterestRow], doc: &Document) -> (i64, i64, Decimal) {
    let r = rows.iter().find(|r| r.item.document == doc.number).unwrap_or_else(|| panic!("no interest row for {}", doc.number));
    (r.late_deduction_months, r.late_deposit_months, r.interest)
}

/// STA-043: interest under section 201(1A) and 206C(7).
/// * 194C deducted 10 May 2,000, due 7 June, deposited 12 July: 1.5 % x 3 months (May, June,
///   July) = 90 (the build-order example).
/// * Deducted 5 June 1,000, deposited 7 July (the due date): nothing.
/// * Deducted 25 June 1,000, deposited 10 August: calendar months June, July, August = 3 ->
///   45; counted date to date (25 June - 25 July - 10 August) = 2 -> 30.
/// * Deducted 20 August 800, not deposited by 31 October: August..October = 3 -> 4.5 % = 36.
/// * 194J at payment: invoice 10 May 50,000, paid 15 July with TDS 5,000: deducted late,
///   1 % x 3 months (May..July) = 150; deposited 5 August (before 7 August): no deposit
///   interest.
/// * TCS 1,180 collected 10 November, due 7 December, deposited 20 January: 1.5 % x 3 months
///   (November..January) = 53.10 -> 53 (section 206C(7) from April 2025; this test asserted
///   the old 1 %, 35, before issue 240).
#[test]
fn sta_043_interest_for_late_deduction_and_late_deposit() {
    let mut k = tds_kernel();
    let a = ok(&mut k, &bill("V-1", MAY10, "100000", "118000"));
    assert_eq!(on(&a, "387200"), dec("-2000"));
    let b = ok(&mut k, &bill("V-1", Date::new(2026, 6, 5), "50000", "59000"));
    let c = ok(&mut k, &bill("V-1", Date::new(2026, 6, 25), "50000", "59000"));
    let e = ok(&mut k, &bill("V-1", Date::new(2026, 8, 20), "40000", "47200"));
    assert_eq!(on(&e, "387200"), dec("-800"));
    let pa = ok(&mut k, &challan(Date::new(2026, 7, 12), "387200", &a, "0510032-12072026-00001"));
    assert_eq!(lines(&pa), vec![(s("111400"), dec("-2000"), dec("-2000")), (s("387200"), dec("2000"), dec("2000"))]);
    ok(&mut k, &challan(Date::new(2026, 7, 7), "387200", &b, "0510032-07072026-00002"));
    ok(&mut k, &challan(Date::new(2026, 8, 10), "387200", &c, "0510032-10082026-00003"));

    // 194J at payment.
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw("194J")];
    }
    let inv = ok(&mut k, &jr("PI", MAY10, "INR", &[("220900", Some("V-1"), "-59000", None), ("607500", None, "50000", code_of("P2"))]));
    assert!(inv.wht_items.is_empty());
    let cl = clearing(Date::new(2026, 7, 15), "INR", "220900", "V-1", vec![partner_item(&inv, "220900")], "59000", ClearingMode::Full);
    let r = Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
        clearing: cl,
        charges: vec![],
        withholding: true,
        wht_base: None,
        customer_wht: vec![],
    })));
    let p = ok(&mut k, &r);
    assert_eq!((on(&p, "387200"), on(&p, "111400"), on(&p, "220900")), (dec("-5000"), dec("-54000"), dec("59000")));
    ok(&mut k, &challan(Date::new(2026, 8, 5), "387200", &p, "0510032-05082026-00004"));

    // TCS on a scrap sale: 1,00,000 + 18,000 = 1,18,000, TCS 1,180.
    let sale =
        ok(&mut k, &jr("SI", Date::new(2026, 11, 10), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(on(&sale, "388100"), dec("-1180"));
    ok(&mut k, &challan(Date::new(2027, 1, 20), "388100", &sale, "0510032-20012027-00005"));

    let rows = interest(&k.config, &k.state, Date::new(2026, 10, 31));
    assert_eq!(interest_of(&rows, &a), (0, 3, dec("90")));
    let ra = rows.iter().find(|r| r.item.document == a.number).cloned().unwrap_or_else(|| panic!("row"));
    assert_eq!((ra.amount, ra.due, ra.deposited), (dec("2000"), Date::new(2026, 6, 7), Some(Date::new(2026, 7, 12))));
    assert_eq!(interest_of(&rows, &b), (0, 0, dec("0")));
    assert_eq!(interest_of(&rows, &c), (0, 3, dec("45")));
    assert_eq!(interest_of(&rows, &e), (0, 3, dec("36")));
    assert_eq!(rows.iter().find(|r| r.item.document == e.number).and_then(|r| r.deposited), None);
    assert_eq!(interest_of(&rows, &p), (3, 0, dec("150")));
    let rp = rows.iter().find(|r| r.item.document == p.number).cloned().unwrap_or_else(|| panic!("row"));
    assert_eq!((rp.deductible, rp.deducted), (MAY10, Date::new(2026, 7, 15)));
    // The sale is after the key date: not yet in the report.
    assert!(rows.iter().all(|r| r.item.document != sale.number));
    let later = interest(&k.config, &k.state, Date::new(2027, 3, 31));
    assert_eq!(interest_of(&later, &sale), (0, 3, dec("53")));
    // Not deposited by 31 March: August..March = 8 months -> 12 % of 800 = 96.
    assert_eq!(interest_of(&later, &e), (0, 8, dec("96")));

    // Date-to-date counting (setting): 25 June to 10 August is two started months.
    k.config.statutory.tds_interest_date_to_date = true;
    let rows = interest(&k.config, &k.state, Date::new(2026, 10, 31));
    assert_eq!(interest_of(&rows, &c), (0, 2, dec("30")));
    assert_eq!(interest_of(&rows, &a), (0, 3, dec("90")));
}

/// STA-046: return defects. V-1 (valid PAN, deposited): none. V-2 without PAN: PAN missing,
/// no challan; once the type carries the 20 % rate for deductees without PAN, the 2 %
/// deduction made before is flagged too. V-3 with a malformed PAN: PAN malformed, no
/// challan. A deduction of another fiscal year is not in the list.
#[test]
fn sta_046_return_defects() {
    let mut k = tds_kernel();
    let a = ok(&mut k, &bill("V-1", MAY10, "100000", "118000"));
    ok(&mut k, &challan(Date::new(2026, 6, 5), "387200", &a, "0510032-05062026-00001"));
    let b = ok(&mut k, &bill("V-2", MAY10, "10000", "11800"));
    assert_eq!(on(&b, "387200"), dec("-200"));
    if let Some(p) = k.config.tax.partners.get_mut("V-3") {
        p.pan = Some(s("AAACG444G"));
    }
    let c = ok(&mut k, &jr("PI", MAY10, "INR", &[("220900", Some("V-3"), "-10000", None), ("510900", None, "10000", None)]));
    assert_eq!(on(&c, "387200"), dec("-1000"));
    ok(&mut k, &bill("V-2", Date::new(2027, 4, 2), "10000", "11800"));
    let fy = Date::new(2026, 4, 1);
    let rows: Vec<(String, Vec<&str>)> = defects(&k.config, &k.state, fy).into_iter().map(|r| (r.item.document, r.defects)).collect();
    assert_eq!(rows, vec![(b.number.clone(), vec!["PAN missing", "no challan"]), (c.number.clone(), vec!["PAN malformed", "no challan"])]);
    if let Some(t) = k.config.tax.withholding.types.get_mut("194C") {
        t.no_pan_rate = Some(dec("20"));
    }
    let rows = defects(&k.config, &k.state, fy);
    assert_eq!(rows[0].defects, vec!["PAN missing", "higher rate without PAN not applied", "no challan"]);
}

/// STA-048: deductions of the year not deposited by the return due date (31 October 2027).
/// Resident contractor 1,00,000 deposited in time: allowed. Resident 50,000 deposited
/// 15 November 2027 (after the due date) and resident 40,000 never deposited: 30 % disallowed
/// = 15,000 and 12,000. Non-resident 10,000 (section 195) not deposited: all of it. Tax
/// collected at source is not an expense and stays out.
#[test]
fn sta_048_expense_disallowance_for_tax_not_deposited() {
    let mut k = tds_kernel();
    let a = ok(&mut k, &bill("V-1", MAY10, "100000", "118000"));
    ok(&mut k, &challan(Date::new(2026, 6, 5), "387200", &a, "0510032-05062026-00001"));
    let b = ok(&mut k, &bill("V-1", Date::new(2026, 9, 1), "50000", "59000"));
    ok(&mut k, &challan(Date::new(2027, 11, 15), "387200", &b, "0510032-15112027-00002"));
    let c = ok(&mut k, &bill("V-1", Date::new(2027, 3, 20), "40000", "47200"));
    let f = ok(&mut k, &jr("PI", MAY10, "INR", &[("220900", Some("V-3"), "-10000", None), ("510900", None, "10000", None)]));
    ok(&mut k, &jr("SI", Date::new(2026, 11, 10), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    let rows = disallowance(&k.config, &k.state, Date::new(2026, 4, 1), Date::new(2027, 10, 31));
    let got: Vec<(String, Decimal, Decimal, bool, Decimal)> =
        rows.iter().map(|r| (r.item.document.clone(), r.base, r.tax, r.resident, r.disallowed)).collect();
    assert_eq!(
        got,
        vec![
            (b.number.clone(), dec("50000"), dec("1000"), true, dec("15000.00")),
            (c.number.clone(), dec("40000"), dec("800"), true, dec("12000.00")),
            (f.number.clone(), dec("10000"), dec("1000"), false, dec("10000")),
        ]
    );
    let total: Decimal = rows.iter().map(|r| r.disallowed).sum();
    assert_eq!(total, dec("37000"));
}

/// Receipt from C-1 of an invoice of 1,18,000 with tax deducted by the customer (194J).
fn customer_deduction(k: &mut Kernel, inv_date: Date, paid: Date, net: &str, gross: &str, tds: &str) {
    let inv = ok(k, &jr("SI", inv_date, "INR", &[("180300", Some("C-1"), gross, None), ("860500", None, &format!("-{net}"), code_of("S1"))]));
    let c = clearing(paid, "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], gross, ClearingMode::Full);
    let cw = CustomerWht { wtype: s("CUST-194J"), amount: dec(tds), base: Some(dec(net)) };
    ok(
        k,
        &Request::Tax(TaxRequest::Payment(Box::new(TaxPayment {
            clearing: c,
            charges: vec![],
            withholding: false,
            wht_base: None,
            customer_wht: vec![cw],
        }))),
    );
}

/// STA-047: tax deducted by C-1 (10 % of 1,00,000 in July = quarter 2 and of 50,000 in
/// November = quarter 3; 2,000 in February = quarter 4) against the tax credit statement:
/// quarter 2 shows 10,000 (matched), quarter 3 4,000 (differs from 5,000), quarter 4 nothing
/// yet (no credit), and the statement has 1,500 under section 194C not booked.
#[test]
fn sta_047_customer_deductions_against_the_tax_credit_statement() {
    let mut k = tds_kernel();
    k.config.tax.withholding.types.insert(s("CUST-194J"), WhtType { customer: true, ..wtype("194J", "10") });
    if let Some(p) = k.config.tax.partners.get_mut("C-1") {
        p.wht.clear();
    }
    customer_deduction(&mut k, Date::new(2026, 7, 1), Date::new(2026, 7, 20), "100000", "118000", "10000");
    customer_deduction(&mut k, Date::new(2026, 11, 1), Date::new(2026, 11, 20), "50000", "59000", "5000");
    customer_deduction(&mut k, Date::new(2027, 2, 1), Date::new(2027, 2, 20), "20000", "23600", "2000");
    let line = |section: &str, quarter: u32, amount: &str| CreditLine { partner: s("C-1"), section: s(section), quarter, amount: dec(amount) };
    let stmt = vec![line("194J", 2, "10000"), line("194J", 3, "4000"), line("194C", 3, "1500")];
    let rows: Vec<(String, u32, Decimal, Decimal, CreditMatch)> = credit_matching(&k.config, &k.state, Date::new(2026, 4, 1), &stmt)
        .into_iter()
        .map(|r| (r.section, r.quarter, r.books, r.statement, r.status))
        .collect();
    assert_eq!(
        rows,
        vec![
            (s("194C"), 3, Decimal::ZERO, dec("1500"), CreditMatch::OnlyStatement),
            (s("194J"), 2, dec("10000"), dec("10000"), CreditMatch::Matched),
            (s("194J"), 3, dec("5000"), dec("4000"), CreditMatch::Differs),
            (s("194J"), 4, dec("2000"), Decimal::ZERO, CreditMatch::OnlyBooks),
        ]
    );
}

/// Issue 240 (STA-043): tax collected at source and paid late bears 1 % a month up to March
/// 2025 and 1.5 % from April 2025. TCS 1,180 (1 % of 1,18,000) collected 10 February 2025,
/// due 7 March 2025, paid 20 May 2025:
/// * calendar months February, March (1 % each) and April, May (1.5 % each) = 5 % -> 59.00;
/// * date to date (10 Feb - 10 Mar at 1 %; 10 Mar - 10 Apr, 10 Apr - 10 May and the started
///   month to 20 May at 1.5 %, each running into April 2025 or later) = 5.5 % -> 64.90 -> 65.
#[test]
fn issue_240_tcs_paid_late_rate_by_period() {
    let mut k = tds_kernel();
    for y in [2024, 2025] {
        for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
            k.config.periods.push(PeriodRule::new(kind, y, 1, 16));
        }
    }
    let usd = k.config.rates.iter().find(|r| r.from == "USD" && r.to == "INR").cloned();
    if let Some(r) = usd {
        k.config.rates.push(Rate { valid_from: Date::new(2024, 4, 1), ..r });
    }
    let sale =
        ok(&mut k, &jr("SI", Date::new(2025, 2, 10), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(on(&sale, "388100"), dec("-1180"));
    ok(&mut k, &challan(Date::new(2025, 5, 20), "388100", &sale, "0510032-20052025-00001"));
    let rows = interest(&k.config, &k.state, Date::new(2025, 5, 31));
    assert_eq!(interest_of(&rows, &sale), (0, 4, dec("59")));
    let r = rows.iter().find(|r| r.item.document == sale.number).cloned().unwrap_or_else(|| panic!("row"));
    assert_eq!(r.due, Date::new(2025, 3, 7));
    k.config.statutory.tds_interest_date_to_date = true;
    let rows = interest(&k.config, &k.state, Date::new(2025, 5, 31));
    assert_eq!(interest_of(&rows, &sale), (0, 4, dec("65")));
}

/// Issue 241 (STA-042): deposit due dates by section, recipient type and kind, configured
/// rules, holidays and credit memos.
/// * TCS of March: 7 April (not 30 April). TDS 194C of May: 7 June; of March: 30 April.
/// * 194-IA of May: 31 May + 30 days = 30 June; 194IB of March: 30 April; 194M of January
///   2027: 31 January + 30 days = 2 March 2027.
/// * 194S of June: 7 July; by a specified person 30 June + 30 days = 30 July.
/// * Configured rule 194J to individuals 10 days after the month end: May -> 10 June; to a
///   company the law applies (7 June).
/// * Holidays 7 and 8 June 2026: 194C of May moves to 9 June.
/// * A credit memo of 5 April 2027 giving back tax of an invoice of 20 March 2027 takes the
///   invoice's due date, 30 April 2027 (its own month would give 7 May 2027).
/// * Interest: TCS 1,180 collected 15 March 2027, due 7 April, paid 20 April 2027: March and
///   April at 1.5 % = 3 % -> 35.40 -> 35 (with the old 30 April due date: nothing).
#[test]
fn issue_241_deposit_due_by_section_recipient_and_holiday() {
    let c = cfg();
    let key = |section: &'static str, collected: bool| DueKey { section, recipient: None, collected };
    assert_eq!(deposit_due_for(&c, Date::new(2027, 3, 15), &key("206C", true)), Date::new(2027, 4, 7));
    assert_eq!(deposit_due_for(&c, Date::new(2026, 5, 10), &key("194C", false)), Date::new(2026, 6, 7));
    assert_eq!(deposit_due_for(&c, Date::new(2027, 3, 31), &key("194C", false)), Date::new(2027, 4, 30));
    assert_eq!(deposit_due_for(&c, Date::new(2026, 5, 10), &key("194-IA", false)), Date::new(2026, 6, 30));
    assert_eq!(deposit_due_for(&c, Date::new(2027, 3, 31), &key("194IB", false)), Date::new(2027, 4, 30));
    assert_eq!(deposit_due_for(&c, Date::new(2027, 1, 15), &key("194M", false)), Date::new(2027, 3, 2));
    assert_eq!(deposit_due_for(&c, Date::new(2026, 6, 10), &key("194S", false)), Date::new(2026, 7, 7));
    let mut c2 = c.clone();
    c2.statutory.deductor_vda_specified_person = true;
    assert_eq!(deposit_due_for(&c2, Date::new(2026, 6, 10), &key("194S", false)), Date::new(2026, 7, 30));

    c2.statutory.deposit_rules =
        vec![DepositRule { section: Some(s("194J")), recipient: Some(Recipient::Individual), days_after_month_end: 10, ..Default::default() }];
    let ind = DueKey { section: "194J", recipient: Some(Recipient::Individual), collected: false };
    let co = DueKey { section: "194J", recipient: Some(Recipient::Company), collected: false };
    assert_eq!(deposit_due_for(&c2, Date::new(2026, 5, 10), &ind), Date::new(2026, 6, 10));
    assert_eq!(deposit_due_for(&c2, Date::new(2026, 5, 10), &co), Date::new(2026, 6, 7));

    c2.statutory.holidays = [Date::new(2026, 6, 7), Date::new(2026, 6, 8)].into_iter().collect();
    assert_eq!(deposit_due_for(&c2, Date::new(2026, 5, 10), &key("194C", false)), Date::new(2026, 6, 9));
    assert_eq!(deposit_due(&c2, Date::new(2026, 5, 10)), Date::new(2026, 6, 9));

    // Credit memo giving back the tax of a March invoice.
    let mut k = tds_kernel();
    let inv = ok(&mut k, &bill("V-1", Date::new(2027, 3, 20), "100000", "118000"));
    assert_eq!(on(&inv, "387200"), dec("-2000"));
    let w = inv.wht_items.first().cloned().unwrap_or_else(|| panic!("no withholding"));
    assert_eq!(item_deposit_due(&k.config, &k.state, &inv, &w), Date::new(2027, 4, 30));
    let mut memo = inv.clone();
    memo.number = s("CM-1");
    memo.date = Date::new(2027, 4, 5);
    let vendor_item = partner_item(&inv, "220900");
    for l in memo.lines.iter_mut() {
        l.local = -l.local;
        if l.account == "220900" {
            l.invoice_ref = Some(vendor_item.clone());
        }
    }
    let mut back = w.clone();
    (back.date, back.amount_local) = (Date::new(2027, 4, 5), dec("2000"));
    memo.wht_items = vec![back.clone()];
    assert_eq!(item_deposit_due(&k.config, &k.state, &memo, &back), Date::new(2027, 4, 30));
    // Without the reference it is due by its own month: 7 May 2027.
    for l in memo.lines.iter_mut() {
        l.invoice_ref = None;
    }
    assert_eq!(item_deposit_due(&k.config, &k.state, &memo, &back), Date::new(2027, 5, 7));

    // TCS of March paid 20 April: due 7 April, March and April late.
    let sale =
        ok(&mut k, &jr("SI", Date::new(2027, 3, 15), "INR", &[("180300", Some("C-1"), "118000", None), ("860500", None, "-100000", code_of("S1"))]));
    assert_eq!(on(&sale, "388100"), dec("-1180"));
    ok(&mut k, &challan(Date::new(2027, 4, 20), "388100", &sale, "0510032-20042027-00001"));
    let rows = interest(&k.config, &k.state, Date::new(2027, 4, 30));
    assert_eq!(interest_of(&rows, &sale), (0, 2, dec("35")));
    let r = rows.iter().find(|r| r.item.document == sale.number).cloned().unwrap_or_else(|| panic!("row"));
    assert_eq!(r.due, Date::new(2027, 4, 7));
}

/// Issue 243 (STA-044/045): the collection statement up to 2025-26 was due 15 July,
/// 15 October, 15 January and 15 May with certificates 15 days later (30 July ... 30 May);
/// from 2026-27 it follows the deduction statements (31 July ... 31 May, certificates
/// 15 August ... 15 June). Deduction statements are unchanged.
#[test]
fn issue_243_collection_return_and_certificate_due_by_period() {
    let old: Vec<Date> = (1..=4).map(|q| return_due_of(2025, q, true)).collect();
    assert_eq!(old, vec![Date::new(2025, 7, 15), Date::new(2025, 10, 15), Date::new(2026, 1, 15), Date::new(2026, 5, 15)]);
    let old_cert: Vec<Date> = (1..=4).map(|q| certificate_due_of(2025, q, true)).collect();
    assert_eq!(old_cert, vec![Date::new(2025, 7, 30), Date::new(2025, 10, 30), Date::new(2026, 1, 30), Date::new(2026, 5, 30)]);
    let new: Vec<Date> = (1..=4).map(|q| return_due_of(2026, q, true)).collect();
    assert_eq!(new, vec![Date::new(2026, 7, 31), Date::new(2026, 10, 31), Date::new(2027, 1, 31), Date::new(2027, 5, 31)]);
    assert_eq!(certificate_due_of(2026, 3, true), Date::new(2027, 2, 15));
    assert_eq!(return_due_of(2025, 2, false), Date::new(2025, 10, 31));
    assert_eq!(certificate_due_of(2025, 4, false), Date::new(2026, 6, 15));
}
