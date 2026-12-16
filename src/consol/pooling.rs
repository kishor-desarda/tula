//! Business combinations under common control: pooling of interests (CON-082).
//!
//! When the combining units are controlled by the same party before and after the combination,
//! the combination is accounted for at carrying amounts (Ind AS 103 Appendix C; under IFRS the
//! common accounting policy choice): no fair values, no goodwill and no bargain gain. The
//! investment is eliminated against the share capital of the unit; the difference goes to the
//! capital reserve of the holder; the unit's other reserves keep their identity in group equity
//! (only the NCI's share moves to NCI). The unit's whole history is consolidated as if the
//! units had always been combined, so a run at an earlier key date gives the restated
//! comparatives; before the combination date the holder has not paid yet, and the unit's
//! capital stands in the capital reserve.

use super::*;
use serde::{Deserialize, Serialize};

/// Common-control combination accounted for by pooling of interests (CON-082).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommonControl {
    /// Equity items of the unit that are its share capital: eliminated against the
    /// consideration. The other items of `Acquisition.equity` are reserves that stay in group
    /// equity.
    pub capital_items: Vec<String>,
}

impl Work<'_> {
    /// First consolidation by pooling of interests. Returns the NCI and the net assets at the
    /// combination (for later stake changes).
    pub(super) fn pooling(&mut self, u: &UnitInfo, acq: &Acquisition, cc: &CommonControl, holder: &str) -> (Decimal, Decimal) {
        let sp = self.cfg.special.clone();
        let unit = u.unit.company.as_str();
        let minority = Decimal::ONE_HUNDRED - u.unit.share;
        // Equity at the combination at carrying amounts (debit positive).
        let mut eq: BTreeMap<String, Decimal> = BTreeMap::new();
        for (item, amount) in &acq.equity {
            let v = -self.mul(*amount, acq.rate);
            *eq.entry(item.clone()).or_default() += v;
        }
        eq.retain(|_, v| !v.is_zero());
        let net_assets: Decimal = eq.values().copied().sum();
        let mut lines = Vec::new();
        let mut nci = Decimal::ZERO;
        for (item, v) in &eq {
            let to_nci = self.pct(*v, minority);
            nci += to_nci;
            if cc.capital_items.contains(item) {
                lines.push(Self::line(unit, item, *v));
            } else {
                lines.push(Self::line(unit, item, to_nci));
            }
        }
        lines.push(Self::line(unit, &sp.nci, -nci));
        // Before the combination date (restated comparatives) the holder has not paid yet.
        if self.key >= acq.date {
            lines.push(Self::line(holder, &acq.investment_item, -acq.consideration));
        }
        let balance = -lines.iter().map(|l| l.amount).sum::<Decimal>();
        lines.push(Self::line(holder, &sp.capital_reserve, balance));
        self.acq_pc.insert(unit.to_string(), eq);
        self.entry(Level::Investment, format!("pooling of interests with {unit} (common control)"), lines);
        (nci, net_assets)
    }

    /// Validation of a common-control combination (CON-082).
    pub(super) fn validate_pooling(&mut self, u: &UnitInfo) {
        let Some(acq) = &u.unit.acquisition else { return };
        let Some(cc) = &acq.common_control else { return };
        let n = &u.unit.company;
        if u.unit.method != Method::Full {
            self.problem(format!("unit {n}: pooling of interests is modelled for subsidiaries only"));
        }
        if !acq.fair_value.is_empty() || acq.previous.is_some() || acq.nci != NciMeasure::Proportionate {
            self.problem(format!(
                "unit {n}: pooling of interests is at carrying amounts: no fair-value adjustments, previously held interest or NCI at fair value"
            ));
        }
        if u.unit.hyperinflation.is_some() {
            self.problem(format!("unit {n}: pooling of interests with a hyperinflationary unit is not modelled"));
        }
        if cc.capital_items.is_empty() {
            self.problem(format!("unit {n}: pooling of interests needs the unit's share capital items"));
        }
        for i in &cc.capital_items {
            if self.kind(i) != Some(ItemKind::Equity) {
                self.problem(format!("unit {n}: share capital item {i} is not an equity item of the group chart"));
            }
        }
    }
}
