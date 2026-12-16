//! Timing of the remaining performance obligation of a contract (PROJ-131): the transaction price
//! not yet recognised (`closing::contract_disclosure`) shown by when it is expected to be
//! recognised. The expectation is the plan: the planned revenue of the summarised elements in
//! the periods after the reporting period (operative version 0; the billing plan of a billing
//! element plans its dates as revenue). The remaining obligation is spread over time bands in
//! proportion to that planned revenue; the last band takes the rounding rest. Without planned
//! revenue after the period the whole amount is unscheduled.

use super::*;

/// One time band: revenue expected within `upto_months` months after the period end (none:
/// later than the last band).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ObligationBand {
    pub upto_months: Option<u32>,
    pub amount: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ObligationTiming {
    pub remaining: Decimal,
    pub bands: Vec<ObligationBand>,
    /// Part of the remaining obligation with no planned revenue after the period.
    pub unscheduled: Decimal,
}

fn index(fy: i32, p: u32) -> i64 {
    i64::from(fy) * 12 + i64::from(p.clamp(1, 12))
}

/// `bands`: upper limits in months, ascending (e.g. [12, 24]: within a year, in the second year,
/// later).
pub fn remaining_obligation(cfg: &Config, st: &State, w: &str, from: Date, to: Date, bands: &[u32]) -> R<ObligationTiming> {
    if bands.iter().zip(bands.iter().skip(1)).any(|(a, b)| a >= b) {
        return Err(err(ProjectsRejection::Invalid("time bands must be ascending")));
    }
    let disclosure = closing::contract_disclosure(cfg, st, w, from, to)?;
    let remaining = disclosure.remaining_obligation;
    let (fy, p) = crate::engine::fiscal(cfg, to)?;
    let now = index(fy, p);
    let members = ra::members(cfg, w);
    // Planned revenue after the period per band index (bands.len() = later).
    let mut planned = vec![Decimal::ZERO; bands.len() + 1];
    for ((e, v, y, period, el), a) in &st.projects.plan {
        if *v != 0 || !members.contains(e) || !cfg.controlling.cost_elements.get(el).is_some_and(|c| c.category.revenue()) {
            continue;
        }
        let months = index(*y, if *period == 0 { 1 } else { *period }) - now;
        if months <= 0 {
            continue;
        }
        let i = bands.iter().position(|b| months <= i64::from(*b)).unwrap_or(bands.len());
        if let Some(x) = planned.get_mut(i) {
            *x -= *a;
        }
    }
    let total: Decimal = planned.iter().copied().sum();
    let mut out = ObligationTiming { remaining, ..ObligationTiming::default() };
    let limits: Vec<Option<u32>> = bands.iter().map(|b| Some(*b)).chain(std::iter::once(None)).collect();
    if total <= Decimal::ZERO {
        out.unscheduled = remaining;
        out.bands = limits.into_iter().map(|upto_months| ObligationBand { upto_months, amount: Decimal::ZERO }).collect();
        return Ok(out);
    }
    let dl = controlling::dl(cfg)?;
    let mut left = remaining;
    let last = planned.iter().rposition(|x| !x.is_zero()).unwrap_or(0);
    for (i, (upto_months, x)) in limits.into_iter().zip(planned).enumerate() {
        let amount = if i == last {
            left
        } else if i > last {
            Decimal::ZERO
        } else {
            crate::engine::round_to(remaining * x / total, dl)
        };
        left -= amount;
        out.bands.push(ObligationBand { upto_months, amount });
    }
    Ok(out)
}
