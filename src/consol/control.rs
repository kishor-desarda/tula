//! Changes of control and own shares (the consolidation spec CON-018, CON-059, CON-060,
//! CON-065): disposal of a unit with loss of control (deconsolidation, gain or loss,
//! reclassification of other comprehensive income, retained interest at fair value), step
//! acquisition (previously held interest remeasured at fair value) and parent shares held by
//! units of the group (treasury shares).

use super::*;
use serde::{Deserialize, Serialize};

/// Interest held before control was obtained (Ind AS 103.42) (CON-060).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousInterest {
    /// Share held before (%), informative.
    pub share: Decimal,
    /// Cost of the interest in the holder's books (group currency): part of the holder's
    /// investment item next to the consideration.
    pub cost: Decimal,
    /// Carrying amount in the group's statements before control (equity method; group currency);
    /// default the cost.
    #[serde(default)]
    pub carrying: Option<Decimal>,
    /// Fair value at the acquisition date (group currency).
    pub fair_value: Decimal,
}

/// Interest kept after control is lost (Ind AS 110.25(b)) (CON-059).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetainedInterest {
    /// Cost of the retained part still in the holder's investment item (group currency).
    pub cost: Decimal,
    /// Fair value at the disposal date (group currency).
    pub fair_value: Decimal,
}

/// Disposal of a unit with loss of control (CON-018, CON-059). The unit is consolidated up to
/// the disposal date (its data is read at that date) and then deconsolidated. The sale itself
/// (proceeds, investment derecognised, the holder's own gain) is in the holder's ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disposal {
    pub date: Date,
    /// Rate of the unit's currency at the disposal date (default the closing rate).
    #[serde(default)]
    pub rate: Option<Decimal>,
    #[serde(default)]
    pub retained: Option<RetainedInterest>,
}

/// What a deconsolidation removed and the group's gain or loss (group currency; amounts
/// positive as named, `result` positive = gain) (CON-059).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisposalResult {
    pub unit: String,
    pub date: Date,
    /// Assets less liabilities of the unit including fair-value adjustments, without goodwill.
    pub net_assets: Decimal,
    pub goodwill: Decimal,
    /// Non-controlling interest derecognised.
    pub nci: Decimal,
    /// Investment eliminated at first consolidation, restored against the holder's sale.
    pub investment: Decimal,
    /// Other comprehensive income reclassified to profit or loss (gain positive).
    pub reclassified: Decimal,
    /// Retained interest: fair value less its cost.
    pub retained_remeasurement: Decimal,
    /// Consolidation adjustment to the holder's own gain (gain positive).
    pub adjustment: Decimal,
}

/// Shares of the parent held by a unit of the group (Ind AS 32.33) (CON-065).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreasuryShares {
    /// Unit that holds the shares.
    pub holder: String,
    /// Item that carries the holding in the holder's reported data.
    pub investment_item: String,
    /// Carrying amount in the holder's data (group currency).
    pub carrying: Decimal,
    /// Cost of the shares (group currency): deducted from group equity.
    pub cost: Decimal,
    /// Equity item for treasury shares (debit balance).
    pub item: String,
    /// Item that takes back a remeasurement of the holding (carrying less cost).
    #[serde(default)]
    pub remeasurement_item: Option<String>,
}

