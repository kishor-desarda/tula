//! Interest on arrears (IN2-IN9). Pure: computes interest per item; posting the interest
//! (a journal to the partner) is the caller's choice.

use crate::engine::{decimals, div, mul, round_to};
use crate::model::*;
use crate::state::State;
use crate::terms;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Days from `from` (excluded) to `to` (included) under a day-count convention (IN2).
/// 30-day months follow the European 30E rule with the end-of-February rule (APAR-172): the
/// last day of February and any 31st count as day 30, at the start and at the end.
pub fn day_count(dc: DayCount, from: Date, to: Date) -> i64 {
    match dc {
        DayCount::ActualActual | DayCount::Actual365 | DayCount::Actual360 => from.days_until(to),
        DayCount::Thirty360 | DayCount::Thirty365 => {
            let day30 = |x: Date| if x.d > 30 || (x.m == 2 && x.d == Date::days_in_month(x.y, 2)) { 30 } else { x.d };
            let (d1, d2) = (day30(from), day30(to));
            360 * (i64::from(to.y) - i64::from(from.y)) + 30 * (i64::from(to.m) - i64::from(from.m)) + (i64::from(d2) - i64::from(d1))
        }
    }
}

/// Days of (from, to] that fall in leap years, counted under the day count. For 30-day months
/// the period is cut at each 31 December (APAR-172).
fn leap_days(dc: DayCount, from: Date, to: Date) -> i64 {
    (from.y..=to.y)
        .filter(|y| Date::is_leap(*y))
        .map(|y| {
            let start = from.max(Date::new(y - 1, 12, 31));
            let end = to.min(Date::new(y, 12, 31));
            if end <= start {
                0
            } else {
                day_count(dc, start, end).max(0)
            }
        })
        .sum()
}

/// Year base (IN3): 360 for `Thirty360` and `Actual360`; 365 for `Actual365`; for
/// `ActualActual` and `Thirty365` 365 or 366, blended as 365 + (days in leap years / days) when
/// the period spans years.
pub fn year_base(dc: DayCount, from: Date, to: Date) -> R<Decimal> {
    Ok(match dc {
        DayCount::Thirty360 | DayCount::Actual360 => Decimal::from(360),
        DayCount::Actual365 => Decimal::from(365),
        DayCount::ActualActual | DayCount::Thirty365 => {
            let days = day_count(dc, from, to);
            if days <= 0 {
                Decimal::from(365)
            } else {
                Decimal::from(365) + div(Decimal::from(leap_days(dc, from, to)), Decimal::from(days))?
            }
        }
    })
}

fn rate_on(t: &InterestTerms, day: Date) -> R<Decimal> {
    t.rates.iter().filter(|(d, _)| *d <= day).max_by_key(|(d, _)| *d).map(|(_, r)| *r).ok_or(Rejection::NoInterestRate(day))
}

/// Interest on `base` for (from, to], split at every rate change (IN4). Not rounded.
pub fn interest(t: &InterestTerms, base: Decimal, from: Date, to: Date) -> R<Decimal> {
    let mut changes: Vec<Date> = t.rates.iter().map(|(d, _)| *d).filter(|d| *d > from.add_days(1) && *d <= to).collect();
    changes.sort();
    changes.dedup();
    let mut total = Decimal::ZERO;
    let mut a = from;
    for end in changes.into_iter().map(|d| d.add_days(-1)).chain(std::iter::once(to)) {
        if end <= a {
            continue;
        }
        let rate = rate_on(t, a.add_days(1))?;
        let days = Decimal::from(day_count(t.day_count, a, end));
        let yb = year_base(t.day_count, a, end)?;
        total += div(mul(mul(base, days)?, rate)?, mul(Decimal::ONE_HUNDRED, yb)?)?;
        a = end;
    }
    Ok(total)
}

/// Compound interest with monthly rests on `base` for (from, to] (APAR-135; used when the
/// terms say `Compounding::MonthlyRests`): at each whole month from `from` the interest of the month (rate / 12 of the
/// rate in force at its start) is added to the amount; the days after the last whole month
/// earn interest on the compounded amount under the day count. Returns the interest only, not
/// rounded.
pub fn compound_monthly(t: &InterestTerms, base: Decimal, from: Date, to: Date) -> R<Decimal> {
    if to <= from {
        return Ok(Decimal::ZERO);
    }
    let mut amount = base;
    let mut months: u32 = 0;
    loop {
        let next = months.checked_add(1).ok_or(Rejection::Overflow)?;
        if from.add_months(next, None) > to {
            break;
        }
        if next > 12_000 {
            return Err(Rejection::Overflow);
        }
        let start = from.add_months(months, None);
        let rate = rate_on(t, start.add_days(1))?;
        let month = div(mul(amount, rate)?, Decimal::from(1200))?;
        amount = amount.checked_add(month).ok_or(Rejection::Overflow)?;
        months = next;
    }
    let rest = interest(t, amount, from.add_months(months, None), to)?;
    amount.checked_add(rest).and_then(|x| x.checked_sub(base)).ok_or(Rejection::Overflow)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestItem {
    pub item: ItemRef,
    pub from: Date,
    pub to: Date,
    pub days: i64,
    pub base: Decimal,
    pub amount: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InterestRun {
    pub items: Vec<InterestItem>,
    pub total: Decimal,
    /// Items that could not be calculated (e.g. no rate); the run continues (IN9).
    pub errors: Vec<(ItemRef, Rejection)>,
}

/// Interest for one partner up to `key_date`. Open items run to the key date, cleared items to
/// their clearing date; `last` holds the date each item was last calculated to (IN7).
pub fn run(cfg: &Config, st: &State, partner: &str, key_date: Date, last: &BTreeMap<ItemRef, Date>) -> R<InterestRun> {
    run_with(cfg, st, partner, key_date, last, &RunOptions::default())
}

/// Date interest on an item runs from (APAR-175).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReferenceDate {
    #[default]
    NetDue,
    Baseline,
    DocumentDate,
    PostingDate,
}

/// Options of an interest run (the payables and receivables spec WP9).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOptions {
    #[serde(default)]
    pub reference: ReferenceDate,
}

