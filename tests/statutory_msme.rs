//! Statutory S6 and S7: section 43B(h) for micro and small suppliers, the MSMED Act
//! disclosure with its compound interest, the half-yearly MSME return, statutory dues for the
//! auditor's report (CARO 3(vii)(a)), section 43B dues and the related-party / struck-off
//! company register (the statutory spec STA-082, 084, 085, 090, 097, 098).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::caro::*;
use ledger_kernel::statutory::msme::*;
use ledger_kernel::statutory::*;
use ledger_kernel::tax::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

const FY: Date = Date::new(2026, 4, 1);
const MAR31: Date = Date::new(2027, 3, 31);

/// The tax sample with fiscal years 2025 to 2027 open and vendors V-2 (small, no written
/// agreement), V-3 (medium) and V-4 (micro trader) besides V-1 (micro, 45 days agreed).
fn kernel3() -> Kernel {
    let mut k = kernel();
    for y in [2025, 2027] {
        for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
            k.config.periods.push(PeriodRule::new(kind, y, 1, 16));
        }
    }
    // A rate for the group currency in fiscal year 2025.
    let usd = k.config.rates.iter().find(|r| r.from == "USD" && r.to == "INR").cloned();
    if let Some(r) = usd {
        k.config.rates.push(Rate { valid_from: Date::new(2025, 4, 1), ..r });
    }
    for v in ["V-2", "V-3", "V-4"] {
        let p = k.config.partners["V-1"].clone();
        k.config.partners.insert(s(v), p);
        k.config.tax.partners.insert(s(v), PartnerTax { state: Some(s("27")), ..Default::default() });
    }
    let m = &mut k.config.statutory.msme;
    m.insert(
        s("V-1"),
        MsmeData { category: MsmeCategory::Micro, registration: Some(s("UDYAM-MH-26-0012345")), trader: false, agreed_days: Some(45) },
    );
    m.insert(s("V-2"), MsmeData { category: MsmeCategory::Small, registration: Some(s("UDYAM-MH-26-0067890")), trader: false, agreed_days: None });
    m.insert(s("V-3"), MsmeData { category: MsmeCategory::Medium, ..Default::default() });
    m.insert(s("V-4"), MsmeData { category: MsmeCategory::Micro, trader: true, ..Default::default() });
    k.config.statutory.msme_bank_rate = Some(dec("6.5"));
    k
}

/// Vendor invoice without tax: Dr purchases / Cr vendor.
fn purchase(k: &mut Kernel, vendor: &str, date: Date, amount: &str) -> Document {
    ok(k, &jr("PI", date, "INR", &[("220900", Some(vendor), &format!("-{amount}"), None), ("510900", None, amount, None)]))
}

fn settle(k: &mut Kernel, vendor: &str, inv: &Document, date: Date, amount: &str) -> Document {
    ok(k, &pay(clearing(date, "INR", "220900", vendor, vec![partner_item(inv, "220900")], amount, ClearingMode::Full)))
}

struct Book {
    a: Document,
    b: Document,
    c: Document,
    d: Document,
    f: Document,
}

/// Invoices of fiscal year 2026 (April 2026 - March 2027) and two of 2025:
/// * A: V-1, 1 Mar 2027, 1,00,000, limit 15 Apr (45 days), paid 10 Apr 2027.
/// * B: V-1, 1 Jan 2027, 60,000, limit 15 Feb, paid 25 Feb 2027 (late, same year).
/// * C: V-1, 10 Jan 2027, 50,000, limit 24 Feb, unpaid.
/// * D: V-2, 20 Mar 2027, 30,000, limit 4 Apr (15 days, no agreement), unpaid.
/// * E: V-3 (medium) 10 Jan 2027 40,000 and V-4 (trader) 10 Jan 2027 25,000: not covered.
/// * F: V-1, 1 Feb 2026, 20,000, limit 18 Mar 2026, paid 10 May 2026 (disallowed in 2025).
/// * G: V-1, 1 Jan 2026, 10,000, limit 15 Feb 2026, paid 1 Mar 2026 (late, in 2025).
fn book() -> (Kernel, Book) {
    let mut k = kernel3();
    let f = purchase(&mut k, "V-1", Date::new(2026, 2, 1), "20000");
    let g = purchase(&mut k, "V-1", Date::new(2026, 1, 1), "10000");
    settle(&mut k, "V-1", &g, Date::new(2026, 3, 1), "10000");
    settle(&mut k, "V-1", &f, Date::new(2026, 5, 10), "20000");
    let b = purchase(&mut k, "V-1", Date::new(2027, 1, 1), "60000");
    let c = purchase(&mut k, "V-1", Date::new(2027, 1, 10), "50000");
    purchase(&mut k, "V-3", Date::new(2027, 1, 10), "40000");
    purchase(&mut k, "V-4", Date::new(2027, 1, 10), "25000");
    settle(&mut k, "V-1", &b, Date::new(2027, 2, 25), "60000");
    let a = purchase(&mut k, "V-1", Date::new(2027, 3, 1), "100000");
    let d = purchase(&mut k, "V-2", Date::new(2027, 3, 20), "30000");
    settle(&mut k, "V-1", &a, Date::new(2027, 4, 10), "100000");
    (k, Book { a, b, c, d, f })
}

