//! Calculation bases of pricing elements beyond quantity and value, shared by sales pricing
//! (the sales spec SAL-021a to SAL-021h) and purchasing pricing and delivery costs
//! (the materials spec MAT-154a to MAT-154c): gross and net weight, volume, distance, number of
//! shipping units, time period (per day, week, month, year) and two-dimensional scales (a rate
//! read with two scale bases at once, e.g. weight x distance).
//!
//! Pure helpers: nothing is posted here. Material measures are configuration
//! (`LogisticsConfig.measures`); distance, shipping units and periods come with the document.

use crate::engine::{div, mul};
use crate::model::{Config, Date, Rejection};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// Weights, volume and packing of one base unit of a material.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialMeasures {
    /// Gross weight per base unit (sales falls back to `MaterialSales.weight`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gross_weight: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_weight: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<Decimal>,
    /// Base units packed into one shipping unit (pallet, crate, box); the number of shipping
    /// units of a quantity is rounded up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub per_shipping_unit: Option<Decimal>,
}

/// The measures of a material, if configured.
pub fn measures<'a>(cfg: &'a Config, material: &str) -> Option<&'a MaterialMeasures> {
    cfg.logistics.measures.get(material)
}

/// Time unit of a period price (rental: per day, week, month or year).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeriodUnit {
    Day,
    Week,
    #[default]
    Month,
    Year,
}

/// What a scale (or one axis of a two-dimensional scale) is read with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dimension {
    #[default]
    Quantity,
    /// The base value of the element.
    Value,
    GrossWeight,
    NetWeight,
    Volume,
    Distance,
    ShippingUnits,
}

/// One cell of a two-dimensional scale: the rate applies from `from` on the first axis and
/// from `from2` on the second.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridStep {
    pub from: Decimal,
    pub from2: Decimal,
    pub rate: Decimal,
}

/// Two-dimensional scale of a record: the axes and the cells.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grid {
    pub first: Dimension,
    pub second: Dimension,
    pub steps: Vec<GridStep>,
}

impl Grid {
    /// Rate of the cell reached: the highest `from` reached on the first axis, then within that
    /// row the highest `from2` reached on the second. No cell reached: `default`.
    pub fn rate(&self, default: Decimal, v1: Decimal, v2: Decimal) -> Decimal {
        let Some(row) = self.steps.iter().filter(|s| s.from <= v1).map(|s| s.from).max() else { return default };
        self.steps.iter().filter(|s| s.from == row && s.from2 <= v2).max_by(|a, b| a.from2.cmp(&b.from2)).map_or(default, |s| s.rate)
    }
}

/// The quantities a pricing element of one item (or order line) can be calculated with; every
/// figure is the total for the item, not per unit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bases {
    /// Quantity in the element's unit (base units unless the element names another unit).
    pub quantity: Decimal,
    /// Base value of the element (document currency).
    pub value: Decimal,
    pub gross_weight: Decimal,
    pub net_weight: Decimal,
    pub volume: Decimal,
    pub distance: Decimal,
    pub shipping_units: Decimal,
    /// Period of a rental item (first and last day, inclusive).
    pub period: Option<(Date, Date)>,
}

impl Bases {
    /// Bases of `quantity` base units of `material`; `gross_per_unit` overrides the configured
    /// gross weight when given (non-zero); `shipping_units` overrides the packing.
    pub fn of(
        cfg: &Config,
        material: &str,
        quantity: Decimal,
        gross_per_unit: Option<Decimal>,
        distance: Option<Decimal>,
        shipping_units: Option<Decimal>,
    ) -> R<Self> {
        let m = measures(cfg, material);
        let gross = gross_per_unit.filter(|w| !w.is_zero()).or_else(|| m.and_then(|x| x.gross_weight)).unwrap_or_default();
        let net = m.and_then(|x| x.net_weight).unwrap_or_default();
        let vol = m.and_then(|x| x.volume).unwrap_or_default();
        let su = match shipping_units {
            Some(n) => n,
            None => count_shipping_units(quantity, m.and_then(|x| x.per_shipping_unit))?,
        };
        Ok(Self {
            quantity,
            value: Decimal::ZERO,
            gross_weight: mul(quantity, gross)?,
            net_weight: mul(quantity, net)?,
            volume: mul(quantity, vol)?,
            distance: distance.unwrap_or_default(),
            shipping_units: su,
            period: None,
        })
    }

    pub fn get(&self, d: Dimension) -> Decimal {
        match d {
            Dimension::Quantity => self.quantity,
            Dimension::Value => self.value,
            Dimension::GrossWeight => self.gross_weight,
            Dimension::NetWeight => self.net_weight,
            Dimension::Volume => self.volume,
            Dimension::Distance => self.distance,
            Dimension::ShippingUnits => self.shipping_units,
        }
    }

    /// Group total: quantities, values, weights, volumes and shipping units add up; the
    /// distance of a group is the longest of its items (one route).
    pub fn add(&self, o: &Bases) -> R<Self> {
        let a = |x: Decimal, y: Decimal| x.checked_add(y).ok_or(Rejection::Overflow);
        Ok(Self {
            quantity: a(self.quantity, o.quantity)?,
            value: a(self.value, o.value)?,
            gross_weight: a(self.gross_weight, o.gross_weight)?,
            net_weight: a(self.net_weight, o.net_weight)?,
            volume: a(self.volume, o.volume)?,
            distance: self.distance.max(o.distance),
            shipping_units: a(self.shipping_units, o.shipping_units)?,
            period: self.period.or(o.period),
        })
    }
}

