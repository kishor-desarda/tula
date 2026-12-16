//! Average daily balances (the general-ledger spec GL-210 - GL-213): end-of-day, period-to-date,
//! quarter-to-date and year-to-date averages per account, characteristic and currency; a
//! back-dated posting restates the days from its date; day bases with a factory calendar;
//! opening balances and the year boundary; interest and allocation on the averages.
//!
//! Sample rates: USD -> INR 83 from 1 Apr 2026, 84 from 1 Dec 2026, 85 from 10 Dec 2026, so
//! INR 8,300 in October is USD 100.00, INR 8,400 on 5 Dec is USD 100.00, INR 4,250 on 12 Dec
//! is USD 50.00 and INR 840 on 8 Dec is USD 10.00. Fiscal year April-March: 15 Dec 2026 is in
//! period 9 (from 1 Dec, 15 days), quarter 3 (from 1 Oct, 76 days), year 2026 (from 1 Apr,
//! 259 days). 5 and 12 Dec 2026 are Saturdays.

mod gl_common;

use gl_common::*;
use ledger_kernel::calendar::FactoryCalendar;
use ledger_kernel::gl::avg_balance::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use std::collections::BTreeMap;

const OCT1: Date = Date::new(2026, 10, 1);
const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC8: Date = Date::new(2026, 12, 8);
const DEC10: Date = Date::new(2026, 12, 10);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC15: Date = Date::new(2026, 12, 15);

fn am(doc: &str, local: &str, group: &str) -> Amounts {
    Amounts::new(dec(doc), dec(local), dec(group))
}

fn inr(account: &str) -> AvgKey {
    AvgKey::plain(account, "INR")
}

/// Bank 112800 against accrued expenses 421200: +8,300 on 1 Oct, +8,400 on 5 Dec, -4,250 on
/// 12 Dec (INR), and USD 50 on 10 Dec (INR 4,250 at 85).
fn base() -> Kernel {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", OCT1, "112800", "421200", "8300")));
    ok(&mut k, &plain(simple("JE", DEC5, "112800", "421200", "8400")));
    ok(&mut k, &plain(journal("JE", DEC10, "USD", vec![jl("112800", None, "50"), jl("421200", None, "-50")])));
    ok(&mut k, &plain(simple("JE", DEC12, "421200", "112800", "4250")));
    k
}

fn report_of(k: &Kernel, settings: &AvgBalanceSettings, as_of: Date, known: Option<usize>) -> AvgReport {
    let r = report_with(&k.config, &k.state, settings, as_of, known).unwrap_or_else(|e| panic!("{e}"));
    verify(&k.config, &k.state, settings, &r).unwrap_or_else(|e| panic!("{e}"));
    r
}

fn row<'a>(r: &'a AvgReport, key: &AvgKey) -> &'a AvgRow {
    r.row(key).unwrap_or_else(|| panic!("no row {key:?}"))
}

