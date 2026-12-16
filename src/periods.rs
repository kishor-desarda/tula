//! Period control (open/close per kind, account range, two intervals, closing-team group),
//! special periods and the material period.

use crate::model::*;
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

/// Who is posting: authorisation groups (e.g. "CLOSE" for the closing team), whether this is an
/// import, and today's date for date-based warnings. The engine stays pure: the caller says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Context {
    pub groups: BTreeSet<String>,
    pub import: bool,
    pub today: Option<Date>,
    /// The user posting (stored on the document, GL-013; parked documents and changes).
    pub user: Option<String>,
    /// The user's tolerance profile: its document and item limits apply to every posting
    /// (GL-185).
    pub user_group: Option<String>,
    /// Entry timestamp supplied by the caller (the engine has no clock), stored on the
    /// document (GL-013).
    pub entered_at: Option<String>,
    /// Set by the group layer only: the posting is one part of an inter-company transaction
    /// (its linked documents may then be reversed; the group design spec).
    pub cross_company: bool,
    /// Numbers of the document's buffered range that the storage layer lost (an unused block
    /// dropped at a restart) since the last posting in the range (GL-105). Refused for a
    /// range that is not buffered.
    pub numbers_lost: u64,
}

fn ym(y: i32, p: u32) -> (i32, u32) {
    (y, p)
}

fn row_open(r: &PeriodRule, fy: i32, p: u32, ctx: &Context) -> bool {
    let at = ym(fy, p);
    let in1 = ym(r.fiscal_year, r.from_period) <= at && at <= ym(r.to_fiscal_year.unwrap_or(r.fiscal_year), r.to_period);
    let in2 = r.second.is_some_and(|i| ym(i.from_year, i.from_period) <= at && at <= ym(i.to_year, i.to_period));
    // In both intervals: no group check. Only in interval 1: the caller needs its group.
    in2 || (in1 && r.group.as_ref().is_none_or(|g| ctx.groups.contains(g)))
}

/// Rows for a kind that cover an account; the first by ascending end of range decides.
/// Rows without a range cover every account and come after ranged rows.
fn deciding_row<'a>(cfg: &'a Config, kind: Option<PeriodKind>, account: Option<&str>) -> Option<&'a PeriodRule> {
    let mut rows: Vec<&PeriodRule> = cfg
        .periods
        .iter()
        .filter(|r| r.kind == kind)
        .filter(|r| match (account, &r.from_account, &r.to_account) {
            (Some(a), Some(f), Some(t)) => f.as_str() <= a && a <= t.as_str(),
            (_, None, None) => true,
            _ => false,
        })
        .collect();
    rows.sort_by_key(|r| (r.to_account.is_none(), r.to_account.clone()));
    rows.first().copied()
}

/// A kind may have several rows for different years: open if any row of the deciding range
/// (same account range) opens the period.
fn open_for(cfg: &Config, kind: Option<PeriodKind>, account: Option<&str>, fy: i32, p: u32, ctx: &Context) -> bool {
    let Some(first) = deciding_row(cfg, kind, account) else {
        return false;
    };
    cfg.periods
        .iter()
        .filter(|r| r.kind == kind && r.from_account == first.from_account && r.to_account == first.to_account)
        .any(|r| row_open(r, fy, p, ctx))
}

