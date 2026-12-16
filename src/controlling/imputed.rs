//! Imputed costs (AST-B25): costs that management accounting charges but the financial
//! ledger does not, calculated from a depreciation book of the asset register (usually the
//! cost-accounting area, AST-012).
//!
//! For each asset managed in the area, the run of a period charges the asset's cost centre
//! with
//! - imputed depreciation: the area's planned depreciation (ordinary and special) of the
//!   period, and
//! - imputed interest: the area's net book value at the start of the period times the annual
//!   interest rate, divided by the periods of the fiscal year,
//!
//! and credits the configured object (an accrual order or a cost centre) with the total. The
//! document carries cost entries only; the ledger is touched only where a cost centre and the
//! credited object lie in different profit centres or segments (B50, reconciliation account of
//! the imputed-cost transaction). The run is once per period; reverse it to repeat.

use super::*;
use crate::assets::calc::{self, Exclude, Pt};
use crate::engine::{div, mul, round_to, MAX_AMOUNT};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImputedSettings {
    /// Depreciation book of the asset register the values come from (company currency).
    pub area: String,
    /// Accrual element of imputed depreciation; none = not calculated.
    #[serde(default)]
    pub depreciation_element: Option<String>,
    /// Accrual element of imputed interest; none = not calculated.
    #[serde(default)]
    pub interest_element: Option<String>,
    /// Annual imputed interest rate in percent of the net book value.
    #[serde(default)]
    pub interest_percent: Decimal,
    /// Object credited with the imputed costs: an accrual order or a cost centre.
    pub credit: Obj,
}

/// Imputed costs for the period of `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImputedRun {
    pub date: Date,
}

const RUN: &str = "imputed costs";

/// Imputed depreciation and interest of one asset in a period (company currency, rounded).
fn of_asset(cfg: &Config, st: &State, s: &ImputedSettings, asset: &str, fy: i32, period: u32, dl: u32) -> R<(Option<String>, Decimal, Decimal)> {
    let dep = match &s.depreciation_element {
        Some(_) => {
            let sim = calc::simulate(cfg, st, asset, &s.area, &[], Pt::end(fy, period), Exclude::default())?;
            sim.rows
                .iter()
                .filter(|r| r.fy == fy && r.p == period)
                .try_fold(Decimal::ZERO, |a, r| a.checked_add(r.ordinary).and_then(|x| x.checked_add(r.special)).ok_or(Rejection::Overflow))?
        }
        None => Decimal::ZERO,
    };
    let interest = match &s.interest_element {
        Some(_) if !s.interest_percent.is_zero() => {
            let nbv = calc::simulate(cfg, st, asset, &s.area, &[], Pt::start(fy, period), Exclude::default())?.nbv();
            let periods = Decimal::from(calc::calendar_periods(cfg, fy));
            round_to(div(div(mul(nbv, s.interest_percent)?, Decimal::ONE_HUNDRED)?, periods)?, dl)
        }
        _ => Decimal::ZERO,
    };
    let m = crate::assets::master(cfg, asset)?;
    let cc = calc::cost_center(m, calc::period_end(cfg, fy, period));
    Ok((cc, round_to(dep, dl), interest))
}

pub(crate) fn run(cfg: &Config, st: &State, a: &ImputedRun) -> R<Draft> {
    let s = cfg.controlling.imputed.as_ref().ok_or_else(|| err(ControllingRejection::NotConfigured("imputed costs")))?;
    let ar = crate::assets::area(cfg, &s.area)?;
    if ar.currency.as_deref().is_some_and(|c| *c != cfg.local_currency) {
        return Err(err(ControllingRejection::Invalid("imputed costs need an area in company currency")));
    }
    for el in [&s.depreciation_element, &s.interest_element].into_iter().flatten() {
        super::accrual::accrual_element(cfg, el)?;
    }
    super::accrual::check_credit(cfg, st, &s.credit)?;
    let (fy, period) = fiscal(cfg, a.date)?;
    if st.controlling.cycle_runs.contains_key(&(RUN.to_string(), fy, period)) {
        return Err(err(ControllingRejection::AlreadyRun { cycle: RUN.to_string(), fiscal_year: fy, period }));
    }
    let dt = doc_type(cfg)?;
    let dl = dl(cfg)?;
    // Amounts per cost centre and element.
    let mut by_cc: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for (id, m) in &cfg.assets.assets {
        let managed = crate::assets::entries(st, id).iter().any(|e| e.value.area == s.area);
        if !managed || m.group.contains_key(&s.area) {
            continue;
        }
        let (cc, dep, interest) = of_asset(cfg, st, s, id, fy, period, dl)?;
        let parts = [(&s.depreciation_element, dep), (&s.interest_element, interest)];
        for (el, v) in parts {
            let Some(el) = el else { continue };
            if v.is_zero() {
                continue;
            }
            let cc = cc.clone().ok_or_else(|| err(ControllingRejection::Invalid("an asset with imputed costs has no cost centre")))?;
            let slot = by_cc.entry((cc, el.clone())).or_default();
            *slot = slot.checked_add(v).ok_or(Rejection::Overflow)?;
        }
    }
    let mut rec = ControllingRecord::new(ControllingKind::Imputed);
    let mut lines = Vec::new();
    let mut credit: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for ((cc, el), l) in by_cc {
        if l.abs() > MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
        let to = Obj::cc(&cc);
        super::alloc::check_receiver(cfg, st, &to)?;
        let g = group_of(cfg, &dt, l, a.date)?;
        let mut dr = ControllingEntry::new(to.clone(), &el, l, g);
        dr.partner = Some(s.credit.clone());
        rec.entries.push(dr);
        lines.extend(super::alloc::crossing(cfg, st, a.date, ControllingKind::Imputed, &s.credit, &to, &el, (l, g))?);
        let c = credit.entry(el).or_default();
        c.0 = c.0.checked_add(l).ok_or(Rejection::Overflow)?;
        c.1 = c.1.checked_add(g).ok_or(Rejection::Overflow)?;
    }
    if rec.entries.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    for (el, (l, g)) in credit {
        rec.entries.push(ControllingEntry::new(s.credit.clone(), &el, -l, -g));
    }
    rec.events.push(ControllingEvent::CycleRun { cycle: RUN.to_string(), fiscal_year: fy, period });
    let mut d = draft(cfg, a.date, format!("Imputed costs {fy}/{period}"), rec)?;
    d.lines = lines;
    Ok(d)
}
