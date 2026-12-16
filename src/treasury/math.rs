//! Schedule mathematics shared by treasury instruments and leases (the treasury spec,
//! the lease spec, owner decision 1 of the lease spec).
//!
//! Time runs on a grid of whole months from an anchor date (the same day each month, clamped to
//! the month end). Interest compounds at grid points and is simple inside a grid interval, so a
//! month-end run gives exact figures and no fractional powers are needed. A flow at a grid
//! point is paid after that point's interest is added. Everything is pure and unrounded; the
//! callers round once when they post.

use crate::engine::{div, mul};
use crate::model::*;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Longest term accepted, in months or periods (100 years of monthly flows): schedules are
/// built row by row, so a longer term would allocate without bound.
pub const MAX_PERIODS: u32 = 1200;

/// Highest interest rate accepted, % per year: keeps every schedule inside decimal range.
pub const MAX_RATE_PCT: Decimal = Decimal::from_parts(1000, 0, 0, false, 0);

/// Checked addition: an overflow refuses the request instead of panicking.
pub fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// Checked subtraction.
pub fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

/// Checked sum of amounts.
pub fn sum<I: IntoIterator<Item = Decimal>>(xs: I) -> R<Decimal> {
    xs.into_iter().try_fold(Decimal::ZERO, add)
}

/// Grid point `k` (k whole steps of `step` months from the anchor, same day clamped).
pub fn point(anchor: Date, k: i64, step: u32) -> Date {
    let months = u32::try_from(k.max(0)).unwrap_or(u32::MAX).saturating_mul(step.max(1));
    anchor.add_months(months, Some(anchor.d))
}

/// Index of the grid interval that contains `date` (the last grid point at or before it) and
/// the elapsed fraction of that interval (by days).
pub fn position(anchor: Date, date: Date, step: u32) -> R<(i64, Decimal)> {
    if date < anchor {
        return Err(Rejection::BadDate(date));
    }
    // Estimate from the month difference, then correct.
    let months = (i64::from(date.y) - i64::from(anchor.y)) * 12 + i64::from(date.m) - i64::from(anchor.m);
    let mut k = (months / i64::from(step.max(1))).max(0);
    while k > 0 && point(anchor, k, step) > date {
        k -= 1;
    }
    while point(anchor, k + 1, step) <= date {
        k += 1;
    }
    let (a, b) = (point(anchor, k, step), point(anchor, k + 1, step));
    let f = div(Decimal::from(a.days_until(date)), Decimal::from(a.days_until(b)))?;
    Ok((k, f))
}

/// Length of (from, to] in grid intervals (whole intervals plus day fractions).
pub fn intervals(anchor: Date, from: Date, to: Date, step: u32) -> R<Decimal> {
    let (k1, f1) = position(anchor, from, step)?;
    let (k2, f2) = position(anchor, to, step)?;
    sub(add(Decimal::from(k2 - k1), f2)?, f1)
}

/// The pieces of (from, to]: (piece end, length as a fraction of its grid interval, whether
/// the piece ends on a grid point).
fn pieces(anchor: Date, from: Date, to: Date, step: u32) -> R<Vec<(Date, Decimal, bool)>> {
    let mut out = Vec::new();
    if to <= from {
        return Ok(out);
    }
    let (mut k, _) = position(anchor, from, step)?;
    let mut cur = from;
    loop {
        let (a, b) = (point(anchor, k, step), point(anchor, k + 1, step));
        let end = if b <= to { b } else { to };
        let len = div(Decimal::from(cur.days_until(end)), Decimal::from(a.days_until(b)))?;
        out.push((end, len, end == b));
        if end >= to {
            break;
        }
        cur = end;
        k += 1;
    }
    Ok(out)
}

/// Accumulation factor from `from` to `to` at rate `e` per interval.
pub fn growth(anchor: Date, from: Date, to: Date, step: u32, e: Decimal) -> R<Decimal> {
    let mut g = Decimal::ONE;
    let mut pending = Decimal::ZERO;
    for (_, len, at_point) in pieces(anchor, from, to, step)? {
        pending = add(pending, len)?;
        if at_point {
            g = mul(g, add(Decimal::ONE, mul(e, pending)?)?)?;
            pending = Decimal::ZERO;
        }
    }
    mul(g, add(Decimal::ONE, mul(e, pending)?)?)
}

