//! Encumbrance accounting and budgetary control on any ledger account (the general-ledger spec
//! GL-220 to GL-227).
//!
//! * **Budgets** are kept per budget (an account or account range with an optional cost
//!   centre, project and fund) and per fiscal year, or per period of the year. Budget
//!   documents (original entry, revision, transfer, carry-forward) carry no ledger lines: the
//!   budget is a balance type of its own, recorded in `Document.encumbrance`.
//! * **Encumbrances** are pre-commitments (requisitions), obligations (purchase orders) and
//!   manual encumbrances, entered with this module's requests. They are a balance type of
//!   their own as well: an encumbrance document has no ledger lines, so the trial balance of
//!   actuals never sees it. A pre-commitment turns into an obligation by conversion (the new
//!   encumbrance relieves the old one). Optionally (`purchasing`) the open commitments of
//!   account-assigned purchase orders and requisitions (`controlling::order_commit`, unchanged) are
//!   counted as obligations and pre-commitments on their account and cost centre or order.
//! * **Funds check** on every posting of a company that configures the module: for each
//!   budget whose key matches what the document changes (actual lines, encumbrances,
//!   purchasing commitments, budget amounts), the consumption (actual + encumbrances) is
//!   compared with the budget plus its tolerance whenever the document lowers the funds
//!   available. The control level decides: none (tracked only), warning (passed; the overrun
//!   is recorded on the document) or absolute (refused). Reversals are not checked.
//! * **Relief**: an actual posting relieves encumbrance lines through `EncRequest::Settle`,
//!   which wraps any posting request (journal, invoice, receipt): the document carries the
//!   actual lines and the relief, so a price or quantity difference consumes only the
//!   difference. Partial relief, final relief (the rest is closed), cancellation and
//!   adjustment are separate requests; a reversal re-opens what its document relieved.
//! * **Year end**: open encumbrances of a year are carried forward into the next year (with or
//!   without the budget they hold) or lapse, per encumbrance type.
//! * **Funds available** per budget and window, and a read-only hook for other modules (for
//!   example grants): the fund of a line is its attribute `fund` (`FUND_ATTRIBUTE`), and
//!   `consumption` / `pre_check` work on any key without defining a budget.
//!
//! Budgets and encumbrances are kept in company currency. Off unless configured
//! (`Config.encumbrance`); a company without it posts exactly as before.

use crate::engine::{account, check_scale, decimals, engine_message, fiscal, round_to, Draft};
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Line attribute (`Line.attrs`) that names the fund (or grant) of a line.
pub const FUND_ATTRIBUTE: &str = "fund";

// ---------------------------------------------------------------- configuration

/// Encumbrance accounting and budgetary control of the company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncumbranceConfig {
    /// Document type of budget and encumbrance documents (they carry no ledger lines).
    pub doc_type: String,
    /// Control of budgets that set none of their own.
    #[serde(default)]
    pub control: Control,
    #[serde(default)]
    pub budgets: BTreeMap<String, BudgetDef>,
    /// Count the open commitments of account-assigned purchase orders (obligations) and
    /// requisitions (pre-commitments) on their account and cost centre or order.
    #[serde(default)]
    pub purchasing: bool,
    /// What the year-end run does with open encumbrances, per type.
    #[serde(default)]
    pub year_end: YearEndRules,
}

/// Control level and tolerance of a budget.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    #[serde(default)]
    pub level: ControlLevel,
    /// Overrun allowed as a percentage of the budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_percent: Option<Decimal>,
    /// Overrun allowed as an amount (company currency). With both set the smaller applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_amount: Option<Decimal>,
}

/// What happens when consumption exceeds budget plus tolerance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlLevel {
    /// No check: consumption is tracked only.
    None,
    /// The posting passes; the overrun is recorded on the document and reported.
    Warning,
    /// The posting is refused.
    #[default]
    Absolute,
}

/// A budget: what it covers, how it is divided in time and how it is controlled.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetDef {
    #[serde(default)]
    pub description: String,
    pub key: BudgetKey,
    #[serde(default)]
    pub basis: Basis,
    /// Own control; none = the company's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<Control>,
}

/// The account (or range of accounts, compared as text) and the dimensions a budget covers;
/// a dimension left empty covers every value of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BudgetKey {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    /// project element or order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Fund or grant (`FUND_ATTRIBUTE` of the line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
}

fn dim_matches(want: &Option<String>, have: &Option<String>) -> bool {
    want.as_ref().is_none_or(|w| have.as_ref() == Some(w))
}

impl BudgetKey {
    pub fn matches(&self, p: &Point) -> bool {
        let to = self.account_to.as_deref().unwrap_or(&self.account);
        p.account.as_str() >= self.account.as_str()
            && p.account.as_str() <= to
            && dim_matches(&self.cost_center, &p.cost_center)
            && dim_matches(&self.project, &p.project)
            && dim_matches(&self.fund, &p.fund)
    }
}

/// Control period of a budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    /// One amount per fiscal year; every period of the year consumes it.
    #[default]
    Year,
    /// One amount per posting period (special periods count in the last period).
    Period,
}

/// Year-end treatment per encumbrance type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct YearEndRules {
    pub pre_commitment: YearEndAction,
    pub obligation: YearEndAction,
    pub manual: YearEndAction,
}

