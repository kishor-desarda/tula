//! Ledger dimensions (the dimensions design spec): cost centre and profit centre master data,
//! profit centre and segment on every line, online balance splitting with zero-balancing,
//! reports per profit centre and segment, allocations in the ledger, and parallel ledgers.
//!
//! A company without dimension settings posts exactly as before: every step here does
//! nothing when its settings are empty, and every new field on lines and documents is
//! optional (stored documents keep their hashes).

pub mod alloc;
pub mod derive;
pub mod fields;
pub mod func;
pub mod ledgers;
pub mod reports;
pub mod split;
pub mod state;

use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Profit centre and segment of a line or part ("characteristics").
pub type Dims = (Option<String>, Option<String>);

/// One period of a cost centre's master data. A change of profit centre or locks is a new
/// interval, so earlier postings keep the assignment valid when they were made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCenterInterval {
    pub from: Date,
    pub to: Date,
    #[serde(default)]
    pub profit_center: Option<String>,
    /// No actual primary costs (expense lines).
    #[serde(default)]
    pub lock_primary: bool,
    /// No revenues (revenue and sales-deduction lines).
    #[serde(default)]
    pub lock_revenue: bool,
    /// No secondary costs (cost-module allocations).
    #[serde(default)]
    pub lock_secondary: bool,
    /// Functional area of the cost centre in this period (GL-189).
    #[serde(default)]
    pub functional_area: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCenter {
    #[serde(default)]
    pub name: String,
    pub intervals: Vec<CostCenterInterval>,
}

impl CostCenter {
    /// A cost centre valid from `from` to `to` assigned to `profit_center`, no locks.
    pub fn new(from: Date, to: Date, profit_center: Option<&str>) -> Self {
        CostCenter {
            name: String::new(),
            intervals: vec![CostCenterInterval { from, to, profit_center: profit_center.map(str::to_string), ..Default::default() }],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfitCenter {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub from: Option<Date>,
    #[serde(default)]
    pub to: Option<Date>,
    #[serde(default)]
    pub segment: Option<String>,
    /// Locked for postings.
    #[serde(default)]
    pub locked: bool,
}

/// Kind of a profit-and-loss account for cost accounting (cost type category).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostElement {
    Primary,
    Revenue,
    SalesDeduction,
    Secondary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Characteristic {
    ProfitCenter,
    Segment,
}

/// How a missing characteristic is reported (GL-125).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Off,
    /// Information message.
    Log,
    Warning,
    Error,
}

/// Item type of a line for balance splitting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum SplitCategory {
    Customer,
    Vendor,
    Tax,
    Withholding,
    /// Bank side of a payment.
    Bank,
    /// Partner line settling cleared items.
    Clearing,
    CashDiscount,
    /// Payment, exchange and rounding differences.
    Difference,
    Expense,
    Revenue,
    Stock,
    GrIr,
    PriceDifference,
    BalanceSheet,
    ZeroBalance,
}

/// Splitting rules of a business transaction (GL-129).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SplitTransaction {
    /// Categories split in proportion to the base lines.
    pub split: Vec<SplitCategory>,
    /// Categories that form the base. Empty: every assigned line not itself split.
    #[serde(default)]
    pub base: Vec<SplitCategory>,
    /// Only these categories may occur (empty: all).
    #[serde(default)]
    pub allowed: Vec<SplitCategory>,
    /// A category without base split by the current balance of an account per
    /// characteristic ("" = the line's own account, GL-128).
    #[serde(default)]
    pub balance_base: BTreeMap<SplitCategory, String>,
}

impl SplitTransaction {
    /// The standard rules: partner, tax, bank and difference lines follow the other lines.
    pub fn standard() -> Self {
        use SplitCategory::*;
        SplitTransaction {
            split: vec![Customer, Vendor, Tax, Withholding, Bank, CashDiscount, Difference],
            base: Vec::new(),
            allowed: Vec::new(),
            balance_base: BTreeMap::new(),
        }
    }
}