/// Present value at `start` of flows at dates after `start` (flows on or before are ignored).
pub fn present_value(anchor: Date, start: Date, step: u32, e: Decimal, flows: &[(Date, Decimal)]) -> R<Decimal> {
    let mut pv = Decimal::ZERO;
    for (d, cf) in flows.iter().filter(|(d, _)| *d > start) {
        let g = match growth(anchor, start, *d, step, e) {
            Ok(g) => g,
            // At a positive rate the factor only grows; beyond the decimal range the
            // discounted flow is below the smallest amount a decimal can hold.
            Err(Rejection::Overflow) if e > Decimal::ZERO => continue,
            Err(x) => return Err(x),
        };
        pv = add(pv, div(*cf, g)?)?;
    }
    Ok(pv)
}

/// Rate per interval that discounts the flows to `value` at `start` (bisection; flows after
/// `start` must be positive in total and larger than the value for a positive rate).
pub fn solve_rate(anchor: Date, start: Date, step: u32, value: Decimal, flows: &[(Date, Decimal)]) -> R<Decimal> {
    let (mut lo, mut hi) = (Decimal::new(-5, 1), Decimal::new(5, 1));
    // Present value less `value`; none = above the decimal range. That happens only at a
    // negative rate over a long term, where the discount factor falls toward zero and the
    // present value grows without bound (a 100-year monthly schedule at -50 % per interval).
    let f = |e: Decimal| -> R<Option<Decimal>> {
        match present_value(anchor, start, step, e, flows).and_then(|pv| sub(pv, value)) {
            Ok(v) => Ok(Some(v)),
            Err(Rejection::Overflow) if e < Decimal::ZERO => Ok(None),
            Err(x) => Err(x),
        }
    };
    let above = |x: Option<Decimal>| x.is_none_or(|v| v > Decimal::ZERO);
    if f(lo)?.is_some_and(|v| v < Decimal::ZERO) || above(f(hi)?) {
        return Err(Rejection::TreasuryInvalid("no effective rate discounts the flows to the carrying amount".into()));
    }
    for _ in 0..96 {
        let mid = (lo + hi) / Decimal::TWO;
        if above(f(mid)?) {
            lo = mid;
        } else {
            hi = mid;
        }
        if hi - lo < Decimal::new(1, 20) {
            break;
        }
    }
    Ok(((lo + hi) / Decimal::TWO).round_dp(18))
}

/// Interest accumulated on a balance that starts at `value` at `start`, earns `e` per interval
/// (compounding at grid points), and is reduced by the flows at their dates, up to `to`.
pub fn accrued(anchor: Date, start: Date, step: u32, e: Decimal, value: Decimal, flows: &[(Date, Decimal)], to: Date) -> R<Decimal> {
    let mut bal = value;
    let mut pending = Decimal::ZERO;
    let mut total = Decimal::ZERO;
    let mut last = start;
    // Flows split the walk too (a flow between grid points reduces the balance from then on).
    let mut stops: Vec<Date> = flows.iter().map(|(d, _)| *d).filter(|d| *d > start && *d <= to).collect();
    stops.push(to);
    stops.sort();
    stops.dedup();
    for stop in stops {
        for (_, len, at_point) in pieces(anchor, last, stop, step)? {
            let i = mul(mul(bal, e)?, len)?;
            total = add(total, i)?;
            pending = add(pending, i)?;
            if at_point {
                bal = add(bal, pending)?;
                pending = Decimal::ZERO;
            }
        }
        for (_, cf) in flows.iter().filter(|(d, _)| *d == stop) {
            bal = sub(add(bal, pending)?, *cf)?;
            pending = Decimal::ZERO;
        }
        last = stop;
    }
    Ok(total)
}

/// Annuity payment for `value` over `n` periods at rate `i` per period (unrounded).
pub fn annuity(value: Decimal, i: Decimal, n: u32) -> R<Decimal> {
    if n == 0 {
        return Ok(value);
    }
    if i.is_zero() {
        return div(value, Decimal::from(n));
    }
    let mut f = Decimal::ONE;
    for _ in 0..n {
        f = mul(f, add(Decimal::ONE, i)?)?;
    }
    // value * i * f / (f - 1)
    div(mul(mul(value, i)?, f)?, sub(f, Decimal::ONE)?)
}

/// Days of (from, to] as a fraction of a 365-day year.
pub fn year_fraction_365(from: Date, to: Date) -> R<Decimal> {
    div(Decimal::from(from.days_until(to).max(0)), Decimal::from(365))
}

/// Percent per year as a rate per `months` months.
pub fn per_months(rate_pct: Decimal, months: u32) -> R<Decimal> {
    div(mul(rate_pct, Decimal::from(months))?, Decimal::from(1200))
}