impl Default for YearEndRules {
    /// Obligations are carried forward (the order is still owed); requisitions and manual
    /// encumbrances lapse.
    fn default() -> Self {
        Self { pre_commitment: YearEndAction::Lapse, obligation: YearEndAction::CarryForward, manual: YearEndAction::Lapse }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum YearEndAction {
    /// The open amount is closed at year end.
    #[default]
    Lapse,
    /// The open amount moves into the first period of the next year.
    CarryForward,
    /// As `CarryForward`, and the budget equal to the amount moves with it.
    CarryForwardWithBudget,
}

/// Type of an encumbrance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EncKind {
    /// Requisition: funds reserved before ordering.
    PreCommitment,
    /// Purchase order or contract: funds owed.
    Obligation,
    /// Any other reservation of funds.
    #[default]
    Manual,
}

/// Why an encumbrance line changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncReason {
    #[default]
    Invoice,
    Receipt,
    /// Turned into another encumbrance (requisition into order).
    Conversion,
    Cancellation,
    Manual,
    /// Amount increased or decreased.
    Adjustment,
    /// Rest closed by a final relief.
    Closed,
    Lapse,
    CarryForward,
}

fn reason_invoice() -> EncReason {
    EncReason::Invoice
}

fn reason_cancellation() -> EncReason {
    EncReason::Cancellation
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncRequest {
    /// Original budget, revision or transfer.
    Budget(BudgetEntry),
    /// New encumbrance (optionally converting earlier ones).
    Encumber(Encumber),
    /// Increase or decrease open encumbrance lines.
    Adjust(Adjust),
    /// Relief without an actual posting (cancellation, manual relief).
    Relieve(Relieve),
    /// An actual posting that relieves encumbrance lines in the same document.
    Settle(Settle),
    /// Carry forward or lapse the open encumbrances of a year.
    YearEnd(YearEnd),
}

impl EncRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            EncRequest::Budget(_) => "Budget",
            EncRequest::Encumber(_) => "Encumbrance",
            EncRequest::Adjust(_) => "EncumbranceAdjustment",
            EncRequest::Relieve(_) => "EncumbranceRelief",
            EncRequest::Settle(s) => crate::engine::transaction_of(&s.request),
            EncRequest::YearEnd(_) => "EncumbranceYearEnd",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetKind {
    #[default]
    Original,
    Revision,
    /// Between budgets or periods: the lines sum to zero.
    Transfer,
    /// Budget moved with carried-forward encumbrances (year-end run only).
    CarryForward,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetEntry {
    pub date: Date,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub kind: BudgetKind,
    pub lines: Vec<BudgetLine>,
}

/// Amount of a budget for a fiscal year (`period` none) or one period of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetLine {
    pub budget: String,
    pub year: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<u32>,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Encumber {
    pub id: String,
    pub kind: EncKind,
    /// Budget date: the fiscal year and period the encumbrance consumes.
    pub date: Date,
    #[serde(default)]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub lines: Vec<EncLine>,
    /// Earlier encumbrance lines this one replaces (conversion), relieved in the same document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub relieve: Vec<ReliefLine>,
}

/// One line of an encumbrance (company currency, positive).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncLine {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Adjust {
    pub id: String,
    pub date: Date,
    #[serde(default)]
    pub text: String,
    pub lines: Vec<AdjustLine>,
}

/// Signed change of an open line (positive: more funds reserved).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdjustLine {
    pub line: u32,
    pub amount: Decimal,
}

