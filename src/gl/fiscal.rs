//! Fiscal-year variants: shortened years, periods that are not months (4-4-5 weeks or fixed
//! end days), and the year label convention (GL-109 - GL-111). Without a variant the monthly
//! rule from `fiscal_year_start_month` applies (April-March by default, unchanged). With listed
//! years, a date after the last listed year has no period and is refused; a date before the
//! first listed year takes the monthly rule (history from before the variant) unless that would
//! put it into a listed year (issue 204).

use super::model::*;
use crate::model::*;

/// Fiscal year and period of a date from the variant; None = use the monthly rule as is.
pub fn lookup(cfg: &Config, date: Date) -> Option<(i32, u32)> {
    let v = cfg.gl.fiscal_variant.as_ref()?;
    for y in &v.years {
        let end = *y.period_ends.last()?;
        if y.start <= date && date <= end {
            let p = y.period_ends.iter().position(|e| date <= *e)?;
            return Some((y.label, u32::try_from(p + 1).ok()?));
        }
    }
    if v.label_end && cfg.fiscal_year_start_month != 1 {
        let s = cfg.fiscal_year_start_month;
        let fy = if date.m >= s { date.y } else { date.y - 1 };
        return Some((fy + 1, (date.m + 12 - s) % 12 + 1));
    }
    None
}

/// Fiscal year and period of a date when a variant is configured: Ok(None) = use the monthly
/// rule. Refused when the variant is inconsistent (gaps, overlaps, bad periods), when the date
/// lies after the last listed year, or when the monthly rule would give a listed year that does
/// not contain the date.
pub fn resolve(cfg: &Config, date: Date) -> Result<Option<(i32, u32)>, Rejection> {
    let Some(v) = cfg.gl.fiscal_variant.as_ref() else {
        return Ok(None);
    };
    let problems = variant_problems(v);
    if !problems.is_empty() {
        return Err(Rejection::FiscalVariantInvalid(problems.join("; ")));
    }
    if v.years.is_empty() {
        return Ok(lookup(cfg, date));
    }
    let listed = v.years.iter().any(|y| y.start <= date && y.period_ends.last().is_some_and(|e| date <= *e));
    if listed {
        return Ok(lookup(cfg, date));
    }
    let last_end = v.years.iter().filter_map(|y| y.period_ends.last().copied()).max();
    if last_end.is_some_and(|e| date > e) {
        return Err(Rejection::NoFiscalPeriod { date });
    }
    // Before the first listed year: the year label rule or the monthly rule, unless it names a
    // listed year.
    let fallback = lookup(cfg, date);
    let s = cfg.fiscal_year_start_month;
    let label = match fallback {
        Some((fy, _)) => fy,
        None if date.m >= s => date.y,
        None => date.y.saturating_sub(1),
    };
    if v.years.iter().any(|y| y.label == label) {
        return Err(Rejection::NoFiscalPeriod { date });
    }
    Ok(fallback)
}

/// Number of normal periods of a fiscal year.
pub fn last_period(cfg: &Config, fy: i32) -> u32 {
    cfg.gl
        .fiscal_variant
        .as_ref()
        .and_then(|v| v.years.iter().find(|y| y.label == fy))
        .and_then(|y| u32::try_from(y.period_ends.len()).ok())
        .unwrap_or(12)
}

/// First day of a fiscal year from the variant; None = the monthly rule.
pub fn year_start(cfg: &Config, year: i32) -> Option<Date> {
    let v = cfg.gl.fiscal_variant.as_ref()?;
    if let Some(y) = v.years.iter().find(|y| y.label == year) {
        return Some(y.start);
    }
    if v.label_end && cfg.fiscal_year_start_month != 1 {
        return Some(Date::new(year - 1, cfg.fiscal_year_start_month, 1));
    }
    None
}

/// Last day of a period of a fiscal year (variant or monthly rule).
pub fn period_end(cfg: &Config, year: i32, period: u32) -> Option<Date> {
    if let Some(y) = cfg.gl.fiscal_variant.as_ref().and_then(|v| v.years.iter().find(|y| y.label == year)) {
        return y.period_ends.get(usize::try_from(period.checked_sub(1)?).ok()?).copied();
    }
    let start = crate::closing::year_start(cfg, year);
    let m = start.add_months(period.min(12).checked_sub(1)?, Some(1));
    Some(Date::new(m.y, m.m, Date::days_in_month(m.y, m.m)))
}

/// Problems of a variant: periods in order, at most 12 normal periods, years without gaps or
/// overlaps between them.
pub fn variant_problems(v: &FiscalVariant) -> Vec<String> {
    let mut out = Vec::new();
    let mut years: Vec<&FiscalYearDef> = v.years.iter().collect();
    years.sort_by_key(|y| y.start);
    for y in &years {
        // Special periods keep the numbers 13-16, so a year has at most 12 normal periods.
        if y.period_ends.is_empty() || y.period_ends.len() > 12 {
            out.push(format!("year {}: 1 to 12 periods", y.label));
            continue;
        }
        let mut prev = y.start.add_days(-1);
        for e in &y.period_ends {
            if !e.valid() || *e <= prev {
                out.push(format!("year {}: period ends must be valid and ascending", y.label));
                break;
            }
            prev = *e;
        }
    }
    for w in years.windows(2) {
        if let [a, b] = w {
            if a.period_ends.last().map(|e| e.add_days(1)) != Some(b.start) {
                out.push(format!("years {} and {} do not join", a.label, b.label));
            }
            if b.label <= a.label {
                out.push(format!("year {} is labelled before year {}", b.label, a.label));
            }
        }
    }
    out
}
