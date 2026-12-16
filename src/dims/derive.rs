//! Derivation and checks of profit centre and segment on lines (GL-122, GL-125, AST-B05,
//! SAL-005): typed value, cost centre, material, account default; segment from the profit
//! centre.

use super::{err, CostCenterInterval, CostElement, Level};
use crate::model::*;
use crate::rules::{Message, Severity};

type R<T> = Result<T, Rejection>;

/// The cost centre's master data valid on `date`.
pub(crate) fn cost_center_at<'a>(cfg: &'a Config, cc: &str, date: Date) -> R<&'a CostCenterInterval> {
    let c = cfg.dims.cost_centers.get(cc).ok_or_else(|| err(format!("unknown cost centre {cc}")))?;
    c.intervals.iter().find(|i| i.from <= date && date <= i.to).ok_or_else(|| err(format!("cost centre {cc} is not valid on {date}")))
}

/// Cost type kind of a line's account: configured, else revenue for sales lines on P&L
/// accounts, primary cost for other P&L accounts, none for balance-sheet accounts.
pub(crate) fn cost_element(cfg: &Config, l: &Line) -> Option<CostElement> {
    if let Some(k) = cfg.dims.cost_elements.get(&l.account) {
        return Some(*k);
    }
    let pl = cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some());
    if !pl {
        return None;
    }
    Some(if l.role == LineRole::Sales { CostElement::Revenue } else { CostElement::Primary })
}

pub(crate) fn check_lock(cc: &str, iv: &CostCenterInterval, kind: Option<CostElement>) -> R<()> {
    let locked = match kind {
        Some(CostElement::Primary) => iv.lock_primary.then_some("actual primary costs"),
        Some(CostElement::Revenue | CostElement::SalesDeduction) => iv.lock_revenue.then_some("revenues"),
        Some(CostElement::Secondary) => iv.lock_secondary.then_some("secondary costs"),
        None => None,
    };
    match locked {
        Some(what) => Err(err(format!("cost centre {cc} is locked for {what}"))),
        None => Ok(()),
    }
}

/// Default profit centre of a material (plant view first).
pub fn material_profit_center(cfg: &Config, material: &str, plant: Option<&str>) -> Option<String> {
    let m = &cfg.dims.material_profit_centers;
    plant.and_then(|p| m.get(&format!("{material}/{p}"))).or_else(|| m.get(material)).cloned()
}

fn set(slot: &mut Option<String>, value: &str, what: &str, line: u32) -> R<()> {
    match slot.as_deref() {
        Some(t) if t != value => Err(err(format!("line {line}: {what} {t} differs from the derived {value}"))),
        _ => {
            *slot = Some(value.to_string());
            Ok(())
        }
    }
}

/// Derive and check profit centre and segment of one line.
pub(crate) fn derive_line(cfg: &Config, date: Date, l: &mut Line) -> R<()> {
    let x = &cfg.dims;
    for v in [&mut l.profit_center, &mut l.segment] {
        if v.as_deref().is_some_and(|s| s.trim().is_empty()) {
            *v = None;
        }
    }
    // 1. Cost centre (a real cost object decides the profit centre).
    if let Some(cc) = l.cost_center.clone().filter(|c| !c.is_empty()) {
        if !x.cost_centers.is_empty() {
            let iv = cost_center_at(cfg, &cc, date)?;
            check_lock(&cc, iv, cost_element(cfg, l))?;
            if let Some(pc) = &iv.profit_center {
                set(&mut l.profit_center, pc, "profit centre", l.no)?;
            }
        }
    }
    // 2. Material (plant view), 3. account default.
    if l.profit_center.is_none() {
        if let Some(m) = &l.material {
            l.profit_center = material_profit_center(cfg, m, l.plant.as_deref());
        }
    }
    if l.profit_center.is_none() {
        l.profit_center = x.account_profit_centers.get(&l.account).cloned();
    }
    // Profit centre master: validity, lock, segment.
    if let Some(pc) = l.profit_center.clone() {
        if !x.profit_centers.is_empty() {
            let p = x.profit_centers.get(&pc).ok_or_else(|| err(format!("unknown profit centre {pc}")))?;
            if p.from.is_some_and(|f| date < f) || p.to.is_some_and(|t| date > t) {
                return Err(err(format!("profit centre {pc} is not valid on {date}")));
            }
            if p.locked {
                return Err(err(format!("profit centre {pc} is locked")));
            }
            if let Some(seg) = &p.segment {
                set(&mut l.segment, seg, "segment", l.no)?;
            }
        }
    }
    if let Some(seg) = &l.segment {
        if !x.segments.is_empty() && !x.segments.contains_key(seg) {
            return Err(err(format!("unknown segment {seg}")));
        }
    }
    Ok(())
}

pub(crate) fn derive_lines(cfg: &Config, date: Date, lines: &mut [Line]) -> R<()> {
    for l in lines {
        derive_line(cfg, date, l)?;
    }
    Ok(())
}

/// Mandatory characteristics on every general-ledger view part (GL-125).
pub(crate) fn mandatory(cfg: &Config, lines: &[Line], messages: &mut Vec<Message>) -> R<()> {
    for (ch, level) in &cfg.dims.mandatory {
        if *level == Level::Off {
            continue;
        }
        for l in lines {
            let missing = super::gl_view(l).iter().any(|p| match ch {
                super::Characteristic::ProfitCenter => p.profit_center.is_none(),
                super::Characteristic::Segment => p.segment.is_none(),
            });
            if !missing {
                continue;
            }
            let text = format!(
                "line {} (account {}) has no {}",
                l.no,
                l.account,
                if *ch == super::Characteristic::ProfitCenter { "profit centre" } else { "segment" }
            );
            let severity = match level {
                Level::Error => return Err(err(text)),
                Level::Warning => Severity::Warning,
                _ => Severity::Info,
            };
            messages.push(Message { rule: "GL-125".to_string(), step: 0, line: Some(l.no), severity, text });
        }
    }
    Ok(())
}
