//! Hedge of a net investment in a foreign operation (the treasury spec TRY-059).
//!
//! A unit of the group (normally the parent) holds an instrument whose exchange result offsets
//! the translation difference of a foreign unit's net assets: a borrowing in the foreign
//! unit's currency or a derivative. The holder's own ledger takes the instrument's result to
//! profit or loss; in the consolidated statements the effective part is moved to the
//! translation reserve (other comprehensive income), like a cash-flow hedge (Ind AS 109
//! 6.5.13). The effective part is the lower of the cumulative change of the instrument and the
//! cumulative change of the hedged amount of the net investment since designation (6.5.11(a)),
//! and only where the two offset; the rest stays in profit or loss.
//!
//! Like every consolidation entry, the hedge entry is computed from cumulative values and
//! repeated each year: the part of earlier years comes out of retained earnings (where the
//! holder reports its earlier profit), the part of the year out of the result item.

use super::*;
use serde::{Deserialize, Serialize};

/// The hedging instrument.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HedgingInstrument {
    /// A borrowing (or another liability) of this amount in the hedged unit's currency: its
    /// spot exchange difference since designation, amount x (designation rate - rate).
    Borrowing(Decimal),
    /// A derivative: its cumulative fair-value change since designation in group currency
    /// (gain positive), at the key date and at the end of the previous fiscal year.
    Derivative { cumulative: Decimal, prior: Decimal },
}

/// A designated hedge of a net investment in a foreign operation (TRY-059).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetInvestmentHedge {
    pub id: String,
    /// The foreign unit whose net assets are hedged.
    pub unit: String,
    /// The unit holding the instrument; none = the parent.
    #[serde(default)]
    pub holder: Option<String>,
    /// Hedged amount of the unit's net assets, in the unit's currency.
    pub hedged: Decimal,
    /// Designation date and the spot rate then (unit currency -> group currency).
    pub designated: Date,
    pub rate: Decimal,
    /// Closing rate at the end of the previous fiscal year; needed when the hedge was
    /// designated before that date.
    #[serde(default)]
    pub opening_rate: Option<Decimal>,
    pub instrument: HedgingInstrument,
    /// Profit-and-loss item of the holder that carries the instrument's exchange result.
    pub result_item: String,
    /// Part of the reserve (group currency, gain positive) already taken out at partial
    /// disposals of the unit in earlier fiscal years (CON-085): reclassified to profit or loss,
    /// or re-attributed to the NCI of a subsidiary. Required when the group's share of the unit
    /// was reduced after the designation and before the fiscal year.
    #[serde(default)]
    pub recycled: Option<Decimal>,
}

