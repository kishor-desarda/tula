//! Units with a hyperinflationary functional currency (the consolidation spec CON-019,
//! Ind AS 29 and Ind AS 21.42-43). The unit's ledger stays at historical amounts; the run
//! restates its non-monetary items by the general price index first (an adjustment to reported
//! data) and the translation then takes every item, equity and income and expenses included,
//! at the closing rate.
//!
//! Every run starts from cumulative data, so the restatement is split by period:
//! - the balance at the start of the year is restated from its own index to the closing index;
//!   the part up to the opening index, expressed in the closing measuring unit, belongs to
//!   earlier periods and goes to retained earnings (Ind AS 29.24-26);
//! - the rest of that restatement and the restatement of the year's movements from their index
//!   to the closing index make up the gain or loss on the net monetary position (Ind AS 29.27).
//!
//! Equity at acquisition is eliminated at historical amounts; its restatement and its
//! translation at the closing rate are moved to the translation reserve, so the unit's
//! pre-acquisition equity is eliminated in full (Ind AS 21.42 with Ind AS 29).

use super::*;
use serde::{Deserialize, Serialize};

/// Restatement of a unit in a hyperinflationary economy (Ind AS 29).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hyperinflation {
    /// General price index at the key date.
    pub closing_index: Decimal,
    /// General price index at the start of the fiscal year of the key date.
    pub opening_index: Decimal,
    /// Index at which each non-monetary item's balance at the start of the year is stated (the
    /// index of its acquisition or transaction dates). Items in neither map are monetary and are
    /// not restated.
    #[serde(default)]
    pub indices: BTreeMap<String, Decimal>,
    /// Index of each non-monetary item's movements in the year (an average index for income
    /// and expenses); default the item's entry in `indices`.
    #[serde(default)]
    pub movement_indices: BTreeMap<String, Decimal>,
    /// Gain or loss on the net monetary position (profit and loss, Ind AS 29.27).
    pub monetary_result: String,
}

impl Work<'_> {
    pub(super) fn validate_hyperinflation(&mut self) {
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.hyperinflation.is_some()).cloned().collect();
        let rate_limit = Decimal::from(1_000_000);
        for u in infos {
            let Some(h) = &u.unit.hyperinflation else { continue };
            let n = &u.unit.company;
            if u.unit.translation != Translation::Rates {
                self.problem(format!("unit {n}: a hyperinflationary unit is translated from its own ledger at the closing rate"));
            }
            if !self.cfg.items.get(&h.monetary_result).is_some_and(|i| i.kind.is_pl()) {
                self.problem(format!("unit {n}: monetary result item {} must be an income or expense item", h.monetary_result));
            }
            let all = [(s("closing"), h.closing_index), (s("opening"), h.opening_index)]
                .into_iter()
                .chain(h.indices.iter().chain(h.movement_indices.iter()).map(|(i, x)| (i.clone(), *x)));
            for (what, x) in all {
                if x <= Decimal::ZERO || x > rate_limit {
                    self.problem(format!("unit {n}: price index {what} must be above 0 and at most 10^6"));
                }
            }
            for i in h.indices.keys().chain(h.movement_indices.keys()) {
                if !self.cfg.items.contains_key(i) {
                    self.problem(format!("unit {n}: price index for unknown item {i}"));
                }
            }
        }
    }

    /// `x * a / b`, rounded; none on overflow or a zero divisor.
    fn scale(&self, x: Decimal, a: Decimal, b: Decimal) -> Option<Decimal> {
        if b.is_zero() {
            return None;
        }
        x.checked_mul(a).map(|v| self.round(v / b))
    }

    /// Restatement by the general price index (Ind AS 29.15-28), translated at the closing rate.
    pub(super) fn restate(&mut self) {
        let re = self.cfg.special.retained_earnings.clone();
        let tr = self.cfg.special.translation_reserve.clone();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.hyperinflation.is_some()).cloned().collect();
        for u in infos {
            let Some(h) = &u.unit.hyperinflation else { continue };
            let unit = u.unit.company.as_str();
            let (c, o) = (h.closing_index, h.opening_index);
            let mut items: BTreeSet<&String> = h.indices.keys().collect();
            items.extend(h.movement_indices.keys());
            let mut lines = Vec::new();
            let mut prior = Decimal::ZERO;
            for item in items {
                let (before, year) = self.fc.get(&(unit.to_string(), item.clone())).copied().unwrap_or_default();
                let open_index = h.indices.get(item).copied();
                let move_index = h.movement_indices.get(item).copied().or(open_index);
                // Opening balance: to the closing index from its own index (all) and from the
                // opening index (this year's part); the difference is earlier periods'.
                let (all, this_year) = match open_index {
                    Some(i) if !before.is_zero() => match (self.scale(before, c, i), self.scale(before, c, o)) {
                        (Some(a), Some(t)) => (a, t),
                        _ => {
                            self.problem(format!("unit {unit}: restatement of {item} overflows"));
                            continue;
                        }
                    },
                    _ => (before, before),
                };
                let moved = match move_index {
                    Some(i) if !year.is_zero() => match self.scale(year, c, i) {
                        Some(m) => m,
                        None => {
                            self.problem(format!("unit {unit}: restatement of {item} overflows"));
                            continue;
                        }
                    },
                    _ => year,
                };
                prior += all - this_year;
                lines.push(Self::line(unit, item, self.mul(all + moved - before - year, u.closing)));
            }
            lines.push(Self::line(unit, &re, self.mul(-prior, u.closing)));
            let net = -lines.iter().map(|l| l.amount).sum::<Decimal>();
            lines.push(Self::line(unit, &h.monetary_result, net));
            self.entry(Level::Adjustment, format!("restatement of {unit} by the price index (Ind AS 29)"), lines);
            self.restated_acquisition_equity(&u, h, &tr);
        }
    }

    /// Equity at acquisition as restated and translated now, less the amount the first
    /// consolidation eliminates, to the translation reserve.
    fn restated_acquisition_equity(&mut self, u: &UnitInfo, h: &Hyperinflation, tr: &str) {
        let Some(acq) = &u.unit.acquisition else { return };
        if !matches!(u.unit.method, Method::Full | Method::Proportional) {
            return;
        }
        let unit = u.unit.company.as_str();
        let mut lines = Vec::new();
        for (item, amount) in &acq.equity {
            let restated = match h.indices.get(item) {
                Some(i) => match self.scale(*amount, h.closing_index, *i) {
                    Some(x) => x,
                    None => {
                        self.problem(format!("unit {unit}: restatement of {item} at acquisition overflows"));
                        continue;
                    }
                },
                None => *amount,
            };
            let d = self.mul(restated, u.closing) - self.mul(*amount, acq.rate);
            lines.push(Self::line(unit, item, -d));
            lines.push(Self::line(unit, tr, d));
        }
        self.entry(Level::Translation, format!("restated equity at acquisition of {unit} to the translation reserve"), lines);
    }
}

fn s(x: &str) -> String {
    x.to_string()
}