/// Relief of one encumbrance line: `amount` (none: all that is open); `final_relief` closes
/// what is left after it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReliefLine {
    pub encumbrance: String,
    pub line: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    #[serde(default)]
    pub final_relief: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relieve {
    pub date: Date,
    #[serde(default)]
    pub text: String,
    /// Cancellation (default) or manual relief.
    #[serde(default = "reason_cancellation")]
    pub reason: EncReason,
    pub lines: Vec<ReliefLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settle {
    /// The actual posting (journal, invoice, receipt, ...); not a reversal.
    pub request: Box<Request>,
    /// Invoice (default), receipt or manual.
    #[serde(default = "reason_invoice")]
    pub reason: EncReason,
    pub relieve: Vec<ReliefLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct YearEnd {
    /// The fiscal year whose open encumbrances are treated.
    pub year: i32,
    /// Date in the next fiscal year: carried amounts land in its period.
    pub date: Date,
    #[serde(default)]
    pub text: String,
}

// ---------------------------------------------------------------- document record

/// Where a value lands: account and dimensions.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Point {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
}

fn nonempty(x: &Option<String>) -> Option<String> {
    x.as_ref().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// Point of a ledger line: its account, cost centre, project (project element, else order) and
/// fund (`FUND_ATTRIBUTE`).
pub fn point_of(l: &Line) -> Point {
    let co = l.controlling.as_ref();
    let project = co.and_then(|c| nonempty(&c.wbs).or_else(|| nonempty(&c.order)));
    Point { account: l.account.clone(), cost_center: nonempty(&l.cost_center), project, fund: nonempty(&l.attrs.get(FUND_ATTRIBUTE).cloned()) }
}

/// Budget and encumbrance facts of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncRecord {
    pub events: Vec<EncEvent>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncEvent {
    Budget {
        kind: BudgetKind,
        lines: Vec<BudgetLine>,
    },
    Open {
        id: String,
        kind: EncKind,
        lines: Vec<OpenLine>,
    },
    /// Change of an open line in the year and period given (relief negative).
    Delta {
        id: String,
        line: u32,
        year: i32,
        period: u32,
        amount: Decimal,
        reason: EncReason,
    },
    /// A warning-level budget passed with consumption above budget plus tolerance.
    Overrun {
        budget: String,
        year: i32,
        period: Option<u32>,
        limit: Decimal,
        consumed: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenLine {
    pub line: u32,
    pub point: Point,
    pub year: i32,
    pub period: u32,
    pub amount: Decimal,
}

/// Why a request of this module was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncRejection {
    Invalid(String),
    /// Consumption would exceed budget plus tolerance (absolute control).
    FundsInsufficient {
        budget: String,
        year: i32,
        period: Option<u32>,
        limit: Decimal,
        consumed: Decimal,
    },
}

fn invalid(text: String) -> Rejection {
    Rejection::Encumbrance(EncRejection::Invalid(text))
}

fn conf(cfg: &Config) -> R<&EncumbranceConfig> {
    cfg.encumbrance.as_deref().ok_or_else(|| invalid("encumbrance accounting is not configured".into()))
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn neg(v: Decimal) -> Decimal {
    let mut n = -v;
    if n.is_zero() {
        n.set_sign_positive(true);
    }
    n
}

// ---------------------------------------------------------------- state

/// One line of an encumbrance as it stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncLineState {
    pub point: Point,
    /// Fiscal year and period it consumes (moved by a carry-forward).
    pub year: i32,
    pub period: u32,
    /// Amount encumbered (with adjustments).
    pub amount: Decimal,
    pub open: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Encumbrance {
    pub kind: EncKind,
    pub date: Date,
    /// Creating document.
    pub document: String,
    pub lines: BTreeMap<u32, EncLineState>,
    /// Live documents that touched it, in order (the creating one first).
    pub documents: Vec<String>,
}

/// Budgets, encumbrances and the actual consumption index (re-derived from the documents).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EncState {
    /// Budget amount per budget, fiscal year and period (0: the whole year).
    pub budgets: BTreeMap<(String, i32, u32), Decimal>,
    pub encumbrances: BTreeMap<String, Encumbrance>,
    /// Actual postings (company currency, debit positive) per point, fiscal year and period.
    pub actual: BTreeMap<Point, BTreeMap<(i32, u32), Decimal>>,
}

impl EncState {
    pub fn budget(&self, id: &str, year: i32, period: u32) -> Decimal {
        self.budgets.get(&(id.to_string(), year, period)).copied().unwrap_or_default()
    }

    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        for l in d.lines.iter().filter(|l| !l.local.is_zero()) {
            let point = point_of(l);
            let per = self.actual.entry(point.clone()).or_default();
            let e = per.entry((d.fiscal_year, d.period)).or_default();
            *e += l.local;
            // A reversal in the same period leaves no trace.
            if e.is_zero() {
                per.remove(&(d.fiscal_year, d.period));
                if per.is_empty() {
                    self.actual.remove(&point);
                }
            }
        }
        if let Some(orig) = d.reverses.as_ref().and_then(|n| docs.get(n)) {
            if let Some(rec) = &orig.encumbrance {
                self.unapply(rec, &orig.number);
            }
        }
        if let Some(rec) = &d.encumbrance {
            self.apply_record(rec, &d.number, d.date);
        }
    }

    /// Budget amounts at zero are not kept, so a reversed entry leaves no trace.
    fn add_budget(&mut self, b: &BudgetLine, amount: Decimal) {
        let k = (b.budget.clone(), b.year, b.period.unwrap_or(0));
        let v = self.budgets.entry(k.clone()).or_default();
        *v += amount;
        if v.is_zero() {
            self.budgets.remove(&k);
        }
    }

    fn touch(&mut self, id: &str, number: &str) {
        if let Some(e) = self.encumbrances.get_mut(id) {
            if e.documents.last().map(String::as_str) != Some(number) {
                e.documents.push(number.to_string());
            }
        }
    }

    fn apply_record(&mut self, rec: &EncRecord, number: &str, date: Date) {
        for ev in &rec.events {
            match ev {
                EncEvent::Budget { lines, .. } => {
                    for b in lines {
                        self.add_budget(b, b.amount);
                    }
                }
                EncEvent::Open { id, kind, lines } => {
                    let lines = lines
                        .iter()
                        .map(|l| (l.line, EncLineState { point: l.point.clone(), year: l.year, period: l.period, amount: l.amount, open: l.amount }))
                        .collect();
                    self.encumbrances.insert(
                        id.clone(),
                        Encumbrance { kind: *kind, date, document: number.to_string(), lines, documents: vec![number.to_string()] },
                    );
                }
                EncEvent::Delta { id, line, year, period, amount, reason } => {
                    self.change(id, *line, *year, *period, *amount, *reason);
                    self.touch(id, number);
                }
                EncEvent::Overrun { .. } => {}
            }
        }
    }

    fn change(&mut self, id: &str, line: u32, year: i32, period: u32, amount: Decimal, reason: EncReason) {
        let Some(l) = self.encumbrances.get_mut(id).and_then(|e| e.lines.get_mut(&line)) else { return };
        l.open += amount;
        if reason == EncReason::Adjustment {
            l.amount += amount;
        }
        if reason == EncReason::CarryForward && amount > Decimal::ZERO {
            l.year = year;
            l.period = period;
        }
    }

    /// Undo a document's record (its reversal), last event first.
    fn unapply(&mut self, rec: &EncRecord, number: &str) {
        for ev in rec.events.iter().rev() {
            match ev {
                EncEvent::Budget { lines, .. } => {
                    for b in lines {
                        self.add_budget(b, neg(b.amount));
                    }
                }
                EncEvent::Open { id, .. } => {
                    self.encumbrances.remove(id);
                }
                EncEvent::Delta { id, line, year, period, amount, reason } => {
                    self.change(id, *line, *year, *period, neg(*amount), *reason);
                    if let Some(e) = self.encumbrances.get_mut(id) {
                        e.documents.retain(|n| n != number);
                    }
                }
                EncEvent::Overrun { .. } => {}
            }
        }
    }
}

/// A document that opened an encumbrance is reversed only while no later document touches
/// it; a year-end document only while it is the last to touch every encumbrance it moved.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    let Some(rec) = &orig.encumbrance else { return Ok(()) };
    for ev in &rec.events {
        let blocked = match ev {
            EncEvent::Open { id, .. } => st.encumbrance.encumbrances.get(id).is_some_and(|e| e.documents.iter().any(|n| n != &orig.number)),
            EncEvent::Delta { id, reason: EncReason::CarryForward | EncReason::Lapse, .. } => {
                st.encumbrance.encumbrances.get(id).is_some_and(|e| e.documents.last() != Some(&orig.number))
            }
            _ => false,
        };
        if blocked {
            return Err(Rejection::ReversalBlocked {
                document: orig.number.clone(),
                reason: "a later document relieved, changed or moved the encumbrance; reverse it first",
            });
        }
    }
    Ok(())
}

/// The state re-derived from the documents equals the kept state; no line is open below zero.
pub fn audit(_cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = EncState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d, &st.documents);
        }
    }
    if s != st.encumbrance {
        return Err("encumbrance state differs from the documents".into());
    }
    for (id, e) in &s.encumbrances {
        for (no, l) in &e.lines {
            if l.open < Decimal::ZERO {
                return Err(format!("encumbrance {id} line {no} is open below zero ({})", l.open));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- consumption and queries

/// Consumption of a budget window (company currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consumption {
    pub actual: Decimal,
    pub pre_commitments: Decimal,
    pub obligations: Decimal,
    pub manual: Decimal,
    /// Open requisitions counted from purchasing (`purchasing`).
    pub purchase_requisitions: Decimal,
    /// Open purchase-order lines counted from purchasing (`purchasing`).
    pub purchase_orders: Decimal,
}

impl Consumption {
    pub fn encumbered(&self) -> R<Decimal> {
        [self.pre_commitments, self.obligations, self.manual, self.purchase_requisitions, self.purchase_orders]
            .into_iter()
            .try_fold(Decimal::ZERO, add)
    }

    pub fn total(&self) -> R<Decimal> {
        add(self.actual, self.encumbered()?)
    }
}

/// Funds of a budget window.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundsAvailable {
    pub budget: String,
    pub year: i32,
    pub period: Option<u32>,
    pub amount: Decimal,
    pub tolerance: Decimal,
    pub consumption: Consumption,
    /// Budget less consumption (negative: overspent).
    pub available: Decimal,
}

/// Window (year, period; 0 = whole year) a value of year and period falls into.
fn window(cfg: &Config, basis: Basis, year: i32, period: u32) -> (i32, u32) {
    match basis {
        Basis::Year => (year, 0),
        Basis::Period => (year, period.min(crate::gl::fiscal::last_period(cfg, year))),
    }
}

/// Point of a purchasing commitment: account and cost centre, or account and order.
fn purchasing_point(obj: &crate::controlling::Obj, element: &str) -> Option<Point> {
    let mut p = Point { account: element.to_string(), ..Point::default() };
    match obj {
        crate::controlling::Obj::CostCenter(c) => p.cost_center = Some(c.clone()),
        crate::controlling::Obj::Order(o) | crate::controlling::Obj::Wbs(o) => p.project = Some(o.clone()),
        crate::controlling::Obj::Market(_) => return None,
    }
    Some(p)
}

fn consumption_in(cfg: &Config, st: &State, purchasing: bool, key: &BudgetKey, basis: Basis, w: (i32, u32)) -> R<Consumption> {
    let mut c = Consumption::default();
    for (_, per) in st.encumbrance.actual.iter().filter(|(p, _)| key.matches(p)) {
        for ((y, pp), v) in per {
            if window(cfg, basis, *y, *pp) == w {
                c.actual = add(c.actual, *v)?;
            }
        }
    }
    for e in st.encumbrance.encumbrances.values() {
        for l in e.lines.values().filter(|l| !l.open.is_zero() && key.matches(&l.point) && window(cfg, basis, l.year, l.period) == w) {
            let slot = match e.kind {
                EncKind::PreCommitment => &mut c.pre_commitments,
                EncKind::Obligation => &mut c.obligations,
                EncKind::Manual => &mut c.manual,
            };
            *slot = add(*slot, l.open)?;
        }
    }
    if purchasing {
        for (requisition, (obj, el, date, v)) in crate::controlling::order_commit::commitments_by_source(cfg, st) {
            let Some(p) = purchasing_point(&obj, &el) else { continue };
            let Ok((y, pp)) = fiscal(cfg, date) else { continue };
            if key.matches(&p) && window(cfg, basis, y, pp) == w {
                let slot = if requisition { &mut c.purchase_requisitions } else { &mut c.purchase_orders };
                *slot = add(*slot, v)?;
            }
        }
    }
    Ok(c)
}

fn tolerance(cfg: &Config, c: &Control, budget: Decimal) -> R<Decimal> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let pct = c
        .tolerance_percent
        .map(|p| {
            budget
                .max(Decimal::ZERO)
                .checked_mul(p)
                .and_then(|x| x.checked_div(Decimal::ONE_HUNDRED))
                .map(|x| round_to(x, dl))
                .ok_or(Rejection::Overflow)
        })
        .transpose()?;
    Ok(match (pct, c.tolerance_amount) {
        (Some(a), Some(b)) => a.min(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => Decimal::ZERO,
    })
}

fn budget_def<'a>(x: &'a EncumbranceConfig, id: &str) -> R<&'a BudgetDef> {
    x.budgets.get(id).ok_or_else(|| invalid(format!("unknown budget {id}")))
}