/// GL-210: 112800 INR, end of day: 1 Apr-30 Sep 0 (183 days); 1 Oct-4 Dec 8,300 (65 days);
/// 5-11 Dec 16,700 (7 days); 12-15 Dec 12,450 (4 days).
/// YTD aggregate 8,300 x 65 + 16,700 x 7 + 12,450 x 4 = 539,500 + 116,900 + 49,800 = 706,200;
/// / 259 = 2,726.64. QTD the same aggregate / 76 = 9,292.11. PTD 8,300 x 4 + 116,900 + 49,800
/// = 199,900 / 15 = 13,326.67. Group: 100 x 65 + 200 x 7 + 150 x 4 = 8,500: YTD 32.82, QTD
/// 111.84; PTD 400 + 1,400 + 600 = 2,400 / 15 = 160.00.
/// 112800 USD (10-15 Dec, 6 days, USD 50 = INR 4,250): aggregate USD 300, INR 25,500, USD 300;
/// PTD 20.00 / 1,700.00 / 20.00; QTD 3.95 / 335.53 / 3.95; YTD 1.16 / 98.46 / 1.16.
/// 421200 mirrors both. Every balance adds up to zero.
#[test]
fn gl_210_ptd_qtd_ytd_average_daily_balances_in_three_currencies() {
    let k = base();
    let r = report_of(&k, &AvgBalanceSettings::default(), DEC15, None);
    assert_eq!((r.fiscal_year, r.period, r.quarter, r.documents), (2026, 9, 3, 4));
    let b = row(&r, &inr("112800"));
    assert_eq!(b.opening, Amounts::default());
    assert_eq!(b.end_of_day, am("12450", "12450", "150"));
    assert_eq!((b.ytd.from, b.ytd.days), (Date::new(2026, 4, 1), 259));
    assert_eq!((b.qtd.from, b.qtd.days), (OCT1, 76));
    assert_eq!((b.ptd.from, b.ptd.days), (DEC1, 15));
    assert_eq!(b.ytd.aggregate, am("706200", "706200", "8500"));
    assert_eq!(b.ytd.average, am("2726.64", "2726.64", "32.82"));
    assert_eq!(b.qtd.aggregate, am("706200", "706200", "8500"));
    assert_eq!(b.qtd.average, am("9292.11", "9292.11", "111.84"));
    assert_eq!(b.ptd.aggregate, am("199900", "199900", "2400"));
    assert_eq!(b.ptd.average, am("13326.67", "13326.67", "160.00"));

    let u = row(&r, &AvgKey::plain("112800", "USD"));
    assert_eq!(u.end_of_day, am("50", "4250", "50"));
    assert_eq!(u.ptd.aggregate, am("300", "25500", "300"));
    assert_eq!(u.ptd.average, am("20.00", "1700.00", "20.00"));
    assert_eq!(u.qtd.average, am("3.95", "335.53", "3.95"));
    assert_eq!(u.ytd.average, am("1.16", "98.46", "1.16"));

    let a = row(&r, &inr("421200"));
    assert_eq!(a.end_of_day, am("-12450", "-12450", "-150"));
    assert_eq!(a.ptd.average, am("-13326.67", "-13326.67", "-160.00"));
    assert_eq!(row(&r, &AvgKey::plain("421200", "USD")).ptd.average, am("-20.00", "-1700.00", "-20.00"));
    assert_eq!(r.rows.len(), 4);

    // The company's settings are used by `report`; an account range narrows the rows.
    assert_eq!(report(&k.config, &k.state, DEC15).unwrap_or_else(|e| panic!("{e}")), r);
    let only = AvgBalanceSettings { accounts: vec![(s("112800"), s("112800"))], ..Default::default() };
    let r1 = report_of(&k, &only, DEC15, None);
    assert_eq!(r1.rows.iter().map(|x| x.key.clone()).collect::<Vec<_>>(), vec![inr("112800"), AvgKey::plain("112800", "USD")]);
    assert_eq!(row(&r1, &inr("112800")), b);

    // A tampered report fails the recomputation from the line items.
    let mut bad = r.clone();
    if let Some(x) = bad.rows.first_mut() {
        x.ptd.average.local += dec("0.01");
    }
    assert!(verify(&k.config, &k.state, &AvgBalanceSettings::default(), &bad).is_err());
}

