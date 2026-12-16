//! Group consolidation (the consolidation spec): a pure layer over the posted documents
//! of several companies. Nothing here posts to a company ledger; consolidation entries live in
//! the result only.
//!
//! One run, in a fixed order (CON-077): collect reported data per unit from its ledger at the
//! key date, validate, translate into the presentation currency (Ind AS 21), manual entries,
//! fair-value adjustments, two-sided inter-company eliminations, unrealised profit, investment
//! against equity with goodwill, non-controlling interest, equity method, checks. Every run is
//! computed from cumulative data, so entries of earlier years are repeated, never carried.

pub mod capital;
pub mod cashflow;
pub mod control;
pub mod deferred;
pub mod hyper;
pub mod measured;
pub mod model;
pub mod movement;
pub mod net_investment;
pub mod pooling;
mod report;
pub mod reversal;
pub mod segment;
mod steps;
pub mod transfer;

pub use capital::{CapitalChange, SaleGain};
pub use cashflow::{cash_flow, CashFlow, CashFlowClass, CashFlowLine, CashFlowSection};
pub use control::{Disposal, DisposalResult, PreviousInterest, RetainedInterest, TreasuryShares};
pub use deferred::DeferredTax;
pub use hyper::Hyperinflation;
pub use model::*;
pub use movement::TranslationMovement;
pub use net_investment::{HedgingInstrument, NetInvestmentHedge};
pub use pooling::CommonControl;
pub use reversal::InvestmentImpairment;
pub use segment::SegmentRow;
pub use transfer::ShareTransfer;

use crate::group::Group;
use crate::model::Date;
use crate::state::Kernel;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{BTreeMap, BTreeSet};

/// Consolidate `companies` at `key` (the end of the period to consolidate).
pub fn consolidate(cfg: &ConsConfig, companies: &BTreeMap<String, Kernel>, key: Date) -> Result<ConsResult, ConsError> {
    let mut w = Work::new(cfg, key);
    w.step(Step::Collect);
    w.collect(companies);
    w.step(Step::Validate);
    w.validate_config();
    w.validate_hyperinflation();
    w.stop()?;
    w.step(Step::Translate);
    w.translate();
    w.restate();
    w.stop()?;
    w.step(Step::ManualEntries);
    w.manual_entries();
    if !cfg.net_investment_hedges.is_empty() {
        w.step(Step::NetInvestmentHedges);
        w.net_investment_hedges();
        w.stop()?;
    }
    w.step(Step::FairValues);
    w.fair_values();
    w.stop()?;
    w.step(Step::Eliminations);
    w.eliminations();
    w.step(Step::UnrealisedProfit);
    w.unrealised();
    w.step(Step::Investments);
    w.investments();
    w.step(Step::NonControllingInterest);
    w.nci();
    w.step(Step::EquityMethod);
    w.equity_method();
    if !cfg.treasury.is_empty() {
        w.step(Step::TreasuryShares);
        w.treasury_shares();
    }
    if cfg.units.iter().any(|u| u.disposal.is_some()) {
        w.step(Step::Divestitures);
        w.divestitures();
    }
    w.stop()?;
    w.step(Step::Checks);
    w.checks();
    w.stop()?;
    w.movements();
    w.segments();
    Ok(w.finish())
}

/// Consolidate the companies of a group and add its inter-company reconciliation (CON-030).
pub fn consolidate_group(cfg: &ConsConfig, group: &Group, key: Date) -> Result<ConsResult, ConsError> {
    let mut r = consolidate(cfg, &group.companies, key)?;
    r.reconciliation = group.reconcile(key);
    Ok(r)
}

/// A unit as the run sees it.
#[derive(Clone, Debug)]
pub(crate) struct UnitInfo {
    pub unit: Unit,
    pub currency: String,
    pub tp: String,
    pub key: Date,
    pub fy_start: Date,
    pub closing: Decimal,
    pub average: Decimal,
    /// Effective group share now (%), after stake changes and through the holding chain.
    pub effective: Decimal,
    /// Date of a stake change inside the current year (CON-057, CON-058).
    pub split: Option<Date>,
}

impl UnitInfo {
    /// Direct share held by the holder (%), after stake changes.
    pub fn direct_share(&self) -> Decimal {
        capital::current_share(&self.unit, self.fy_start)
    }

    /// Direct share before the latest stake change (%).
    pub fn share_before_last_change(&self) -> Decimal {
        capital::share_before_last_stake(&self.unit, self.fy_start)
    }

    pub fn nci_pct(&self) -> Decimal {
        if self.unit.method == Method::Full {
            Decimal::ONE_HUNDRED - self.effective
        } else {
            Decimal::ZERO
        }
    }
}