/// Period key of a budget line: 0 for a yearly budget, the period (1 to the last period of
/// the year) for a periodic one.
fn period_key(cfg: &Config, b: &BudgetDef, id: &str, year: i32, period: Option<u32>) -> R<u32> {
    match (b.basis, period) {
        (Basis::Year, None) => Ok(0),
        (Basis::Period, Some(p)) if (1..=crate::gl::fiscal::last_period(cfg, year)).contains(&p) => Ok(p),
        (Basis::Year, Some(_)) => Err(invalid(format!("budget {id} is kept per year: give no period"))),
        (Basis::Period, _) => Err(invalid(format!("budget {id} is kept per period: give a period of year {year}"))),
    }
}

/// Funds of a budget for a fiscal year (`period` none) or a period (periodic budgets).
pub fn funds_available(cfg: &Config, st: &State, budget: &str, year: i32, period: Option<u32>) -> R<FundsAvailable> {
    let x = conf(cfg)?;
    let b = budget_def(x, budget)?;
    let p = period_key(cfg, b, budget, year, period)?;
    let consumption = consumption_in(cfg, st, x.purchasing, &b.key, b.basis, (year, p))?;
    let amount = st.encumbrance.budget(budget, year, p);
    let tolerance = tolerance(cfg, b.control.as_ref().unwrap_or(&x.control), amount)?;
    let available = amount.checked_sub(consumption.total()?).ok_or(Rejection::Overflow)?;
    Ok(FundsAvailable { budget: budget.to_string(), year, period, amount, tolerance, consumption, available })
}

