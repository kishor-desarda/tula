//! General-ledger extension, package 11: fiscal-year variants - calendar year, shortened year,
//! periods that are not months, year label after the end year - and the carry forward across
//! them; several retained earnings accounts (the general-ledger spec WP11).

mod gl_common;

use gl_common::*;
use ledger_kernel::closing::{carry_forward, year_start};
use ledger_kernel::engine::fiscal;
use ledger_kernel::gl::fiscal::{period_end, variant_problems};
use ledger_kernel::gl::model::*;
use ledger_kernel::periods;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const APR1: Date = Date::new(2026, 4, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC31: Date = Date::new(2026, 12, 31);
const JAN1: Date = Date::new(2027, 1, 1);

fn open(k: &mut Kernel, year: i32) {
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, year, 1, 16));
    }
}

fn month_ends(from: Date, n: u32) -> Vec<Date> {
    (0..n)
        .map(|i| {
            let m = from.add_months(i, Some(1));
            Date::new(m.y, m.m, Date::days_in_month(m.y, m.m))
        })
        .collect()
}

fn fp(k: &Kernel, date: Date) -> (i32, u32) {
    fiscal(&k.config, date).unwrap_or_else(|e| panic!("{e:?}"))
}

/// GL-108: calendar fiscal year: 31 Dec is period 12 of 2026, 1 Jan period 1 of 2027; the
/// result of 2026 opens 2027 in retained earnings.
#[test]
fn gl_108_calendar_fiscal_year() {
    let mut k = kernel();
    k.config.fiscal_year_start_month = 1;
    open(&mut k, 2027);
    assert_eq!((fp(&k, DEC31), fp(&k, JAN1)), ((2026, 12), (2027, 1)));
    ok(&mut k, &plain(simple("JE", DEC31, "602500", "111400", "1000")));
    let b = ok(&mut k, &plain(simple("JE", JAN1, "602500", "111400", "300")));
    assert_eq!((b.fiscal_year, b.period), (2027, 1));
    assert_eq!(year_start(&k.config, 2027), JAN1);
    let o = carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |a: &str| o.lines.iter().find(|l| l.account == a).map(|l| l.local);
    assert_eq!((get("473310"), get("111400"), get("602500")), (Some(dec("1000")), Some(dec("-1000")), None));
}