fn status_of(rows: &[Row43Bh], doc: &Document) -> Option<Status43Bh> {
    rows.iter().find(|r| r.item.document == doc.number).map(|r| r.status)
}

/// STA-082: section 43B(h) for fiscal year 2026. With payments known to 30 April 2027: A paid
/// within its 45 days (after the year end) is deductible; B paid late but in the year is
/// deductible; C unpaid past its limit is disallowed (50,000); D's limit runs past the year
/// end (pending); F, disallowed in 2025 and paid in May 2026, is allowed now (20,000); G was
/// paid in 2025 and is not of interest; medium enterprises and traders are not covered. Known
/// only to 31 March, A is pending.
#[test]
fn sta_082_section_43bh_disallowance() {
    let (k, x) = book();
    let rows = section_43bh(&k.config, &k.state, FY, Date::new(2027, 4, 30));
    assert_eq!(rows.len(), 5);
    assert_eq!(status_of(&rows, &x.a), Some(Status43Bh::PaidInTime));
    assert_eq!(status_of(&rows, &x.b), Some(Status43Bh::PaidLateSameYear));
    assert_eq!(status_of(&rows, &x.c), Some(Status43Bh::Disallowed));
    assert_eq!(status_of(&rows, &x.d), Some(Status43Bh::Pending));
    assert_eq!(status_of(&rows, &x.f), Some(Status43Bh::AllowedFromEarlier));
    let c = rows.iter().find(|r| r.item.document == x.c.number).cloned().unwrap_or_else(|| panic!("C"));
    assert_eq!(
        (c.partner.as_str(), c.accepted, c.amount, c.limit, c.paid_on),
        ("V-1", Date::new(2027, 1, 10), dec("50000"), Date::new(2027, 2, 24), None)
    );
    let d = rows.iter().find(|r| r.item.document == x.d.number).cloned().unwrap_or_else(|| panic!("D"));
    assert_eq!(d.limit, Date::new(2027, 4, 4));
    // STA-081: days agreed in writing count up to 45, without agreement 15.
    let m = |agreed: Option<i64>| MsmeData { agreed_days: agreed, ..Default::default() };
    assert_eq!([allowed_days(&m(Some(60))), allowed_days(&m(Some(30))), allowed_days(&m(None))], [45, 30, 15]);
    assert_eq!(totals_43bh(&rows), (dec("50000"), dec("20000")));
    let at_year_end = section_43bh(&k.config, &k.state, FY, MAR31);
    assert_eq!(status_of(&at_year_end, &x.a), Some(Status43Bh::Pending));
    // Fiscal year 2025: F disallowed (20,000), G paid late but in the year.
    let prev = section_43bh(&k.config, &k.state, Date::new(2025, 4, 1), Date::new(2026, 3, 31));
    assert_eq!(totals_43bh(&prev), (dec("20000"), Decimal::ZERO));
    assert_eq!(prev.iter().filter(|r| r.status == Status43Bh::PaidLateSameYear).count(), 1);
}