/// Hook for other modules (e.g. grants): consumption of any key in a fiscal year (`period`
/// none) or one period, without a budget defined for it.
pub fn consumption(cfg: &Config, st: &State, key: &BudgetKey, year: i32, period: Option<u32>) -> R<Consumption> {
    let purchasing = cfg.encumbrance.as_deref().is_some_and(|x| x.purchasing);
    match period {
        None => consumption_in(cfg, st, purchasing, key, Basis::Year, (year, 0)),
        Some(p) => consumption_in(cfg, st, purchasing, key, Basis::Period, window(cfg, Basis::Period, year, p)),
    }
}

/// Budgets whose key covers a point.
pub fn budgets_for(cfg: &Config, point: &Point) -> Vec<String> {
    cfg.encumbrance.as_deref().map(|x| x.budgets.iter().filter(|(_, b)| b.key.matches(point)).map(|(id, _)| id.clone()).collect()).unwrap_or_default()
}

/// One budget's answer to a pre-check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreCheck {
    pub budget: String,
    pub level: ControlLevel,
    /// Budget plus tolerance less consumption, before the amount.
    pub available: Decimal,
    /// The amount fits (or the budget is not controlled).
    pub passes: bool,
}

/// Hook: would an amount at a point and date pass every budget covering it? Nothing is posted.
pub fn pre_check(cfg: &Config, st: &State, point: &Point, date: Date, amount: Decimal) -> R<Vec<PreCheck>> {
    let x = conf(cfg)?;
    let (y, p) = fiscal(cfg, date)?;
    let mut out = Vec::new();
    for (id, b) in x.budgets.iter().filter(|(_, b)| b.key.matches(point)) {
        let control = b.control.as_ref().unwrap_or(&x.control);
        let w = window(cfg, b.basis, y, p);
        let budget = st.encumbrance.budget(id, w.0, w.1);
        let limit = add(budget, tolerance(cfg, control, budget)?)?;
        let available = limit.checked_sub(consumption_in(cfg, st, x.purchasing, &b.key, b.basis, w)?.total()?).ok_or(Rejection::Overflow)?;
        let passes = control.level == ControlLevel::None || amount <= available;
        out.push(PreCheck { budget: id.clone(), level: control.level, available, passes });
    }
    Ok(out)
}

// ---------------------------------------------------------------- funds check

