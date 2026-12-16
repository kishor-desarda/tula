//! The steps of a consolidation run (see `consolidate`).

use super::*;
use crate::model::Date;

fn s(x: &str) -> String {
    x.to_string()
}

impl Work<'_> {
    // ------------------------------------------------------------ collect (CON-001, 003, 006, 007)

    pub(super) fn collect(&mut self, companies: &BTreeMap<String, Kernel>) {
        let cfg = self.cfg;
        // The group's fiscal year is the parent's (Ind AS 110 B92: the same reporting period).
        let group_month =
            cfg.units.iter().find(|u| u.method == Method::Parent).and_then(|u| companies.get(&u.company)).map(|k| k.config.fiscal_year_start_month);
        for u in &cfg.units {
            if self.units.contains_key(&u.company) {
                self.problem(format!("unit {} is defined twice", u.company));
                continue;
            }
            if u.method == Method::NotConsolidated {
                continue;
            }
            let Some(k) = companies.get(&u.company) else {
                self.problem(format!("unit {}: no ledger for this company", u.company));
                continue;
            };
            let key = u.key_date.unwrap_or(self.key);
            let months = month_index(self.key) - month_index(key);
            let too_early = months > 3 || (months == 3 && key.d < self.key.d.min(Date::days_in_month(key.y, key.m)));
            if !key.valid() || key > self.key || too_early {
                self.problem(format!("unit {}: reporting date must be at most three months before the group's (Ind AS 110 B93)", u.company));
            }
            // A unit disposed of is read at its disposal date (CON-059).
            let key = Self::disposal_date(u).unwrap_or(key);
            let currency = k.config.local_currency.clone();
            let (closing, average) = if currency == cfg.currency {
                (Decimal::ONE, Decimal::ONE)
            } else if let Some(r) = cfg.rates.get(&currency) {
                (r.closing, r.average)
            } else if u.translation == Translation::GroupLedger {
                (Decimal::ONE, Decimal::ONE)
            } else {
                self.problem(format!("unit {}: no closing and average rate for {currency}", u.company));
                (Decimal::ONE, Decimal::ONE)
            };
            let closing = u.disposal.as_ref().and_then(|d| d.rate).unwrap_or(closing);
            if u.translation == Translation::GroupLedger && k.config.group_currency != cfg.currency {
                self.problem(format!("unit {}: its ledger keeps group currency {}, not {}", u.company, k.config.group_currency, cfg.currency));
            }
            let tp = u.trading_partner.clone().unwrap_or_else(|| u.company.clone());
            self.by_tp.insert(tp.clone(), u.company.clone());
            let fy_start = self.unit_year_start(&u.company, key, k.config.fiscal_year_start_month, group_month);
            let split = u.acquisition.as_ref().and_then(|a| a.changes.last()).and_then(|c| c.date).filter(|d| *d > fy_start && *d <= key);
            self.units.insert(
                u.company.clone(),
                UnitInfo { unit: u.clone(), currency, tp, key, fy_start, closing, average, effective: Decimal::ONE_HUNDRED, split },
            );
            if let Some(it) = &k.config.income_tax {
                self.income_tax.insert(u.company.clone(), it.authorities.values().map(|a| a.rates.clone()).collect());
            }
            self.collect_unit(&u.company, k, key, fy_start, split);
        }
        // Effective share through the holding chain (CON-063), after stake changes (CON-057/058).
        // A unit held by two group units after a partial transfer (CON-086) adds both paths.
        let names: Vec<String> = self.units.keys().cloned().collect();
        let parent = self.parent();
        for n in &names {
            let mut seen = BTreeSet::new();
            let eff = self.effective_share(n, parent.as_deref(), &mut seen);
            if let Some(u) = self.units.get_mut(n) {
                u.effective = eff;
            }
        }
    }

    /// Effective group share of a unit (%) through its holders; a unit outside the run or the
    /// parent counts 100 %. A circular chain is a problem.
    fn effective_share(&mut self, at: &str, parent: Option<&str>, seen: &mut BTreeSet<String>) -> Decimal {
        let Some(u) = self.units.get(at).cloned() else { return Decimal::ONE_HUNDRED };
        if u.unit.method == Method::Parent {
            return Decimal::ONE_HUNDRED;
        }
        if !seen.insert(at.to_string()) {
            self.problem(format!("unit {at}: circular holding chain"));
            return Decimal::ZERO;
        }
        let share = u.direct_share();
        let of = |x: Decimal, e: Decimal| x.checked_mul(e).map_or(Decimal::ZERO, |v| v / Decimal::ONE_HUNDRED);
        let Some(holder) = u.unit.held_by.as_deref().or(parent) else { return share };
        let mut other = seen.clone();
        let held = self.effective_share(holder, parent, seen);
        // The seller's share after the holders' own stake and capital changes (CON-086).
        match transfer::seller_share_now(&u.unit, u.fy_start) {
            Some((seller, kept)) => {
                let kept_eff = self.effective_share(&seller, parent, &mut other);
                let moved = share.checked_sub(kept).unwrap_or(Decimal::ZERO);
                of(moved, held).checked_add(of(kept, kept_eff)).unwrap_or(Decimal::ZERO)
            }
            None => of(share, held),
        }
    }

    /// Start of the unit's current period. A unit reporting at the group's key date follows
    /// the group's fiscal year whatever its own ledger year is (Ind AS 110 B92). A unit with
    /// another reporting date (CON-006) reports its own year, which must then end at that date
    /// when its ledger year differs from the group's; any other period is not modelled.
    fn unit_year_start(&mut self, unit: &str, key: Date, unit_month: u32, group_month: Option<u32>) -> Date {
        let Some(gm) = group_month.filter(|m| *m != unit_month) else {
            return fiscal_start(key, unit_month);
        };
        if key == self.key {
            return fiscal_start(key, gm);
        }
        let own = fiscal_start(key, unit_month);
        let next = Date::new(own.y.saturating_add(1), own.m, 1);
        if before(next) != key {
            self.problem(format!(
                "unit {unit}: its fiscal year starts in month {unit_month}, not the group's month {gm}; its reporting date must then be the group's or the end of its own fiscal year"
            ));
        }
        own
    }

    fn item_of(&self, company: &str, account: &str) -> Option<String> {
        let hit = |r: &&MapRule| r.from.len() == account.len() && r.from.as_str() <= account && account <= r.to.as_str();
        self.cfg
            .mapping
            .iter()
            .filter(|r| r.company.as_deref() == Some(company))
            .find(hit)
            .or_else(|| self.cfg.mapping.iter().filter(|r| r.company.is_none()).find(hit))
            .map(|r| r.item.clone())
    }

    fn collect_unit(&mut self, unit: &str, k: &Kernel, key: Date, fy_start: Date, split: Option<Date>) {
        let re = self.cfg.special.retained_earnings.clone();
        let (mut local, mut group) = (Decimal::ZERO, Decimal::ZERO);
        let mut unmapped = BTreeSet::new();
        let ledger = self.units.get(unit).is_some_and(|u| u.unit.translation == Translation::GroupLedger);
        // Monthly rates of the unit's currency for periodic translation (C-D2).
        let periodic: BTreeMap<(i32, u32), Decimal> = match self.units.get(unit) {
            Some(u) if !ledger && u.currency != self.cfg.currency => {
                self.cfg.period_rates.iter().filter(|p| p.currency == u.currency).map(|p| ((p.year, p.month), p.average)).collect()
            }
            _ => BTreeMap::new(),
        };
        let mut overflow = false;
        for d in k.state.documents.values().filter(|d| d.date <= key) {
            for l in &d.lines {
                // Only the amount the unit is translated from counts (a group-currency rounding
                // line has no company-currency amount).
                if (if ledger { l.group } else { l.local }).is_zero() {
                    continue;
                }
                local += l.local;
                group += l.group;
                let Some(mut item) = self.item_of(unit, &l.account) else {
                    unmapped.insert(l.account.clone());
                    continue;
                };
                let Some(kind) = self.kind(&item) else { continue };
                let opening = d.date < fy_start && matches!(kind, ItemKind::Equity | ItemKind::Income | ItemKind::Expense);
                if opening && kind.is_pl() {
                    item.clone_from(&re);
                }
                if split.is_some_and(|s| d.date >= fy_start && d.date < s) {
                    let x = if ledger { l.group } else { l.local };
                    let b = self.before_change.entry(unit.to_string()).or_default();
                    if kind.is_pl() {
                        b.0 += x;
                    } else if self.cfg.items.get(&item).is_some_and(|i| i.oci) {
                        *b.1.entry(item.clone()).or_default() += x;
                    }
                }
                let partner = l.trading_partner.clone();
                if partner.is_none() && self.cfg.items.get(&item).is_some_and(|i| i.partner_required) {
                    self.problem(format!("unit {unit}: document {} line {} on inter-company item {item} has no trading partner", d.number, l.no));
                }
                let r_item = item.clone();
                let r = self.raw.entry((unit.to_string(), item, partner, opening)).or_default();
                r.local += l.local;
                r.group += l.group;
                if kind.is_pl() && !opening && !periodic.is_empty() {
                    let (at_rates, unrated) = r.periodic.get_or_insert((Decimal::ZERO, Decimal::ZERO));
                    match periodic.get(&(d.date.y, d.date.m)) {
                        Some(rate) => match l.local.checked_mul(*rate).and_then(|v| at_rates.checked_add(v)) {
                            Some(v) => *at_rates = v,
                            None => overflow = true,
                        },
                        None => match unrated.checked_add(l.local) {
                            Some(v) => *unrated = v,
                            None => overflow = true,
                        },
                    }
                }
                let cur = l.currency.clone().unwrap_or_else(|| d.currency.clone());
                *r.txn.entry(cur).or_default() += l.doc;
                let fc = self.fc.entry((unit.to_string(), r_item)).or_default();
                if d.date < fy_start {
                    fc.0 += l.local;
                } else {
                    fc.1 += l.local;
                }
            }
        }
        if overflow {
            self.problem(format!("unit {unit}: translation at period rates overflows"));
        }
        for a in unmapped {
            self.problem(format!("unit {unit}: account {a} is not mapped to a group item"));
        }
        if !local.is_zero() {
            self.problem(format!("unit {unit}: reported data does not balance ({local})"));
        }
        if ledger && !group.is_zero() {
            self.warnings.push(format!("unit {unit}: group-currency ledger values differ by {group}; difference to the translation reserve"));
        }
    }

    // ------------------------------------------------------------ settings (CON-001, 002, 004)

    pub(super) fn validate_config(&mut self) {
        let sp = self.cfg.special.clone();
        for (name, item) in [
            ("retained earnings", &sp.retained_earnings),
            ("translation reserve", &sp.translation_reserve),
            ("non-controlling interest", &sp.nci),
            ("NCI share of profit", &sp.nci_profit),
            ("goodwill", &sp.goodwill),
            ("capital reserve", &sp.capital_reserve),
            ("revaluation reserve", &sp.revaluation_reserve),
            ("elimination difference", &sp.elimination_difference),
            ("inventory", &sp.inventory),
            ("cost of sales", &sp.cost_of_sales),
        ] {
            if !self.cfg.items.contains_key(item) {
                self.problem(format!("{name} item {item} is not in the group chart"));
            }
        }
        for r in &self.cfg.mapping {
            if !self.cfg.items.contains_key(&r.item) {
                self.problem(format!("mapping {}..{} names unknown item {}", r.from, r.to, r.item));
            }
        }
        self.validate_magnitudes();
        let parents = self.units.values().filter(|u| u.unit.method == Method::Parent).count();
        if parents != 1 {
            self.problem(format!("the consolidation needs exactly one parent unit ({parents} given)"));
        }
        let infos: Vec<UnitInfo> = self.units.values().cloned().collect();
        for u in infos {
            let m = u.unit.method;
            if u.unit.share <= Decimal::ZERO || u.unit.share > Decimal::ONE_HUNDRED {
                self.problem(format!("unit {}: share must be above 0 and at most 100", u.unit.company));
            }
            if matches!(m, Method::Full | Method::Equity) && u.unit.acquisition.is_none() {
                self.problem(format!("unit {}: acquisition data missing", u.unit.company));
            }
            self.validate_change_dates(&u);
            // Fair-value adjustments are applied to subsidiaries only (P-C11, P-C12).
            if matches!(m, Method::Equity | Method::Proportional) && u.unit.acquisition.as_ref().is_some_and(|a| !a.fair_value.is_empty()) {
                self.problem(format!(
                    "unit {}: fair-value adjustments at acquisition are modelled for subsidiaries only, not for {} units",
                    u.unit.company,
                    if m == Method::Equity { "equity-method" } else { "proportional" }
                ));
            }
            if let Some(h) = &u.unit.held_by {
                if !self.units.get(h).is_some_and(|x| matches!(x.unit.method, Method::Parent | Method::Full)) {
                    self.problem(format!("unit {}: holding unit {h} is not a subsidiary of the consolidation", u.unit.company));
                }
            }
            self.validate_capital(&u);
            self.validate_transfer(&u);
            self.validate_pooling(&u);
        }
        self.validate_impairments();
        self.validate_deferred_tax();
    }

    /// Dated stake changes (CON-057, CON-058): in order, after the acquisition and not after
    /// the unit's reporting date. A change inside the current year must be the latest one, of
    /// a subsidiary reporting in the presentation currency (the translation reserve of a part
    /// year is not modelled).
    fn validate_change_dates(&mut self, u: &UnitInfo) {
        let Some(acq) = &u.unit.acquisition else { return };
        let n = &u.unit.company;
        let mut last = acq.date;
        for (i, c) in acq.changes.iter().enumerate() {
            let Some(d) = c.date else { continue };
            if !d.valid() || d < last || d > u.key {
                self.problem(format!("unit {n}: stake change dates must be in order, after the acquisition and not after the reporting date"));
            }
            last = d;
            if d > u.fy_start && i + 1 < acq.changes.len() {
                self.problem(format!("unit {n}: only the latest stake change can fall inside the year"));
            }
        }
        if u.split.is_some() && (u.unit.method != Method::Full || u.currency != self.cfg.currency) {
            self.problem(format!(
                "unit {n}: a stake change inside the year is modelled for subsidiaries in the presentation currency only; date it at the start of the year"
            ));
        }
    }

    /// Inputs beyond the ledger's amount limit (10^18) or rates beyond 10^6 are refused, so that
    /// no later step can overflow.
    fn validate_magnitudes(&mut self) {
        let cfg = self.cfg;
        let limit = Decimal::from(1_000_000_000_000_000_000_i64);
        let rate_limit = Decimal::from(1_000_000);
        let mut amounts: Vec<(String, Decimal)> = vec![(s("tolerance"), cfg.tolerance)];
        let mut rates: Vec<(String, Decimal)> = Vec::new();
        for (c, r) in &cfg.rates {
            rates.push((format!("closing rate {c}"), r.closing));
            rates.push((format!("average rate {c}"), r.average));
        }
        let mut seen = BTreeSet::new();
        for p in &cfg.period_rates {
            if !seen.insert((p.currency.as_str(), p.year, p.month)) {
                self.problem(format!("period rate {} {}-{:02} is given twice", p.currency, p.year, p.month));
            }
            rates.push((format!("period rate {} {}-{:02}", p.currency, p.year, p.month), p.average));
            if !(1..=12).contains(&p.month) {
                self.problem(format!("period rate {} {}: month must be 1 to 12", p.currency, p.year));
            }
        }
        for u in &cfg.units {
            let n = &u.company;
            rates.extend(u.historical.iter().map(|(i, r)| (format!("unit {n}: historical rate {i}"), *r)));
            amounts.extend(u.opening.iter().map(|(i, x)| (format!("unit {n}: opening {i}"), *x)));
            if let Some(t) = u.tax_rate {
                amounts.push((format!("unit {n}: tax rate"), t));
                if t < Decimal::ZERO || t > Decimal::ONE_HUNDRED {
                    self.problem(format!("unit {n}: tax rate must be between 0 and 100"));
                }
            }
            if let Some(a) = &u.acquisition {
                rates.push((format!("unit {n}: acquisition rate"), a.rate));
                amounts.push((format!("unit {n}: consideration"), a.consideration));
                amounts.extend(a.equity.iter().map(|(i, x)| (format!("unit {n}: equity at acquisition {i}"), *x)));
                amounts.extend(a.fair_value.iter().map(|f| (format!("unit {n}: fair value {}", f.item), f.amount)));
                if let NciMeasure::FairValue(x) = a.nci {
                    amounts.push((format!("unit {n}: NCI at fair value"), x));
                }
                for c in &a.changes {
                    amounts.push((format!("unit {n}: stake change consideration"), c.consideration));
                    amounts.push((format!("unit {n}: stake change net assets"), c.net_assets));
                    if c.share <= Decimal::ZERO || c.share > Decimal::ONE_HUNDRED {
                        self.problem(format!("unit {n}: share after a stake change must be above 0 and at most 100"));
                    }
                }
            }
        }
        for i in &cfg.inventory {
            amounts.push((format!("stock {} -> {}", i.seller, i.buyer), i.closing));
            amounts.push((format!("opening stock {} -> {}", i.seller, i.buyer), i.opening));
            for m in [Some(i.margin), i.opening_margin].into_iter().flatten() {
                let (Margin::OnPrice(p) | Margin::OnCost(p)) = m;
                if p < Decimal::ZERO || p > Decimal::from(1000) {
                    self.problem(format!("stock {} -> {}: margin must be between 0 and 1000 %", i.seller, i.buyer));
                }
            }
        }
        amounts.extend(cfg.assets.iter().map(|a| (format!("asset gain {} -> {}", a.seller, a.buyer), a.gain)));
        for i in &cfg.impairments {
            amounts.push((format!("impairment {}", i.unit), i.current));
            amounts.push((format!("impairment {}", i.unit), i.prior));
        }
        for e in &cfg.entries {
            amounts.extend(e.lines.iter().map(|l| (format!("manual entry '{}'", e.text), l.amount)));
        }
        for (what, x) in amounts {
            if x.abs() > limit {
                self.problem(format!("{what}: amount beyond 10^18"));
            }
        }
        for (what, r) in rates {
            if r <= Decimal::ZERO || r > rate_limit {
                self.problem(format!("{what}: rate must be above 0 and at most 10^6"));
            }
        }
    }

    // ------------------------------------------------------------ translation (CON-010..016, 020)

    pub(super) fn translate(&mut self) {
        let raws: Vec<(RawKey, Raw)> = std::mem::take(&mut self.raw).into_iter().collect();
        let infos: BTreeMap<String, UnitInfo> = self.units.clone();
        let mut translated: BTreeMap<String, Vec<(String, Option<String>, Decimal)>> = BTreeMap::new();
        for ((unit, item, partner, opening), r) in raws {
            let Some(u) = infos.get(&unit) else { continue };
            let Some(kind) = self.kind(&item) else { continue };
            let t = self.txn.entry((unit.clone(), item.clone(), partner.clone())).or_default();
            for (c, a) in &r.txn {
                *t.entry(c.clone()).or_default() += *a;
            }
            let foreign = u.currency != self.cfg.currency;
            let amount = if u.unit.translation == Translation::GroupLedger {
                r.group
            } else if !foreign {
                r.local
            } else if u.unit.hyperinflation.is_some() {
                // Hyperinflationary currency: every item at the closing rate (Ind AS 21.42).
                self.mul(r.local, u.closing)
            } else {
                let rate = match kind {
                    ItemKind::Asset | ItemKind::Liability => Some(u.closing),
                    ItemKind::Income | ItemKind::Expense => {
                        if let Some((at_rates, unrated)) = r.periodic {
                            // Periodic translation (C-D2): each month at its rate, months
                            // without a rate at the yearly average.
                            let rest = self.mul(unrated, u.average);
                            let amount = match self.round(at_rates).checked_add(rest) {
                                Some(v) => v,
                                None => {
                                    self.problem(format!("unit {unit}: translation at period rates overflows"));
                                    Decimal::ZERO
                                }
                            };
                            translated.entry(unit.clone()).or_default().push((item, partner, amount));
                            continue;
                        }
                        Some(u.average)
                    }
                    ItemKind::Equity if opening => {
                        if u.unit.opening.contains_key(&item) {
                            continue;
                        }
                        u.unit.historical.get(&item).copied().or_else(|| u.unit.acquisition.as_ref().map(|a| a.rate))
                    }
                    ItemKind::Equity => Some(u.unit.historical.get(&item).copied().unwrap_or(u.average)),
                };
                match rate {
                    Some(rate) => self.mul(r.local, rate),
                    None => {
                        self.problem(format!("unit {unit}: no historical rate for equity item {item}"));
                        continue;
                    }
                }
            };
            translated.entry(unit.clone()).or_default().push((item, partner, amount));
        }
        for (unit, u) in &infos {
            if u.currency != self.cfg.currency && u.unit.translation == Translation::Rates && u.unit.hyperinflation.is_none() {
                for (item, amount) in &u.unit.opening {
                    translated.entry(unit.clone()).or_default().push((item.clone(), None, *amount));
                }
            }
        }
        let tr = self.cfg.special.translation_reserve.clone();
        for (unit, rows) in translated {
            let Some(u) = infos.get(&unit) else { continue };
            let plug = -rows.iter().map(|r| r.2).sum::<Decimal>();
            let share = if u.unit.method == Method::Proportional { Some(u.unit.share) } else { None };
            // The carry forward keeps the unit's whole translated equity: a joint operation's
            // opening is scaled to the share again next year (CON-014, P-C12).
            for (item, _, amount) in &rows {
                let Some(kind) = self.kind(item) else { continue };
                let target = if kind.is_pl() {
                    self.cfg.special.retained_earnings.clone()
                } else if kind == ItemKind::Equity && *item != tr {
                    item.clone()
                } else {
                    continue;
                };
                *self.unit_equity.entry(unit.clone()).or_default().entry(target).or_default() += *amount;
            }
            for (item, partner, amount) in rows {
                let a = match share {
                    Some(s) => self.pct(amount, s),
                    None => amount,
                };
                self.add(Level::Reported, &unit, &item, partner.as_deref(), a);
            }
            let plug = match share {
                Some(s) => self.pct(plug, s),
                None => plug,
            };
            self.add(Level::Translation, &unit, &tr, None, plug);
        }
    }

    // ------------------------------------------------------------ manual entries (CON-005, 006)

    pub(super) fn manual_entries(&mut self) {
        for e in &self.cfg.entries {
            if !matches!(e.level, Level::Adjustment | Level::Standardising | Level::Consolidation) {
                self.problem(format!("manual entry '{}': level {:?} is set by the run", e.text, e.level));
                continue;
            }
            if let Some(l) = e.lines.iter().find(|l| !self.units.contains_key(&l.unit)) {
                self.problem(format!("manual entry '{}': unknown unit {}", e.text, l.unit));
                continue;
            }
            self.entry(e.level, e.text.clone(), e.lines.clone());
        }
    }

    /// `x * part / whole`, rounded.
    fn frac(&mut self, x: Decimal, part: u32, whole: u32) -> Decimal {
        if whole == 0 {
            return Decimal::ZERO;
        }
        match x.checked_mul(Decimal::from(part)) {
            Some(v) => self.round(v / Decimal::from(whole)),
            None => {
                self.problem(format!("amount {x} overflows"));
                Decimal::ZERO
            }
        }
    }

    // ------------------------------------------------------------ fair values (CON-052, 016)

    pub(super) fn fair_values(&mut self) {
        let sp = self.cfg.special.clone();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.method == Method::Full).cloned().collect();
        for u in infos {
            let Some(acq) = &u.unit.acquisition else { continue };
            let unit = u.unit.company.as_str();
            for fv in &acq.fair_value {
                let (dep_total, dep_prior) = match fv.life_months {
                    Some(l) if l > 0 => {
                        let e = months(acq.date, u.key, l);
                        let p = months(acq.date, before(u.fy_start), l);
                        (self.frac(fv.amount, e, l), self.frac(fv.amount, p, l))
                    }
                    _ => (Decimal::ZERO, Decimal::ZERO),
                };
                let current = dep_total - dep_prior;
                if !current.is_zero() && fv.depreciation_item.is_none() {
                    self.problem(format!("unit {unit}: fair-value adjustment on {} needs a depreciation item", fv.item));
                    continue;
                }
                let mut lines = vec![
                    Self::line(unit, &fv.item, self.mul(fv.amount - dep_total, u.closing)),
                    Self::line(unit, &sp.revaluation_reserve, -self.mul(fv.amount, acq.rate)),
                    Self::line(unit, &sp.retained_earnings, self.mul(dep_prior, acq.rate)),
                ];
                if let Some(di) = &fv.depreciation_item {
                    // At the yearly average even with period rates (C-D2): the group-level
                    // depreciation accrues evenly over the year; see the consolidation spec C-D2.
                    lines.push(Self::line(unit, di, self.mul(current, u.average)));
                }
                let plug = -lines.iter().map(|l| l.amount).sum::<Decimal>();
                lines.push(Self::line(unit, &sp.translation_reserve, plug));
                self.entry(Level::FairValue, format!("fair-value adjustment {} of {unit}", fv.item), lines);
                // Deferred tax on the step-up (CON-084), when configured.
                self.fair_value_tax(&u, acq, fv, dep_total, dep_prior);
            }
        }
    }

    // ------------------------------------------------------------ eliminations (CON-031..035, 041, 042)

    fn closing_of(&self, currency: &str) -> Option<Decimal> {
        if currency == self.cfg.currency {
            Some(Decimal::ONE)
        } else {
            self.cfg.rates.get(currency).map(|r| r.closing)
        }
    }

    /// Values of `unit` on `items` carrying `tp`, per (item, partner), at the base levels.
    fn side(&self, unit: &str, items: &[String], tp: &str) -> Vec<(String, Option<String>, Decimal)> {
        self.values
            .iter()
            .filter(|(k, _)| k.0.in_basis() && k.1 == unit && items.contains(&k.2) && k.3.as_deref() == Some(tp))
            .map(|(k, v)| (k.2.clone(), k.3.clone(), *v))
            .collect()
    }

    pub(super) fn eliminations(&mut self) {
        let sp = self.cfg.special.clone();
        let units: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.method.line_by_line()).cloned().collect();
        for set in &self.cfg.eliminations {
            for a in &units {
                for b in &units {
                    if a.unit.company == b.unit.company {
                        continue;
                    }
                    let (ua, ub) = (a.unit.company.as_str(), b.unit.company.as_str());
                    let left = self.side(ua, &set.left, &b.tp);
                    let right = self.side(ub, &set.right, &a.tp);
                    if left.is_empty() && right.is_empty() {
                        continue;
                    }
                    self.residuals.push(Residual {
                        set: set.id.clone(),
                        left_unit: ua.to_string(),
                        right_unit: ub.to_string(),
                        amount: Decimal::ZERO,
                    });
                    // Joint operation: only the group's share of the other side is eliminated.
                    let prop = |u: &UnitInfo| if u.unit.method == Method::Proportional { u.unit.share } else { Decimal::ONE_HUNDRED };
                    let f = prop(a).min(prop(b));
                    let scale = |w: &mut Self, u: &UnitInfo, x: Decimal| {
                        if prop(u) == Decimal::ONE_HUNDRED && f < Decimal::ONE_HUNDRED {
                            w.pct(x, f)
                        } else {
                            x
                        }
                    };
                    let mut lines = Vec::new();
                    let (mut l_sum, mut r_sum) = (Decimal::ZERO, Decimal::ZERO);
                    for (item, p, v) in &left {
                        let x = scale(self, a, *v);
                        l_sum += x;
                        lines.push(Self::line_p(ua, item, p.as_deref(), -x));
                    }
                    for (item, p, v) in &right {
                        let x = scale(self, b, *v);
                        r_sum += x;
                        lines.push(Self::line_p(ub, item, p.as_deref(), -x));
                    }
                    let diff = l_sum + r_sum;
                    if !diff.is_zero() {
                        // Currency part: what is left when both sides agree in transaction currency.
                        let mut txn: BTreeMap<String, Decimal> = BTreeMap::new();
                        for (u, items, tp) in [(ua, &set.left, &b.tp), (ub, &set.right, &a.tp)] {
                            for ((tu, ti, tpp), t) in &self.txn {
                                if tu == u && items.contains(ti) && tpp.as_deref() == Some(tp.as_str()) {
                                    for (c, x) in t {
                                        *txn.entry(c.clone()).or_default() += *x;
                                    }
                                }
                            }
                        }
                        let mut explained = Some(Decimal::ZERO);
                        for (c, x) in &txn {
                            if x.is_zero() {
                                continue;
                            }
                            explained = match (explained, self.closing_of(c)) {
                                (Some(e), Some(r)) => Some(e + self.mul(*x, r)),
                                _ => None,
                            };
                        }
                        let rest = if f < Decimal::ONE_HUNDRED { diff } else { explained.unwrap_or(diff) };
                        let currency = diff - rest;
                        let carrier = match set.side {
                            DifferenceSide::Left => ua,
                            DifferenceSide::Lower if l_sum.abs() <= r_sum.abs() => ua,
                            DifferenceSide::Higher if l_sum.abs() >= r_sum.abs() => ua,
                            _ => ub,
                        };
                        let di = set.difference.clone().unwrap_or_else(|| sp.elimination_difference.clone());
                        let ci = set.currency_difference.clone().unwrap_or_else(|| sp.translation_reserve.clone());
                        lines.push(Self::line(carrier, &di, rest));
                        lines.push(Self::line(carrier, &ci, currency));
                    }
                    self.entry(Level::Elimination, format!("elimination {} {ua}/{ub}", set.id), lines);
                }
            }
        }
    }

    // ------------------------------------------------------------ unrealised profit (CON-036..040, 062)

    fn profit_in(&mut self, x: Decimal, m: Margin) -> Decimal {
        match m {
            Margin::OnPrice(p) => self.pct(x, p),
            Margin::OnCost(p) => match (x.checked_mul(p), Decimal::ONE_HUNDRED.checked_add(p)) {
                (Some(n), Some(d)) if !d.is_zero() => self.round(n / d),
                _ => {
                    self.problem(format!("margin {p} on {x} cannot be computed"));
                    Decimal::ZERO
                }
            },
        }
    }

    /// Deferred tax on unrealised profit at the buyer's rate (CON-039).
    fn tax_lines(&mut self, unit: &str, buyer: &str, closing: Decimal, opening: Decimal, lines: &mut Vec<EntryLine>) {
        let sp = self.cfg.special.clone();
        let own = self.units.get(buyer).and_then(|u| u.unit.tax_rate).map(|t| (t, t));
        let Some((t, t_open)) = own.or_else(|| self.elimination_tax_rates(buyer)) else { return };
        let (Some(dt), Some(te)) = (sp.deferred_tax, sp.tax_expense) else {
            self.problem("deferred tax on consolidation entries needs a deferred tax item and a tax expense item".to_string());
            return;
        };
        let (tc, to) = (self.pct(closing, t), self.pct(opening, t_open));
        lines.push(Self::line(unit, &dt, tc));
        lines.push(Self::line(unit, &te, to - tc));
        lines.push(Self::line(unit, &sp.retained_earnings, -to));
    }

    pub(super) fn unrealised(&mut self) {
        let sp = self.cfg.special.clone();
        for inv in &self.cfg.inventory {
            let (Some(s), Some(b)) = (self.units.get(&inv.seller).cloned(), self.units.get(&inv.buyer).cloned()) else {
                self.problem(format!("unrealised profit {} -> {}: unknown unit", inv.seller, inv.buyer));
                continue;
            };
            let uc = self.profit_in(inv.closing, inv.margin);
            let uo = self.profit_in(inv.opening, inv.opening_margin.unwrap_or(inv.margin));
            let text = format!("unrealised profit in stock {} -> {}", inv.seller, inv.buyer);
            match (s.unit.method, b.unit.method) {
                (Method::Equity, _) | (_, Method::Equity) => self.associate_profit(&s, &b, uc, uo, text),
                _ => {
                    let seller = s.unit.company.as_str();
                    let mut lines = vec![
                        Self::line(seller, &sp.cost_of_sales, uc - uo),
                        Self::line(seller, &sp.inventory, -uc),
                        Self::line(seller, &sp.retained_earnings, uo),
                    ];
                    self.tax_lines(seller, &inv.buyer, uc, uo, &mut lines);
                    self.entry(Level::Unrealised, text, lines);
                }
            }
        }
        for a in &self.cfg.assets {
            let (Some(s), Some(b)) = (self.units.get(&a.seller).cloned(), self.units.get(&a.buyer).cloned()) else {
                self.problem(format!("unrealised profit on asset {} -> {}: unknown unit", a.seller, a.buyer));
                continue;
            };
            let seller = s.unit.company.as_str();
            let this_year = a.date >= b.fy_start;
            let e = months(a.date, b.key, a.life_months);
            let p = if this_year { 0 } else { months(a.date, before(b.fy_start), a.life_months) };
            let (dep_e, dep_p) = (self.frac(a.gain, e, a.life_months), self.frac(a.gain, p, a.life_months));
            let mut lines = Vec::new();
            let opening = if this_year {
                lines.push(Self::line(seller, &a.gain_item, a.gain));
                lines.push(Self::line(seller, &a.asset_item, -a.gain));
                Decimal::ZERO
            } else {
                lines.push(Self::line(seller, &sp.retained_earnings, a.gain - dep_p));
                lines.push(Self::line(seller, &a.asset_item, dep_p - a.gain));
                a.gain - dep_p
            };
            lines.push(Self::line(seller, &a.asset_item, dep_e - dep_p));
            lines.push(Self::line(seller, &a.depreciation_item, dep_p - dep_e));
            self.tax_lines(seller, &a.buyer, a.gain - dep_e, opening, &mut lines);
            self.entry(Level::Unrealised, format!("unrealised profit on asset {} -> {}", a.seller, a.buyer), lines);
        }
    }

    /// Unrealised profit with an associate: the investor's share only (CON-062).
    fn associate_profit(&mut self, s: &UnitInfo, b: &UnitInfo, uc: Decimal, uo: Decimal, text: String) {
        let sp = self.cfg.special.clone();
        let (assoc, other) = if s.unit.method == Method::Equity { (s, b) } else { (b, s) };
        let share = assoc.direct_share();
        let (c, o) = (self.pct(uc, share), self.pct(uo, share));
        let unit = other.unit.company.as_str();
        let lines = if assoc.unit.company == b.unit.company {
            // Downstream: the group's goods in the associate's stock reduce the investment.
            let Some(inv) = assoc.unit.acquisition.as_ref().map(|a| a.investment_item.clone()) else { return };
            vec![Self::line(unit, &sp.cost_of_sales, c - o), Self::line(unit, &inv, -c), Self::line(unit, &sp.retained_earnings, o)]
        } else {
            // Upstream: the associate's goods in the group's stock reduce the share of profit.
            let Some(ap) = sp.associates_profit.clone() else {
                self.problem("equity method needs an associates' profit item".to_string());
                return;
            };
            vec![Self::line(unit, &ap, c - o), Self::line(unit, &sp.inventory, -c), Self::line(unit, &sp.retained_earnings, o)]
        };
        self.entry(Level::Unrealised, text, lines);
    }

    // ------------------------------------------------------------ investments (CON-050..053, 056..058)

    /// Equity eliminated at acquisition (group currency, debit positive), net assets, NCI.
    fn acquisition_values(&mut self, u: &UnitInfo) -> BTreeMap<String, Decimal> {
        let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
        let Some(acq) = &u.unit.acquisition else { return m };
        for (item, amount) in &acq.equity {
            let v = -self.mul(*amount, acq.rate);
            *m.entry(item.clone()).or_default() += v;
        }
        for fv in &acq.fair_value {
            let v = self.mul(fv.amount, acq.rate);
            *m.entry(self.cfg.special.revaluation_reserve.clone()).or_default() += v;
        }
        // Deferred tax on the step-up reduces the net assets acquired (CON-084).
        let tax = self.fair_value_tax_at_acquisition(u);
        if !tax.is_zero() {
            *m.entry(self.cfg.special.revaluation_reserve.clone()).or_default() -= tax;
        }
        m.retain(|_, v| !v.is_zero());
        m
    }

    pub(super) fn investments(&mut self) {
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| matches!(u.unit.method, Method::Full | Method::Proportional)).cloned().collect();
        for u in infos {
            let Some(acq) = u.unit.acquisition.clone() else { continue };
            let unit = u.unit.company.as_str();
            let holder = u.unit.held_by.clone().unwrap_or_else(|| parent.clone());
            // Common control: pooling of interests at carrying amounts (CON-082).
            if let Some(cc) = &acq.common_control {
                let (nci, net_assets) = self.pooling(&u, &acq, cc, &holder);
                self.share_changes(&u, &acq, nci, net_assets, &holder);
                self.share_transfer(&u, &acq, &holder);
                continue;
            }
            let proportional = u.unit.method == Method::Proportional;
            let mut eq = self.acquisition_values(&u);
            if proportional {
                // Joint operation: only the group's share of the equity is in the statements.
                for v in eq.values_mut() {
                    *v = self.pct(*v, u.unit.share);
                }
            }
            let net_assets: Decimal = eq.values().copied().sum();
            let nci = match acq.nci {
                _ if proportional => Decimal::ZERO,
                NciMeasure::Proportionate => self.pct(net_assets, Decimal::ONE_HUNDRED - u.unit.share),
                NciMeasure::FairValue(x) => x,
            };
            let (step, previous_fv) = self.step_lines(&u, &acq, &holder);
            let goodwill = acq.consideration + previous_fv + nci - net_assets;
            let mut lines: Vec<EntryLine> = eq.iter().map(|(i, v)| Self::line(unit, i, *v)).collect();
            lines.extend(step);
            lines.push(Self::line(&holder, &acq.investment_item, -acq.consideration));
            lines.push(Self::line(unit, &sp.nci, -nci));
            if goodwill >= Decimal::ZERO {
                lines.push(Self::line(unit, &sp.goodwill, goodwill));
            } else {
                lines.push(Self::line(&holder, &sp.capital_reserve, goodwill));
            }
            self.acq_pc.insert(unit.to_string(), eq);
            self.entry(Level::Investment, format!("first consolidation of {unit}"), lines);
            // Goodwill of a foreign operation is its asset: closing rate (CON-016).
            if goodwill > Decimal::ZERO && u.currency != self.cfg.currency && u.unit.translation == Translation::Rates && !acq.rate.is_zero() {
                let fc = self.round(goodwill / acq.rate);
                let diff = self.mul(fc, u.closing) - goodwill;
                self.entry(
                    Level::Investment,
                    format!("goodwill of {unit} at the closing rate"),
                    vec![Self::line(unit, &sp.goodwill, diff), Self::line(unit, &sp.translation_reserve, -diff)],
                );
            }
            // Stake changes without change of control: equity transactions (CON-057, CON-058).
            // The NCI moved is its carrying amount from the first consolidation, pro rata
            // (Ind AS 110 B96); its share of post-acquisition equity follows from the NCI step,
            // which measures all post-acquisition changes at the share after the last change.
            // Measuring the move on the net assets at the change would move the post-acquisition
            // part twice.
            self.share_changes(&u, &acq, nci, net_assets, &holder);
            // Shares transferred inside the group (CON-081).
            self.share_transfer(&u, &acq, &holder);
        }
        for imp in &self.cfg.impairments {
            if !self.units.contains_key(&imp.unit) {
                self.problem(format!("impairment: unknown unit {}", imp.unit));
                continue;
            }
            let Some(ii) = sp.impairment.clone() else {
                self.problem("goodwill impairment needs an impairment item".to_string());
                continue;
            };
            self.entry(
                Level::Investment,
                format!("goodwill impairment of {}", imp.unit),
                vec![
                    Self::line(&imp.unit, &ii, imp.current),
                    Self::line(&imp.unit, &sp.retained_earnings, imp.prior),
                    Self::line(&imp.unit, &sp.goodwill, -(imp.current + imp.prior)),
                ],
            );
        }
        // The holder's own impairment of an eliminated investment is taken back (CON-083).
        self.booked_impairments();
    }

    // ------------------------------------------------------------ NCI (CON-015, 040, 054, 055, 063)

    /// Post-acquisition change of each equity item of a unit's base (debit positive).
    fn post_acquisition(&self, unit: &str, acq: &BTreeMap<String, Decimal>) -> Vec<(String, Decimal)> {
        let mut items = self.basis_equity_items(unit);
        items.extend(acq.keys().cloned());
        items.into_iter().map(|e| (e.clone(), self.basis(unit, &e) + acq.get(&e).copied().unwrap_or_default())).collect()
    }

    pub(super) fn nci(&mut self) {
        let sp = self.cfg.special.clone();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.nci_pct() > Decimal::ZERO || u.split.is_some()).cloned().collect();
        for u in infos {
            let unit = u.unit.company.as_str();
            let n = u.nci_pct();
            let acq = self.acq_pc.get(unit).cloned().unwrap_or_default();
            let profit = self.basis_profit(unit);
            let mut lines = Vec::new();
            let share = self.pct(profit, n);
            lines.push(Self::line(unit, &sp.nci_profit, share));
            lines.push(Self::line(unit, &sp.nci, -share));
            for (e, a) in self.post_acquisition(unit, &acq) {
                let x = self.pct(-a, n);
                lines.push(Self::line(unit, &e, x));
                lines.push(Self::line(unit, &sp.nci, -x));
            }
            self.entry(Level::Nci, format!("non-controlling interest in {unit} ({n} %)"), lines);
            self.nci_before_change(&u);
        }
    }

    /// A stake change inside the year (Ind AS 110.23, B94): the reported profit and OCI before
    /// the change belong to the NCI at the share before it. The NCI's extra share of profit is
    /// moved to the owners with the change, so the NCI balance stays at the new share.
    fn nci_before_change(&mut self, u: &UnitInfo) {
        let Some(date) = u.split else { return };
        let sp = self.cfg.special.clone();
        let unit = u.unit.company.as_str();
        let (s_old, s_new) = (u.share_before_last_change(), u.direct_share());
        if s_new <= Decimal::ZERO {
            return;
        }
        // Two holders after a partial transfer (CON-086): the change is the acting holder's,
        // through that holder's own group share.
        let two_holders = transfer::partial_share(&u.unit).is_some();
        let acting = u.unit.acquisition.as_ref().and_then(|a| a.changes.last()).and_then(|c| c.holder.clone());
        let eff_old = if two_holders {
            let h = acting.or_else(|| u.unit.held_by.clone()).or_else(|| self.parent()).unwrap_or_default();
            let he = self.units.get(&h).map_or(Decimal::ONE_HUNDRED, |x| x.effective);
            s_new.checked_sub(s_old).and_then(|d| d.checked_mul(he)).and_then(|x| u.effective.checked_sub(x / Decimal::ONE_HUNDRED))
        } else {
            u.effective.checked_mul(s_old).map(|x| x / s_new)
        };
        let Some(eff_old) = eff_old else {
            self.problem(format!("unit {unit}: share before the stake change overflows"));
            return;
        };
        let diff = (Decimal::ONE_HUNDRED - eff_old) - u.nci_pct();
        let (pl, oci) = self.before_change.get(unit).cloned().unwrap_or_default();
        let x = self.pct(-pl, diff);
        let holder = u.unit.held_by.clone().or_else(|| self.parent()).unwrap_or_default();
        self.entry(
            Level::Nci,
            format!("non-controlling interest in {unit}: profit before the stake change on {date} at {} %", Decimal::ONE_HUNDRED - eff_old),
            vec![Self::line(unit, &sp.nci_profit, x), Self::line(unit, &sp.nci, -x)],
        );
        self.entry(
            Level::Investment,
            format!("non-controlling interest in {unit}: its profit before the stake change moved with the change"),
            vec![Self::line(unit, &sp.nci, x), Self::line(&holder, &sp.retained_earnings, -x)],
        );
        for a in oci.values() {
            let y = self.pct(-*a, diff);
            self.oci_nci_extra += y;
        }
    }

    // ------------------------------------------------------------ equity method (CON-061)

    pub(super) fn equity_method(&mut self) {
        let sp = self.cfg.special.clone();
        let parent = self.parent().unwrap_or_default();
        let infos: Vec<UnitInfo> = self.units.values().filter(|u| u.unit.method == Method::Equity).cloned().collect();
        for u in infos {
            let Some(acq) = u.unit.acquisition.clone() else { continue };
            let Some(ap) = sp.associates_profit.clone() else {
                self.problem("equity method needs an associates' profit item".to_string());
                continue;
            };
            let unit = u.unit.company.as_str();
            // The group's share is the holding of the parent and its subsidiaries together
            // (Ind AS 28.27): the direct share, not the share through the holder's owners.
            let s = u.direct_share();
            let mut eq = self.acquisition_values(&u);
            // Capital changes (CON-087) are not post-acquisition changes: the holder paid for them.
            let net_assets: Decimal = eq.values().copied().sum();
            let (capital_equity, dilution) = self.associate_capital(&u, &acq, net_assets);
            for (i, v) in capital_equity {
                *eq.entry(i).or_default() += v;
            }
            let profit = self.basis_profit(unit);
            let share = self.pct(profit, s);
            let mut lines = vec![Self::line(unit, &acq.investment_item, share), Self::line(unit, &ap, -share)];
            // The investor's share of post-acquisition changes: OCI items keep their item, the
            // rest (retained earnings, distributions) goes to retained earnings.
            let post = self.post_acquisition(unit, &eq);
            for (e, a) in post.iter().cloned() {
                let x = self.pct(-a, s);
                let target = if self.cfg.items.get(&e).is_some_and(|i| i.oci) { e } else { sp.retained_earnings.clone() };
                lines.push(Self::line(unit, &acq.investment_item, x));
                lines.push(Self::line(unit, &target, -x));
            }
            // The share of OCI given up on a dilution is reclassified (Ind AS 28.25, CON-087).
            let recycled = self.associate_oci_on_dilution(&u, &acq, &post);
            let holder = u.unit.held_by.clone().unwrap_or_else(|| parent.clone());
            let mut nci_basis: Vec<(String, EntryLine)> =
                lines.iter().chain(dilution.iter()).chain(recycled.iter()).map(|l| (holder.clone(), l.clone())).collect();
            self.entry(Level::EquityMethod, format!("equity method {unit} ({s} %)"), lines);
            self.entry(Level::EquityMethod, format!("capital changes of {unit}: share of the new equity against the subscriptions"), dilution);
            self.entry(Level::EquityMethod, format!("other comprehensive income of {unit}: share given up on the dilution reclassified"), recycled);
            // Dividends received from the associate are not income of the group.
            let divs: Vec<(String, String, Option<String>, Decimal)> = self
                .values
                .iter()
                .filter(|(k, _)| self.in_statement(k) && sp.dividend_income.contains(&k.2) && k.3.as_deref() == Some(u.tp.as_str()))
                .map(|(k, v)| (k.1.clone(), k.2.clone(), k.3.clone(), *v))
                .collect();
            let mut lines = Vec::new();
            for (receiver, item, p, v) in divs {
                lines.push(Self::line_p(&receiver, &item, p.as_deref(), -v));
                lines.push(Self::line(&receiver, &sp.retained_earnings, v));
            }
            nci_basis.extend(lines.iter().map(|l| (l.unit.clone(), l.clone())));
            self.entry(Level::EquityMethod, format!("dividends from {unit}"), lines);
            self.equity_method_nci(unit, nci_basis);
        }
        // Impairment of equity-accounted investments and its reversal (CON-083).
        self.associate_impairments();
    }

    /// The NCI of a subsidiary that holds an associate (or receives its dividends) shares in
    /// the equity-method entries attributed to that subsidiary's holding (Ind AS 110 B94).
    pub(super) fn equity_method_nci(&mut self, unit: &str, basis: Vec<(String, EntryLine)>) {
        let sp = self.cfg.special.clone();
        let mut by_holder: BTreeMap<String, Vec<EntryLine>> = BTreeMap::new();
        for (h, l) in basis {
            by_holder.entry(h).or_default().push(l);
        }
        for (h, ls) in by_holder {
            let n = self.units.get(&h).map_or(Decimal::ZERO, UnitInfo::nci_pct);
            if n <= Decimal::ZERO {
                continue;
            }
            let profit = -ls.iter().filter(|l| self.kind(&l.item).is_some_and(ItemKind::is_pl)).map(|l| l.amount).sum::<Decimal>();
            let mut equity: BTreeMap<String, Decimal> = BTreeMap::new();
            for l in ls.iter().filter(|l| self.kind(&l.item) == Some(ItemKind::Equity)) {
                *equity.entry(l.item.clone()).or_default() += l.amount;
            }
            let mut lines = Vec::new();
            let x = self.pct(profit, n);
            lines.push(Self::line(&h, &sp.nci_profit, x));
            lines.push(Self::line(&h, &sp.nci, -x));
            for (e, a) in equity {
                let x = self.pct(-a, n);
                lines.push(Self::line(&h, &e, x));
                lines.push(Self::line(&h, &sp.nci, -x));
            }
            self.entry(Level::Nci, format!("non-controlling interest in {h} ({n} %): equity method {unit}"), lines);
        }
    }

    // ------------------------------------------------------------ checks (CON-074, 075)

    pub(super) fn checks(&mut self) {
        let imbalance = self.sum(|k| self.in_statement(k));
        self.imbalance = imbalance;
        if !imbalance.is_zero() {
            match (&self.cfg.special.imbalance, self.parent()) {
                (Some(item), Some(parent)) if imbalance.abs() <= self.cfg.tolerance && self.cfg.items.contains_key(item) => {
                    let item = item.clone();
                    self.add(Level::Consolidation, &parent, &item, None, -imbalance);
                    let number = format!("CE{:06}", self.entries.len() + 1);
                    self.entries.push(ConsEntry {
                        number,
                        level: Level::Consolidation,
                        text: "consolidated imbalance within tolerance".to_string(),
                        lines: vec![Self::line(&parent, &item, -imbalance)],
                    });
                }
                _ => self.problem(format!("consolidated balance sheet does not balance by {imbalance}")),
            }
        }
        let mut residuals = std::mem::take(&mut self.residuals);
        for r in &mut residuals {
            let Some(set) = self.cfg.eliminations.iter().find(|s| s.id == r.set) else { continue };
            let (Some(a), Some(b)) = (self.units.get(&r.left_unit), self.units.get(&r.right_unit)) else { continue };
            let (ta, tb) = (a.tp.clone(), b.tp.clone());
            r.amount = self.sum(|k| {
                self.in_statement(k)
                    && ((k.1 == r.left_unit && set.left.contains(&k.2) && k.3.as_deref() == Some(tb.as_str()))
                        || (k.1 == r.right_unit && set.right.contains(&k.2) && k.3.as_deref() == Some(ta.as_str())))
            });
        }
        self.residuals = residuals;
    }
}