/// GL-211: INR 840 posted to 112800 on 8 Dec after the 12 Dec posting (back-dated). Days 8-15
/// Dec (8 days) rise by 840 (group 10): PTD 199,900 + 6,720 = 206,620 / 15 = 13,774.67; QTD
/// and YTD 712,920 / 76 = 9,380.53 and / 259 = 2,752.59; group 2,480 / 15 = 165.33, 8,580 / 76
/// = 112.89, 8,580 / 259 = 33.13. The report as known before it is unchanged; the reversal on
/// 8 Dec restores the first figures exactly.
#[test]
fn gl_211_back_dated_posting_restates_the_days_from_its_date() {
    let mut k = base();
    let settings = AvgBalanceSettings::default();
    let before = report_of(&k, &settings, DEC15, None);
    let late = ok(&mut k, &plain(simple("JE", DEC8, "112800", "421200", "840")));
    assert_eq!(back_dated(&k.state), vec![(late.number.clone(), DEC8, DEC12)]);

    let after = report_of(&k, &settings, DEC15, None);
    let b = row(&after, &inr("112800"));
    assert_eq!(b.end_of_day, am("13290", "13290", "160"));
    assert_eq!(b.ptd.aggregate, am("206620", "206620", "2480"));
    assert_eq!(b.ptd.average, am("13774.67", "13774.67", "165.33"));
    assert_eq!(b.qtd.average, am("9380.53", "9380.53", "112.89"));
    assert_eq!(b.ytd.average, am("2752.59", "2752.59", "33.13"));
    // As known after the first four documents: the earlier report.
    assert_eq!(report_of(&k, &settings, DEC15, Some(4)), before);

    // Restated days: 8-15 Dec on both accounts, each by 840 / group 10.
    let days = restated_days(&k.config, &k.state, &settings, DEC15, 4, 5).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(days.len(), 16);
    let bank: Vec<&Restated> = days.iter().filter(|x| x.key == inr("112800")).collect();
    assert_eq!(bank.first().map(|x| (x.date, x.before, x.after)), Some((DEC8, am("16700", "16700", "200"), am("17540", "17540", "210"))));
    assert_eq!(bank.last().map(|x| (x.date, x.before, x.after)), Some((DEC15, am("12450", "12450", "150"), am("13290", "13290", "160"))));
    assert!(days.iter().all(|x| x.date >= DEC8 && x.date <= DEC15));

    ok(&mut k, &rev(DEC8, &late.number, "01"));
    let again = report_of(&k, &settings, DEC15, None);
    assert_eq!(again.rows, before.rows);
}

fn calendar() -> FactoryCalendar {
    FactoryCalendar {
        description: s("Mon-Fri, holiday 8 Dec"),
        from: Date::new(2026, 4, 1),
        to: Date::new(2027, 3, 31),
        weekdays: (1..=5).collect(),
        days_off: [DEC8].into_iter().collect(),
        extra_working_days: Default::default(),
    }
}

/// GL-212: business days 1-4, 7, 9-11, 14, 15 Dec (10; 8 Dec a holiday). 112800 INR:
/// business days only: 8,300 x 4 + 16,700 x 4 + 12,450 x 2 = 33,200 + 66,800 + 24,900 =
/// 124,900 / 10 = 12,490.00 (the Saturday postings count from Monday).
/// Calendar days with carry: 1-6 Dec 8,300 (6, the weekend keeps Friday's balance), 7-13 Dec
/// 16,700 (7; the holiday and the next weekend carry), 14-15 Dec 12,450 (2): 49,800 + 116,900
/// + 24,900 = 191,600 / 15 = 12,773.33. Calendar days (default): 13,326.67.
#[test]
fn gl_212_day_basis_business_days_and_carry() {
    let k = base();
    let bd = AvgBalanceSettings { basis: DayBasis::BusinessDays, calendar: Some(calendar()), ..Default::default() };
    let r = report_of(&k, &bd, DEC15, None);
    let b = row(&r, &inr("112800"));
    assert_eq!((b.ptd.days, b.ptd.aggregate.local, b.ptd.average.local), (10, dec("124900"), dec("12490.00")));
    let carry = AvgBalanceSettings { basis: DayBasis::CalendarDaysCarry, calendar: Some(calendar()), ..Default::default() };
    let r = report_of(&k, &carry, DEC15, None);
    let b = row(&r, &inr("112800"));
    assert_eq!((b.ptd.days, b.ptd.aggregate.local, b.ptd.average.local), (15, dec("191600"), dec("12773.33")));
    assert_eq!(b.end_of_day.local, dec("12450"));

    // A business-day basis needs a calendar covering the year.
    let none = AvgBalanceSettings { basis: DayBasis::BusinessDays, ..Default::default() };
    assert!(report_with(&k.config, &k.state, &none, DEC15, None).is_err());
    let short = AvgBalanceSettings { calendar: Some(FactoryCalendar { from: DEC1, ..calendar() }), ..bd };
    assert!(report_with(&k.config, &k.state, &short, DEC15, None).is_err());
}