/// Issue 242 (STA-082): section 43B(h) allows the sum actually paid within the limit.
/// * P: V-1 (micro, 45 days), 1 Jan 2027, 1,00,000, limit 15 Feb 2027; partial payments
///   40,000 on 10 Feb and 35,000 on 10 Mar, 25,000 unpaid at 31 March: paid in time 40,000,
///   paid late in the year 35,000, disallowed 25,000.
/// * Q: V-2 (small, no agreement, 15 days), 1 Feb 2027, 50,000, limit 16 Feb 2027; paid
///   30,000 on 10 Feb leaving a residual item of 20,000, paid on 20 April 2027: paid in time
///   30,000, disallowed 20,000 (the residual item is part of Q, not an invoice of its own);
///   settled in full on 20 April.
/// * Fiscal year 2027 (payments to 30 April 2027): Q's 20,000 is allowed now; nothing of P.
#[test]
fn issue_242_section_43bh_partial_payments() {
    let mut k = kernel3();
    let p = purchase(&mut k, "V-1", Date::new(2027, 1, 1), "100000");
    let part = |k: &mut Kernel, inv: &Document, date: Date, amount: &str, mode: ClearingMode| {
        let vendor = if inv.lines.iter().any(|l| l.partner.as_deref() == Some("V-1")) { "V-1" } else { "V-2" };
        ok(k, &Request::Clearing(clearing(date, "INR", "220900", vendor, vec![partner_item(inv, "220900")], amount, mode)))
    };
    part(&mut k, &p, Date::new(2027, 2, 10), "40000", ClearingMode::Partial);
    part(&mut k, &p, Date::new(2027, 3, 10), "35000", ClearingMode::Partial);
    let q = purchase(&mut k, "V-2", Date::new(2027, 2, 1), "50000");
    let r = part(&mut k, &q, Date::new(2027, 2, 10), "30000", ClearingMode::Residual);
    let residual = r.lines.iter().find(|l| l.account == "220900" && l.local < Decimal::ZERO).cloned().unwrap_or_else(|| panic!("residual"));
    assert_eq!(residual.local, dec("-20000"));
    let res_item = ItemRef { document: r.number.clone(), line: residual.no };
    ok(&mut k, &Request::Clearing(clearing(Date::new(2027, 4, 20), "INR", "220900", "V-2", vec![res_item], "20000", ClearingMode::Full)));

    let rows = section_43bh(&k.config, &k.state, FY, Date::new(2027, 4, 30));
    let got: Vec<(String, Status43Bh, Decimal, Option<Date>)> =
        rows.iter().map(|r| (r.item.document.clone(), r.status, r.amount, r.paid_on)).collect();
    assert_eq!(
        got,
        vec![
            (p.number.clone(), Status43Bh::PaidInTime, dec("40000"), None),
            (p.number.clone(), Status43Bh::PaidLateSameYear, dec("35000"), None),
            (p.number.clone(), Status43Bh::Disallowed, dec("25000"), None),
            (q.number.clone(), Status43Bh::PaidInTime, dec("30000"), Some(Date::new(2027, 4, 20))),
            (q.number.clone(), Status43Bh::Disallowed, dec("20000"), Some(Date::new(2027, 4, 20))),
        ]
    );
    assert_eq!(rows.first().map(|r| r.limit), Some(Date::new(2027, 2, 15)));
    assert_eq!(totals_43bh(&rows), (dec("45000"), Decimal::ZERO));
    let next = section_43bh(&k.config, &k.state, Date::new(2027, 4, 1), Date::new(2027, 4, 30));
    let got: Vec<(String, Status43Bh, Decimal)> = next.iter().map(|r| (r.item.document.clone(), r.status, r.amount)).collect();
    assert_eq!(got, vec![(q.number.clone(), Status43Bh::AllowedFromEarlier, dec("20000"))]);
    assert_eq!(totals_43bh(&next), (Decimal::ZERO, dec("20000")));
}