impl Work<'_> {
    /// `amount x (to - from)`, rounded; an overflow is a problem.
    fn nih_change(&mut self, amount: Decimal, from: Decimal, to: Decimal) -> Decimal {
        match to.checked_sub(from) {
            Some(d) => self.mul(amount, d),
            None => {
                self.problem(format!("rate change {from} to {to} overflows"));
                Decimal::ZERO
            }
        }
    }

    /// Effective part of the instrument's result (gain positive): the lower of the two
    /// cumulative changes, where they offset.
    fn nih_effective(instrument: Decimal, hedged: Decimal) -> Decimal {
        if instrument.is_zero() || hedged.is_zero() || instrument.is_sign_positive() == hedged.is_sign_positive() {
            return Decimal::ZERO;
        }
        if instrument.abs() <= hedged.abs() {
            instrument
        } else {
            -hedged
        }
    }

    pub(super) fn net_investment_hedges(&mut self) {
        let hedges = self.cfg.net_investment_hedges.clone();
        let parent = self.parent();
        let tr = self.cfg.special.translation_reserve.clone();
        let re = self.cfg.special.retained_earnings.clone();
        let mut ids = BTreeSet::new();
        for h in hedges {
            let p = |m: &str| format!("net-investment hedge {}: {m}", h.id);
            if !ids.insert(h.id.clone()) {
                self.problem(p("is given twice"));
                continue;
            }
            let Some(u) = self.units.get(&h.unit).cloned() else {
                self.problem(p(&format!("unknown unit {}", h.unit)));
                continue;
            };
            if u.currency == self.cfg.currency {
                self.problem(p(&format!("unit {} reports in the presentation currency: nothing to hedge", h.unit)));
                continue;
            }
            let Some(holder) = h.holder.clone().or_else(|| parent.clone()) else { continue };
            let Some(hu) = self.units.get(&holder).cloned() else {
                self.problem(p(&format!("unknown holder {holder}")));
                continue;
            };
            if !hu.unit.method.line_by_line() {
                self.problem(p(&format!("holder {holder} is not consolidated line by line")));
                continue;
            }
            if !self.kind(&h.result_item).is_some_and(ItemKind::is_pl) {
                self.problem(p(&format!("result item {} is not a profit-and-loss item of the group chart", h.result_item)));
                continue;
            }
            if h.hedged <= Decimal::ZERO || h.rate <= Decimal::ZERO || h.designated > self.key {
                self.problem(p("needs a positive hedged amount and rate and a designation on or before the key date"));
                continue;
            }
            // Designated at or after the end of the previous year: nothing of earlier years.
            let earlier = h.designated < before(hu.fy_start);
            let opening = if earlier {
                match h.opening_rate {
                    Some(r) if r > Decimal::ZERO => r,
                    _ => {
                        self.problem(p("designated before the fiscal year: give the closing rate of the previous year"));
                        continue;
                    }
                }
            } else {
                h.rate
            };
            let hedged_now = self.nih_change(h.hedged, h.rate, u.closing);
            let hedged_prior = self.nih_change(h.hedged, h.rate, opening);
            let (inst_now, inst_prior) = match h.instrument {
                HedgingInstrument::Borrowing(amount) => (self.nih_change(amount, u.closing, h.rate), self.nih_change(amount, opening, h.rate)),
                HedgingInstrument::Derivative { cumulative, prior } => {
                    (self.round(cumulative), if earlier { self.round(prior) } else { Decimal::ZERO })
                }
            };
            let now = Self::nih_effective(inst_now, hedged_now);
            let prior = Self::nih_effective(inst_prior, hedged_prior);
            if now.is_zero() && !inst_now.is_zero() {
                self.warnings.push(p("the instrument does not offset the hedged net investment: its result stays in profit or loss"));
            }
            let Some(year) = now.checked_sub(prior) else {
                self.problem(p("amount overflows"));
                continue;
            };
            // A gain (positive) leaves profit or loss as a debit and goes to the reserve as a credit.
            self.entry(
                Level::Translation,
                format!("Net-investment hedge {} of {}", h.id, h.unit),
                vec![Self::line(&holder, &h.result_item, year), Self::line(&holder, &re, prior), Self::line(&holder, &tr, -now)],
            );
            self.nih_recycling(&h, &u, &holder, prior, now);
        }
    }

    /// Share reductions of the unit as (date or none, share before, share after), from its
    /// stake and capital changes in order (CON-085).
    fn nih_reductions(u: &UnitInfo) -> Vec<(Option<Date>, Decimal, Decimal)> {
        let Some(acq) = &u.unit.acquisition else { return Vec::new() };
        let mut before = u.unit.share;
        let mut out = Vec::new();
        for ev in capital::timeline(acq, u.fy_start) {
            let after = ev.share_after(before);
            let date = match ev {
                capital::ShareEvent::Stake(c) => c.date,
                capital::ShareEvent::Capital(c) => c.date,
            };
            if after < before {
                out.push((date, before, after));
            }
            before = after;
        }
        out
    }

    /// The hedge reserve on a disposal of the hedged unit (Ind AS 109 6.5.14, Ind AS 21.48-48D)
    /// (CON-085). A partial disposal at the start of the year (a reduction of the share by a
    /// stake or capital change) takes the proportionate part of the reserve then out: a
    /// subsidiary that stays controlled re-attributes it to its NCI (21.48C), any other unit
    /// reclassifies it to profit or loss. A disposal with loss of control in the year
    /// reclassifies the rest of the reserve to profit or loss (21.48, 48A). Earlier years'
    /// partial disposals are given as `recycled`.
    fn nih_recycling(&mut self, h: &NetInvestmentHedge, u: &UnitInfo, holder: &str, prior: Decimal, now: Decimal) {
        let p = |m: &str| format!("net-investment hedge {}: {m}", h.id);
        let sp = self.cfg.special.clone();
        let (tr, re) = (sp.translation_reserve.clone(), sp.retained_earnings.clone());
        let reductions = Self::nih_reductions(u);
        let earlier = reductions.iter().any(|(d, _, _)| d.is_some_and(|d| d < u.fy_start && d >= h.designated));
        let recycled_before = match h.recycled {
            Some(x) if x.abs() > Decimal::from(1_000_000_000_000_000_000_i64) => {
                self.problem(p("recycled amount beyond 10^18"));
                return;
            }
            Some(x) => self.round(x),
            None if earlier => {
                self.problem(p("the share of the unit was reduced in an earlier year: give the part of the reserve recycled then"));
                return;
            }
            None => Decimal::ZERO,
        };
        let subsidiary = u.unit.method == Method::Full;
        let pl = |w: &mut Self| match sp.reclassification.clone() {
            Some(i) => Some(i),
            None => {
                w.problem(p("recycling the reserve needs a reclassification item"));
                None
            }
        };
        // Earlier years: what was taken out then stays out of the reserve.
        if !recycled_before.is_zero() {
            if subsidiary {
                self.entry(
                    Level::Investment,
                    format!("Net-investment hedge {}: reserve re-attributed to the NCI of {} in earlier years", h.id, h.unit),
                    vec![Self::line(holder, &tr, recycled_before), Self::line(&h.unit, &sp.nci, -recycled_before)],
                );
            } else {
                self.entry(
                    Level::Translation,
                    format!("Net-investment hedge {}: reserve reclassified on partial disposals of {} in earlier years", h.id, h.unit),
                    vec![Self::line(holder, &tr, recycled_before), Self::line(holder, &re, -recycled_before)],
                );
            }
        }
        // This year's partial disposals (undated or at the start of the year).
        let Some(mut reserve) = prior.checked_sub(recycled_before) else {
            self.problem(p("amount overflows"));
            return;
        };
        let mut this_year = Decimal::ZERO;
        for (d, before, after) in reductions.iter().filter(|(d, _, _)| d.is_none_or(|d| d >= u.fy_start)) {
            if before.is_zero() || d.is_some_and(|d| d < h.designated) {
                continue;
            }
            let Some(x) = reserve.checked_mul(*before - *after).map(|v| self.round(v / *before)) else {
                self.problem(p("amount overflows"));
                return;
            };
            reserve -= x;
            this_year += x;
        }
        if !this_year.is_zero() {
            if subsidiary {
                self.entry(
                    Level::Investment,
                    format!("Net-investment hedge {}: reserve re-attributed to the NCI on the partial disposal of {}", h.id, h.unit),
                    vec![Self::line(holder, &tr, this_year), Self::line(&h.unit, &sp.nci, -this_year)],
                );
            } else {
                let Some(ri) = pl(self) else { return };
                self.entry(
                    Level::Translation,
                    format!("Net-investment hedge {}: reserve reclassified on the partial disposal of {}", h.id, h.unit),
                    vec![Self::line(holder, &tr, this_year), Self::line(holder, &ri, -this_year)],
                );
            }
        }
        // Disposal with loss of control in the year: the rest of the reserve to profit or loss.
        if u.unit.disposal.is_some() {
            let Some(rest) = now.checked_sub(recycled_before).and_then(|x| x.checked_sub(this_year)) else {
                self.problem(p("amount overflows"));
                return;
            };
            if rest.is_zero() {
                return;
            }
            let Some(ri) = pl(self) else { return };
            self.entry(
                Level::Translation,
                format!("Net-investment hedge {}: reserve reclassified on the disposal of {}", h.id, h.unit),
                vec![Self::line(holder, &tr, rest), Self::line(holder, &ri, -rest)],
            );
        }
    }
}