/// `run` with options: the reference date; interest and dunning charge items and
/// special-ledger items never earn interest.
pub fn run_with(cfg: &Config, st: &State, partner: &str, key_date: Date, last: &BTreeMap<ItemRef, Date>, opts: &RunOptions) -> R<InterestRun> {
    let mut out = InterestRun::default();
    let Some(p) = cfg.partners.get(partner) else { return Ok(out) };
    let Some(code) = &p.interest else { return Ok(out) };
    let t = cfg.interest_terms.get(code).ok_or_else(|| Rejection::UnknownTerms(code.clone()))?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    // Compound interest with monthly rests when the terms say so (APAR-135); the law that
    // requires it for a class of partners is a compliance pack's configuration.
    let compound = t.compounding == Some(Compounding::MonthlyRests);
    let candidates = st.open.iter().map(|r| (r, key_date)).chain(st.cleared.iter().map(|(r, (_, d))| (r, (*d).min(key_date))));
    for (r, to) in candidates {
        let (d, l) = terms::item_line(st, r)?;
        if l.partner.as_deref() != Some(partner) {
            continue;
        }
        let invoice_side = match p.kind {
            AccountKind::Customer => l.local > Decimal::ZERO,
            AccountKind::Vendor => l.local < Decimal::ZERO,
            AccountKind::Gl => true,
        };
        // A partial payment or credit memo linked to an invoice reduces that invoice's base
        // from the day it was posted: it earns negative interest from then on (IN5).
        let reduces = if invoice_side {
            None
        } else {
            l.invoice_ref.as_ref().filter(|ir| {
                terms::item_line(st, ir).is_ok_and(|(_, il)| match p.kind {
                    AccountKind::Customer => il.local > Decimal::ZERO,
                    AccountKind::Vendor => il.local < Decimal::ZERO,
                    AccountKind::Gl => true,
                })
            })
        };
        if t.only_debit_items && !invoice_side && reduces.is_none() {
            continue;
        }
        if d.reverses.is_some() || st.reversed.contains(&d.number) {
            continue; // reversed: no interest (IN6)
        }
        if l.special.is_some() || d.lines.iter().any(|x| matches!(x.role, LineRole::Interest | LineRole::DunningCharge)) {
            continue; // special items, interest and charges earn no interest
        }
        if let Some((by, _)) = st.cleared.get(r) {
            let Some(c) = st.documents.get(by) else { continue };
            // Cleared by a reversal or with cash discount: the customer was not late (IN6).
            if c.reverses.is_some() || c.lines.iter().any(|x| x.role == LineRole::Discount) {
                continue;
            }
        }
        let due = match terms::item_due(cfg, st, reduces.unwrap_or(r)) {
            Ok(x) if reduces.is_some() => x.net.max(d.date),
            Ok(x) => match opts.reference {
                ReferenceDate::NetDue => x.net,
                ReferenceDate::Baseline => l.baseline.unwrap_or(d.date),
                ReferenceDate::DocumentDate => l.ext.as_ref().and_then(|e| e.document_date).unwrap_or(d.date),
                ReferenceDate::PostingDate => d.date,
            },
            Err(e) => {
                out.errors.push((r.clone(), e));
                continue;
            }
        };
        let from = last.get(r).copied().map_or(due, |x| x.max(due));
        let days = day_count(t.day_count, from, to);
        if days <= 0 || days <= t.tolerance_days {
            continue;
        }
        // Items on the invoice side earn interest charged to the partner; every other item
        // (a payment or credit memo, linked to an invoice or not) earns credit interest
        // (issue #169).
        let base = if invoice_side { l.local.abs() } else { -l.local.abs() };
        // Compounding runs from the due date; a run after an earlier one charges the
        // difference, so the rests do not restart at the last calculated date.
        let calc = if compound {
            compound_monthly(t, base, due, to).and_then(|all| {
                let before = compound_monthly(t, base, due, from)?;
                all.checked_sub(before).ok_or(Rejection::Overflow)
            })
        } else {
            interest(t, base, from, to)
        };
        match calc {
            Ok(a) => {
                let amount = round_to(a, dl);
                out.total += amount;
                out.items.push(InterestItem { item: r.clone(), from, to, days, base, amount });
            }
            Err(e) => out.errors.push((r.clone(), e)),
        }
    }
    // Below the minimum, nothing is charged (IN8).
    if t.minimum_amount.is_some_and(|m| out.total < m) {
        out.items.clear();
        out.total = Decimal::ZERO;
    }
    Ok(out)
}
