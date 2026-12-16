//! Deferred tax on consolidation entries (CON-084): on the fair-value adjustments of a purchase
//! price allocation (Ind AS 12.19, 12.66; IAS 12.19, 12.66) and on eliminations such as
//! unrealised profit in stock (CON-039).
//!
//! A fair-value step-up is a taxable temporary difference: the deferred tax liability at the
//! acquisition reduces the net assets acquired and so increases goodwill; it is released to the
//! tax expense as the step-up is depreciated. Rates are configuration per unit (the unit whose
//! asset or liability it is); no rate is assumed.

use super::*;
use serde::{Deserialize, Serialize};

fn yes() -> bool {
    true
}

/// Deferred tax settings of the consolidation (CON-084).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredTax {
    /// Income tax rate (%) per unit.
    #[serde(default)]
    pub rates: BTreeMap<String, Decimal>,
    /// Rate (%) of the units not listed; none = no deferred tax for them.
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// Deferred tax liability item for fair-value adjustments; default `SpecialItems.deferred_tax`.
    #[serde(default)]
    pub liability: Option<String>,
    /// Deferred tax on fair-value adjustments at acquisition.
    #[serde(default = "yes")]
    pub fair_values: bool,
    /// The rates also apply to deferred tax on eliminated unrealised profit of a buyer that
    /// has no `Unit.tax_rate` (CON-039).
    #[serde(default = "yes")]
    pub eliminations: bool,
    /// A unit not listed in `rates` takes the enacted rates of its company's income-tax
    /// configuration (`Config.income_tax`, the income-tax spec): the sum of its
    /// authorities' rates valid at each measurement date (CON-088). Off, or a company without
    /// that configuration: the default `rate`.
    #[serde(default = "yes")]
    pub income_tax: bool,
}

/// Enacted rates of a company's taxing authorities (CON-088).
pub(crate) type AuthorityRates = Vec<Vec<crate::income_tax::RateFrom>>;