/// GL-210 by characteristic: 112800 PC-A +840 on 1 Dec, 112800 PC-B +2,520 on 3 Dec, both
/// against 421200 without profit centre (rate 84: USD 10 and 30). As of 5 Dec (5 days):
/// PC-A 840 x 5 / 5 = 840.00 (USD 10.00); PC-B 2,520 x 3 / 5 = 1,512.00 (USD 18.00); 421200
/// (-840 x 2 - 3,360 x 3) / 5 = -2,352.00 (USD -28.00); 840 + 1,512 - 2,352 = 0. Without
/// characteristics 112800 averages 2,352.00.
#[test]
fn gl_210_average_balances_by_profit_centre() {
    let mut c = cfg();
    for (pc, seg) in [("PC-A", "SEG-1"), ("PC-B", "SEG-2")] {
        c.dims.profit_centers.insert(s(pc), ledger_kernel::dims::ProfitCenter { segment: Some(s(seg)), ..Default::default() });
        c.dims.segments.insert(s(seg), s(seg));
    }
    c.gl.average_balances = Some(AvgBalanceSettings { dims: vec![AvgDim::ProfitCenter], ..Default::default() });
    let mut k = Kernel::new(c);
    let pcl = |account: &str, pc: &str, amount: &str| JournalLine { profit_center: Some(s(pc)), ..jl(account, None, amount) };
    ok(&mut k, &Request::Journal(journal("JE", DEC1, "INR", vec![pcl("112800", "PC-A", "840"), jl("421200", None, "-840")])));
    ok(&mut k, &Request::Journal(journal("JE", Date::new(2026, 12, 3), "INR", vec![pcl("112800", "PC-B", "2520"), jl("421200", None, "-2520")])));
    let settings = settings(&k.config);
    let r = report_of(&k, &settings, DEC5, None);
    let key = |pc: &str| AvgKey { dims: BTreeMap::from([(AvgDim::ProfitCenter, s(pc))]), ..inr("112800") };
    assert_eq!(row(&r, &key("PC-A")).ptd.average, am("840.00", "840.00", "10.00"));
    assert_eq!(row(&r, &key("PC-B")).ptd.average, am("1512.00", "1512.00", "18.00"));
    assert_eq!(row(&r, &inr("421200")).ptd.average, am("-2352.00", "-2352.00", "-28.00"));
    let plain_r = report_of(&k, &AvgBalanceSettings::default(), DEC5, None);
    assert_eq!(row(&plain_r, &inr("112800")).ptd.average, am("2352.00", "2352.00", "28.00"));
    // By profit centre and segment the averages still add up (verify checks the zero sum).
    report_of(&k, &AvgBalanceSettings { dims: vec![AvgDim::ProfitCenter, AvgDim::Segment], ..Default::default() }, DEC5, None);
}