/// GL-109: shortened fiscal year April - December 2026 (nine periods; special periods from
/// December), then calendar years; carry forward from 31 Dec 2026 to 1 Jan 2027. Without the
/// variant April - March stays as it is.
#[test]
fn gl_109_shortened_fiscal_year() {
    let mut k = kernel();
    assert_eq!((fp(&k, DEC31), fp(&k, JAN1)), ((2026, 9), (2026, 10)), "default April - March");
    let v = FiscalVariant {
        label_end: false,
        years: vec![
            FiscalYearDef { label: 2026, start: APR1, period_ends: month_ends(APR1, 9) },
            FiscalYearDef { label: 2027, start: JAN1, period_ends: month_ends(JAN1, 12) },
        ],
    };
    assert!(variant_problems(&v).is_empty());
    k.config.gl.fiscal_variant = Some(v.clone());
    open(&mut k, 2027);
    assert_eq!((fp(&k, DEC31), fp(&k, JAN1), fp(&k, Date::new(2027, 3, 31))), ((2026, 9), (2027, 1), (2027, 3)));
    assert_eq!(period_end(&k.config, 2026, 9), Some(DEC31));
    // Year-end adjustment in special period 13 of the short year: only from its last period.
    let mut j = simple("JE", DEC31, "602500", "421200", "500");
    j.special_period = Some(13);
    let s13 = ok(&mut k, &plain(j));
    assert_eq!((s13.fiscal_year, s13.period), (2026, 13));
    let mut j = simple("JE", Date::new(2026, 11, 30), "602500", "421200", "500");
    j.special_period = Some(13);
    assert_eq!(refuse(&mut k, &plain(j)), Rejection::SpecialPeriodNotAllowed { period: 13 });
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "1000")));
    let jan = ok(&mut k, &plain(simple("JE", JAN1, "602500", "111400", "300")));
    assert_eq!((jan.fiscal_year, jan.period), (2027, 1));

    assert_eq!(year_start(&k.config, 2027), JAN1);
    let o = carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |a: &str| o.lines.iter().find(|l| l.account == a).map(|l| l.local);
    assert_eq!((get("473310"), get("421200"), get("111400")), (Some(dec("1500")), Some(dec("-500")), Some(dec("-1000"))));
    let tb = ledger_kernel::closing::trial_balance(&k.config, &k.state, 2027, Date::new(2027, 1, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    let row = tb.iter().find(|r| r.account == "602500").map(|r| (r.opening, r.debit, r.closing));
    assert_eq!(row, Some((Decimal::ZERO, dec("300"), dec("300"))));

    // A variant with a gap or too many periods is reported.
    let gap =
        FiscalVariant { label_end: false, years: vec![v.years[0].clone(), FiscalYearDef { start: Date::new(2027, 1, 2), ..v.years[1].clone() }] };
    assert_eq!(variant_problems(&gap), vec![s("years 2026 and 2027 do not join")]);
    let long = FiscalVariant { label_end: false, years: vec![FiscalYearDef { label: 2026, start: APR1, period_ends: month_ends(APR1, 13) }] };
    assert_eq!(variant_problems(&long), vec![s("year 2026: 1 to 12 periods")]);
}

/// Issue 204: with listed years, a date after the last listed year has no period. The GL-109
/// variant (Apr - Dec 2026, then calendar 2027): 10 Feb 2028 used to fall back to the April rule
/// and land in 2027 period 11, a year that ended on 31 Dec 2027; it is refused. A date before the
/// first listed year keeps the monthly rule (10 Feb 2026 = 2025 period 11) unless that names a
/// listed year; a variant with a gap is refused.
#[test]
fn issue_204_dates_outside_the_variant_years() {
    let mut k = kernel();
    let v = FiscalVariant {
        label_end: false,
        years: vec![
            FiscalYearDef { label: 2026, start: APR1, period_ends: month_ends(APR1, 9) },
            FiscalYearDef { label: 2027, start: JAN1, period_ends: month_ends(JAN1, 12) },
        ],
    };
    k.config.gl.fiscal_variant = Some(v.clone());
    open(&mut k, 2027);
    let feb28 = Date::new(2028, 2, 10);
    assert_eq!(fiscal(&k.config, feb28), Err(Rejection::NoFiscalPeriod { date: feb28 }));
    assert_eq!(refuse(&mut k, &plain(simple("JE", feb28, "602500", "111400", "100"))), Rejection::NoFiscalPeriod { date: feb28 });
    assert_eq!(fp(&k, Date::new(2027, 12, 31)), (2027, 12));
    assert_eq!(fp(&k, Date::new(2026, 2, 10)), (2025, 11));

    // A first year starting in July labelled 2026: 10 May 2026 would be 2026 by the April rule,
    // a year that starts later; refused.
    let jul1 = Date::new(2026, 7, 1);
    k.config.gl.fiscal_variant =
        Some(FiscalVariant { label_end: false, years: vec![FiscalYearDef { label: 2026, start: jul1, period_ends: month_ends(jul1, 12) }] });
    let may10 = Date::new(2026, 5, 10);
    assert_eq!(fiscal(&k.config, may10), Err(Rejection::NoFiscalPeriod { date: may10 }));

    // Years that do not join are refused, not resolved by the first matching year.
    let gap =
        FiscalVariant { label_end: false, years: vec![v.years[0].clone(), FiscalYearDef { start: Date::new(2027, 1, 2), ..v.years[1].clone() }] };
    k.config.gl.fiscal_variant = Some(gap);
    assert_eq!(fiscal(&k.config, DEC5), Err(Rejection::FiscalVariantInvalid(s("years 2026 and 2027 do not join"))));
}

/// Issue 205: the material period follows the fiscal-year variant. Short year 2026 (Apr - Dec,
/// 9 periods), then calendar 2027. From (2026, 9) the next period is (2027, 1), not (2026, 10);
/// with (2027, 1) current and back-posting allowed, 20 Dec 2026 (2026 period 9) is the previous
/// period; special period 13 of the short year counts as its last period 9.
#[test]
fn issue_205_material_period_follows_the_variant() {
    let mut k = kernel();
    k.config.gl.fiscal_variant = Some(FiscalVariant {
        label_end: false,
        years: vec![
            FiscalYearDef { label: 2026, start: APR1, period_ends: month_ends(APR1, 9) },
            FiscalYearDef { label: 2027, start: JAN1, period_ends: month_ends(JAN1, 12) },
        ],
    });
    for year in [2026, 2027] {
        k.config.periods.push(PeriodRule::new(Some(PeriodKind::Material), year, 1, 16));
    }
    open(&mut k, 2026);
    open(&mut k, 2027);
    k.config.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 9, back_posting: true, back_posting_off_after_change: false });
    let ctx = Context::default();
    // Special period 13 of the short year while (2026, 9) is current.
    assert_eq!(periods::check(&k.config, &ctx, 2026, 13, &[], true), Ok(()));
    assert_eq!(
        periods::advance_material_period(&mut k.config, (2026, 10)),
        Err(Rejection::MaterialPeriodStep { current: (2026, 9), requested: (2026, 10) })
    );
    assert_eq!(periods::advance_material_period(&mut k.config, (2027, 1)), Ok(()));
    assert_eq!(fp(&k, Date::new(2026, 12, 20)), (2026, 9));
    assert_eq!(periods::check(&k.config, &ctx, 2026, 9, &[], true), Ok(()), "previous period of 2027/1 is 2026/9");
    assert_eq!(periods::check(&k.config, &ctx, 2026, 8, &[], true), Err(Rejection::MaterialPeriodClosed { fiscal_year: 2026, period: 8 }));
    assert_eq!(periods::check(&k.config, &ctx, 2027, 1, &[], true), Ok(()));
}

