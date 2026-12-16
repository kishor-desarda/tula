//! Movement-wise translation of foreign units (the consolidation spec CON-017): per unit
//! and item the opening balance at the previous closing rate, the movement of the year at the
//! rate used (average for assets, liabilities and income; the equity item's rate), the closing
//! balance as translated, and the difference per movement. The translation reserve row is the
//! negative of the other rows, so every column of a unit sums to zero and the reserve's change
//! is explained item by item.

use super::*;
use serde::{Deserialize, Serialize};

/// One row of the movement-wise translation (group currency, debit positive; `*_fc` in the
/// unit's currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationMovement {
    pub unit: String,
    pub item: String,
    pub opening_fc: Decimal,
    pub movement_fc: Decimal,
    pub closing_fc: Decimal,
    /// Opening balance at the previous closing rate (equity: its translated amounts).
    pub opening: Decimal,
    /// Movement of the year at the rate it was translated at.
    pub movement: Decimal,
    /// Closing balance as translated in the run.
    pub closing: Decimal,
    /// Difference on the opening balance: opening at (closing rate - previous closing rate).
    pub on_opening: Decimal,
    /// Difference on the movement: closing - opening - movement - `on_opening`.
    pub on_movement: Decimal,
    /// `closing - opening - movement`.
    pub difference: Decimal,
}

impl Work<'_> {
    pub(super) fn movements(&mut self) {
        let tr = self.cfg.special.translation_reserve.clone();
        let infos: Vec<UnitInfo> = self
            .units
            .values()
            .filter(|u| {
                u.currency != self.cfg.currency
                    && u.unit.translation == Translation::Rates
                    && u.unit.hyperinflation.is_none()
                    && matches!(u.unit.method, Method::Parent | Method::Full)
            })
            .cloned()
            .collect();
        let mut out = Vec::new();
        for u in infos {
            let unit = u.unit.company.as_str();
            let prior = self.cfg.opening_rates.get(&u.currency).copied().unwrap_or(u.closing);
            let mut items: BTreeSet<String> = self.fc.keys().filter(|k| k.0 == unit).map(|k| k.1.clone()).filter(|i| *i != tr).collect();
            items.extend(u.unit.opening.keys().filter(|i| **i != tr).cloned());
            let mut rows = Vec::new();
            for item in items {
                let Some(kind) = self.kind(&item) else { continue };
                let (open_fc, mov_fc) = self.fc.get(&(unit.to_string(), item.clone())).copied().unwrap_or_default();
                let closing = self.sum(|k| k.0 == Level::Reported && k.1 == unit && k.2 == item);
                let (opening, on_opening) = match kind {
                    ItemKind::Asset | ItemKind::Liability => {
                        let o = self.mul(open_fc, prior);
                        let d = self.mul(open_fc, u.closing - prior);
                        (o, d)
                    }
                    ItemKind::Equity => {
                        let o = match u.unit.opening.get(&item) {
                            Some(x) => *x,
                            None => {
                                let rate =
                                    u.unit.historical.get(&item).copied().or_else(|| u.unit.acquisition.as_ref().map(|a| a.rate)).unwrap_or(prior);
                                self.mul(open_fc, rate)
                            }
                        };
                        (o, Decimal::ZERO)
                    }
                    ItemKind::Income | ItemKind::Expense => (Decimal::ZERO, Decimal::ZERO),
                };
                let movement = match kind {
                    ItemKind::Asset | ItemKind::Liability => self.mul(mov_fc, u.average),
                    _ => closing - opening,
                };
                let difference = closing - opening - movement;
                rows.push(TranslationMovement {
                    unit: unit.to_string(),
                    item,
                    opening_fc: open_fc,
                    movement_fc: mov_fc,
                    closing_fc: open_fc + mov_fc,
                    opening,
                    movement,
                    closing,
                    on_opening,
                    on_movement: difference - on_opening,
                    difference,
                });
            }
            let opening = -rows.iter().map(|r| r.opening).sum::<Decimal>();
            let movement = -rows.iter().map(|r| r.movement).sum::<Decimal>();
            let closing = self.sum(|k| k.0 == Level::Translation && k.1 == unit && k.2 == tr);
            let difference = closing - opening - movement;
            rows.push(TranslationMovement {
                unit: unit.to_string(),
                item: tr.clone(),
                opening_fc: Decimal::ZERO,
                movement_fc: Decimal::ZERO,
                closing_fc: Decimal::ZERO,
                opening,
                movement,
                closing,
                on_opening: Decimal::ZERO,
                on_movement: difference,
                difference,
            });
            out.extend(rows);
        }
        self.movement_rows = out;
    }
}

impl ConsResult {
    /// Movement-wise translation row of a unit's item.
    pub fn movement(&self, unit: &str, item: &str) -> Option<&TranslationMovement> {
        self.movements.iter().find(|m| m.unit == unit && m.item == item)
    }
}