/// GL-210 opening balances and the year boundary: electricity 602500 (P&L) 1,700 on 31 Mar
/// 2027 and 850 on 2 Apr 2027 against 421200 (rate 85: USD 20 and 10).
/// As of 31 Mar 2027: 602500 YTD 1,700 / 365 = 4.66; QTD (Jan-Mar, 90 days) 18.89; PTD (31
/// days) 54.84. As of 3 Apr 2027 (fiscal 2027, period 1, all ranges from 1 Apr, 3 days):
/// 602500 opens at 0: (0 + 850 + 850) / 3 = 566.67; retained earnings 473310 opens with 1,700
/// (USD 20): 1,700.00; 421200 opens with -1,700: (-1,700 - 2,550 - 2,550) / 3 = -2,266.67.
#[test]
fn gl_210_opening_balances_and_year_boundary() {
    let mut c = cfg();
    c.periods.push(PeriodRule::new(None, 2027, 1, 16));
    c.periods.push(PeriodRule::new(Some(PeriodKind::Gl), 2027, 1, 16));
    let mut k = Kernel::new(c);
    ok(&mut k, &plain(simple("JE", Date::new(2027, 3, 31), "602500", "421200", "1700")));
    ok(&mut k, &plain(simple("JE", Date::new(2027, 4, 2), "602500", "421200", "850")));
    let st = AvgBalanceSettings::default();
    let r = report_of(&k, &st, Date::new(2027, 3, 31), None);
    let e = row(&r, &inr("602500"));
    assert_eq!((e.ytd.days, e.qtd.days, e.ptd.days), (365, 90, 31));
    assert_eq!((e.ytd.average.local, e.qtd.average.local, e.ptd.average.local), (dec("4.66"), dec("18.89"), dec("54.84")));
    assert!(r.row(&inr("473310")).is_none());

    let r = report_of(&k, &st, Date::new(2027, 4, 3), None);
    assert_eq!((r.fiscal_year, r.period, r.quarter), (2027, 1, 1));
    let e = row(&r, &inr("602500"));
    assert_eq!((e.opening, e.end_of_day), (Amounts::default(), am("850", "850", "10")));
    assert_eq!((e.ytd.days, e.ytd.average), (3, am("566.67", "566.67", "6.67")));
    assert_eq!(e.ptd, e.ytd);
    let re = row(&r, &inr("473310"));
    assert_eq!((re.opening, re.ytd.average), (am("1700", "1700", "20"), am("1700.00", "1700.00", "20.00")));
    let a = row(&r, &inr("421200"));
    assert_eq!((a.opening, a.ytd.average.local), (am("-1700", "-1700", "-20"), dec("-2266.67")));
}

/// GL-213: interest at 7.3 % a year on 365 days on the PTD of 112800 INR: 199,900 x 7.3 /
/// 36,500 = 39.98 (group 2,400 x 7.3 / 36,500 = 0.48). Allocation of 1,000.00 by PTD averages
/// (local) 13,326.67 and 1,700.00: 886.87 and 113.13; equal weights: 33.34, 33.33, 33.33.
#[test]
fn gl_213_interest_and_allocation_on_average_balances() {
    let k = base();
    let r = report_of(&k, &AvgBalanceSettings::default(), DEC15, None);
    let b = row(&r, &inr("112800"));
    let i = interest(&k.config, "INR", &b.ptd, dec("7.3"), 365).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(i, am("39.98", "39.98", "0.48"));
    assert!(interest(&k.config, "INR", &b.ptd, dec("7.3"), 0).is_err());

    let usd = AvgKey::plain("112800", "USD");
    let w = vec![(inr("112800"), b.ptd.average.local), (usd.clone(), row(&r, &usd).ptd.average.local)];
    let shares = allocate(dec("1000.00"), 2, &w).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(shares, vec![(inr("112800"), dec("886.87")), (usd, dec("113.13"))]);
    let eq: Vec<(AvgKey, rust_decimal::Decimal)> = ["A", "B", "C"].iter().map(|a| (inr(a), dec("1"))).collect();
    let shares = allocate(dec("100.00"), 2, &eq).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(shares.iter().map(|x| x.1).collect::<Vec<_>>(), vec![dec("33.34"), dec("33.33"), dec("33.33")]);
    assert!(allocate(dec("1"), 2, &[(inr("A"), dec("-1")), (inr("B"), dec("2"))]).is_err());
}