/// STA-083 interest and STA-084 disclosure for fiscal year 2026, bank rate 6.5 % (19.5 % a
/// year, 1.625 % a month):
/// * B 60,000, 15 Feb to 25 Feb: 10 days simple: 60,000 x 19.5 % x 10 / 365 = 320.55.
/// * F 20,000, 18 Mar 2026 to 10 May 2026: one month 325 -> 20,325, then 22 days:
///   20,325 x 19.5 % x 22 / 365 = 238.89; 563.89.
/// * C 50,000 unpaid, 24 Feb to 31 Mar: one month 812.50 -> 50,812.50, then 7 days 190.02;
///   1,002.52.
/// * G (paid late in 2025): 10,000 x 19.5 % x 14 / 365 = 74.79, carried.
///
/// (i) principal unpaid A + C + D = 1,80,000, interest 1,002.52; (ii) paid late B + F =
/// 80,000 with interest 884.44; accrued and unpaid 1,002.52 + 884.44 + 74.79 = 1,961.75.
#[test]
fn sta_084_msmed_disclosure_with_compound_interest() {
    let r = dec("6.5");
    assert_eq!(msmed_interest(dec("60000"), Date::new(2027, 2, 15), Date::new(2027, 2, 25), r), Ok(dec("320.55")));
    assert_eq!(msmed_interest(dec("20000"), Date::new(2026, 3, 18), Date::new(2026, 5, 10), r), Ok(dec("563.89")));
    assert_eq!(msmed_interest(dec("50000"), Date::new(2027, 2, 24), MAR31, r), Ok(dec("1002.52")));
    assert_eq!(msmed_interest(dec("10000"), Date::new(2026, 2, 15), Date::new(2026, 3, 1), r), Ok(dec("74.79")));
    assert_eq!(msmed_interest(dec("10000"), Date::new(2026, 2, 15), Date::new(2026, 2, 15), r), Ok(Decimal::ZERO));
    let (k, _) = book();
    let got = msmed_disclosure(&k.config, &k.state, FY).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        got,
        MsmedDisclosure {
            principal_unpaid: dec("180000"),
            interest_unpaid: dec("1002.52"),
            paid_late: dec("80000"),
            interest_paid_late: dec("884.44"),
            interest_accrued: dec("1961.75"),
        }
    );
}

/// STA-085: half-yearly MSME return. At 31 March 2027 only C (10 January, 80 days) is owed
/// to a covered supplier for more than 45 days; A (30 days) and D (11 days) are not, the
/// medium enterprise and the trader are not covered. At 31 March 2026 F (1 February, 58 days)
/// was; G was paid.
#[test]
fn sta_085_half_yearly_msme_return() {
    let (k, x) = book();
    let rows = msme1(&k.config, &k.state, MAR31);
    let got: Vec<(String, Option<String>, String, Decimal, i64)> =
        rows.into_iter().map(|r| (r.partner, r.registration, r.item.document, r.amount, r.days)).collect();
    assert_eq!(got, vec![(s("V-1"), Some(s("UDYAM-MH-26-0012345")), x.c.number.clone(), dec("50000"), 80)]);
    let prev = msme1(&k.config, &k.state, Date::new(2026, 3, 31));
    assert_eq!(prev.iter().map(|r| (r.item.document.clone(), r.days)).collect::<Vec<_>>(), vec![(x.f.number.clone(), 58)]);
    assert!(msme1(&k.config, &k.state, Date::new(2026, 9, 30)).is_empty());
}

/// Dues accounts: provident fund (due the 15th of the next month, section 43B), bonus (due when
/// booked, section 43B) and TDS (due the 7th, not section 43B).
fn dues_kernel() -> Kernel {
    let mut k = kernel3();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    k.config.accounts.insert(s("279100"), gl("Provident fund payable"));
    k.config.accounts.insert(s("279200"), gl("Bonus payable"));
    k.config.accounts.insert(s("490000"), gl("Salaries and contributions"));
    let due =
        |account: &str, name: &str, due_day: Option<u32>, section_43b: bool| DuesAccount { account: s(account), name: s(name), due_day, section_43b };
    k.config.statutory.dues =
        vec![due("279100", "Provident fund", Some(15), true), due("279200", "Bonus", None, true), due("387200", "TDS", Some(7), false)];
    k
}

fn dues(k: &mut Kernel, date: Date, expense: &str, account: &str, amount: &str) {
    ok(k, &jr("JE", date, "INR", &[(expense, None, amount, None), (account, None, &format!("-{amount}"), None)]));
}

