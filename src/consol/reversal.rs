//! Impairment of investments in consolidation and its reversal (CON-083).
//!
//! An investment in a subsidiary or joint operation is eliminated in consolidation, so an
//! impairment (or write-up) the holder booked on it in its own books is taken back: the group
//! tests goodwill and the net assets instead (Ind AS 36; CON-056). An equity-accounted
//! investment is one asset in the group: its impairment is a group entry, and its reversal is
//! allowed up to the impairment recognised before, because the impairment is not allocated to
//! the goodwill inside the carrying amount (Ind AS 28.40-42, IAS 28.40-42). Goodwill impairment
//! itself is never reversed (Ind AS 36.124): a negative goodwill impairment is refused.

use super::*;
use serde::{Deserialize, Serialize};

/// Impairment of the investment in a unit and its reversal (group currency; impairment
/// positive, reversal or write-up negative) (CON-083).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvestmentImpairment {
    /// The investee.
    pub unit: String,
    /// The holder's own impairment (+) or write-up (-) of its investment this year, taken back
    /// in consolidation.
    #[serde(default)]
    pub booked_current: Decimal,
    /// The holder's own impairment of the investment from earlier years (cumulative, net of
    /// write-ups), taken back through retained earnings.
    #[serde(default)]
    pub booked_prior: Decimal,
    /// Profit and loss item of the holder that carries this year's impairment or write-up.
    #[serde(default)]
    pub booked_item: Option<String>,
    /// Item of the holder that carries the impairment allowance; default the acquisition's
    /// investment item.
    #[serde(default)]
    pub booked_investment_item: Option<String>,
    /// Group impairment (+) or its reversal (-) of an equity-accounted investment this year.
    #[serde(default)]
    pub group_current: Decimal,
    /// Group impairment of the equity-accounted investment from earlier years (cumulative,
    /// net of reversals).
    #[serde(default)]
    pub group_prior: Decimal,
    /// Profit and loss item of the group impairment and its reversal; default
    /// `SpecialItems.impairment`.
    #[serde(default)]
    pub group_item: Option<String>,
}

impl Work<'_> {
    /// The holder's own impairment of an eliminated investment taken back (CON-083).
    pub(super) fn booked_impairments(&mut self) {
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        for imp in &self.cfg.investment_impairments {
            if imp.booked_current.is_zero() && imp.booked_prior.is_zero() {
                continue;
            }
            let Some(u) = self.units.get(&imp.unit).cloned() else { continue };
            let Some(acq) = &u.unit.acquisition else { continue };
            let holder = u.unit.held_by.clone().unwrap_or_else(|| parent.clone());
            let inv = imp.booked_investment_item.clone().unwrap_or_else(|| acq.investment_item.clone());
            let Some(item) = imp.booked_item.clone().or_else(|| imp.booked_current.is_zero().then(|| sp.retained_earnings.clone())) else {
                continue;
            };
            let what = if imp.booked_current < Decimal::ZERO { "write-up" } else { "impairment" };
            self.entry(
                Level::Investment,
                format!("{what} of the investment in {} taken back", imp.unit),
                vec![
                    Self::line(&holder, &inv, imp.booked_prior + imp.booked_current),
                    Self::line(&holder, &item, -imp.booked_current),
                    Self::line(&holder, &sp.retained_earnings, -imp.booked_prior),
                ],
            );
        }
    }

    /// Group impairment of an equity-accounted investment and its reversal (CON-083).
    pub(super) fn associate_impairments(&mut self) {
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        for imp in &self.cfg.investment_impairments {
            if imp.group_current.is_zero() && imp.group_prior.is_zero() {
                continue;
            }
            let Some(u) = self.units.get(&imp.unit).cloned() else { continue };
            let Some(acq) = &u.unit.acquisition else { continue };
            let Some(item) = imp.group_item.clone().or_else(|| sp.impairment.clone()) else { continue };
            let unit = imp.unit.as_str();
            let lines = vec![
                Self::line(unit, &acq.investment_item, -(imp.group_prior + imp.group_current)),
                Self::line(unit, &item, imp.group_current),
                Self::line(unit, &sp.retained_earnings, imp.group_prior),
            ];
            let holder = u.unit.held_by.clone().unwrap_or_else(|| parent.clone());
            let basis: Vec<(String, EntryLine)> = lines.iter().map(|l| (holder.clone(), l.clone())).collect();
            let what = if imp.group_current < Decimal::ZERO { "reversal of the impairment" } else { "impairment" };
            self.entry(Level::EquityMethod, format!("{what} of the investment in {unit}"), lines);
            self.equity_method_nci(unit, basis);
        }
    }

    /// Validation of investment impairments and of goodwill impairments (CON-083, CON-056).
    pub(super) fn validate_impairments(&mut self) {
        let limit = Decimal::from(1_000_000_000_000_000_000_i64);
        for g in &self.cfg.impairments {
            if g.current < Decimal::ZERO || g.prior < Decimal::ZERO {
                self.problem(format!("goodwill impairment of {}: an impairment of goodwill is never reversed", g.unit));
            }
        }
        for imp in &self.cfg.investment_impairments {
            let n = &imp.unit;
            let amounts = [imp.booked_current, imp.booked_prior, imp.group_current, imp.group_prior];
            if amounts.iter().any(|x| x.abs() > limit) {
                self.problem(format!("impairment of the investment in {n}: amount beyond 10^18"));
                continue;
            }
            let Some(u) = self.units.get(n).cloned() else {
                self.problem(format!("impairment of the investment in {n}: unknown unit"));
                continue;
            };
            let booked = !imp.booked_current.is_zero() || !imp.booked_prior.is_zero();
            let group = !imp.group_current.is_zero() || !imp.group_prior.is_zero();
            if booked && !matches!(u.unit.method, Method::Full | Method::Proportional) {
                self.problem(format!(
                    "impairment of the investment in {n}: only an eliminated investment (subsidiary, joint operation) is taken back"
                ));
            }
            if group && u.unit.method != Method::Equity {
                self.problem(format!("impairment of the investment in {n}: a group impairment of the investment is for equity-accounted units only"));
            }
            if imp.booked_prior < Decimal::ZERO || imp.booked_prior + imp.booked_current < Decimal::ZERO {
                self.problem(format!("impairment of the investment in {n}: a write-up cannot exceed the impairment booked before"));
            }
            if imp.group_prior < Decimal::ZERO || imp.group_prior + imp.group_current < Decimal::ZERO {
                self.problem(format!("impairment of the investment in {n}: a reversal cannot exceed the impairment recognised before"));
            }
            if !imp.booked_current.is_zero() && !imp.booked_item.as_ref().is_some_and(|i| self.kind(i).is_some_and(ItemKind::is_pl)) {
                self.problem(format!("impairment of the investment in {n}: the holder's impairment item must be a profit and loss item"));
            }
            if group && !imp.group_item.as_ref().or(self.cfg.special.impairment.as_ref()).is_some_and(|i| self.kind(i).is_some_and(ItemKind::is_pl)) {
                self.problem(format!("impairment of the investment in {n}: needs a profit and loss impairment item"));
            }
            if u.unit.acquisition.is_none() {
                self.problem(format!("impairment of the investment in {n}: the unit has no acquisition data"));
            }
        }
    }
}