/// Number of shipping units of `quantity` base units at `per` base units each, rounded up
/// (no packing configured: none).
pub fn count_shipping_units(quantity: Decimal, per: Option<Decimal>) -> R<Decimal> {
    match per {
        Some(p) if p > Decimal::ZERO => Ok(div(quantity.abs(), p)?.ceil()),
        Some(_) => Err(Rejection::NotPositive("units per shipping unit")),
        None => Ok(Decimal::ZERO),
    }
}

/// Number of periods from `from` to `to` (both inclusive). Days count every day; weeks are
/// days / 7; months count whole calendar months from the first day (same day of the month,
/// clamped to the month end) and the rest pro rata over the days of the month that rest
/// starts in; years count whole years the same way and the rest pro rata over that year's days.
pub fn periods(unit: PeriodUnit, from: Date, to: Date) -> R<Decimal> {
    if !from.valid() || !to.valid() || to < from {
        return Err(Rejection::NotPositive("period"));
    }
    let end = to.add_days(1);
    let days = Decimal::from(from.days_until(end));
    match unit {
        PeriodUnit::Day => Ok(days),
        PeriodUnit::Week => div(days, Decimal::from(7)),
        PeriodUnit::Month => whole_and_rest(from, end, 1),
        PeriodUnit::Year => whole_and_rest(from, end, 12),
    }
}

/// Whole steps of `step` months from `from` before `end` (exclusive), plus the rest as a
/// fraction of the next step's days.
fn whole_and_rest(from: Date, end: Date, step: u32) -> R<Decimal> {
    let span = i64::from(end.y - from.y) * 12 + i64::from(end.m) - i64::from(from.m);
    let mut n = u32::try_from(span.max(0) / i64::from(step) + 1).map_err(|_| Rejection::Overflow)?;
    let at = |k: u32| -> R<Date> { Ok(from.add_months(k.checked_mul(step).ok_or(Rejection::Overflow)?, None)) };
    while n > 0 && at(n)? > end {
        n -= 1;
    }
    let start = at(n)?;
    let next = at(n.checked_add(1).ok_or(Rejection::Overflow)?)?;
    let rest = Decimal::from(start.days_until(end));
    let len = Decimal::from(start.days_until(next));
    let frac = if rest.is_zero() || len.is_zero() { Decimal::ZERO } else { div(rest, len)? };
    Decimal::from(n).checked_add(frac).ok_or(Rejection::Overflow)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date::new(y, m, day)
    }

    #[test]
    fn periods_count_days_weeks_months_years() {
        assert_eq!(periods(PeriodUnit::Day, d(2026, 6, 1), d(2026, 6, 30)), Ok(Decimal::from(30)));
        assert_eq!(periods(PeriodUnit::Week, d(2026, 6, 1), d(2026, 6, 14)), Ok(Decimal::from(2)));
        assert_eq!(periods(PeriodUnit::Month, d(2026, 4, 1), d(2026, 6, 30)), Ok(Decimal::from(3)));
        // 1 Jan to 14 Feb 2026: January whole, then 14 of February's 28 days.
        assert_eq!(periods(PeriodUnit::Month, d(2026, 1, 1), d(2026, 2, 14)), Ok(Decimal::new(15, 1)));
        assert_eq!(periods(PeriodUnit::Year, d(2026, 4, 1), d(2028, 3, 31)), Ok(Decimal::from(2)));
        assert!(periods(PeriodUnit::Day, d(2026, 6, 2), d(2026, 6, 1)).is_err());
    }

    #[test]
    fn shipping_units_round_up() {
        assert_eq!(count_shipping_units(Decimal::from(25), Some(Decimal::from(10))), Ok(Decimal::from(3)));
        assert_eq!(count_shipping_units(Decimal::from(20), Some(Decimal::from(10))), Ok(Decimal::from(2)));
        assert_eq!(count_shipping_units(Decimal::from(20), None), Ok(Decimal::ZERO));
    }

    #[test]
    fn grid_reads_row_then_column() {
        let g = Grid {
            first: Dimension::GrossWeight,
            second: Dimension::Distance,
            steps: vec![
                GridStep { from: Decimal::ZERO, from2: Decimal::ZERO, rate: Decimal::from(5) },
                GridStep { from: Decimal::ZERO, from2: Decimal::from(500), rate: Decimal::from(4) },
                GridStep { from: Decimal::from(1000), from2: Decimal::ZERO, rate: Decimal::from(3) },
                GridStep { from: Decimal::from(1000), from2: Decimal::from(500), rate: Decimal::from(2) },
            ],
        };
        assert_eq!(g.rate(Decimal::ONE, Decimal::from(1200), Decimal::from(600)), Decimal::from(2));
        assert_eq!(g.rate(Decimal::ONE, Decimal::from(800), Decimal::from(600)), Decimal::from(4));
        assert_eq!(g.rate(Decimal::ONE, Decimal::from(1200), Decimal::from(100)), Decimal::from(3));
    }
}
