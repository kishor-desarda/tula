//! Controlling and production postings (the assets and controlling spec part B, design in
//! the controlling design spec): cost types and cost objects on ledger lines, internal orders
//! and project elements with statuses and budget availability control, settlement, production
//! orders (issue, confirmation, overhead, receipt, work in process, variances, settlement),
//! the standard cost estimate, project result valuation on projects and the allocation cost module.
//!
//! The engine design is kept: every controlling request is a pure function of (configuration,
//! state, request) returning one document. Cost-object values are recorded on that document
//! (`Document.controlling`): entries derived from its own ledger lines (primary costs and revenues) and
//! cost-module entries (allocations) that never touch a ledger account. The controlling state
//! is re-derived from the documents by `check::audit`; a reversal applies its original's
//! record with the opposite sign.

pub mod accrual;
pub mod alloc;
pub mod imputed;
pub mod order_commit;
pub mod prelim;
pub mod production;
pub mod ra;
pub mod service_orders;
pub mod settle;
pub mod state;
pub mod target;
mod to_asset;
pub mod variance_split;

use crate::engine::{decimals, engine_message, fiscal, rt_for, to_group, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use alloc::{AllocKind, AllocReceiver, Allocate, Cycle, Segment, Tracing};
pub use prelim::PreliminaryRule;
pub use production::{
    Backflush, Confirmation, ConfirmedActivity, CostEstimate, CostItem, Estimate, EstimateAction, OrderReceipt, OverheadRun, ProductStructure,
    ProductionOrder, ProductionSettings, VarianceCategory, WipRun,
};
pub use ra::{Capitalisation, RaAccounts, RaCategory, RaMethod, RaReserve, RaRun, ResultsAnalysisKey};
pub use settle::Settle;
pub use state::{ControllingState, ObjStatus, Val};

pub(crate) type R<T> = Result<T, Rejection>;

pub(crate) fn err(e: ControllingRejection) -> Rejection {
    Rejection::Controlling(e)
}

pub(crate) fn yes() -> bool {
    true
}

pub(crate) fn hundred() -> Decimal {
    Decimal::ONE_HUNDRED
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(d: &Decimal) -> bool {
    d.is_zero()
}

/// A decimal without "negative zero" (it would not survive a storage round trip).
pub(crate) fn clean(v: Decimal) -> Decimal {
    let mut v = v;
    if v.is_zero() {
        v.set_sign_positive(true);
    }
    v
}

// ---------------------------------------------------------------- rejections

/// Why a controlling request or a posting with cost objects was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllingRejection {
    /// Unknown order, project element, cost centre, activity type, overhead sheet, ...
    Unknown {
        what: &'static str,
        id: String,
    },
    /// A ledger line on a primary cost type without a real cost object (B01).
    CostObjectRequired {
        line: u32,
        account: String,
    },
    /// More than one real cost object on one line (B10).
    MoreThanOneRealObject {
        line: u32,
    },
    /// Secondary (allocation-only) cost types are never posted by a ledger document (B02).
    SecondaryElementInLedger(String),
    /// A project element that is not an account-assignment element.
    NotAccountAssignment(String),
    /// The object's status does not allow the transaction (created, closed, locked).
    StatusForbids {
        object: Obj,
        status: &'static str,
    },
    /// Status change not allowed from the current status.
    StatusChange {
        object: Obj,
        from: &'static str,
        action: StatusAction,
    },
    /// Closing an object that still has a balance, work in process or project result valuation.
    BalanceNotZero(Obj),
    /// Budget availability control refused the posting (B11).
    BudgetExceeded {
        object: Obj,
        budget: Decimal,
        assigned: Decimal,
    },
    /// The controlling transaction is locked in the period (B54).
    PeriodLocked {
        fiscal_year: i32,
        period: u32,
        kind: ControllingKind,
    },
    NoSettlementRule(Obj),
    /// The settlement rule exceeds 100 % or, for a full settlement, does not reach it.
    RuleIncomplete(Obj),
    NothingToSettle(Obj),
    NothingToPost,
    /// A settlement in an earlier period than the last settlement of the object.
    SettlementSequence {
        object: Obj,
        last: (i32, u32),
    },
    /// A ledger receiver of a settlement must not be a cost type (settle to a cost object).
    ReceiverIsCostElement(String),
    ReceiverNotSupported(&'static str),
    /// Only the latest settlement / run of an object can be reversed.
    NotLatest(Obj),
    NoActivityPrice {
        cost_center: String,
        activity: String,
        fiscal_year: i32,
    },
    NoPrice(String),
    NoCostEstimate(String),
    NotStandardPrice(String),
    EstimateNotMarked(String),
    AlreadyReleased(String),
    OverDelivery {
        order: String,
        open: Decimal,
    },
    /// Production order not yet delivered or technically complete (settlement of variances).
    NotDelivered(String),
    NotConfigured(&'static str),
    AlreadyRun {
        cycle: String,
        fiscal_year: i32,
        period: u32,
    },
    NoTracingFactor(String),
    Invalid(&'static str),
}

// ---------------------------------------------------------------- cost objects

/// Cost objects of a ledger line besides the cost centre (`Line.cost_center`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingAssign {
    /// Internal order or production order (one number space).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    /// project element of a project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    /// Profitability characteristics (customer, product, region, ...): the profitability
    /// segment of the line (B53, account-based).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub market: BTreeMap<String, String>,
}

impl ControllingAssign {
    pub fn order(o: &str) -> Self {
        Self { order: Some(o.to_string()), ..Self::default() }
    }
    pub fn wbs(w: &str) -> Self {
        Self { wbs: Some(w.to_string()), ..Self::default() }
    }
    pub fn market(pairs: &[(&str, &str)]) -> Self {
        Self { market: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Self::default() }
    }
    pub fn is_empty(&self) -> bool {
        self.order.as_deref().is_none_or(str::is_empty) && self.wbs.as_deref().is_none_or(str::is_empty) && self.market.is_empty()
    }
}

/// A cost object.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Obj {
    CostCenter(String),
    /// Internal order or production order.
    Order(String),
    Wbs(String),
    /// Profitability segment.
    Market(BTreeMap<String, String>),
}

impl Obj {
    pub fn order(o: &str) -> Self {
        Obj::Order(o.to_string())
    }
    pub fn wbs(w: &str) -> Self {
        Obj::Wbs(w.to_string())
    }
    pub fn cc(c: &str) -> Self {
        Obj::CostCenter(c.to_string())
    }
}

/// An input resource of an order (for variance analysis).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Resource {
    Material(String),
    Activity { cost_center: String, activity: String },
}

// ---------------------------------------------------------------- configuration

/// Cost-element categories (B01-B04).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ElementCategory {
    /// Primary cost type (a P&L account that needs a cost object).
    #[default]
    Primary,
    Revenue,
    SalesDeduction,
    /// Primary element crediting the sender in a settlement to a ledger receiver.
    ExternalSettlement,
    /// Secondary: settlement to internal receivers.
    InternalSettlement,
    /// Secondary: overhead (overhead sheet).
    Overhead,
    /// Secondary: assessment.
    Assessment,
    /// Secondary: activity allocation and confirmation.
    ActivityAllocation,
    /// Secondary: project result valuation (internal values only).
    ResultsAnalysis,
    /// Calculated in cost accounting only: accruals by surcharge or target = actual (B24) and
    /// imputed costs such as imputed depreciation and interest (B25). Never a ledger account.
    Accrual,
}