/// Online balance splitting (GL-123 to GL-129).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Splitting {
    /// Document type -> business transaction name.
    #[serde(default)]
    pub doc_types: BTreeMap<String, String>,
    /// Business transactions; a document type without one uses the standard rules.
    #[serde(default)]
    pub transactions: BTreeMap<String, SplitTransaction>,
    /// Account -> item type (overrides the category from role and account).
    #[serde(default)]
    pub account_categories: BTreeMap<String, SplitCategory>,
    /// Lines that still have no characteristic inherit the document's single value.
    #[serde(default = "yes")]
    pub inheritance: bool,
    /// Constant for lines left without a characteristic (profit centre, segment).
    #[serde(default)]
    pub constant: Option<(Option<String>, Option<String>)>,
    /// Each characteristic balances within the document by clearing lines on this account.
    #[serde(default)]
    pub zero_balance_account: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for Splitting {
    fn default() -> Self {
        Splitting {
            doc_types: BTreeMap::new(),
            transactions: BTreeMap::new(),
            account_categories: BTreeMap::new(),
            inheritance: true,
            constant: None,
            zero_balance_account: None,
        }
    }
}

/// Dimension settings of the company (`Config.dims`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DimSettings {
    #[serde(default)]
    pub cost_centers: BTreeMap<String, CostCenter>,
    #[serde(default)]
    pub profit_centers: BTreeMap<String, ProfitCenter>,
    /// Segment -> description.
    #[serde(default)]
    pub segments: BTreeMap<String, String>,
    /// "material/plant" or "material" -> profit centre (material master, plant view).
    #[serde(default)]
    pub material_profit_centers: BTreeMap<String, String>,
    /// Account -> default profit centre.
    #[serde(default)]
    pub account_profit_centers: BTreeMap<String, String>,
    /// P&L account -> cost type kind (default: primary cost for every P&L account).
    #[serde(default)]
    pub cost_elements: BTreeMap<String, CostElement>,
    /// Mandatory characteristics and how a missing one is reported (GL-125).
    #[serde(default)]
    pub mandatory: BTreeMap<Characteristic, Level>,
    #[serde(default)]
    pub splitting: Option<Splitting>,
    /// Allocation cycles, statistical quantities, balance-sheet adjustment accounts.
    #[serde(default)]
    pub allocation: alloc::AllocSettings,
    /// Parallel ledgers and ledger sets (none: one ledger).
    #[serde(default)]
    pub ledgers: Option<ledgers::Ledgers>,
    /// Functional area -> description (cost-of-sales P&L, GL-189). Empty: no functional areas.
    #[serde(default)]
    pub functional_areas: BTreeMap<String, String>,
    /// P&L account -> functional area (wins over the cost centre's).
    #[serde(default)]
    pub account_functional_areas: BTreeMap<String, String>,
    /// Derive the functional area even when one is typed.
    #[serde(default)]
    pub functional_area_always: bool,
}

impl DimSettings {
    /// Nothing configured: the dimension steps are skipped entirely.
    pub fn is_empty(&self) -> bool {
        self.cost_centers.is_empty()
            && self.profit_centers.is_empty()
            && self.segments.is_empty()
            && self.material_profit_centers.is_empty()
            && self.account_profit_centers.is_empty()
            && self.mandatory.is_empty()
            && self.splitting.is_none()
            && self.ledgers.is_none()
            && self.functional_areas.is_empty()
    }
}

/// A part of a split line in the general-ledger view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

impl Part {
    pub fn negated(&self) -> Part {
        Part { doc: -self.doc, local: -self.local, group: -self.group, ..self.clone() }
    }
    pub fn dims(&self) -> Dims {
        (self.profit_center.clone(), self.segment.clone())
    }
}

/// Dimension data of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocDims {
    /// Ledger set the document is posted in (none: all ledgers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger_group: Option<String>,
    /// The group does not contain the main ledger: the document is kept outside the
    /// main ledger's state and reports.
    #[serde(default, skip_serializing_if = "is_false")]
    pub not_leading: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// General-ledger view of a line: its parts, or the line itself as one part.
pub fn gl_view(l: &Line) -> Vec<Part> {
    if l.split.is_empty() {
        vec![Part { profit_center: l.profit_center.clone(), segment: l.segment.clone(), doc: l.doc, local: l.local, group: l.group }]
    } else {
        l.split.clone()
    }
}

/// Profit centre of a cost centre on a date (for the cost module).
pub fn profit_center_of_cost_center(cfg: &Config, cost_center: &str, date: Date) -> Option<String> {
    derive::cost_center_at(cfg, cost_center, date).ok().and_then(|i| i.profit_center.clone())
}