/// Funds check of a draft (called by the engine for every document): see the module text.
pub(crate) fn funds_check(cfg: &Config, st: &State, d: &mut Draft, fy: i32, period: u32) -> R<()> {
    let Some(x) = cfg.encumbrance.as_deref() else { return Ok(()) };
    if d.reverses.is_some() || x.budgets.is_empty() || d.dims.as_deref().is_some_and(|m| m.not_leading) {
        return Ok(());
    }
    let mut moves: Vec<(Point, i32, u32, Decimal)> = Vec::new();
    for l in d.lines.iter().filter(|l| !l.local.is_zero()) {
        moves.push((point_of(l), fy, period, l.local));
    }
    let mut budget_moves: Vec<(String, i32, u32, Decimal)> = Vec::new();
    if let Some(rec) = &d.encumbrance {
        for ev in &rec.events {
            match ev {
                EncEvent::Open { lines, .. } => moves.extend(lines.iter().map(|l| (l.point.clone(), l.year, l.period, l.amount))),
                EncEvent::Delta { id, line, year, period, amount, reason } if *reason != EncReason::CarryForward => {
                    if let Some(l) = st.encumbrance.encumbrances.get(id).and_then(|e| e.lines.get(line)) {
                        moves.push((l.point.clone(), *year, *period, *amount));
                    }
                }
                EncEvent::Budget { kind, lines } if *kind != BudgetKind::CarryForward => {
                    budget_moves.extend(lines.iter().map(|b| (b.budget.clone(), b.year, b.period.unwrap_or(0), b.amount)));
                }
                _ => {}
            }
        }
    }
    if x.purchasing {
        for (obj, el, date, v) in crate::controlling::order_commit::doc_deltas(cfg, st, d)? {
            let Some(p) = purchasing_point(&obj, &el) else { continue };
            let (y, pp) = fiscal(cfg, date)?;
            moves.push((p, y, pp, v));
        }
    }
    if moves.is_empty() && budget_moves.is_empty() {
        return Ok(());
    }
    let mut overruns = Vec::new();
    for (id, b) in &x.budgets {
        let control = b.control.as_ref().unwrap_or(&x.control);
        if control.level == ControlLevel::None {
            continue;
        }
        // Per window: change of consumption and of the budget.
        let mut change: BTreeMap<(i32, u32), (Decimal, Decimal)> = BTreeMap::new();
        for (_, y, p, v) in moves.iter().filter(|m| b.key.matches(&m.0)) {
            let e = change.entry(window(cfg, b.basis, *y, *p)).or_default();
            e.0 = add(e.0, *v)?;
        }
        for (_, y, p, v) in budget_moves.iter().filter(|m| &m.0 == id) {
            let e = change.entry((*y, *p)).or_default();
            e.1 = add(e.1, *v)?;
        }
        for (w, (dc, db)) in change {
            // Only a document that lowers the funds available is checked.
            if dc.checked_sub(db).ok_or(Rejection::Overflow)? <= Decimal::ZERO {
                continue;
            }
            let consumed = add(consumption_in(cfg, st, x.purchasing, &b.key, b.basis, w)?.total()?, dc)?;
            let budget = add(st.encumbrance.budget(id, w.0, w.1), db)?;
            let limit = add(budget, tolerance(cfg, control, budget)?)?;
            if consumed <= limit {
                continue;
            }
            let period = (b.basis == Basis::Period).then_some(w.1);
            match control.level {
                ControlLevel::Absolute => {
                    return Err(Rejection::Encumbrance(EncRejection::FundsInsufficient { budget: id.clone(), year: w.0, period, limit, consumed }))
                }
                ControlLevel::Warning => {
                    let when = period.map(|p| format!("{}/{p}", w.0)).unwrap_or_else(|| w.0.to_string());
                    d.messages.push(engine_message("ENC1", format!("budget {id} {when}: consumption {consumed} exceeds {limit}")));
                    overruns.push(EncEvent::Overrun { budget: id.clone(), year: w.0, period, limit, consumed });
                }
                ControlLevel::None => {}
            }
        }
    }
    if !overruns.is_empty() {
        d.encumbrance.get_or_insert_with(EncRecord::default).events.extend(overruns);
    }
    Ok(())
}

// ---------------------------------------------------------------- posting