impl Work<'_> {
    /// Deferred tax rate of a unit (%) at a date: its own rate in the settings, else the sum of
    /// its company's income-tax authorities' rates valid at the date (CON-088), else the
    /// default rate.
    fn deferred_rate(&self, unit: &str, date: Date) -> Option<Decimal> {
        let dt = self.cfg.deferred_tax.as_ref()?;
        if let Some(r) = dt.rates.get(unit) {
            return Some(*r);
        }
        if dt.income_tax {
            if let Some(r) = self.income_tax_rate(unit, date) {
                return Some(r);
            }
        }
        dt.rate
    }

    /// Sum of the rates of a unit's taxing authorities valid at `date`; none when the company
    /// has no income-tax configuration or no authority has a rate at that date.
    pub(super) fn income_tax_rate(&self, unit: &str, date: Date) -> Option<Decimal> {
        let auths = self.income_tax.get(unit)?;
        let mut total: Option<Decimal> = None;
        for rates in auths {
            if let Some(r) = rates.iter().filter(|r| r.from <= date).max_by_key(|r| r.from).map(|r| r.percent) {
                total = Some(total.unwrap_or_default().checked_add(r)?);
            }
        }
        total
    }

    /// Rates for deferred tax on eliminated unrealised profit where the buyer has no own rate:
    /// (at the buyer's reporting date, at the end of the previous year).
    pub(super) fn elimination_tax_rates(&self, buyer: &str) -> Option<(Decimal, Decimal)> {
        if !self.cfg.deferred_tax.as_ref().is_some_and(|d| d.eliminations) {
            return None;
        }
        let u = self.units.get(buyer)?;
        let now = self.deferred_rate(buyer, u.key)?;
        Some((now, self.deferred_rate(buyer, before(u.fy_start)).unwrap_or(now)))
    }

    /// Rate for deferred tax on the fair-value adjustments of a unit at a date.
    fn fair_value_tax_rate(&self, unit: &str, date: Date) -> Option<Decimal> {
        if self.cfg.deferred_tax.as_ref().is_some_and(|d| d.fair_values) {
            self.deferred_rate(unit, date)
        } else {
            None
        }
    }

    /// Deferred tax at acquisition on the fair-value adjustments of a unit (group currency at
    /// the acquisition rate): it reduces the net assets eliminated.
    pub(super) fn fair_value_tax_at_acquisition(&mut self, u: &UnitInfo) -> Decimal {
        let Some(acq) = &u.unit.acquisition else { return Decimal::ZERO };
        let Some(t) = self.fair_value_tax_rate(&u.unit.company, acq.date) else { return Decimal::ZERO };
        let mut total = Decimal::ZERO;
        for fv in &acq.fair_value {
            let tax = self.pct(fv.amount, t);
            total += self.mul(tax, acq.rate);
        }
        total
    }

    /// Deferred tax entry of one fair-value adjustment (CON-084): the liability on the
    /// remaining step-up at the closing rate, the liability at acquisition against the
    /// revaluation reserve at the acquisition rate (eliminated with the equity, so goodwill
    /// rises), its release with earlier years' depreciation to retained earnings and with this
    /// year's to the tax expense at the average rate; the rest is translation difference.
    pub(super) fn fair_value_tax(&mut self, u: &UnitInfo, acq: &Acquisition, fv: &FairValue, dep_total: Decimal, dep_prior: Decimal) {
        let unit = u.unit.company.as_str();
        let Some(t) = self.fair_value_tax_rate(unit, acq.date) else { return };
        let t_prior = if acq.date >= u.fy_start { t } else { self.fair_value_tax_rate(unit, before(u.fy_start)).unwrap_or(t) };
        let t_now = self.fair_value_tax_rate(unit, u.key).unwrap_or(t);
        let sp = self.cfg.special.clone();
        let liability = self.cfg.deferred_tax.as_ref().and_then(|d| d.liability.clone()).or_else(|| sp.deferred_tax.clone());
        let (Some(dtl), Some(te)) = (liability, sp.tax_expense.clone()) else {
            self.problem("deferred tax on fair-value adjustments needs a deferred tax item and a tax expense item".to_string());
            return;
        };
        let tax = self.pct(fv.amount, t);
        let mut lines = if t_prior == t && t_now == t {
            let tax_total = self.pct(dep_total, t);
            let tax_prior = self.pct(dep_prior, t);
            vec![
                Self::line(unit, &dtl, -self.mul(tax - tax_total, u.closing)),
                Self::line(unit, &sp.revaluation_reserve, self.mul(tax, acq.rate)),
                Self::line(unit, &sp.retained_earnings, -self.mul(tax_prior, acq.rate)),
                Self::line(unit, &te, -self.mul(tax_total - tax_prior, u.average)),
            ]
        } else {
            // The enacted rate changed (CON-088, Ind AS 12.47, 12.60): the liability is the
            // remaining step-up at the rate now; earlier years' release and remeasurement to
            // retained earnings, this year's to the tax expense.
            let (left_prior, left_now) = (fv.amount - dep_prior, fv.amount - dep_total);
            let open = self.pct(left_prior, t_prior);
            let close = self.pct(left_now, t_now);
            vec![
                Self::line(unit, &dtl, -self.mul(close, u.closing)),
                Self::line(unit, &sp.revaluation_reserve, self.mul(tax, acq.rate)),
                Self::line(unit, &sp.retained_earnings, -self.mul(tax - open, acq.rate)),
                Self::line(unit, &te, -self.mul(open - close, u.average)),
            ]
        };
        let plug = -lines.iter().map(|l| l.amount).sum::<Decimal>();
        lines.push(Self::line(unit, &sp.translation_reserve, plug));
        self.entry(Level::FairValue, format!("deferred tax on fair-value adjustment {} of {unit}", fv.item), lines);
    }

    /// Validation of the deferred tax settings (CON-084).
    pub(super) fn validate_deferred_tax(&mut self) {
        let Some(dt) = &self.cfg.deferred_tax else { return };
        for (what, r) in dt.rates.iter().map(|(u, r)| (format!("unit {u}"), *r)).chain(dt.rate.map(|r| (String::from("default"), r))) {
            if r < Decimal::ZERO || r > Decimal::ONE_HUNDRED {
                self.problem(format!("deferred tax rate of {what} must be between 0 and 100"));
            }
        }
        if let Some(i) = &dt.liability {
            if !matches!(self.kind(i), Some(ItemKind::Liability | ItemKind::Asset)) {
                self.problem(format!("deferred tax liability item {i} is not a balance sheet item of the group chart"));
            }
        }
    }
}