/// GL-110: periods that are not months - a 4-4-5 week year from 1 April 2026.
#[test]
fn gl_110_week_based_periods() {
    let mut k = kernel();
    let mut ends = Vec::new();
    let mut day = APR1.add_days(-1);
    for q in 0..12 {
        day = day.add_days(if q % 3 == 2 { 35 } else { 28 });
        ends.push(day);
    }
    let last = *ends.last().unwrap_or(&APR1);
    assert_eq!(last, Date::new(2027, 3, 30), "52 weeks");
    k.config.gl.fiscal_variant = Some(FiscalVariant { label_end: false, years: vec![FiscalYearDef { label: 2026, start: APR1, period_ends: ends }] });
    assert_eq!(fp(&k, Date::new(2026, 4, 28)), (2026, 1));
    assert_eq!(fp(&k, Date::new(2026, 4, 29)), (2026, 2));
    assert_eq!(fp(&k, Date::new(2026, 6, 30)), (2026, 3));
    assert_eq!(fp(&k, DEC31), (2026, 10));
    let d = ok(&mut k, &plain(simple("JE", Date::new(2026, 6, 30), "602500", "111400", "1")));
    assert_eq!(d.period, 3);
}

/// GL-111: the fiscal year named after its end year: April 2026 - March 2027 is 2027.
#[test]
fn gl_111_year_label_convention() {
    let mut k = kernel();
    k.config.gl.fiscal_variant = Some(FiscalVariant { label_end: true, years: vec![] });
    open(&mut k, 2027);
    assert_eq!((fp(&k, APR1), fp(&k, DEC31), fp(&k, Date::new(2027, 3, 31))), ((2027, 1), (2027, 9), (2027, 12)));
    let d = ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "1")));
    assert_eq!((d.fiscal_year, d.period), (2027, 9));
    assert_eq!(year_start(&k.config, 2027), APR1);
}

/// GL-157: several retained earnings accounts by P&L type.
#[test]
fn gl_157_retained_earnings_by_pl_type() {
    let mut k = kernel();
    k.config.accounts.insert(s("331000"), Account::new("Retained earnings (tax)", AccountKind::Gl, false));
    k.config.retained_earnings.insert(s("Y"), s("331000"));
    if let Some(a) = k.config.accounts.get_mut("641600") {
        a.pl_type = Some(s("Y"));
    }
    ok(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "1000")));
    ok(&mut k, &plain(simple("JE", DEC5, "641600", "111400", "400")));
    ok(&mut k, &plain(simple("JE", DEC5, "111400", "860500", "5000")));
    let o = carry_forward(&k.config, &k.state, 2027, None).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |a: &str| o.lines.iter().find(|l| l.account == a).map(|l| l.local);
    assert_eq!((get("473310"), get("331000")), (Some(dec("-4000")), Some(dec("400"))));
}