/// The header must pass the "all" row; every line must pass the row of its account kind and
/// range; material movements must pass the material row and the material period.
pub fn check(cfg: &Config, ctx: &Context, fy: i32, period: u32, lines: &[Line], material: bool) -> R<()> {
    let closed = |kind: PeriodKind| Rejection::PeriodClosed { fiscal_year: fy, period, kind };
    if !open_for(cfg, None, None, fy, period, ctx) {
        return Err(closed(PeriodKind::Gl));
    }
    for l in lines {
        let acc = cfg.accounts.get(&l.account).ok_or_else(|| Rejection::UnknownAccount(l.account.clone()))?;
        let kind = PeriodKind::from(acc.kind);
        if !open_for(cfg, Some(kind), Some(&l.account), fy, period, ctx) {
            return Err(closed(kind));
        }
    }
    // Asset lines pass the asset row as well, once the table has one (GL-114).
    if cfg.periods.iter().any(|r| r.kind == Some(PeriodKind::Asset)) {
        for l in lines.iter().filter(|l| l.asset.is_some()) {
            if !open_for(cfg, Some(PeriodKind::Asset), Some(&l.account), fy, period, ctx) {
                return Err(closed(PeriodKind::Asset));
            }
        }
    }
    if material {
        if !open_for(cfg, Some(PeriodKind::Material), None, fy, period, ctx) {
            return Err(closed(PeriodKind::Material));
        }
        if let Some(mp) = &cfg.material_period {
            let current = (mp.fiscal_year, mp.period);
            // Previous period and special periods follow the fiscal-year variant: a shortened
            // year ends with its own last period (issue 205); 12 without a variant.
            let previous = previous_period(cfg, (mp.fiscal_year, mp.period));
            let at = (fy, period.min(crate::gl::fiscal::last_period(cfg, fy)));
            if !(at == current || (mp.back_posting && at == previous)) {
                return Err(Rejection::MaterialPeriodClosed { fiscal_year: fy, period });
            }
        }
    }
    Ok(())
}

/// Period before `(fy, p)`: period 1 follows the last normal period of the year before (12
/// without a fiscal-year variant).
fn previous_period(cfg: &Config, (fy, p): (i32, u32)) -> (i32, u32) {
    if p > 1 {
        (fy, p - 1)
    } else {
        let before = fy.saturating_sub(1);
        (before, crate::gl::fiscal::last_period(cfg, before))
    }
}

/// Move the material period on by exactly one period (never skip, never go back); after the
/// last normal period of the year (from the fiscal-year variant, else 12) comes period 1 of the
/// next year.
pub fn advance_material_period(cfg: &mut Config, to: (i32, u32)) -> R<()> {
    let mp = cfg.material_period.as_ref().ok_or_else(|| Rejection::Internal("no material period configured".into()))?;
    let current = (mp.fiscal_year, mp.period);
    let last = crate::gl::fiscal::last_period(cfg, current.0);
    let next = if current.1 >= last { (current.0.saturating_add(1), 1) } else { (current.0, current.1 + 1) };
    if to != next {
        return Err(Rejection::MaterialPeriodStep { current, requested: to });
    }
    let mp = cfg.material_period.as_mut().ok_or_else(|| Rejection::Internal("no material period configured".into()))?;
    (mp.fiscal_year, mp.period) = to;
    if mp.back_posting_off_after_change {
        mp.back_posting = false;
    }
    Ok(())
}

/// A requested special period is accepted only when the posting date lies in the last normal
/// period and the number is within the company's special periods. Refused otherwise (not
/// silently replaced: an API caller asking for 13 must not get 12 without knowing).
pub fn special(cfg: &Config, derived: u32, requested: Option<u32>) -> R<u32> {
    match requested {
        None => Ok(derived),
        Some(p) if derived == 12 && p >= 13 && p <= 12 + cfg.special_periods.min(4) => Ok(p),
        Some(p) => Err(Rejection::SpecialPeriodNotAllowed { period: p }),
    }
}

/// `special` for a fiscal year whose last normal period may not be 12 (shortened or
/// week-based years of a fiscal-year variant, GL-109/GL-110): special periods keep their
/// numbers 13-16 and are reached from the year's last normal period.
pub fn special_in(cfg: &Config, fy: i32, derived: u32, requested: Option<u32>) -> R<u32> {
    let last = crate::gl::fiscal::last_period(cfg, fy);
    match requested {
        None => Ok(derived),
        Some(p) if derived == last && p >= 13 && p <= 12 + cfg.special_periods.min(4) => Ok(p),
        Some(p) => Err(Rejection::SpecialPeriodNotAllowed { period: p }),
    }
}
