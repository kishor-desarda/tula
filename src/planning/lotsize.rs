//! Lot sizes beyond the basic procedures (PLN-005): lots per posting period of the company's
//! fiscal calendar, and the optimum procedures (least unit cost, part period balancing,
//! Groff). Pure functions of the configuration and state.
//!
//! Optimum procedures (build decision 28): the lot covers the shortage and then takes the next
//! net requirements, in date order, while the procedure's rule holds. Storage cost of a
//! requirement `r` on day `d` carried from the shortage date `d0`:
//! `r x price x storage % / 100 / 365 x (d - d0)`; ordering cost `S` per lot.
//! * part period balancing: add while the cumulated storage cost <= S;
//! * least unit cost: add while (S + storage) / quantity does not rise;
//! * Groff: add while r x days x (days + 1) x daily storage cost per unit <= 2 x S.
//!
//! The price is the material's standard price in the plant, else its moving price, else the
//! fixed (or only valid) source price in company currency; without a price the run is refused.

use super::*;

/// Both dates fall into the same posting period of the fiscal calendar (year and period).
pub(crate) fn same_posting_period(cfg: &Config, a: Date, b: Date) -> bool {
    match (crate::engine::fiscal(cfg, a), crate::engine::fiscal(cfg, b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Price per base unit used to value storage cost (company currency).
pub fn storage_price(cfg: &Config, st: &State, material: &str, plant: &str, date: Date) -> R<Decimal> {
    if let Ok(Some(p)) = crate::engine::standard_price(cfg, st, material, plant) {
        if p > Decimal::ZERO {
            return Ok(p);
        }
    }
    let b = st.stock_of(material, plant);
    if b.quantity > Decimal::ZERO && b.local > Decimal::ZERO {
        return crate::engine::div(b.local, b.quantity);
    }
    if let Some(s) = super::mrp::fixed_source(cfg, material, plant, date) {
        if s.currency == cfg.local_currency && s.price > Decimal::ZERO {
            return Ok(s.price);
        }
    }
    Err(rule(material, "an optimum lot-size procedure needs a price of the material"))
}

/// Quantity of an optimum lot: the shortage on `first` plus the later net requirements
/// (`later`: date and positive quantity, in date order) the procedure takes in.
pub fn optimum_need(l: &LotSize, kind: Optimum, price: Decimal, first: Date, shortage: Decimal, later: &[(Date, Decimal)]) -> R<Decimal> {
    use crate::engine::{div, mul};
    let s = l.ordering_cost;
    // Storage cost of one unit for one day.
    let daily = div(mul(price, l.storage_pct)?, Decimal::from(36_500))?;
    let mut qty = shortage;
    let mut hold = Decimal::ZERO;
    for (d, r) in later {
        if *r <= Decimal::ZERO {
            continue;
        }
        let days = Decimal::from((d.day_number() - first.day_number()).max(0));
        let add = mul(mul(*r, daily)?, days)?;
        let take = match kind {
            Optimum::PartPeriod => hold + add <= s,
            Optimum::LeastUnitCost => {
                let before = div(s + hold, qty)?;
                let after = div(s + hold + add, qty + *r)?;
                after <= before
            }
            Optimum::Groff => mul(mul(mul(*r, days)?, days + Decimal::ONE)?, daily)? <= s + s,
        };
        if !take {
            break;
        }
        qty += *r;
        hold += add;
    }
    Ok(qty)
}

/// Optimum procedures need an ordering cost and a storage cost rate.
pub(crate) fn check_config(cfg: &Config) -> Result<(), String> {
    for m in &cfg.planning.materials {
        if matches!(m.lot.kind, LotKind::Optimum(_)) && (m.lot.ordering_cost <= Decimal::ZERO || m.lot.storage_pct <= Decimal::ZERO) {
            return Err(format!("{}: an optimum lot-size procedure needs an ordering cost and a storage cost rate", m.material));
        }
    }
    Ok(())
}