impl ElementCategory {
    /// Allocation-only element: never a ledger account.
    pub fn secondary(self) -> bool {
        matches!(
            self,
            Self::InternalSettlement | Self::Overhead | Self::Assessment | Self::ActivityAllocation | Self::ResultsAnalysis | Self::Accrual
        )
    }
    pub fn revenue(self) -> bool {
        matches!(self, Self::Revenue | Self::SalesDeduction)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostElement {
    pub name: String,
    #[serde(default)]
    pub category: ElementCategory,
}

/// Minimal cost-centre data this module needs until the cost-centre master of the dims work
/// is merged: profit centre (allocations crossing profit centres, B50) and lock of secondary
/// costs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCenterLink {
    #[serde(default)]
    pub profit_center: Option<String>,
    #[serde(default)]
    pub segment: Option<String>,
    /// Secondary costs (allocations, activity allocation) locked as receiver.
    #[serde(default)]
    pub lock_secondary: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum OrderKind {
    /// Overhead order (collects cost of a measure; settled to cost centres).
    #[default]
    Overhead,
    /// Investment order (settled to CWIP / assets).
    Investment,
    /// Accrual order (accruals in cost accounting).
    Accrual,
    /// Order with revenues (settled to profitability).
    RevenueBearing,
    /// Maintenance / service order (B48).
    Maintenance,
}

/// Budget of an order or project element (B11).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    /// Annual budgets by fiscal year.
    #[serde(default)]
    pub annual: BTreeMap<i32, Decimal>,
    #[serde(default)]
    pub overall: Option<Decimal>,
    /// Budget settings (tolerances); none = no availability control.
    #[serde(default)]
    pub profile: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetAction {
    Warning,
    /// Warning plus a mail to the person responsible (here: a message with its own code).
    Mail,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetTolerance {
    /// Usage in percent of the budget above which the action applies.
    pub percent: Decimal,
    pub action: BudgetAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetProfile {
    pub tolerances: Vec<BudgetTolerance>,
    /// Cost types exempt from availability control.
    #[serde(default)]
    pub exempt: BTreeSet<String>,
    /// true: control against the annual budget of the posting year; false: overall.
    #[serde(default = "yes")]
    pub annual: bool,
}

/// Settlement receiver (B13-B16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Receiver {
    /// G/L account (not a cost type).
    Account(String),
    CostCenter(String),
    Order(String),
    Wbs(String),
    /// Fixed asset or CWIP asset.
    Asset(String),
    Material {
        material: String,
        plant: String,
    },
    /// Profitability segment.
    Market(BTreeMap<String, String>),
    /// Sales-order item: its profitability segment (AST-B16).
    SalesOrder {
        order: String,
        item: u32,
    },
    /// Network with header account assignment (its own cost object, AST-B67).
    Network(String),
    /// General cost object (`ControllingConfig.cost_objects`, AST-B68).
    CostObject(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettleShare {
    Percent(Decimal),
    Equivalence(Decimal),
    Amount(Decimal),
}

/// Settlement type of a distribution rule (B17).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleKind {
    /// Used in periodic and full settlement.
    #[default]
    Periodic,
    /// Used in full settlement only.
    Full,
    /// Used at the last period of the year and in full settlement.
    Annual,
    /// Used only by the preliminary settlement during the period (AST-B66).
    Preliminary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Distribution {
    pub receiver: Receiver,
    pub share: SettleShare,
    #[serde(default)]
    pub kind: RuleKind,
    /// Validity (fiscal year, period), both inclusive.
    #[serde(default)]
    pub from: Option<(i32, u32)>,
    #[serde(default)]
    pub to: Option<(i32, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettlementProfile {
    /// Secondary element (internal settlement) for cost-object receivers.
    pub internal_element: String,
    /// Account crediting the sender for ledger receivers (G/L, asset, material).
    pub external_account: String,
    /// Settle with the original cost types instead of the settlement elements.
    #[serde(default)]
    pub by_cost_element: bool,
    /// Settlement to an asset: cost types whose share is not taken into the named asset
    /// depreciation books (capitalised interest only in the book area, AST-B55).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub area_exclusions: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderMaster {
    pub description: String,
    #[serde(default)]
    pub kind: OrderKind,
    /// Statistical order: carries values in addition to a real object, never settled.
    #[serde(default)]
    pub statistical: bool,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub profit_center: Option<String>,
    #[serde(default)]
    pub budget: Budget,
    #[serde(default)]
    pub settlement: Vec<Distribution>,
    #[serde(default)]
    pub settlement_profile: Option<String>,
    #[serde(default)]
    pub costing_sheet: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WbsElement {
    pub description: String,
    #[serde(default)]
    pub parent: Option<String>,
    /// Account-assignment element: may carry costs.
    #[serde(default = "yes")]
    pub account_assignment: bool,
    /// Billing element: may carry revenues.
    #[serde(default)]
    pub billing: bool,
    #[serde(default)]
    pub profit_center: Option<String>,
    #[serde(default)]
    pub budget: Budget,
    #[serde(default)]
    pub settlement: Vec<Distribution>,
    #[serde(default)]
    pub settlement_profile: Option<String>,
    #[serde(default)]
    pub costing_sheet: Option<String>,
    /// Project-result-valuation key: this element is a project-result-valuation object for its subtree.
    #[serde(default)]
    pub results_analysis: Option<ResultsAnalysisKey>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityType {
    pub description: String,
    /// Secondary element (activity allocation) the allocation is posted with.
    pub element: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityPrice {
    pub cost_center: String,
    pub activity: String,
    pub fiscal_year: i32,
    /// Plan price per unit of activity, company currency.
    pub price: Decimal,
}

/// One overhead row of a overhead sheet (B23, B37).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverheadRow {
    /// Base: cost types whose values carry the surcharge.
    pub base: BTreeSet<String>,
    pub percent: Decimal,
    /// Cost centre credited.
    pub credit: String,
    /// Overhead (secondary) element.
    pub element: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostingSheet {
    pub rows: Vec<OverheadRow>,
}

/// Controlling transaction kinds (period lock, reversal rules).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ControllingKind {
    /// Ledger postings with cost objects (invoices, journals, goods movements).
    #[default]
    Primary,
    Status,
    Settlement,
    ProductionOrder,
    Movement,
    Confirmation,
    Overhead,
    Wip,
    CostEstimate,
    ResultsAnalysis,
    Assessment,
    Distribution,
    ActivityAllocation,
    Reposting,
    KeyFigure,
    ActivityPriceRevaluation,
    /// Accrual calculation in cost accounting (B24).
    Accrual,
    /// Imputed costs from the asset register (B25).
    Imputed,
}

/// Transactions locked in a period (B54).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodLock {
    pub fiscal_year: i32,
    pub period: u32,
    pub kinds: BTreeSet<ControllingKind>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingConfig {
    /// Document type of controlling documents.
    #[serde(default)]
    pub doc_type: String,
    /// Cost types by account / element id. Empty = controlling inactive.
    #[serde(default)]
    pub cost_elements: BTreeMap<String, CostElement>,
    /// P&L accounts deliberately without a cost type (B62).
    #[serde(default)]
    pub exempt_accounts: BTreeSet<String>,
    #[serde(default)]
    pub cost_centers: BTreeMap<String, CostCenterLink>,
    #[serde(default)]
    pub orders: BTreeMap<String, OrderMaster>,
    #[serde(default)]
    pub projects: BTreeMap<String, WbsElement>,
    #[serde(default)]
    pub budget_profiles: BTreeMap<String, BudgetProfile>,
    #[serde(default)]
    pub settlement_profiles: BTreeMap<String, SettlementProfile>,
    #[serde(default)]
    pub activity_types: BTreeMap<String, ActivityType>,
    #[serde(default)]
    pub activity_prices: Vec<ActivityPrice>,
    #[serde(default)]
    pub costing_sheets: BTreeMap<String, CostingSheet>,
    /// Bills of material and routings for the standard cost estimate.
    #[serde(default)]
    pub structures: Vec<ProductStructure>,
    #[serde(default)]
    pub production: Option<ProductionSettings>,
    #[serde(default)]
    pub period_locks: Vec<PeriodLock>,
    /// Allocation cycles (assessment, distribution) by name.
    #[serde(default)]
    pub cycles: BTreeMap<String, Cycle>,
    /// Reconciliation account per controlling transaction for flows that cross a profit
    /// centre or segment (B50); distribution and reposting keep the original account.
    #[serde(default)]
    pub reconciliation_accounts: BTreeMap<ControllingKind, String>,
    /// Derive the profitability segment (customer, product) of revenue lines without a real
    /// object, and of variance settlement lines (B53).
    #[serde(default)]
    pub market_derivation: bool,
    /// Production-order variances also split into lot-size and mixed-price variances (B40,
    /// build decision B-18). Default (absent): on, the reference behaviour (owner rule
    /// 2026-12-14); `Some(false)` keeps those amounts in input quantity and remaining.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variance_split: Option<bool>,
    /// Accrual rules of cost accounting by name (B24): percentage surcharge or target = actual.
    #[serde(default)]
    pub accruals: BTreeMap<String, accrual::AccrualRule>,
    /// Imputed depreciation and interest from a depreciation book of the asset register (B25);
    /// none = not calculated.
    #[serde(default)]
    pub imputed: Option<imputed::ImputedSettings>,
    /// Cost centre plans (fixed and variable plan costs, plan activity) for target costs and
    /// variances (B58). Read by reports only.
    #[serde(default)]
    pub plans: Vec<target::CostCenterPlan>,
    /// A cost-accounting flow between objects of different functional areas also reaches the
    /// ledger (B50), as one between profit centres does. Default off: only profit centre and
    /// segment are reconciled.
    #[serde(default)]
    pub reconcile_functional_area: bool,
    /// General cost objects by id (AST-B68): cost collectors outside orders and projects,
    /// posted to and settled like an order (`ControllingAssign.order` = the id). Ids are unique
    /// across orders and cost objects.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cost_objects: BTreeMap<String, OrderMaster>,
    /// Preliminary-settlement rules by order (AST-B66), for senders without rules of their
    /// own of kind `Preliminary` (production and process orders).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preliminary_rules: BTreeMap<String, prelim::PreliminaryRule>,
    /// Commitments of purchase-order lines and requisitions are dated by the order date (the
    /// requisition's release date), the earlier behaviour. Default off: by the delivery date,
    /// standard practice (AST-B12, PROJ-080); the commitment's fiscal year and the yearly
    /// budget check follow that date.
    #[serde(default, skip_serializing_if = "is_false")]
    pub commitment_by_order_date: bool,
}

impl ControllingConfig {
    pub fn active(&self) -> bool {
        !self.cost_elements.is_empty()
    }
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum StatusAction {
    Release,
    TechnicallyComplete,
    RevokeTechnicallyComplete,
    Close,
    RevokeClose,
    Lock,
    Unlock,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusChange {
    pub object: Obj,
    pub date: Date,
    pub action: StatusAction,
}

/// Statistical quantity value of an object in a period (B57).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyFigure {
    pub object: Obj,
    pub key: String,
    pub date: Date,
    pub value: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControllingRequest {
    Status(StatusChange),
    Settle(Settle),
    /// Preliminary settlement during the period (AST-B66).
    Preliminary(Settle),
    ProductionOrder(Box<production::ProductionOrderCreate>),
    Issue(production::ComponentMovement),
    Return(production::ComponentMovement),
    Confirm(Box<Confirmation>),
    Overhead(OverheadRun),
    Receipt(OrderReceipt),
    Wip(WipRun),
    CostEstimate(CostEstimate),
    ResultsAnalysis(RaRun),
    Allocate(Allocate),
    ActivityAllocation(alloc::ActivityAllocation),
    Reposting(alloc::Reposting),
    KeyFigure(KeyFigure),
    ActivityPriceRevaluation(alloc::PriceRevaluation),
    /// Accrual calculation of one rule for a period (B24).
    Accrual(accrual::AccrualRun),
    /// Imputed costs for a period (B25).
    Imputed(imputed::ImputedRun),
}

impl ControllingRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Status(_) => "ControllingStatus",
            Self::Settle(_) => "ControllingSettle",
            Self::Preliminary(_) => "ControllingPreliminarySettle",
            Self::ProductionOrder(_) => "ProductionOrder",
            Self::Issue(_) => "ProductionIssue",
            Self::Return(_) => "ProductionReturn",
            Self::Confirm(_) => "ProductionConfirmation",
            Self::Overhead(_) => "ControllingOverhead",
            Self::Receipt(_) => "ProductionReceipt",
            Self::Wip(_) => "ControllingWip",
            Self::CostEstimate(_) => "CostEstimate",
            Self::ResultsAnalysis(_) => "ResultsAnalysis",
            Self::Allocate(_) => "ControllingAllocate",
            Self::ActivityAllocation(_) => "ControllingActivityAllocation",
            Self::Reposting(_) => "ControllingReposting",
            Self::KeyFigure(_) => "ControllingKeyFigure",
            Self::ActivityPriceRevaluation(_) => "ControllingPriceRevaluation",
            Self::Accrual(_) => "ControllingAccrual",
            Self::Imputed(_) => "ControllingImputed",
        }
    }
}

// ---------------------------------------------------------------- records on documents

/// One value on a cost object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingEntry {
    pub object: Obj,
    /// Cost type (account for primary elements).
    pub element: String,
    pub local: Decimal,
    pub group: Decimal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub quantity: Decimal,
    /// Ledger line this entry comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// Statistical value (statistical order, revenue on a cost centre, balance-sheet line).
    #[serde(default, skip_serializing_if = "is_false")]
    pub statistical: bool,
    /// Credit of the sender of a settlement (not consumption of the budget).
    #[serde(default, skip_serializing_if = "is_false")]
    pub settled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<Obj>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<Resource>,
}

impl ControllingEntry {
    pub fn new(object: Obj, element: &str, local: Decimal, group: Decimal) -> Self {
        Self {
            object,
            element: element.to_string(),
            local,
            group,
            quantity: Decimal::ZERO,
            line: None,
            statistical: false,
            settled: false,
            partner: None,
            resource: None,
        }
    }
}

/// Controlling facts recorded on a document besides values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControllingEvent {
    Status {
        object: Obj,
        action: StatusAction,
    },
    Settled {
        object: Obj,
        full: bool,
        local: Decimal,
        group: Decimal,
    },
    ProductionOrder(Box<ProductionOrder>),
    Delivered {
        order: String,
        quantity: Decimal,
        local: Decimal,
        group: Decimal,
    },
    Confirmed {
        order: String,
        yield_quantity: Decimal,
        scrap: Decimal,
        final_confirmation: bool,
    },
    /// Work in process posted (delta) on a balance-sheet account.
    Wip {
        object: Obj,
        account: String,
        local: Decimal,
        group: Decimal,
    },
    Variance {
        order: String,
        category: VarianceCategory,
        local: Decimal,
    },
    Estimate(Box<Estimate>),
    /// Production order changed after creation (quantity and the plan re-costed for it).
    ProductionChanged(Box<ProductionOrder>),
    EstimateReleased {
        material: String,
        plant: String,
        fiscal_year: i32,
        period: u32,
        price: Decimal,
    },
    /// Project-result-valuation value posted (delta) on a balance-sheet account; `counter` is a second
    /// balance-sheet account posted with the opposite sign (down payments netted).
    Ra {
        object: Obj,
        category: RaCategory,
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        counter: Option<String>,
        local: Decimal,
        group: Decimal,
    },
    KeyFigure {
        object: Obj,
        key: String,
        fiscal_year: i32,
        period: u32,
        value: Decimal,
    },
    /// An allocation cycle ran for a period.
    CycleRun {
        cycle: String,
        fiscal_year: i32,
        period: u32,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllingRecord {
    pub kind: ControllingKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<ControllingEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<ControllingEvent>,
    /// A preliminary settlement, replaced by the next periodic or full settlement (AST-B66).
    #[serde(default, skip_serializing_if = "is_false")]
    pub preliminary: bool,
}

impl ControllingRecord {
    pub fn new(kind: ControllingKind) -> Self {
        Self { kind, entries: Vec::new(), events: Vec::new(), preliminary: false }
    }
}

// ---------------------------------------------------------------- lookups

/// Master of an order of the configuration or of a maintenance order created by a request
/// (plant maintenance keeps its orders' masters in its state).
pub(crate) fn order_master_any<'a>(cfg: &'a Config, st: &'a State, id: &str) -> R<&'a OrderMaster> {
    match cfg.controlling.orders.get(id).or_else(|| cfg.controlling.cost_objects.get(id)) {
        Some(m) => Ok(m),
        None => st.maint.orders.get(id).map(|o| &o.master).ok_or_else(|| err(ControllingRejection::Unknown { what: "order", id: id.to_string() })),
    }
}

pub(crate) fn wbs_master<'a>(cfg: &'a Config, id: &str) -> R<&'a WbsElement> {
    cfg.controlling.projects.get(id).ok_or_else(|| err(ControllingRejection::Unknown { what: "project element", id: id.to_string() }))
}

pub(crate) fn activity_price(cfg: &Config, cc: &str, act: &str, fy: i32) -> R<Decimal> {
    cfg.controlling
        .activity_prices
        .iter()
        .find(|p| p.cost_center == cc && p.activity == act && p.fiscal_year == fy)
        .map(|p| p.price)
        .ok_or_else(|| err(ControllingRejection::NoActivityPrice { cost_center: cc.to_string(), activity: act.to_string(), fiscal_year: fy }))
}

pub(crate) fn activity_type<'a>(cfg: &'a Config, act: &str) -> R<&'a ActivityType> {
    cfg.controlling.activity_types.get(act).ok_or_else(|| err(ControllingRejection::Unknown { what: "activity type", id: act.to_string() }))
}

pub(crate) fn costing_sheet<'a>(cfg: &'a Config, id: &str) -> R<&'a CostingSheet> {
    cfg.controlling.costing_sheets.get(id).ok_or_else(|| err(ControllingRejection::Unknown { what: "overhead sheet", id: id.to_string() }))
}

pub(crate) fn check_cost_center(cfg: &Config, cc: &str) -> R<()> {
    if !cfg.controlling.cost_centers.is_empty() && !cfg.controlling.cost_centers.contains_key(cc) {
        return Err(err(ControllingRejection::Unknown { what: "cost centre", id: cc.to_string() }));
    }
    Ok(())
}

/// Profit centre of a cost object (master data; production orders from their record).
pub(crate) fn profit_center_of(cfg: &Config, st: &State, o: &Obj) -> Option<String> {
    match o {
        Obj::CostCenter(c) => cfg.controlling.cost_centers.get(c).and_then(|x| x.profit_center.clone()),
        Obj::Order(id) => match st.controlling.production.get(id) {
            Some(p) => p.order.profit_center.clone(),
            None => order_master_any(cfg, st, id)
                .ok()
                .and_then(|m| m.profit_center.clone().or_else(|| m.cost_center.as_ref().and_then(|c| profit_center_of(cfg, st, &Obj::cc(c))))),
        },
        Obj::Wbs(w) => {
            let mut cur = Some(w.clone());
            while let Some(id) = cur {
                let m = cfg.controlling.projects.get(&id)?;
                if m.profit_center.is_some() {
                    return m.profit_center.clone();
                }
                cur = m.parent.clone();
            }
            None
        }
        Obj::Market(m) => m.get("profit_center").cloned(),
    }
}

/// The project element and every element below it.
pub(crate) fn subtree(cfg: &Config, root: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = [root.to_string()].into_iter().collect();
    loop {
        let more: Vec<String> = cfg
            .controlling
            .projects
            .iter()
            .filter(|(id, w)| !out.contains(*id) && w.parent.as_ref().is_some_and(|p| out.contains(p)))
            .map(|(id, _)| id.clone())
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// Ancestors of a project element (nearest first), the element itself excluded.
pub(crate) fn ancestors(cfg: &Config, w: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = cfg.controlling.projects.get(w).and_then(|m| m.parent.clone());
    while let Some(id) = cur {
        if out.contains(&id) {
            break;
        }
        cur = cfg.controlling.projects.get(&id).and_then(|m| m.parent.clone());
        out.push(id);
    }
    out
}

/// Company-currency amount translated to group currency at the date (document type's rate).
pub(crate) fn group_of(cfg: &Config, doc_type: &str, local: Decimal, date: Date) -> R<Decimal> {
    to_group(cfg, rt_for(cfg, doc_type), local, local, &cfg.local_currency, date)
}

pub(crate) fn doc_type(cfg: &Config) -> R<String> {
    if cfg.controlling.doc_type.is_empty() {
        return Err(err(ControllingRejection::NotConfigured("controlling document type")));
    }
    Ok(cfg.controlling.doc_type.clone())
}

/// An empty controlling draft in company currency.
pub(crate) fn draft(cfg: &Config, date: Date, text: String, rec: ControllingRecord) -> R<Draft> {
    Ok(Draft { doc_type: doc_type(cfg)?, date, currency: cfg.local_currency.clone(), text, controlling: Some(rec), ..Draft::default() })
}

/// A ledger line of a controlling document (company currency).
pub(crate) fn ledger_line(account: &str, local: Decimal, group: Decimal, assign: Option<ControllingAssign>) -> Line {
    let mut l = crate::engine::new_line(LineRole::Controlling, account.to_string());
    (l.doc, l.local, l.group) = (local, local, group);
    l.controlling = assign;
    l
}

// ---------------------------------------------------------------- engine entry points

pub(crate) fn post(cfg: &Config, st: &State, r: &ControllingRequest) -> R<Draft> {
    match r {
        ControllingRequest::Status(s) => status(cfg, st, s),
        ControllingRequest::Settle(s) => settle::settle(cfg, st, s),
        ControllingRequest::Preliminary(s) => prelim::settle(cfg, st, s),
        ControllingRequest::ProductionOrder(p) => production::create(cfg, st, p),
        ControllingRequest::Issue(m) => production::issue(cfg, st, m, false),
        ControllingRequest::Return(m) => production::issue(cfg, st, m, true),
        ControllingRequest::Confirm(c) => production::confirm(cfg, st, c),
        ControllingRequest::Overhead(o) => production::overhead(cfg, st, o),
        ControllingRequest::Receipt(r) => production::receipt(cfg, st, r),
        ControllingRequest::Wip(w) => production::wip(cfg, st, w),
        ControllingRequest::CostEstimate(e) => production::cost_estimate(cfg, st, e),
        ControllingRequest::ResultsAnalysis(r) => ra::run(cfg, st, r),
        ControllingRequest::Allocate(a) => alloc::allocate(cfg, st, a),
        ControllingRequest::ActivityAllocation(a) => alloc::activity_allocation(cfg, st, a),
        ControllingRequest::Reposting(a) => alloc::reposting(cfg, st, a),
        ControllingRequest::KeyFigure(k) => key_figure(cfg, st, k),
        ControllingRequest::ActivityPriceRevaluation(a) => alloc::revalue(cfg, st, a),
        ControllingRequest::Accrual(a) => accrual::run(cfg, st, a),
        ControllingRequest::Imputed(a) => imputed::run(cfg, st, a),
    }
}

fn status_name(s: ObjStatus) -> &'static str {
    if s.locked {
        return "locked";
    }
    match s.status {
        Status::Created => "created",
        Status::Released => "released",
        Status::TechnicallyComplete => "technically complete",
        Status::Closed => "closed",
    }
}

/// System status of an order, project element or production order (B09, B60).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Status {
    #[default]
    Created,
    Released,
    TechnicallyComplete,
    Closed,
}

fn known_object(cfg: &Config, st: &State, o: &Obj) -> R<()> {
    match o {
        Obj::Order(id) if st.controlling.production.contains_key(id) => Ok(()),
        Obj::Order(id) => order_master_any(cfg, st, id).map(|_| ()),
        Obj::Wbs(id) => wbs_master(cfg, id).map(|_| ()),
        Obj::CostCenter(_) | Obj::Market(_) => Err(err(ControllingRejection::Invalid("status is kept for orders and project elements"))),
    }
}

/// Status change of an order or project element (passed down to the project elements below).
fn status(cfg: &Config, st: &State, s: &StatusChange) -> R<Draft> {
    known_object(cfg, st, &s.object)?;
    let objects: Vec<Obj> = match &s.object {
        Obj::Wbs(w) => subtree(cfg, w).into_iter().map(Obj::Wbs).collect(),
        o => vec![o.clone()],
    };
    let mut rec = ControllingRecord::new(ControllingKind::Status);
    for o in objects {
        let cur = st.controlling.status_of(&o);
        use StatusAction::*;
        let ok = match s.action {
            Release => cur.status == Status::Created,
            TechnicallyComplete => cur.status == Status::Released,
            RevokeTechnicallyComplete => cur.status == Status::TechnicallyComplete,
            Close => matches!(cur.status, Status::Released | Status::TechnicallyComplete),
            RevokeClose => cur.status == Status::Closed,
            Lock => !cur.locked,
            Unlock => cur.locked,
        };
        // Passing a release down skips elements already released.
        if !ok {
            if o != s.object && matches!(s.action, Release | TechnicallyComplete) {
                continue;
            }
            return Err(err(ControllingRejection::StatusChange { object: o, from: status_name(cur), action: s.action }));
        }
        if s.action == Close {
            // A closed object must be fully settled: no balance, no work in process, no
            // project-result-valuation values left (B60).
            let bal = st.controlling.balance(&o, None);
            if !bal.local.is_zero() || !bal.group.is_zero() || st.controlling.open_wip(&o) {
                return Err(err(ControllingRejection::BalanceNotZero(o)));
            }
        }
        rec.events.push(ControllingEvent::Status { object: o, action: s.action });
    }
    let mut d = draft(cfg, s.date, format!("Status {:?} {:?}", s.action, s.object), rec)?;
    // Releasing a production order creates the requisitions of its external operations and
    // non-stock items, however it is released (PLN-083).
    if let (StatusAction::Release, Obj::Order(o)) = (s.action, &s.object) {
        crate::planning::order::release_requisitions(cfg, st, o, s.date, &mut d)?;
    }
    Ok(d)
}

fn key_figure(cfg: &Config, st: &State, k: &KeyFigure) -> R<Draft> {
    match &k.object {
        Obj::CostCenter(c) => check_cost_center(cfg, c)?,
        o => known_object(cfg, st, o)?,
    }
    let (fy, period) = fiscal(cfg, k.date)?;
    if k.value.abs() > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let mut rec = ControllingRecord::new(ControllingKind::KeyFigure);
    let old = st.controlling.key_figures.get(&(k.object.clone(), k.key.clone(), fy, period)).copied().unwrap_or_default();
    let change = k.value.checked_sub(old).ok_or(Rejection::Overflow)?;
    // The record holds the change, so a reversal restores the earlier value.
    rec.events.push(ControllingEvent::KeyFigure { object: k.object.clone(), key: k.key.clone(), fiscal_year: fy, period, value: clean(change) });
    draft(cfg, k.date, format!("Key figure {} {:?}", k.key, k.object), rec)
}

// ---------------------------------------------------------------- final checks of every document

/// Called by `finish` after substitutions, before numbering: derive the controlling entries
/// of the ledger lines, check cost types and real objects (B01-B03, B10), object statuses
/// (B09, B60), period locks (B54) and budget availability (B11).
pub(crate) fn finalise(cfg: &Config, st: &State, d: &mut Draft, fy: i32, period: u32) -> R<()> {
    if !cfg.controlling.active() && d.controlling.is_none() {
        return Ok(());
    }
    // Distribution and reposting crossing a profit centre repeat the record's entries on the
    // original account: those lines are not derived again.
    let carry = d.controlling.as_ref().is_none_or(|r| lines_carry_entries(r.kind));
    if d.reverses.is_none() && cfg.controlling.active() && carry {
        service_orders::derive(cfg, d);
        derive_market(cfg, d);
        let mut derived = Vec::new();
        for l in &d.lines {
            derived.extend(line_entries(cfg, st, l)?);
        }
        if let Some(rec) = &d.controlling {
            if rec.kind == ControllingKind::Settlement {
                // The sender's credit by a ledger settlement line is not budget consumption.
                let senders: BTreeSet<&Obj> =
                    rec.events.iter().filter_map(|e| if let ControllingEvent::Settled { object, .. } = e { Some(object) } else { None }).collect();
                for e in &mut derived {
                    if senders.contains(&e.object) {
                        e.settled = true;
                    }
                }
            }
        }
        if !derived.is_empty() {
            let rec = d.controlling.get_or_insert_with(|| ControllingRecord::new(ControllingKind::Primary));
            let mut all = derived;
            all.append(&mut rec.entries);
            rec.entries = all;
        }
        if let Some(rec) = &mut d.controlling {
            for e in &mut rec.entries {
                e.local = clean(e.local);
                e.group = clean(e.group);
                e.quantity = clean(e.quantity);
            }
        }
    }
    if let Some(rec) = &d.controlling {
        within_limit(rec)?;
    }
    // What the document does in controlling: its own record, or (reversal) its original's.
    let orig = d.reverses.as_ref().and_then(|n| st.documents.get(n)).and_then(|o| o.controlling.as_deref());
    let Some(rec) = d.controlling.as_ref().or(orig) else { return Ok(()) };
    for lock in &cfg.controlling.period_locks {
        if lock.fiscal_year == fy && lock.period == period && lock.kinds.contains(&rec.kind) {
            return Err(err(ControllingRejection::PeriodLocked { fiscal_year: fy, period, kind: rec.kind }));
        }
    }
    let objects: BTreeSet<&Obj> = rec.entries.iter().map(|e| &e.object).filter(|o| matches!(o, Obj::Order(_) | Obj::Wbs(_))).collect();
    for o in objects {
        let s = st.controlling.status_of(o);
        let bad = if s.locked {
            Some("locked")
        } else {
            match s.status {
                Status::Created => Some("created (not released)"),
                Status::Closed => Some("closed"),
                Status::Released | Status::TechnicallyComplete => None,
            }
        };
        if let Some(status) = bad {
            return Err(err(ControllingRejection::StatusForbids { object: o.clone(), status }));
        }
    }
    // Budget availability control (B11, with commitments B12) runs after this, in
    // `order_commit::availability`, for every document.
    if d.reverses.is_none() {
        let rec = rec.clone();
        crate::programme::check(cfg, st, d, &rec, fy)?;
    }
    Ok(())
}

/// Every amount and quantity of a controlling record within the amount limit of a ledger line
/// (twice the limit for a key-figure change, the difference of two values within it). Cost-only
/// documents have no ledger lines, so this is their only limit; it keeps the controlling state
/// far below the decimal limit.
fn within_limit(rec: &ControllingRecord) -> R<()> {
    let max = crate::engine::MAX_AMOUNT;
    let over = |v: &[Decimal]| v.iter().any(|x| x.abs() > max);
    for e in &rec.entries {
        if over(&[e.local, e.group, e.quantity]) {
            return Err(Rejection::Overflow);
        }
    }
    for ev in &rec.events {
        let bad = match ev {
            ControllingEvent::Settled { local, group, .. }
            | ControllingEvent::Wip { local, group, .. }
            | ControllingEvent::Ra { local, group, .. } => over(&[*local, *group]),
            ControllingEvent::Delivered { quantity, local, group, .. } => over(&[*quantity, *local, *group]),
            ControllingEvent::Confirmed { yield_quantity, scrap, .. } => over(&[*yield_quantity, *scrap]),
            ControllingEvent::Variance { local, .. } => over(&[*local]),
            ControllingEvent::KeyFigure { value, .. } => value.abs() > max.saturating_add(max),
            ControllingEvent::Status { .. }
            | ControllingEvent::ProductionOrder(_)
            | ControllingEvent::Estimate(_)
            | ControllingEvent::ProductionChanged(_)
            | ControllingEvent::EstimateReleased { .. }
            | ControllingEvent::CycleRun { .. } => false,
        };
        if bad {
            return Err(Rejection::Overflow);
        }
    }
    Ok(())
}

/// Whether the ledger lines of a document with this record are cost-object values of their
/// own (not for distribution and reposting, whose lines repeat the record by profit centre).
fn lines_carry_entries(kind: ControllingKind) -> bool {
    !matches!(kind, ControllingKind::Distribution | ControllingKind::Reposting)
}

/// Profitability segment of revenue lines without a real object: customer of the document and
/// product of the line (B53, account-based).
fn derive_market(cfg: &Config, d: &mut Draft) {
    if !cfg.controlling.market_derivation {
        return;
    }
    let customer =
        d.lines.iter().find(|l| cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer)).and_then(|l| l.partner.clone());
    for l in &mut d.lines {
        let Some(el) = cfg.controlling.cost_elements.get(&l.account) else { continue };
        if !el.category.revenue() {
            continue;
        }
        let assign = l.controlling.get_or_insert_with(ControllingAssign::default);
        if assign.order.is_some() || assign.wbs.is_some() || !assign.market.is_empty() {
            continue;
        }
        if let Some(c) = &customer {
            assign.market.insert("customer".to_string(), c.clone());
        }
        if let Some(m) = &l.material {
            assign.market.insert("product".to_string(), m.clone());
        }
        if assign.is_empty() {
            l.controlling = None;
        }
    }
}

fn filled(x: &Option<String>) -> Option<&str> {
    x.as_deref().filter(|v| !v.trim().is_empty())
}

/// Controlling entries of one ledger line (empty when its account is no cost type and it
/// carries no cost object).
pub(crate) fn line_entries(cfg: &Config, st: &State, l: &Line) -> R<Vec<ControllingEntry>> {
    let assign = l.controlling.clone().unwrap_or_default();
    let order = filled(&assign.order);
    let wbs = filled(&assign.wbs);
    let cc = filled(&l.cost_center);
    let element = cfg.controlling.cost_elements.get(&l.account);
    let mut out = Vec::new();
    let entry = |object: Obj, statistical: bool| {
        let mut e = ControllingEntry::new(object, &l.account, l.local, l.group);
        e.line = Some(l.no);
        e.statistical = statistical;
        if let Some(q) = l.quantity {
            e.quantity = if l.local < Decimal::ZERO { -q.abs() } else { q.abs() };
        }
        e.resource = l.material.clone().map(Resource::Material);
        e
    };
    let Some(el) = element else {
        // Balance-sheet (or exempt) line with a cost object: statistical value only (B04).
        if let Some(o) = order {
            known_object(cfg, st, &Obj::order(o))?;
            out.push(entry(Obj::order(o), true));
        }
        if let Some(w) = wbs {
            wbs_master(cfg, w)?;
            out.push(entry(Obj::wbs(w), true));
        }
        return Ok(out);
    };
    if el.category.secondary() {
        return Err(err(ControllingRejection::SecondaryElementInLedger(l.account.clone())));
    }
    let mut real: Vec<Obj> = Vec::new();
    let mut stat: Vec<Obj> = Vec::new();
    if let Some(o) = order {
        let statistical = !st.controlling.production.contains_key(o) && order_master_any(cfg, st, o)?.statistical;
        if statistical {
            stat.push(Obj::order(o));
        } else {
            real.push(Obj::order(o));
        }
    }
    if let Some(w) = wbs {
        let m = wbs_master(cfg, w)?;
        if !(m.account_assignment || (el.category.revenue() && m.billing)) {
            return Err(err(ControllingRejection::NotAccountAssignment(w.to_string())));
        }
        // A statistical project element (project system, PROJ-007) records values statistically.
        if crate::projects::master::is_statistical(cfg, w) {
            stat.push(Obj::wbs(w));
        } else {
            real.push(Obj::wbs(w));
        }
    }
    if let Some(c) = cc {
        // Revenue on a cost centre is statistical only (B03); a cost centre beside a real
        // order or project element is a second real object.
        if el.category.revenue() {
            stat.push(Obj::cc(c));
        } else {
            real.push(Obj::cc(c));
        }
    }
    if !assign.market.is_empty() {
        real.push(Obj::Market(assign.market.clone()));
    }
    match real.len() {
        0 if el.category == ElementCategory::Primary || el.category == ElementCategory::ExternalSettlement => {
            return Err(err(ControllingRejection::CostObjectRequired { line: l.no, account: l.account.clone() }));
        }
        0 | 1 => {}
        _ => return Err(err(ControllingRejection::MoreThanOneRealObject { line: l.no })),
    }
    out.extend(real.into_iter().map(|o| entry(o, false)));
    out.extend(stat.into_iter().map(|o| entry(o, true)));
    Ok(out)
}

/// Budget assigned to an object for availability control.
fn budget_of<'a>(cfg: &'a Config, st: &'a State, o: &Obj) -> Option<&'a Budget> {
    match o {
        Obj::Order(id) => order_master_any(cfg, st, id).ok().map(|m| &m.budget),
        Obj::Wbs(id) => cfg.controlling.projects.get(id).map(|m| &m.budget),
        _ => None,
    }
}

/// Reversal rules of controlling documents: statuses and released estimates are changed by a
/// new document, settlements and periodic runs are reversed latest first.
pub(crate) fn reversal_allowed(st: &State, d: &Document) -> R<()> {
    let Some(rec) = d.controlling.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    match rec.kind {
        ControllingKind::Status => return blocked("a status is changed by a new status change"),
        ControllingKind::ProductionOrder => return blocked("a production order is closed, not reversed"),
        ControllingKind::CostEstimate if rec.events.iter().any(|e| matches!(e, ControllingEvent::EstimateReleased { .. })) => {
            return blocked("a released standard price is changed by a new price change");
        }
        _ => {}
    }
    for e in &rec.events {
        let object = match e {
            ControllingEvent::Settled { object, .. } | ControllingEvent::Wip { object, .. } | ControllingEvent::Ra { object, .. } => object,
            _ => continue,
        };
        if st.controlling.last_run(object).is_some_and(|n| n != d.number) {
            return Err(err(ControllingRejection::NotLatest(object.clone())));
        }
    }
    Ok(())
}

/// Accounts of the chart that are P&L accounts without a cost type and not exempt (B62).
pub fn check_config(cfg: &Config) -> Vec<String> {
    if !cfg.controlling.active() {
        return Vec::new();
    }
    cfg.accounts
        .iter()
        .filter(|(n, a)| a.pl_type.is_some() && !cfg.controlling.cost_elements.contains_key(*n) && !cfg.controlling.exempt_accounts.contains(*n))
        .map(|(n, _)| n.clone())
        .collect()
}

/// Re-derive the controlling state from the documents and check the ledger against it.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = ControllingState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        // Entries from ledger lines must agree with the lines.
        if let Some(rec) = d.controlling.as_deref() {
            for e in rec.entries.iter().filter(|e| e.line.is_some()) {
                let l = d.lines.iter().find(|l| Some(l.no) == e.line).ok_or_else(|| format!("document {n}: entry for a missing line"))?;
                if l.account != e.element || l.local != e.local || l.group != e.group {
                    return Err(format!("document {n}: controlling entry differs from line {}", l.no));
                }
            }
        }
        if d.reverses.is_none() && cfg.controlling.active() && d.controlling.as_deref().is_none_or(|r| lines_carry_entries(r.kind)) {
            let derived = d.controlling.as_deref().map_or(0, |r| r.entries.iter().filter(|e| e.line.is_some() && !e.statistical).count());
            let need = d
                .lines
                .iter()
                .filter(|l| cfg.controlling.cost_elements.get(&l.account).is_some_and(|e| e.category == ElementCategory::Primary))
                .count();
            if derived < need {
                return Err(format!("document {n}: primary cost lines without controlling entries"));
            }
        }
        s.apply(d, &st.documents);
    }
    if s != st.controlling {
        return Err("controlling state differs from the documents".into());
    }
    // Work in process and project-result-valuation accounts hold exactly what the runs recorded.
    for (acc, v) in s.ledger_accounts() {
        let b = st.balance(&acc);
        if b.local != v.local || b.group != v.group {
            return Err(format!("account {acc}: ledger {} but controlling records {}", b.local, v.local));
        }
    }
    Ok(())
}

/// Order / WBS balance report: values by cost type up to a fiscal year and period.
pub fn values(st: &State, o: &Obj, upto: Option<(i32, u32)>) -> BTreeMap<String, Val> {
    st.controlling.by_element(o, upto)
}

/// Account-based profitability report: ledger values by one characteristic (B53).
pub fn market_report(st: &State, characteristic: &str) -> BTreeMap<String, Decimal> {
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for ((o, _, _, _), v) in &st.controlling.values {
        if let Obj::Market(m) = o {
            if let Some(k) = m.get(characteristic) {
                *out.entry(k.clone()).or_default() += v.local;
            }
        }
    }
    out
}

pub(crate) fn dl(cfg: &Config) -> R<u32> {
    decimals(cfg, &cfg.local_currency)
}