fn draft(cfg: &Config, x: &EncumbranceConfig, date: Date, text: String, reference: Option<String>, events: Vec<EncEvent>) -> Draft {
    Draft {
        doc_type: x.doc_type.clone(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        reference,
        encumbrance: Some(EncRecord { events }),
        ..Draft::default()
    }
}

fn text_or(t: &str, default: String) -> String {
    if t.trim().is_empty() {
        default
    } else {
        t.to_string()
    }
}

pub(crate) fn post(cfg: &Config, st: &State, r: &EncRequest, ctx: &Context) -> R<Draft> {
    let x = conf(cfg)?;
    match r {
        EncRequest::Budget(b) => budget(cfg, st, x, b),
        EncRequest::Encumber(e) => encumber(cfg, st, x, e),
        EncRequest::Adjust(a) => adjust(cfg, st, x, a),
        EncRequest::Relieve(v) => {
            if !matches!(v.reason, EncReason::Cancellation | EncReason::Manual | EncReason::Invoice | EncReason::Receipt) {
                return Err(invalid(format!("a relief takes the reason cancellation, manual, invoice or receipt, not {:?}", v.reason)));
            }
            let events = relief(cfg, st, &v.lines, v.reason)?;
            Ok(draft(cfg, x, v.date, text_or(&v.text, "Encumbrance relief".into()), None, events))
        }
        EncRequest::Settle(s) => settle(cfg, st, s, ctx),
        EncRequest::YearEnd(y) => year_end(cfg, st, x, y),
    }
}

/// The actual posting a settlement request carries (none for any other request).
pub fn settled(req: &Request) -> Option<&Request> {
    match req {
        Request::Encumbrance(e) => match e.as_ref() {
            EncRequest::Settle(s) => Some(s.request.as_ref()),
            _ => None,
        },
        _ => None,
    }
}

/// An actual posting with the relief of encumbrance lines in the same document.
pub(crate) fn settle(cfg: &Config, st: &State, s: &Settle, ctx: &Context) -> R<Draft> {
    conf(cfg)?;
    if matches!(s.request.as_ref(), Request::Reversal(_) | Request::Encumbrance(_) | Request::Ledger(_)) {
        return Err(invalid("a settlement wraps an actual posting, not a reversal, ledger posting or encumbrance request".into()));
    }
    if !matches!(s.reason, EncReason::Invoice | EncReason::Receipt | EncReason::Manual) {
        return Err(invalid(format!("a settlement relieves by invoice, receipt or manually, not {:?}", s.reason)));
    }
    if s.relieve.is_empty() {
        return Err(invalid("a settlement names the encumbrance lines it relieves".into()));
    }
    let mut d = crate::engine::build(cfg, st, &s.request, ctx)?;
    if d.reverses.is_some() {
        return Err(invalid("a reversal re-opens encumbrances by itself; it is not settled".into()));
    }
    let events = relief(cfg, st, &s.relieve, s.reason)?;
    d.encumbrance.get_or_insert_with(EncRecord::default).events.extend(events);
    Ok(d)
}

fn relief(cfg: &Config, st: &State, lines: &[ReliefLine], reason: EncReason) -> R<Vec<EncEvent>> {
    if lines.is_empty() {
        return Err(invalid("no encumbrance line to relieve".into()));
    }
    let mut used: BTreeMap<(String, u32), Decimal> = BTreeMap::new();
    let mut out = Vec::new();
    for r in lines {
        let e = st.encumbrance.encumbrances.get(&r.encumbrance).ok_or_else(|| invalid(format!("unknown encumbrance {}", r.encumbrance)))?;
        let l = e.lines.get(&r.line).ok_or_else(|| invalid(format!("encumbrance {} has no line {}", r.encumbrance, r.line)))?;
        let key = (r.encumbrance.clone(), r.line);
        let open = l.open.checked_sub(used.get(&key).copied().unwrap_or_default()).ok_or(Rejection::Overflow)?;
        let amount = match r.amount {
            Some(a) => {
                if a <= Decimal::ZERO {
                    return Err(Rejection::NotPositive("relief"));
                }
                check_scale(cfg, &cfg.local_currency, a)?;
                a
            }
            None => open,
        };
        if amount > open {
            return Err(invalid(format!("relief {amount} exceeds the open {open} of encumbrance {} line {}", r.encumbrance, r.line)));
        }
        let rest = if r.final_relief { open.checked_sub(amount).ok_or(Rejection::Overflow)? } else { Decimal::ZERO };
        if amount.is_zero() && rest.is_zero() {
            return Err(invalid(format!("nothing is open on encumbrance {} line {}", r.encumbrance, r.line)));
        }
        if !amount.is_zero() {
            out.push(EncEvent::Delta { id: r.encumbrance.clone(), line: r.line, year: l.year, period: l.period, amount: neg(amount), reason });
        }
        if !rest.is_zero() {
            out.push(EncEvent::Delta {
                id: r.encumbrance.clone(),
                line: r.line,
                year: l.year,
                period: l.period,
                amount: neg(rest),
                reason: EncReason::Closed,
            });
        }
        let u = used.entry(key).or_default();
        *u = add(add(*u, amount)?, rest)?;
    }
    Ok(out)
}

fn encumber(cfg: &Config, st: &State, x: &EncumbranceConfig, e: &Encumber) -> R<Draft> {
    if e.id.trim().is_empty() {
        return Err(invalid("an encumbrance needs an id".into()));
    }
    if st.encumbrance.encumbrances.contains_key(&e.id) {
        return Err(invalid(format!("encumbrance {} exists: adjust or relieve it", e.id)));
    }
    if e.lines.is_empty() {
        return Err(invalid(format!("encumbrance {} has no lines", e.id)));
    }
    let (year, period) = fiscal(cfg, e.date)?;
    let mut lines = Vec::new();
    for (i, l) in e.lines.iter().enumerate() {
        account(cfg, &l.account)?;
        if l.amount <= Decimal::ZERO {
            return Err(Rejection::NotPositive("encumbrance"));
        }
        check_scale(cfg, &cfg.local_currency, l.amount)?;
        let line = u32::try_from(i + 1).map_err(|_| Rejection::Overflow)?;
        let point =
            Point { account: l.account.clone(), cost_center: nonempty(&l.cost_center), project: nonempty(&l.project), fund: nonempty(&l.fund) };
        lines.push(OpenLine { line, point, year, period, amount: l.amount });
    }
    let mut events = vec![EncEvent::Open { id: e.id.clone(), kind: e.kind, lines }];
    if !e.relieve.is_empty() {
        if e.relieve.iter().any(|r| r.encumbrance == e.id) {
            return Err(invalid(format!("encumbrance {} cannot relieve itself", e.id)));
        }
        events.extend(relief(cfg, st, &e.relieve, EncReason::Conversion)?);
    }
    let text = text_or(&e.text, format!("Encumbrance {}", e.id));
    Ok(draft(cfg, x, e.date, text, e.reference.clone(), events))
}

fn adjust(cfg: &Config, st: &State, x: &EncumbranceConfig, a: &Adjust) -> R<Draft> {
    let e = st.encumbrance.encumbrances.get(&a.id).ok_or_else(|| invalid(format!("unknown encumbrance {}", a.id)))?;
    if a.lines.is_empty() {
        return Err(invalid(format!("adjustment of {} has no lines", a.id)));
    }
    let mut open: BTreeMap<u32, Decimal> = BTreeMap::new();
    let mut events = Vec::new();
    for c in &a.lines {
        let l = e.lines.get(&c.line).ok_or_else(|| invalid(format!("encumbrance {} has no line {}", a.id, c.line)))?;
        if c.amount.is_zero() {
            return Err(invalid(format!("adjustment of {} line {} is zero", a.id, c.line)));
        }
        check_scale(cfg, &cfg.local_currency, c.amount)?;
        let o = open.entry(c.line).or_insert(l.open);
        *o = add(*o, c.amount)?;
        if *o < Decimal::ZERO {
            return Err(invalid(format!("adjustment would leave encumbrance {} line {} open below zero", a.id, c.line)));
        }
        events.push(EncEvent::Delta {
            id: a.id.clone(),
            line: c.line,
            year: l.year,
            period: l.period,
            amount: c.amount,
            reason: EncReason::Adjustment,
        });
    }
    Ok(draft(cfg, x, a.date, text_or(&a.text, format!("Encumbrance {} adjusted", a.id)), None, events))
}

fn budget(cfg: &Config, st: &State, x: &EncumbranceConfig, b: &BudgetEntry) -> R<Draft> {
    if b.lines.is_empty() {
        return Err(invalid("a budget entry has no lines".into()));
    }
    let mut lines = Vec::new();
    let mut after: BTreeMap<(String, i32, u32), Decimal> = BTreeMap::new();
    let mut sum = Decimal::ZERO;
    for l in &b.lines {
        let def = budget_def(x, &l.budget)?;
        let p = period_key(cfg, def, &l.budget, l.year, l.period)?;
        if l.amount.is_zero() {
            return Err(invalid(format!("budget line for {} is zero", l.budget)));
        }
        check_scale(cfg, &cfg.local_currency, l.amount)?;
        match b.kind {
            BudgetKind::Original if l.amount < Decimal::ZERO => return Err(Rejection::NotPositive("original budget")),
            BudgetKind::CarryForward => return Err(invalid("budget is carried forward by the year-end run only".into())),
            _ => {}
        }
        sum = add(sum, l.amount)?;
        let key = (l.budget.clone(), l.year, p);
        let v = after.entry(key.clone()).or_insert_with(|| st.encumbrance.budgets.get(&key).copied().unwrap_or_default());
        *v = add(*v, l.amount)?;
        lines.push(BudgetLine { budget: l.budget.clone(), year: l.year, period: (p != 0).then_some(p), amount: l.amount });
    }
    if b.kind == BudgetKind::Transfer && (b.lines.len() < 2 || !sum.is_zero()) {
        return Err(invalid(format!("a transfer moves budget between at least two lines that sum to zero (sum {sum})")));
    }
    if let Some(((id, y, p), v)) = after.iter().find(|(_, v)| **v < Decimal::ZERO) {
        return Err(invalid(format!("budget {id} {y}/{p} would be negative ({v})")));
    }
    let text = text_or(&b.text, format!("Budget {:?}", b.kind));
    Ok(draft(cfg, x, b.date, text, None, vec![EncEvent::Budget { kind: b.kind, lines }]))
}

fn year_end(cfg: &Config, st: &State, x: &EncumbranceConfig, r: &YearEnd) -> R<Draft> {
    let (ny, np) = fiscal(cfg, r.date)?;
    if ny != r.year.checked_add(1).ok_or(Rejection::Overflow)? {
        return Err(invalid(format!("the year-end run of {} is dated in fiscal year {}", r.year, r.year.saturating_add(1))));
    }
    let mut events = Vec::new();
    let mut moved: BTreeMap<(String, i32, u32), Decimal> = BTreeMap::new();
    for (id, e) in &st.encumbrance.encumbrances {
        let action = match e.kind {
            EncKind::PreCommitment => x.year_end.pre_commitment,
            EncKind::Obligation => x.year_end.obligation,
            EncKind::Manual => x.year_end.manual,
        };
        for (no, l) in e.lines.iter().filter(|(_, l)| l.year <= r.year && l.open > Decimal::ZERO) {
            if action == YearEndAction::Lapse {
                events.push(EncEvent::Delta {
                    id: id.clone(),
                    line: *no,
                    year: l.year,
                    period: l.period,
                    amount: neg(l.open),
                    reason: EncReason::Lapse,
                });
                continue;
            }
            events.push(EncEvent::Delta {
                id: id.clone(),
                line: *no,
                year: l.year,
                period: l.period,
                amount: neg(l.open),
                reason: EncReason::CarryForward,
            });
            events.push(EncEvent::Delta { id: id.clone(), line: *no, year: ny, period: np, amount: l.open, reason: EncReason::CarryForward });
            if action == YearEndAction::CarryForwardWithBudget {
                for (bid, b) in x.budgets.iter().filter(|(_, b)| b.key.matches(&l.point)) {
                    let (oy, op) = window(cfg, b.basis, l.year, l.period);
                    let (ty, tp) = window(cfg, b.basis, ny, np);
                    for (k, v) in [((bid.clone(), oy, op), neg(l.open)), ((bid.clone(), ty, tp), l.open)] {
                        let m = moved.entry(k).or_default();
                        *m = add(*m, v)?;
                    }
                }
            }
        }
    }
    if events.is_empty() {
        return Err(invalid(format!("no encumbrance of fiscal year {} is open", r.year)));
    }
    let lines: Vec<BudgetLine> = moved
        .into_iter()
        .filter(|(_, v)| !v.is_zero())
        .map(|((budget, year, p), amount)| BudgetLine { budget, year, period: (p != 0).then_some(p), amount })
        .collect();
    if !lines.is_empty() {
        events.push(EncEvent::Budget { kind: BudgetKind::CarryForward, lines });
    }
    Ok(draft(cfg, x, r.date, text_or(&r.text, format!("Encumbrances of {} at year end", r.year)), None, events))
}