/// Reported raw value: company currency, group-ledger currency, transaction currencies.
#[derive(Clone, Debug, Default)]
pub(crate) struct Raw {
    pub local: Decimal,
    pub group: Decimal,
    /// Income and expenses of the year at the rate of their month (unrounded), and the
    /// company-currency part posted in months without a period rate (C-D2).
    pub periodic: Option<(Decimal, Decimal)>,
    pub txn: BTreeMap<String, Decimal>,
}

/// (unit, item, partner, opening part).
pub(crate) type RawKey = (String, String, Option<String>, bool);

pub(crate) struct Work<'a> {
    pub cfg: &'a ConsConfig,
    pub key: Date,
    pub steps: Vec<Step>,
    pub units: BTreeMap<String, UnitInfo>,
    /// Trading partner id -> unit.
    pub by_tp: BTreeMap<String, String>,
    pub raw: BTreeMap<RawKey, Raw>,
    pub values: BTreeMap<ValueKey, Decimal>,
    /// Transaction-currency amounts of reported values per (unit, item, partner).
    pub txn: BTreeMap<(String, String, Option<String>), BTreeMap<String, Decimal>>,
    pub entries: Vec<ConsEntry>,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    /// Equity eliminated at acquisition per unit and item (group currency, debit positive).
    pub acq_pc: BTreeMap<String, BTreeMap<String, Decimal>>,
    pub imbalance: Decimal,
    pub residuals: Vec<Residual>,
    /// Company-currency amounts per (unit, item): before the fiscal year, of the year (CON-017).
    pub fc: BTreeMap<(String, String), (Decimal, Decimal)>,
    pub movement_rows: Vec<TranslationMovement>,
    pub disposals: Vec<DisposalResult>,
    pub segment_rows: Vec<SegmentRow>,
    /// Translated equity per unit before a joint operation's share is applied (carry forward).
    pub unit_equity: BTreeMap<String, BTreeMap<String, Decimal>>,
    /// Reported profit and loss (debit positive) and OCI movements per item of the current year
    /// before a stake change inside the year, per unit.
    pub before_change: BTreeMap<String, (Decimal, BTreeMap<String, Decimal>)>,
    /// NCI share of OCI earned before a stake change inside the year at the share before the
    /// change, beyond the share after it (credit positive).
    pub oci_nci_extra: Decimal,
    /// Enacted income-tax rates of each unit's company, per authority (CON-088).
    pub income_tax: BTreeMap<String, deferred::AuthorityRates>,
}

impl<'a> Work<'a> {
    fn new(cfg: &'a ConsConfig, key: Date) -> Self {
        Self {
            cfg,
            key,
            steps: Vec::new(),
            units: BTreeMap::new(),
            by_tp: BTreeMap::new(),
            raw: BTreeMap::new(),
            values: BTreeMap::new(),
            txn: BTreeMap::new(),
            entries: Vec::new(),
            problems: Vec::new(),
            warnings: Vec::new(),
            acq_pc: BTreeMap::new(),
            imbalance: Decimal::ZERO,
            residuals: Vec::new(),
            fc: BTreeMap::new(),
            movement_rows: Vec::new(),
            disposals: Vec::new(),
            segment_rows: Vec::new(),
            unit_equity: BTreeMap::new(),
            before_change: BTreeMap::new(),
            oci_nci_extra: Decimal::ZERO,
            income_tax: BTreeMap::new(),
        }
    }

    fn step(&mut self, s: Step) {
        self.steps.push(s);
    }

    fn stop(&mut self) -> Result<(), ConsError> {
        if self.problems.is_empty() {
            Ok(())
        } else {
            Err(ConsError::Problems(std::mem::take(&mut self.problems)))
        }
    }

    pub fn problem(&mut self, p: String) {
        if !self.problems.contains(&p) {
            self.problems.push(p);
        }
    }

    pub fn round(&self, x: Decimal) -> Decimal {
        x.round_dp_with_strategy(self.cfg.decimals, RoundingStrategy::MidpointAwayFromZero)
    }

    /// `x * f`, rounded; an overflow is a problem (never a panic).
    pub fn mul(&mut self, x: Decimal, f: Decimal) -> Decimal {
        match x.checked_mul(f) {
            Some(v) => self.round(v),
            None => {
                self.problem(format!("amount {x} times {f} overflows"));
                Decimal::ZERO
            }
        }
    }

    /// `x * pct / 100`, rounded.
    pub fn pct(&mut self, x: Decimal, pct: Decimal) -> Decimal {
        match x.checked_mul(pct) {
            Some(v) => self.round(v / Decimal::ONE_HUNDRED),
            None => {
                self.problem(format!("amount {x} times {pct} % overflows"));
                Decimal::ZERO
            }
        }
    }

    pub fn kind(&self, item: &str) -> Option<ItemKind> {
        self.cfg.items.get(item).map(|i| i.kind)
    }