/// Check a cost centre for a posting of the given kind on a date (for the cost module:
/// secondary costs).
pub fn check_cost_center(cfg: &Config, cost_center: &str, date: Date, kind: CostElement) -> R<()> {
    let iv = derive::cost_center_at(cfg, cost_center, date)?;
    derive::check_lock(cost_center, iv, Some(kind))
}

/// The document belongs to the main ledger.
pub fn in_leading(d: &Document) -> bool {
    !d.dims.as_deref().is_some_and(|x| x.not_leading)
}

pub(crate) fn err(text: String) -> Rejection {
    Rejection::Dimension(text)
}

/// Dimension values of one line: profit centre, segment, functional area.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct LineDims {
    profit_center: Option<String>,
    segment: Option<String>,
    functional_area: Option<String>,
}

impl LineDims {
    fn of(l: &Line) -> Self {
        let clean = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
        LineDims { profit_center: clean(&l.profit_center), segment: clean(&l.segment), functional_area: clean(&l.functional_area) }
    }
}

/// What the derivation before the company rules started from (the values typed on each line)
/// and what it produced, so that the pass after the rules can tell values a substitution set
/// from values the first pass derived (issue #97).
#[derive(Clone, Debug, Default)]
pub(crate) struct FirstPass {
    lines: BTreeMap<u32, (LineDims, LineDims)>,
}

/// Engine hook before the company rules: derive and check profit centre and segment on every
/// line (not for reversals: they mirror the original).
pub(crate) fn before_rules(cfg: &Config, _st: &State, d: &mut Draft) -> R<FirstPass> {
    if d.reverses.is_some() {
        return Ok(FirstPass::default());
    }
    // Field status of the dimension fields applies with or without dimension master data.
    fields::hide(cfg, &mut d.lines)?;
    if cfg.dims.is_empty() {
        return Ok(FirstPass::default());
    }
    for l in &mut d.lines {
        l.split.clear();
    }
    let typed: Vec<(u32, LineDims)> = d.lines.iter().map(|l| (l.no, LineDims::of(l))).collect();
    derive::derive_lines(cfg, d.date, &mut d.lines)?;
    func::derive_lines(cfg, d.date, &mut d.lines, true)?;
    let mut first = FirstPass::default();
    for ((no, t), l) in typed.into_iter().zip(&d.lines) {
        first.lines.insert(no, (t, LineDims::of(l)));
    }
    Ok(first)
}

/// Before the second derivation: a value the company rules left as the first pass derived it
/// goes back to what was typed, so it is derived afresh from the (possibly substituted) cost
/// centre, profit centre or account; a value the rules changed stands as typed.
fn reset_derived(cfg: &Config, first: &FirstPass, l: &mut Line) -> bool {
    let Some((typed, derived)) = first.lines.get(&l.no) else { return false };
    let now = LineDims::of(l);
    if now.profit_center == derived.profit_center {
        l.profit_center = typed.profit_center.clone();
    }
    if now.segment == derived.segment {
        l.segment = typed.segment.clone();
    }
    let fa_derived = now.functional_area == derived.functional_area;
    if fa_derived {
        l.functional_area = typed.functional_area.clone();
    }
    // "Derive always" replaced the typed functional area in the first pass: do so again,
    // unless a rule set it.
    fa_derived && cfg.dims.functional_area_always
}

/// Engine hook after the company rules: derive again for values a substitution set, then
/// split, zero-balance and check the mandatory characteristics.
pub(crate) fn after_rules(cfg: &Config, st: &State, d: &mut Draft, first: &FirstPass) -> R<()> {
    if d.reverses.is_some() {
        return Ok(());
    }
    if !cfg.dims.is_empty() {
        ledgers::check(cfg, d)?;
        for l in &mut d.lines {
            let replace_fa = reset_derived(cfg, first, l);
            derive::derive_line(cfg, d.date, l)?;
            if func::active(cfg) {
                func::derive_line(cfg, d.date, l, replace_fa)?;
            }
        }
        split::split(cfg, st, d)?;
        derive::mandatory(cfg, &d.lines, &mut d.messages)?;
    }
    fields::require(cfg, &d.lines)
}

/// Audit of the dimension data of all documents.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    state::audit(cfg, st)
}