/// STA-090 and STA-098. Provident fund 12,000 booked 30 June 2026 (due 15 July), 5,000 paid
/// 10 August, 8,000 booked 31 October (due 15 November); bonus 50,000 booked 31 March 2027;
/// TDS 3,000 booked 30 September 2026; 10,000 provident fund paid 15 September 2027, bonus paid
/// 30 November 2027.
/// * CARO at 31 March 2027: what is left of June (7,000, first in first out) is more than six
///   months past 15 July; October (due 15 November, six months to 15 May) is not; TDS
///   (due 7 October, six months to 7 April) is not.
/// * Section 43B with the return due 31 October 2027: payments to then take June (7,000 left)
///   and 3,000 of October: 5,000 of October and the bonus 50,000 are disallowed; TDS is not a
///   section 43B due.
#[test]
fn sta_090_098_statutory_dues_overdue_and_section_43b() {
    let mut k = dues_kernel();
    dues(&mut k, Date::new(2026, 6, 30), "490000", "279100", "12000");
    dues(&mut k, Date::new(2026, 8, 10), "279100", "111400", "5000");
    dues(&mut k, Date::new(2026, 9, 30), "490000", "387200", "3000");
    dues(&mut k, Date::new(2026, 10, 31), "490000", "279100", "8000");
    dues(&mut k, MAR31, "490000", "279200", "50000");
    dues(&mut k, Date::new(2027, 9, 15), "279100", "111400", "10000");
    dues(&mut k, Date::new(2027, 11, 30), "279200", "111400", "50000");
    let row = |r: &DueRow| (r.account.clone(), r.booked, r.due, r.amount);
    let caro: Vec<_> = dues_overdue(&k.config, &k.state, MAR31).iter().map(row).collect();
    assert_eq!(caro, vec![(s("279100"), Date::new(2026, 6, 30), Date::new(2026, 7, 15), dec("7000"))]);
    // A day after six months from 7 October the TDS is overdue too.
    let later: Vec<_> = dues_overdue(&k.config, &k.state, Date::new(2027, 4, 8)).iter().map(|r| (r.account.clone(), r.amount)).collect();
    assert_eq!(later, vec![(s("279100"), dec("7000")), (s("387200"), dec("3000"))]);
    let s43b: Vec<_> = dues_43b(&k.config, &k.state, FY, Date::new(2027, 10, 31)).iter().map(row).collect();
    assert_eq!(s43b, vec![(s("279100"), Date::new(2026, 10, 31), Date::new(2026, 11, 15), dec("5000")), (s("279200"), MAR31, MAR31, dec("50000")),]);
    // Known to 31 December 2027 the bonus is paid; 5,000 of provident fund is still not.
    let dec31: Vec<_> = dues_43b(&k.config, &k.state, FY, Date::new(2027, 12, 31)).iter().map(|r| (r.account.clone(), r.amount)).collect();
    assert_eq!(dec31, vec![(s("279100"), dec("5000"))]);
}

/// STA-097: register of a related party (C-1) and a company struck off the register (V-2) for
/// fiscal year 2026. C-1: invoice of March 2026 11,800 (before the period: in the balance
/// only), invoices of 10 May 1,18,000 and 10 June 59,000, receipt of the May invoice 1,18,000
/// on 20 June: sales 1,77,000, received 1,18,000, balance 70,800. V-2: purchase 1 July 59,000
/// paid 1 August: purchases 59,000, paid 59,000, balance 0. V-1 is in neither list.
#[test]
fn sta_097_related_party_and_struck_off_register() {
    let mut k = kernel3();
    k.config.statutory.related_parties.insert(s("C-1"));
    k.config.statutory.struck_off.insert(s("V-2"));
    let sale = |k: &mut Kernel, date: Date, gross: &str, net: &str| {
        ok(k, &jr("SI", date, "INR", &[("180300", Some("C-1"), gross, None), ("860500", None, &format!("-{net}"), code_of("S1"))]))
    };
    sale(&mut k, Date::new(2026, 3, 10), "11800", "10000");
    let may = sale(&mut k, Date::new(2026, 5, 10), "118000", "100000");
    sale(&mut k, Date::new(2026, 6, 10), "59000", "50000");
    ok(&mut k, &pay(clearing(Date::new(2026, 6, 20), "INR", "180300", "C-1", vec![partner_item(&may, "180300")], "118000", ClearingMode::Full)));
    let p = purchase(&mut k, "V-2", Date::new(2026, 7, 1), "59000");
    settle(&mut k, "V-2", &p, Date::new(2026, 8, 1), "59000");
    purchase(&mut k, "V-1", Date::new(2026, 7, 1), "1000");
    let rows = party_register(&k.config, &k.state, FY, MAR31);
    assert_eq!(
        rows,
        vec![
            PartyRow {
                partner: s("C-1"),
                related: true,
                struck_off: false,
                sales: dec("177000"),
                purchases: Decimal::ZERO,
                received: dec("118000"),
                paid: Decimal::ZERO,
                balance: dec("70800"),
            },
            PartyRow {
                partner: s("V-2"),
                related: false,
                struck_off: true,
                sales: Decimal::ZERO,
                purchases: dec("59000"),
                received: Decimal::ZERO,
                paid: dec("59000"),
                balance: Decimal::ZERO,
            },
        ]
    );
}