    pub fn add(&mut self, level: Level, unit: &str, item: &str, partner: Option<&str>, amount: Decimal) {
        if amount.is_zero() {
            return;
        }
        let k = (level, unit.to_string(), item.to_string(), partner.map(str::to_string));
        let v = self.values.entry(k).or_default();
        *v += amount;
    }

    /// Record an entry (lines with a zero amount are dropped; an empty entry is not kept).
    pub fn entry(&mut self, level: Level, text: impl Into<String>, lines: Vec<EntryLine>) {
        let lines: Vec<EntryLine> = lines.into_iter().filter(|l| !l.amount.is_zero()).collect();
        if lines.is_empty() {
            return;
        }
        let sum: Decimal = lines.iter().map(|l| l.amount).sum();
        let text = text.into();
        if !sum.is_zero() {
            self.problem(format!("consolidation entry '{text}' does not balance ({sum})"));
            return;
        }
        for l in &lines {
            if !self.cfg.items.contains_key(&l.item) {
                self.problem(format!("consolidation entry '{text}': item {} is not in the group chart", l.item));
                return;
            }
        }
        for l in &lines {
            self.add(level, &l.unit, &l.item, l.partner.as_deref(), l.amount);
        }
        let number = format!("CE{:06}", self.entries.len() + 1);
        self.entries.push(ConsEntry { number, level, text, lines });
    }

    /// Sum of values matching a filter.
    pub fn sum(&self, f: impl Fn(&ValueKey) -> bool) -> Decimal {
        self.values.iter().filter(|(k, _)| f(k)).map(|(_, v)| *v).sum()
    }

    /// Value of a unit's item at the levels of the NCI / equity-method base.
    pub fn basis(&self, unit: &str, item: &str) -> Decimal {
        self.sum(|k| k.0.in_basis() && k.1 == unit && k.2 == item)
    }

    /// Profit of a unit in its base (credit positive).
    pub fn basis_profit(&self, unit: &str) -> Decimal {
        -self.sum(|k| k.0.in_basis() && k.1 == unit && self.kind(&k.2).is_some_and(ItemKind::is_pl))
    }

    /// Equity items of a unit's base (excluding NCI and its profit share).
    pub fn basis_equity_items(&self, unit: &str) -> BTreeSet<String> {
        let sp = &self.cfg.special;
        self.values
            .keys()
            .filter(|k| k.0.in_basis() && k.1 == unit && self.kind(&k.2) == Some(ItemKind::Equity) && k.2 != sp.nci && k.2 != sp.nci_profit)
            .map(|k| k.2.clone())
            .collect()
    }

    pub fn included(&self, unit: &str) -> bool {
        self.units.get(unit).is_some_and(|u| u.unit.method.line_by_line())
    }

    /// The value enters the consolidated statements.
    pub fn in_statement(&self, k: &ValueKey) -> bool {
        !k.0.unit_level() || self.included(&k.1)
    }

    pub fn parent(&self) -> Option<String> {
        self.units.values().find(|u| u.unit.method == Method::Parent).map(|u| u.unit.company.clone())
    }

    pub fn line(unit: &str, item: &str, amount: Decimal) -> EntryLine {
        EntryLine { unit: unit.to_string(), item: item.to_string(), partner: None, amount }
    }

    pub fn line_p(unit: &str, item: &str, partner: Option<&str>, amount: Decimal) -> EntryLine {
        EntryLine { unit: unit.to_string(), item: item.to_string(), partner: partner.map(str::to_string), amount }
    }
}

/// Month index of a date.
pub(crate) fn month_index(d: Date) -> i64 {
    i64::from(d.y) * 12 + i64::from(d.m)
}

/// Months from `from` (exclusive) to `to` (inclusive), between 0 and `cap`.
pub(crate) fn months(from: Date, to: Date, cap: u32) -> u32 {
    let n = (month_index(to) - month_index(from)).clamp(0, i64::from(cap));
    u32::try_from(n).unwrap_or(0)
}

/// First day of the fiscal year containing `d`.
pub(crate) fn fiscal_start(d: Date, start_month: u32) -> Date {
    let m = if (1..=12).contains(&start_month) { start_month } else { 1 };
    if d.m >= m {
        Date::new(d.y, m, 1)
    } else {
        Date::new(d.y.saturating_sub(1), m, 1)
    }
}

/// The day before the fiscal-year start (end of the previous year).
pub(crate) fn before(d: Date) -> Date {
    // Saturating: a hostile key date at the edge of the year range must not overflow.
    if d.m <= 1 {
        Date::new(d.y.saturating_sub(1), 12, 31)
    } else {
        Date::new(d.y, d.m - 1, Date::days_in_month(d.y, d.m - 1))
    }
}
