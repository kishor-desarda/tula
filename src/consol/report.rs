//! Consolidated statements, attribution, changes in equity, entity shares and the carry
//! forward (CON-070..072, 076, 078).

use super::*;

impl Work<'_> {
    pub(super) fn finish(self) -> ConsResult {
        let sp = &self.cfg.special;
        let mut rows: BTreeMap<String, StatementRow> = BTreeMap::new();
        for (k, v) in self.values.iter().filter(|(k, _)| self.in_statement(k)) {
            let Some(kind) = self.kind(&k.2) else { continue };
            let r =
                rows.entry(k.2.clone()).or_insert_with(|| StatementRow { item: k.2.clone(), kind, levels: BTreeMap::new(), total: Decimal::ZERO });
            *r.levels.entry(k.0).or_default() += *v;
            r.total += *v;
        }
        let total = |item: &str| rows.get(item).map_or(Decimal::ZERO, |r| r.total);
        let profit = -rows.values().filter(|r| r.kind.is_pl()).map(|r| r.total).sum::<Decimal>();
        let profit_nci = total(&sp.nci_profit);
        let profit_owners = profit - profit_nci;
        let opening = self.cfg.opening.clone().unwrap_or_default();
        let oci_items: Vec<&String> = self.cfg.items.iter().filter(|(_, i)| i.oci).map(|(k, _)| k).collect();
        let oci_closing: Decimal = -oci_items.iter().map(|i| total(i)).sum::<Decimal>();
        let nci_oci_closing = self.sum(|k| k.0 == Level::Nci && oci_items.contains(&&k.2));
        let oci_opening: Decimal = oci_items.iter().map(|i| opening.equity.get(*i).copied().unwrap_or_default()).sum();
        // A stake change inside the year: the NCI's OCI before the change at the old share; the
        // reattribution at the change is a movement with owners, not OCI.
        let oci_nci = nci_oci_closing - opening.nci_oci + self.oci_nci_extra;
        let oci = oci_closing + nci_oci_closing - oci_opening - opening.nci_oci;
        let oci_owners = oci - oci_nci;

        // Statement of changes in equity (CON-072).
        let mut equity_changes = Vec::new();
        for (item, def) in self.cfg.items.iter().filter(|(_, i)| i.kind == ItemKind::Equity) {
            if *item == sp.nci_profit {
                continue;
            }
            let open = opening.equity.get(item).copied().unwrap_or_default();
            let (closing, p, o) = if *item == sp.retained_earnings {
                (-total(item) + profit_owners, profit_owners, Decimal::ZERO)
            } else if *item == sp.nci {
                (-total(item), profit_nci, oci_nci)
            } else if def.oci {
                (-total(item), Decimal::ZERO, -total(item) - open)
            } else {
                (-total(item), Decimal::ZERO, Decimal::ZERO)
            };
            if closing.is_zero() && open.is_zero() {
                continue;
            }
            equity_changes.push(EquityChange { item: item.clone(), opening: open, profit: p, oci: o, other: closing - open - p - o, closing });
        }

        // Share of each entity in net assets and profit (CON-078).
        let is_pl = |i: &str| self.kind(i).is_some_and(ItemKind::is_pl);
        let mut entities = Vec::new();
        for u in self.units.values().filter(|u| u.unit.method != Method::NotConsolidated) {
            let name = u.unit.company.as_str();
            let na =
                -self.sum(|k| self.in_statement(k) && k.1 == name && k.2 != sp.nci && (is_pl(&k.2) || self.kind(&k.2) == Some(ItemKind::Equity)));
            let pr = -self.sum(|k| self.in_statement(k) && k.1 == name && (is_pl(&k.2) || k.2 == sp.nci_profit));
            let kind = match u.unit.method {
                Method::Parent => EntityKind::Parent,
                Method::Proportional => EntityKind::JointOperation,
                Method::Equity => EntityKind::Associate,
                _ if u.currency == self.cfg.currency => EntityKind::IndianSubsidiary,
                _ => EntityKind::ForeignSubsidiary,
            };
            entities.push(EntityShare {
                unit: name.to_string(),
                kind,
                net_assets: na,
                net_assets_pct: Decimal::ZERO,
                profit: pr,
                profit_pct: Decimal::ZERO,
            });
        }
        entities.push(EntityShare {
            unit: sp.nci.clone(),
            kind: EntityKind::NonControllingInterest,
            net_assets: -total(&sp.nci),
            net_assets_pct: Decimal::ZERO,
            profit: profit_nci,
            profit_pct: Decimal::ZERO,
        });
        let (na_total, pr_total): (Decimal, Decimal) = (entities.iter().map(|e| e.net_assets).sum(), entities.iter().map(|e| e.profit).sum());
        let pct = |x: Decimal, t: Decimal| {
            if t.is_zero() {
                Decimal::ZERO
            } else {
                x.checked_mul(Decimal::ONE_HUNDRED)
                    .map_or(Decimal::ZERO, |v| (v / t).round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero))
            }
        };
        for e in &mut entities {
            e.net_assets_pct = pct(e.net_assets, na_total);
            e.profit_pct = pct(e.profit, pr_total);
        }

        ConsResult {
            currency: self.cfg.currency.clone(),
            key_date: self.key,
            steps: self.steps.clone(),
            statement: rows.into_values().filter(|r| !r.levels.values().all(|v| v.is_zero())).collect(),
            values: self.values.clone(),
            entries: self.entries,
            profit,
            profit_owners,
            profit_nci,
            oci,
            oci_owners,
            oci_nci,
            equity_changes,
            entities,
            imbalance: self.imbalance,
            residuals: self.residuals,
            warnings: self.warnings,
            reconciliation: Vec::new(),
            included: self.units.values().filter(|u| u.unit.method.line_by_line()).map(|u| u.unit.company.clone()).collect(),
            unit_equity: self.unit_equity,
            nci_oci_closing,
            movements: self.movement_rows,
            disposals: self.disposals,
            segments: self.segment_rows,
        }
    }
}