impl Work<'_> {
    /// Date the unit's data is read at: its disposal date, if it was disposed of.
    pub(super) fn disposal_date(u: &Unit) -> Option<Date> {
        u.disposal.as_ref().map(|d| d.date)
    }

    /// Lines of a step acquisition added to the first consolidation (CON-060): the holder's
    /// investment item also carries the cost of the previous interest; the previous interest is
    /// remeasured at fair value (profit or loss in the acquisition year, retained earnings
    /// later; equity-method profits of earlier years to retained earnings). Returns the lines
    /// and the fair value of the previous interest (part of the goodwill calculation).
    pub(super) fn step_lines(&mut self, u: &UnitInfo, acq: &Acquisition, holder: &str) -> (Vec<EntryLine>, Decimal) {
        let Some(p) = &acq.previous else { return (Vec::new(), Decimal::ZERO) };
        let sp = self.cfg.special.clone();
        let carrying = p.carrying.unwrap_or(p.cost);
        let this_year = acq.date >= u.fy_start;
        let gain_item = if this_year {
            match sp.remeasurement.clone() {
                Some(i) => i,
                None => {
                    self.problem("a step acquisition needs a remeasurement item".to_string());
                    return (Vec::new(), Decimal::ZERO);
                }
            }
        } else {
            sp.retained_earnings.clone()
        };
        let lines = vec![
            Self::line(holder, &acq.investment_item, -p.cost),
            Self::line(holder, &gain_item, carrying - p.fair_value),
            Self::line(holder, &sp.retained_earnings, p.cost - carrying),
        ];
        (lines, p.fair_value)
    }

    // ------------------------------------------------------------ treasury shares (CON-065)

    pub(super) fn treasury_shares(&mut self) {
        for t in &self.cfg.treasury {
            if !self.units.contains_key(&t.holder) {
                self.problem(format!("treasury shares: unknown unit {}", t.holder));
                continue;
            }
            let diff = t.carrying - t.cost;
            let mut lines = vec![Self::line(&t.holder, &t.item, t.cost), Self::line(&t.holder, &t.investment_item, -t.carrying)];
            if !diff.is_zero() {
                let Some(ri) = &t.remeasurement_item else {
                    self.problem(format!(
                        "treasury shares held by {}: carrying amount differs from cost and no remeasurement item is given",
                        t.holder
                    ));
                    continue;
                };
                lines.push(Self::line(&t.holder, ri, diff));
            }
            self.entry(Level::TreasuryShares, format!("parent shares held by {}", t.holder), lines);
        }
    }

    // ------------------------------------------------------------ divestitures (CON-018, 059)

    pub(super) fn divestitures(&mut self) {
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.disposal.is_some()).cloned().collect();
        for u in infos {
            let Some(d) = u.unit.disposal.clone() else { continue };
            let unit = u.unit.company.clone();
            if !matches!(u.unit.method, Method::Full | Method::Proportional) {
                self.problem(format!("unit {unit}: only subsidiaries and joint operations are deconsolidated"));
                continue;
            }
            if d.date < fiscal_start(self.key, u.fy_start.m) || d.date > self.key {
                self.problem(format!("unit {unit}: disposal date must be inside the year consolidated"));
                continue;
            }
            let Some(acq) = u.unit.acquisition.clone() else { continue };
            let holder = u.unit.held_by.clone().unwrap_or_else(|| parent.clone());
            // Everything of the unit in the statements: assets, liabilities, goodwill, NCI and
            // other comprehensive income; its retained profits stay with the group.
            let mut by: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
            for (k, v) in self.values.iter().filter(|(k, _)| k.1 == unit && self.in_statement(k)) {
                let Some(item) = self.cfg.items.get(&k.2) else { continue };
                let take = matches!(item.kind, ItemKind::Asset | ItemKind::Liability) || k.2 == sp.nci || item.oci;
                if take {
                    *by.entry((k.2.clone(), k.3.clone())).or_default() += *v;
                }
            }
            let mut lines = Vec::new();
            let (mut na, mut gw, mut nci, mut oci) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
            for ((item, partner), v) in &by {
                if v.is_zero() {
                    continue;
                }
                lines.push(Self::line_p(&unit, item, partner.as_deref(), -*v));
                if *item == sp.goodwill {
                    gw += *v;
                } else if *item == sp.nci {
                    nci -= *v;
                } else if self.cfg.items.get(item).is_some_and(|i| i.oci) {
                    oci -= *v;
                } else {
                    na += *v;
                }
            }
            if !oci.is_zero() {
                let Some(ri) = sp.reclassification.clone() else {
                    self.problem(format!("unit {unit}: reclassifying other comprehensive income needs a reclassification item"));
                    continue;
                };
                lines.push(Self::line(&unit, &ri, -oci));
            }
            // What the consolidation eliminated on each holder's investment, restored against
            // the holders' sales (two holders after a partial transfer, CON-086).
            let restore = self.investment_restore(&u, &acq, &holder);
            let investment: Decimal = restore.iter().map(|l| l.amount).sum();
            lines.extend(restore);
            let remeasured = d.retained.as_ref().map_or(Decimal::ZERO, |r| r.fair_value - r.cost);
            lines.push(Self::line(&holder, &acq.investment_item, remeasured));
            let Some(di) = sp.disposal_result.clone() else {
                self.problem(format!("unit {unit}: a disposal needs a disposal result item"));
                continue;
            };
            let balance = -lines.iter().map(|l| l.amount).sum::<Decimal>();
            lines.push(Self::line(&holder, &di, balance));
            self.entry(Level::Divestiture, format!("deconsolidation of {unit}"), lines);
            self.disposals.push(DisposalResult {
                unit: unit.clone(),
                date: d.date,
                net_assets: na,
                goodwill: gw,
                nci,
                investment,
                reclassified: oci,
                retained_remeasurement: remeasured,
                adjustment: -balance,
            });
        }
    }
}