impl ConsResult {
    /// Consolidated total of an item.
    pub fn total(&self, item: &str) -> Decimal {
        self.statement.iter().find(|r| r.item == item).map_or(Decimal::ZERO, |r| r.total)
    }

    /// Consolidated value of an item at one level (a column of the statement).
    pub fn level(&self, item: &str, level: Level) -> Decimal {
        self.statement.iter().find(|r| r.item == item).and_then(|r| r.levels.get(&level).copied()).unwrap_or_default()
    }

    /// Value of a unit's item at one level (also for units not consolidated line by line).
    pub fn value(&self, level: Level, unit: &str, item: &str) -> Decimal {
        self.values.iter().filter(|(k, _)| k.0 == level && k.1 == unit && k.2 == item).map(|(_, v)| *v).sum()
    }

    /// Entries of one level, in order.
    pub fn entries_at(&self, level: Level) -> Vec<&ConsEntry> {
        self.entries.iter().filter(|e| e.level == level).collect()
    }

    pub fn entity(&self, unit: &str) -> Option<&EntityShare> {
        self.entities.iter().find(|e| e.unit == unit)
    }

    pub fn equity_change(&self, item: &str) -> Option<&EquityChange> {
        self.equity_changes.iter().find(|e| e.item == item)
    }

    /// Units consolidated line by line.
    pub fn units(&self) -> &[String] {
        &self.included
    }

    /// What the next year's run starts from (CON-076): consolidated equity, NCI share of OCI and
    /// each unit's translated equity (retained earnings including this year's profit).
    pub fn carry_forward(&self) -> Opening {
        Opening {
            equity: self.equity_changes.iter().map(|e| (e.item.clone(), e.closing)).collect(),
            nci_oci: self.nci_oci_closing,
            units: self.unit_equity.clone(),
        }
    }
}

impl ConsConfig {
    /// Start from the previous year's result: units' translated opening equity and the
    /// consolidated opening equity (CON-014, CON-076).
    pub fn with_opening(mut self, o: Opening) -> Self {
        for u in &mut self.units {
            if let Some(m) = o.units.get(&u.company) {
                u.opening.clone_from(m);
            }
        }
        self.opening = Some(o);
        self
    }
}
