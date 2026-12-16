//! Project system (the project system spec): project definitions over the controlling WBS hierarchy,
//! user statuses and the status rules that gate postings, budget documents with distribution
//! and availability control over the hierarchy, commitments (purchase requisitions and
//! account-assigned purchase-order lines), networks with activity confirmations and billing
//! milestones, sales items on billing elements, borrowing-cost capitalisation (Ind AS 23),
//! resource-related billing and project reports.
//!
//! Built on the controlling framework (`crate::controlling`): project elements, their statuses, cost values,
//! settlement and project result valuation live there. This module adds only project behaviour. Every
//! request is a pure function of (configuration, state, request) returning one document whose
//! `projects` record is the only source of the project state (`ProjectsState`), re-derived by `audit`.

pub mod actproc;
pub mod advance;
pub mod assembly;
pub mod avccur;
pub mod bplan;
pub mod budget;
pub mod closing;
pub mod commit;
pub mod convert;
pub mod disclose;
pub mod funds;
pub mod grouping;
pub mod interest;
pub mod invest;
pub mod jv;
pub mod master;
pub mod network;
pub mod overhead;
pub mod periodend;
pub mod pinterest;
pub mod plan;
pub mod planra;
pub mod planrun;
pub mod progress;
pub mod pstock;
pub mod ra;
pub mod ratransfer;
pub mod report;
pub mod rrb;
pub mod rulegen;
pub mod settle;
pub mod state;
pub mod structure;
pub mod timesheet;
pub mod unitcost;
pub mod xco;
pub mod xsettle;

use crate::controlling::{self, ControllingKind, ControllingRecord, Obj, Status, StatusAction};
use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use actproc::{ActivityRequisition, ComponentIssue, ComponentReservation, ServiceEntry};
pub use advance::VendorDownPayment;
pub use avccur::{BudgetCurrency, BudgetInCurrency};
pub use budget::{Activation, AvailabilityProfile, BudgetDoc, BudgetKind, BudgetLine, Tolerance, ToleranceGroup};
pub use closing::ReturnUnused;
pub use commit::Requisition;
pub use convert::OrderFromRequisition;
pub use funds::{CommitmentCarryForward, ProgrammePosition, Reservation, ReservationKind};
pub use grouping::GroupingDistribution;
pub use interest::{BorrowingCost, BorrowingRun, SpecificLoan};
pub use invest::{CwipCapitalisation, CwipDownPayment, InvestmentProfile};
pub use jv::{JointVenture, JvBilling, VenturePartner};
pub use master::{ElementData, Flag, FlagChange, LockKind};
pub use network::{Activity, ActivityConfirmation, ActivityKind, MilestoneReached, Network, NetworkMilestone};
pub use network::{NetworkAction, NetworkStatus, NetworkStatusChange};
pub use overhead::{OverheadOptions, ProjectOverhead};
pub use pinterest::{InterestDate, InterestDelta, InterestProfile, InterestRun};
pub use plan::{PlanDoc, PlanLine};
pub use planrun::{BillingPlanDate, PlanRun, PlanRunKind, WbsBillingPlan};
pub use progress::ActivityProgress;
pub use pstock::{ProjectStockAction, ProjectStockMovement, ProjectStockSettings};
pub use ra::{ContractPriceChange, CostToComplete, LossRealisation, ProfitRealisation, ProgressEntry, ProjectRaMethod, RaBasis, RaOptions};
pub use ratransfer::{RaTransfer, RaTransferRule};
pub use rrb::{CancelResourceBilling, ResourceBilling, RrbProfile, RrbRule};
pub use rulegen::SegmentStrategy;
pub use settle::{ProjectSettlement, SourceRule};
pub use state::ProjectsState;
pub use structure::{AuthArea, MasterChange, MasterField, Profiles, ProjectData};
pub use timesheet::{TimeSheet, TransferPrice};
pub use unitcost::{UnitCostItem, UnitCosting};
pub use xsettle::CrossCompanySettlement;

pub(crate) type R<T> = Result<T, Rejection>;

pub(crate) fn err(e: ProjectsRejection) -> Rejection {
    Rejection::Projects(e)
}

pub(crate) fn yes() -> bool {
    true
}

fn is_zero(d: &Decimal) -> bool {
    d.is_zero()
}

// ---------------------------------------------------------------- rejections

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectsRejection {
    Unknown {
        what: &'static str,
        id: String,
    },
    /// A lower project element is released before its parent (PROJ-022).
    ParentNotReleased {
        element: String,
        parent: String,
    },
    /// A user status forbids the business transaction (PROJ-026).
    UserStatusForbids {
        element: String,
        status: String,
        transaction: Business,
    },
    /// A user status required for the transaction is not set (PROJ-026).
    UserStatusMissing {
        element: String,
        status: String,
        transaction: Business,
    },
    /// The system status forbids the transaction (technically complete: no new commitments).
    SystemStatusForbids {
        element: String,
        status: &'static str,
        transaction: Business,
    },
    /// Budget lower than what is distributed to the elements below (PROJ-042).
    DistributionExceeded {
        element: String,
        year: Option<i32>,
        budget: Decimal,
        distributed: Decimal,
    },
    /// Budget lower than the assigned values (actual + commitments) it covers (PROJ-043).
    BelowAssigned {
        element: String,
        year: Option<i32>,
        budget: Decimal,
        assigned: Decimal,
    },
    NegativeBudget {
        element: String,
        year: Option<i32>,
    },
    /// Released budget higher than the budget (PROJ-046).
    ReleaseExceedsBudget {
        element: String,
        year: Option<i32>,
    },
    /// A transfer whose lines do not net to zero.
    TransferNotBalanced,
    /// Availability control (PROJ-049, PROJ-050).
    BudgetExceeded {
        element: String,
        year: Option<i32>,
        budget: Decimal,
        assigned: Decimal,
    },
    /// Closing a project element with open commitments (PROJ-024).
    OpenCommitments {
        element: String,
        amount: Decimal,
    },
    /// Requisition number already used / unknown / closed.
    Requisition(&'static str),
    /// Activity already finally confirmed (PROJ-057).
    FinallyConfirmed {
        network: String,
        activity: String,
    },
    MilestoneAlreadyReached {
        network: String,
        milestone: String,
    },
    /// No sales item is assigned to the billing element of the milestone (PROJ-062).
    NoSalesItem(String),
    /// Borrowing cost already capitalised for the project up to this date.
    AlreadyCapitalised {
        project: String,
        upto: Date,
    },
    NothingToBill(String),
    /// Revenue posted to a project element that is not a billing element (PROJ-005).
    NotBillingElement(String),
    /// Actual value, commitment, confirmation or settlement on an element that is not an
    /// account-assignment element (PROJ-004).
    NotAccountAssignment(String),
    /// Plan values on an element that is not a planning element (PROJ-003).
    NotPlanningElement(String),
    /// A statistical element is not settled (PROJ-007).
    StatisticalElement(String),
    /// Deletion flag on an element that is neither closed nor empty (PROJ-016).
    NotClosedOrEmpty(String),
    /// The settlement rule required at release / technical completion is missing (PROJ-029).
    SettlementRuleMissing(String),
    /// An element is its own ancestor (PROJ-002).
    StructureCycle(String),
    /// An element below the highest level of the project (PROJ-002).
    LevelExceeded {
        element: String,
        level: u32,
        max: u32,
    },
    /// An element id not following the coding mask (PROJ-002).
    MaskViolation {
        element: String,
        mask: String,
    },
    /// A flag is still needed by values on the element (PROJ-006).
    FlagInUse {
        element: String,
        flag: &'static str,
    },
    /// The user is not in the project's list for the area (PROJ-018).
    NotAuthorised {
        user: String,
        project: String,
        area: structure::AuthArea,
    },
    /// Budgets of the projects of an investment programme position above its budget (PROJ-054).
    ProgrammeExceeded {
        position: String,
        budget: Decimal,
        total: Decimal,
    },
    /// Release of an element of a capital project without its asset under construction (PROJ-014).
    CwipMissing(String),
    /// A value on an element that belongs to another company of the group (PROJ-010).
    OtherCompany {
        element: String,
        company: String,
    },
    /// Final capitalisation while costs of the element are not yet settled to the asset under
    /// construction (PROJ-118).
    NotSettledToCwip {
        element: String,
        amount: Decimal,
    },
    /// A grouped element keeps no project stock of its own: it is on the grouping element
    /// (PROJ-013).
    GroupedElement {
        element: String,
        grouping: String,
    },
    Invalid(&'static str),
}

// ---------------------------------------------------------------- configuration

/// Business transactions that statuses allow or forbid (PROJ-021…PROJ-031).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Business {
    Release,
    TechnicallyComplete,
    Close,
    /// Actual postings (ledger lines and cost-module entries on the element).
    Actual,
    /// New or increased commitments (requisitions, purchase-order lines).
    Commitment,
    /// Sales billing, down payments and resource-related billing on the element.
    Billing,
    Settlement,
    Budget,
    Confirmation,
    /// Plan values (cost and revenue planning).
    Plan,
    /// Master-data changes (PROJ-006, PROJ-017).
    Master,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStatus {
    /// Transactions refused while the status is set.
    #[serde(default)]
    pub forbids: BTreeSet<Business>,
    /// Transactions refused until the status is set (e.g. release needs "contract signed").
    #[serde(default)]
    pub required_for: BTreeSet<Business>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStatusProfile {
    pub statuses: BTreeMap<String, UserStatus>,
}

/// Project definition (PROJ-001). Keyed by its top project element; every element below belongs to
/// the project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub description: String,
    /// Availability-control profile; budget documents on the project activate it (PROJ-048).
    #[serde(default)]
    pub availability: Option<String>,
    #[serde(default)]
    pub user_status_profile: Option<String>,
    /// Technically complete refuses new commitments (PROJ-023, standard practice): new
    /// requisitions are refused; a new or raised purchase order is posted with a warning
    /// unless `teco_refuses_orders` is set.
    #[serde(default = "yes")]
    pub teco_blocks_commitments: bool,
    /// Technically complete refuses purchase orders too (stricter than standard practice,
    /// which only warns).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub teco_refuses_orders: bool,
    /// Lower elements are released only after their parent (PROJ-022, reference standard).
    #[serde(default = "yes")]
    pub parent_first_release: bool,
    /// Status change that needs a settlement rule on every account-assignment element
    /// (`Release` or `TechnicallyComplete`, PROJ-029); none: no check.
    #[serde(default)]
    pub settlement_rule_required: Option<Business>,
    /// Defaults, profiles, coding mask, programme position, authorisations, finish dates
    /// (PROJ-001, PROJ-002, PROJ-015, PROJ-018, PROJ-054, PROJ-130).
    #[serde(default)]
    pub data: structure::ProjectData,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectsConfig {
    /// Document type of project documents; default the controlling document type.
    #[serde(default)]
    pub doc_type: Option<String>,
    #[serde(default)]
    pub projects: BTreeMap<String, Project>,
    #[serde(default)]
    pub user_status_profiles: BTreeMap<String, UserStatusProfile>,
    #[serde(default)]
    pub availability: BTreeMap<String, AvailabilityProfile>,
    #[serde(default)]
    pub networks: BTreeMap<String, Network>,
    #[serde(default)]
    pub borrowing: BTreeMap<String, BorrowingCost>,
    #[serde(default)]
    pub rrb_profiles: BTreeMap<String, RrbProfile>,
    /// Project options of project result valuation per project-result-valuation element (PROJ-086…PROJ-099).
    #[serde(default)]
    pub results_analysis: BTreeMap<String, RaOptions>,
    /// Project data of project elements (statistical, planning, cost centres; PROJ-003…PROJ-008).
    #[serde(default)]
    pub elements: BTreeMap<String, ElementData>,
    /// Project interest profiles per project top element (PROJ-076, PROJ-077).
    #[serde(default)]
    pub interest: BTreeMap<String, InterestProfile>,
    /// Investment programme positions (PROJ-054).
    #[serde(default)]
    pub programmes: BTreeMap<String, funds::ProgrammePosition>,
    /// Investment profiles of capital projects per top element (PROJ-014, PROJ-117…PROJ-120).
    #[serde(default)]
    pub investment: BTreeMap<String, InvestmentProfile>,
    /// Project stock valuation per project top element (PROJ-032); none: the materials default.
    #[serde(default)]
    pub project_stock: BTreeMap<String, ProjectStockSettings>,
    /// Object currency per project top element (PROJ-011); none: company currency.
    #[serde(default)]
    pub object_currency: BTreeMap<String, String>,
    /// Material components of project activities per network (PROJ-038).
    #[serde(default)]
    pub components: BTreeMap<String, Vec<network::Component>>,
    /// Source assignments of project elements in the project settlement run (PROJ-114).
    #[serde(default)]
    pub source_assignments: BTreeMap<String, Vec<settle::SourceRule>>,
    /// Options of the project overhead run per project top element (PROJ-008, PROJ-078).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overhead: BTreeMap<String, overhead::OverheadOptions>,
    /// Grouping element of each grouped element (PROJ-013).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub grouping: BTreeMap<String, String>,
    /// Currency of availability control per availability-control profile (PROJ-052); none:
    /// company currency.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub availability_currency: BTreeMap<String, avccur::BudgetCurrency>,
    /// Joint ventures per project top element (PROJ-019; none: no venture, the default).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ventures: BTreeMap<String, jv::JointVenture>,
    /// Weights of project activities in the progress of their elements: network -> activity ->
    /// weight (PROJ-068; an activity without a weight counts 1).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub progress_weights: BTreeMap<String, BTreeMap<String, Decimal>>,
    /// Transfer of project-result-valuation values to profitability per project-result-valuation element
    /// (PROJ-116).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ra_transfer: BTreeMap<String, ratransfer::RaTransferRule>,
}

// ---------------------------------------------------------------- requests and records

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserStatusChange {
    pub element: String,
    pub status: String,
    pub set: bool,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectsRequest {
    Budget(BudgetDoc),
    UserStatus(UserStatusChange),
    Requisition(Requisition),
    Confirm(ActivityConfirmation),
    Milestone(MilestoneReached),
    BorrowingCost(BorrowingRun),
    ResourceBilling(Box<ResourceBilling>),
    Progress(ProgressEntry),
    CostToComplete(CostToComplete),
    PriceChange(ContractPriceChange),
    Flag(FlagChange),
    NetworkStatus(NetworkStatusChange),
    Plan(PlanDoc),
    ReturnUnusedBudget(ReturnUnused),
    /// Project interest run (PROJ-076, PROJ-077).
    Interest(InterestRun),
    /// Settlement of the whole project in one run (PROJ-115).
    Settle(ProjectSettlement),
    /// Cancellation of a resource-related billing request (PROJ-109).
    CancelResourceBilling(CancelResourceBilling),
    /// Change of an element's master data (PROJ-006, PROJ-017).
    MasterChange(structure::MasterChange),
    /// Component reservation or manual funds reservation (PROJ-083).
    Reservation(funds::Reservation),
    /// Carry-forward of open commitments into the next year (PROJ-084).
    CarryForward(funds::CommitmentCarryForward),
    /// Plan overhead or plan settlement (PROJ-040).
    PlanRun(planrun::PlanRun),
    /// Billing plan of a billing element without a sales order (PROJ-101).
    BillingPlan(planrun::WbsBillingPlan),
    /// Hours of a person on an element or project activity (PROJ-067).
    TimeSheet(timesheet::TimeSheet),
    /// Internal service charged between projects at an agreed price (PROJ-073).
    TransferPrice(timesheet::TransferPrice),
    /// Capitalisation of an asset under construction to final assets (PROJ-118, PROJ-119).
    Capitalise(CwipCapitalisation),
    /// Movement of project stock (PROJ-032…PROJ-036).
    ProjectStock(ProjectStockMovement),
    /// Supplier down payment on a capital project (PROJ-104).
    CwipDownPayment(CwipDownPayment),
    /// Down payment to a vendor with the project element (PROJ-104).
    VendorDownPayment(Box<VendorDownPayment>),
    /// Project overhead run (PROJ-008, PROJ-078).
    Overhead(overhead::ProjectOverhead),
    /// Cost of a grouping element passed on to the grouped elements (PROJ-013).
    GroupingDistribution(grouping::GroupingDistribution),
    /// Unit costing of an element (PROJ-037).
    UnitCosting(unitcost::UnitCosting),
    /// Budget document entered in a transaction currency (PROJ-052).
    BudgetInCurrency(avccur::BudgetInCurrency),
    /// Purchase order created from a requisition (PROJ-081).
    OrderFromRequisition(Box<convert::OrderFromRequisition>),
    /// Cost sharing with the partners of a joint venture (PROJ-019).
    JvBilling(jv::JvBilling),
    /// Progress of a project activity (PROJ-068).
    ActivityProgress(progress::ActivityProgress),
    /// Project-result-valuation values to profitability (PROJ-116).
    RaTransfer(ratransfer::RaTransfer),
    /// Purchase requisition from a project activity or its non-stock component (PROJ-059, PROJ-063).
    ActivityRequisition(actproc::ActivityRequisition),
    /// Service entry sheet entered or accepted (PROJ-060).
    ServiceEntry(actproc::ServiceEntry),
    /// Reservation of a stock component of an activity (PROJ-063).
    ComponentReservation(actproc::ComponentReservation),
    /// Goods issue against a component reservation (PROJ-063).
    ComponentIssue(actproc::ComponentIssue),
}

/// The transaction name an earlier release used for a name that has since been split: both
/// down-payment kinds were "ProjectsDownPayment". Grants listing the old name keep covering them.
pub fn legacy_transaction(name: &str) -> Option<&'static str> {
    match name {
        "ProjectsCwipDownPayment" | "ProjectsVendorDownPayment" => Some("ProjectsDownPayment"),
        _ => None,
    }
}

impl ProjectsRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Budget(_) => "ProjectsBudget",
            Self::UserStatus(_) => "ProjectsUserStatus",
            Self::Requisition(_) => "ProjectsRequisition",
            Self::Confirm(_) => "ProjectsConfirmation",
            Self::Milestone(_) => "ProjectsMilestone",
            Self::BorrowingCost(_) => "ProjectsBorrowingCost",
            Self::ResourceBilling(_) => "ProjectsResourceBilling",
            Self::Progress(_) => "ProjectsProgress",
            Self::CostToComplete(_) => "ProjectsCostToComplete",
            Self::PriceChange(_) => "ProjectsPriceChange",
            Self::Flag(_) => "ProjectsFlag",
            Self::NetworkStatus(_) => "ProjectsNetworkStatus",
            Self::Plan(_) => "ProjectsPlan",
            Self::ReturnUnusedBudget(_) => "ProjectsBudget",
            Self::Interest(_) => "ProjectsInterest",
            Self::Settle(_) => "ProjectsSettlement",
            Self::CancelResourceBilling(_) => "ProjectsResourceBilling",
            Self::MasterChange(_) => "ProjectsMasterChange",
            Self::Reservation(_) => "ProjectsReservation",
            Self::CarryForward(_) => "ProjectsCarryForward",
            Self::PlanRun(_) | Self::BillingPlan(_) => "ProjectsPlan",
            Self::TimeSheet(_) => "ProjectsTimeSheet",
            Self::TransferPrice(_) => "ProjectsTransferPrice",
            Self::Capitalise(_) => "ProjectsCapitalisation",
            Self::ProjectStock(_) => "ProjectsProjectStock",
            // Distinct names for the two down-payment kinds (rules and authorisations); a grant
            // for the former shared name "ProjectsDownPayment" still covers both
            // (`legacy_transaction`).
            Self::CwipDownPayment(_) => "ProjectsCwipDownPayment",
            Self::VendorDownPayment(_) => "ProjectsVendorDownPayment",
            Self::Overhead(_) => "ProjectsOverhead",
            Self::GroupingDistribution(_) => "ProjectsGroupingDistribution",
            Self::UnitCosting(_) => "ProjectsPlan",
            Self::BudgetInCurrency(_) => "ProjectsBudget",
            Self::OrderFromRequisition(_) => "ProjectsOrderFromRequisition",
            Self::JvBilling(_) => "ProjectsJointVenture",
            Self::ActivityProgress(_) => "ProjectsProgress",
            Self::RaTransfer(_) => "ProjectsRaTransfer",
            Self::ActivityRequisition(_) => "ProjectsRequisition",
            Self::ServiceEntry(_) => "ProjectsServiceEntry",
            Self::ComponentReservation(_) => "ProjectsReservation",
            Self::ComponentIssue(_) => "ProjectsComponentIssue",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectsKind {
    #[default]
    Budget,
    UserStatus,
    Requisition,
    Confirmation,
    Milestone,
    BorrowingCost,
    ResourceBilling,
    Progress,
    PriceChange,
    Flag,
    NetworkStatus,
    Plan,
    Interest,
    RrbCancellation,
    MasterChange,
    Reservation,
    CarryForward,
    TimeSheet,
    Capitalisation,
    ProjectStock,
    /// Overhead commitments of a project overhead run (PROJ-078).
    Overhead,
    /// Cost sharing of a joint venture (PROJ-019).
    JointVenture,
    /// Project-result-valuation values to profitability (PROJ-116).
    RaTransfer,
    /// Requisition from a project activity (PROJ-059, PROJ-063).
    ActivityProcurement,
    /// Service entry sheet (PROJ-060).
    ServiceEntry,
    /// Component reservation or issue of an activity (PROJ-063).
    Component,
}

/// Budget value change of one element and year (overall: `year = None`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetEntry {
    pub element: String,
    #[serde(default)]
    pub year: Option<i32>,
    pub kind: BudgetKind,
    /// Change of the budget.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub budget: Decimal,
    /// Change of the released budget.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub released: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequisitionDelta {
    pub number: String,
    pub element: String,
    pub date: Date,
    /// Change of the open requisition value (company currency).
    pub open: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationDelta {
    pub network: String,
    pub activity: String,
    pub hours: Decimal,
    pub cost: Decimal,
    /// +1 final confirmation, -1 its reversal.
    #[serde(default)]
    pub final_confirmation: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalisedDelta {
    pub project: String,
    pub from: Date,
    pub to: Date,
    pub specific: Decimal,
    pub general: Decimal,
}

/// Billing state of a cost source of resource-related billing (PROJ-108).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RrbState {
    Billed,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RrbDelta {
    pub element: String,
    /// Source cost type (or activity element).
    pub source: String,
    pub state: RrbState,
    /// Cost processed (company currency).
    pub cost: Decimal,
    /// Sales value of the billed part.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub value: Decimal,
}

/// Capitalisation of an asset under construction (PROJ-118, PROJ-119).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapitalisationDelta {
    pub element: String,
    pub cwip: String,
    pub final_settlement: bool,
    pub put_to_use: Date,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectsRecord {
    pub kind: ProjectsKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub budget: Vec<BudgetEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_status: Vec<UserStatusChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requisitions: Vec<RequisitionDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub confirmations: Vec<ConfirmationDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub milestones: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capitalised: Vec<CapitalisedDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rrb: Vec<RrbDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub progress: Vec<ra::ProgressDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub price_changes: Vec<ra::PriceDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<FlagChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<(String, NetworkAction)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan: Vec<plan::PlanDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interest: Vec<InterestDelta>,
    /// Resource-related billing requests cancelled (PROJ-109).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rrb_cancelled: Vec<String>,
    /// Master changes (change documents, PROJ-017).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master_changes: Vec<structure::MasterChangeRec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reservations: Vec<funds::ReservationDelta>,
    /// Commitments carried forward (PROJ-084).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried: Vec<funds::CarriedDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_sheets: Vec<timesheet::TimeSheetDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capitalisations: Vec<CapitalisationDelta>,
    /// Overhead on commitments (PROJ-078).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overhead_commitments: Vec<overhead::OverheadCommitmentDelta>,
    /// Joint-venture partner billing (PROJ-019).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jv: Vec<jv::JvDelta>,
    /// Progress of project activities (PROJ-068).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity_progress: Vec<progress::ActivityProgressDelta>,
    /// Project-result-valuation values passed on to profitability (PROJ-116).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ra_transfers: Vec<ratransfer::RaTransferDelta>,
    /// Requisitions, order lines and reservations of project activities (PROJ-059, PROJ-063).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity_links: Vec<actproc::ActivityLink>,
    /// Service entry sheets (PROJ-060).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service_sheets: Vec<actproc::SheetDelta>,
    /// Component reservations and issues of activities (PROJ-063).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<actproc::ComponentDelta>,
}

impl ProjectsRecord {
    pub fn new(kind: ProjectsKind) -> Self {
        Self { kind, ..Self::default() }
    }
}

// ---------------------------------------------------------------- lookups

/// Project (top element id and definition) an element belongs to.
pub fn project_of<'a>(cfg: &'a Config, element: &str) -> Option<(&'a String, &'a Project)> {
    if let Some(p) = cfg.projects.projects.get_key_value(element) {
        return Some(p);
    }
    controlling::ancestors(cfg, element).into_iter().find_map(|a| cfg.projects.projects.get_key_value(&a))
}

pub(crate) fn element(cfg: &Config, id: &str) -> R<()> {
    if cfg.controlling.projects.contains_key(id) {
        Ok(())
    } else {
        Err(err(ProjectsRejection::Unknown { what: "project element", id: id.to_string() }))
    }
}

pub(crate) fn doc_type(cfg: &Config) -> R<String> {
    match &cfg.projects.doc_type {
        Some(t) => Ok(t.clone()),
        None => controlling::doc_type(cfg),
    }
}

/// An empty project document in company currency.
pub(crate) fn draft(cfg: &Config, date: Date, text: String, rec: ProjectsRecord) -> R<Draft> {
    Ok(Draft { doc_type: doc_type(cfg)?, date, currency: cfg.local_currency.clone(), text, projects: Some(rec), ..Draft::default() })
}

fn status_name(s: Status) -> &'static str {
    match s {
        Status::Created => "created",
        Status::Released => "released",
        Status::TechnicallyComplete => "technically complete",
        Status::Closed => "closed",
    }
}

/// Check the user statuses and the project's system-status rules for a transaction on an
/// element (PROJ-021…PROJ-026). `pending` holds user-status changes of the document itself.
pub(crate) fn allowed(cfg: &Config, st: &State, element: &str, t: Business) -> R<()> {
    allowed_with(cfg, st, element, t, false).map(|_| ())
}

/// A purchase-order commitment on an element (PROJ-023): like `allowed`, but technical
/// completion only warns (standard practice) unless the project refuses orders; returns the
/// warning text.
pub(crate) fn order_allowed(cfg: &Config, st: &State, element: &str) -> R<Option<String>> {
    allowed_with(cfg, st, element, Business::Commitment, true)
}

fn allowed_with(cfg: &Config, st: &State, element: &str, t: Business, order: bool) -> R<Option<String>> {
    let Some((_, p)) = project_of(cfg, element) else { return Ok(None) };
    master::check(cfg, st, element, t)?;
    if let Some(pid) = &p.user_status_profile {
        let prof = cfg
            .projects
            .user_status_profiles
            .get(pid)
            .ok_or_else(|| err(ProjectsRejection::Unknown { what: "user status profile", id: pid.clone() }))?;
        // A user status set on an element applies to every element below it.
        let mut set = st.projects.user_statuses(element);
        for a in controlling::ancestors(cfg, element) {
            set.extend(st.projects.user_statuses(&a));
        }
        for (name, us) in &prof.statuses {
            let on = set.contains(name);
            if on && us.forbids.contains(&t) {
                return Err(err(ProjectsRejection::UserStatusForbids { element: element.to_string(), status: name.clone(), transaction: t }));
            }
            if !on && us.required_for.contains(&t) {
                return Err(err(ProjectsRejection::UserStatusMissing { element: element.to_string(), status: name.clone(), transaction: t }));
            }
        }
    }
    let mut warning = None;
    if t == Business::Commitment && p.teco_blocks_commitments {
        let s = st.controlling.status_of(&Obj::Wbs(element.to_string()));
        if order && !p.teco_refuses_orders && s.status == Status::TechnicallyComplete && !s.locked {
            warning = Some(format!("{element} is technically complete: purchase order posted"));
        } else if matches!(s.status, Status::TechnicallyComplete | Status::Closed) || s.locked {
            let status = if s.locked { "locked" } else { status_name(s.status) };
            return Err(err(ProjectsRejection::SystemStatusForbids { element: element.to_string(), status, transaction: t }));
        }
    }
    if matches!(t, Business::Commitment | Business::Confirmation) {
        let s = st.controlling.status_of(&Obj::Wbs(element.to_string()));
        if s.status == Status::Created {
            return Err(err(ProjectsRejection::SystemStatusForbids { element: element.to_string(), status: "created", transaction: t }));
        }
    }
    Ok(warning)
}

// ---------------------------------------------------------------- engine entry points

pub(crate) fn post(cfg: &Config, st: &State, r: &ProjectsRequest) -> R<Draft> {
    match r {
        ProjectsRequest::Budget(b) => budget::post(cfg, st, b),
        ProjectsRequest::UserStatus(u) => user_status(cfg, st, u),
        ProjectsRequest::Requisition(q) => commit::requisition(cfg, st, q),
        ProjectsRequest::Confirm(c) => network::confirm(cfg, st, c),
        ProjectsRequest::Milestone(m) => network::milestone(cfg, st, m),
        ProjectsRequest::BorrowingCost(b) => interest::run(cfg, st, b),
        ProjectsRequest::ResourceBilling(b) => rrb::bill(cfg, st, b),
        ProjectsRequest::Progress(p) => ra::enter_progress(cfg, st, p),
        ProjectsRequest::CostToComplete(p) => ra::enter_cost_to_complete(cfg, st, p),
        ProjectsRequest::PriceChange(p) => ra::change_price(cfg, st, p),
        ProjectsRequest::Flag(f) => master::change_flag(cfg, st, f),
        ProjectsRequest::NetworkStatus(n) => network::change_status(cfg, st, n),
        ProjectsRequest::Plan(p) => plan::post(cfg, st, p),
        ProjectsRequest::ReturnUnusedBudget(r) => closing::return_unused(cfg, st, r),
        ProjectsRequest::Interest(r) => pinterest::run(cfg, st, r),
        ProjectsRequest::Settle(r) => settle::run(cfg, st, r),
        ProjectsRequest::CancelResourceBilling(c) => rrb::cancel(cfg, st, c),
        ProjectsRequest::MasterChange(c) => structure::change(cfg, st, c),
        ProjectsRequest::Reservation(r) => funds::reserve(cfg, st, r),
        ProjectsRequest::CarryForward(c) => funds::carry_forward(cfg, st, c),
        ProjectsRequest::PlanRun(r) => planrun::run(cfg, st, r),
        ProjectsRequest::BillingPlan(b) => planrun::billing_plan(cfg, st, b),
        ProjectsRequest::TimeSheet(t) => timesheet::time_sheet(cfg, st, t),
        ProjectsRequest::TransferPrice(t) => timesheet::transfer_price(cfg, st, t),
        ProjectsRequest::Capitalise(c) => invest::capitalise(cfg, st, c),
        ProjectsRequest::ProjectStock(m) => {
            grouping::check_stock(cfg, m)?;
            pstock::movement(cfg, st, m)
        }
        ProjectsRequest::CwipDownPayment(r) => invest::down_payment(cfg, st, r),
        ProjectsRequest::VendorDownPayment(v) => advance::post(cfg, st, v),
        ProjectsRequest::Overhead(r) => overhead::run(cfg, st, r),
        ProjectsRequest::GroupingDistribution(r) => grouping::distribute(cfg, st, r),
        ProjectsRequest::UnitCosting(u) => unitcost::post(cfg, st, u),
        ProjectsRequest::BudgetInCurrency(b) => avccur::post(cfg, st, b),
        ProjectsRequest::OrderFromRequisition(r) => convert::post(cfg, st, r),
        ProjectsRequest::JvBilling(r) => jv::run(cfg, st, r),
        ProjectsRequest::ActivityProgress(p) => progress::enter(cfg, st, p),
        ProjectsRequest::RaTransfer(r) => ratransfer::run(cfg, st, r),
        ProjectsRequest::ActivityRequisition(r) => actproc::requisition(cfg, st, r),
        ProjectsRequest::ServiceEntry(r) => actproc::service_entry(cfg, st, r),
        ProjectsRequest::ComponentReservation(r) => actproc::reserve(cfg, st, r),
        ProjectsRequest::ComponentIssue(r) => actproc::issue(cfg, st, r),
    }
}

fn user_status(cfg: &Config, st: &State, u: &UserStatusChange) -> R<Draft> {
    element(cfg, &u.element)?;
    let (_, p) = project_of(cfg, &u.element).ok_or_else(|| err(ProjectsRejection::Unknown { what: "project of", id: u.element.clone() }))?;
    let pid = p.user_status_profile.as_ref().ok_or(err(ProjectsRejection::Invalid("the project has no user status profile")))?;
    let prof =
        cfg.projects.user_status_profiles.get(pid).ok_or_else(|| err(ProjectsRejection::Unknown { what: "user status profile", id: pid.clone() }))?;
    if !prof.statuses.contains_key(&u.status) {
        return Err(err(ProjectsRejection::Unknown { what: "user status", id: u.status.clone() }));
    }
    if st.projects.user_statuses(&u.element).contains(&u.status) == u.set {
        return Err(err(ProjectsRejection::Invalid("user status already in that state")));
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::UserStatus);
    rec.user_status.push(u.clone());
    draft(cfg, u.date, format!("User status {} {} {}", u.element, if u.set { "set" } else { "reset" }, u.status), rec)
}

/// Before controlling derives its entries: lines of sales documents for items on a billing
/// element and account-assigned purchase lines whose object is a project element get the element
/// as cost object (PROJ-070, PROJ-100, PROJ-103).
pub(crate) fn before_controlling(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    if cfg.controlling.projects.is_empty() || d.reverses.is_some() {
        return Ok(());
    }
    assign_lines(cfg, st, d)?;
    // Profit centre and functional area of the project on its lines (PROJ-009).
    structure::derive_lines(cfg, d);
    Ok(())
}

fn assign_lines(cfg: &Config, st: &State, d: &mut Draft) -> R<()> {
    // Header-assigned networks are released with their project element (PROJ-056).
    if let Some(rec) = d.controlling.as_mut().filter(|r| r.kind == ControllingKind::Status) {
        network::release_with(cfg, st, rec);
    }
    // Purchase-order lines: the account-assignment object names the project element.
    for l in &mut d.lines {
        if l.role == LineRole::AccountAssignment && l.controlling.is_none() {
            if let Some(a) = l.assignment.as_deref().filter(|a| cfg.controlling.projects.contains_key(*a)) {
                l.controlling = Some(controlling::ControllingAssign::wbs(a));
                if l.cost_center.is_some() && cfg.controlling.cost_elements.contains_key(&l.account) {
                    // The cost centre stays as text: the project element is the real object.
                    l.cost_center = None;
                }
            } else if let Some(a) = l
                .assignment
                .as_deref()
                .filter(|a| cfg.projects.networks.get(*a).is_some_and(|n| n.header_assigned) && cfg.controlling.orders.contains_key(*a))
            {
                // A header-assigned network is a cost object of its own (PROJ-056, PROJ-059).
                l.controlling = Some(controlling::ControllingAssign::order(a));
                if l.cost_center.is_some() && cfg.controlling.cost_elements.contains_key(&l.account) {
                    l.cost_center = None;
                }
            }
        }
    }
    let Some(rec) = &d.sales else { return Ok(()) };
    let items: Vec<(String, u32, Option<String>)> = match rec {
        crate::sales::SalesRecord::Billing(b) => b.items.iter().map(|i| (i.order.clone(), i.item, Some(i.material.clone()))).collect(),
        crate::sales::SalesRecord::Delivery(dl) => dl.items.iter().map(|i| (dl.order.clone(), i.item, None)).collect(),
        crate::sales::SalesRecord::DownPayment(dp) => {
            let item = dp.request.as_ref().and_then(|r| st.documents.get(r)).and_then(|x| match x.sales.as_deref() {
                Some(crate::sales::SalesRecord::DownPaymentRequest(q)) => Some(q.item),
                _ => None,
            });
            match item {
                Some(i) => vec![(dp.order.clone(), i, None)],
                None => order_items(st, &dp.order).into_iter().map(|i| (dp.order.clone(), i, None)).collect(),
            }
        }
        _ => return Ok(()),
    };
    let mut by_material: BTreeMap<Option<String>, BTreeSet<String>> = BTreeMap::new();
    for (order, item, material) in &items {
        if let Some(w) = sales_item_wbs(st, order, *item) {
            by_material.entry(material.clone()).or_default().insert(w.clone());
            by_material.entry(None).or_default().insert(w);
        }
    }
    let Some(all) = by_material.get(&None) else { return Ok(()) };
    for l in &mut d.lines {
        if l.controlling.as_ref().is_some_and(|c| !c.is_empty()) {
            continue;
        }
        let ce = cfg.controlling.cost_elements.get(&l.account);
        // Advances of the sales items on their own down-payment account carry the element too
        // (statistical value: project result valuation, project cash; PROJ-103).
        let special = l.special.is_some() || cfg.sales.down_payment_accounts.values().any(|a| a == &l.account);
        if ce.is_none() && !special {
            continue;
        }
        let set = l.material.as_ref().and_then(|m| by_material.get(&Some(m.clone()))).unwrap_or(all);
        if set.len() == 1 {
            let w = set.iter().next().cloned().unwrap_or_default();
            if ce.is_some_and(|e| !e.category.revenue()) {
                l.cost_center = None;
            }
            l.controlling = Some(controlling::ControllingAssign::wbs(&w));
        }
    }
    Ok(())
}

/// Item numbers of a sales order (from the order document).
fn order_items(st: &State, order: &str) -> Vec<u32> {
    match st.documents.get(order).and_then(|d| d.sales.as_deref()) {
        Some(crate::sales::SalesRecord::Order(o)) => o.order.items.iter().map(|i| i.item).collect(),
        _ => Vec::new(),
    }
}

/// project element of a sales order item (from the order document).
pub fn sales_item_wbs(st: &State, order: &str, item: u32) -> Option<String> {
    let doc = st.documents.get(order)?;
    match doc.sales.as_deref()? {
        crate::sales::SalesRecord::Order(o) => o.order.items.iter().find(|i| i.item == item).and_then(|i| i.wbs.clone()),
        _ => None,
    }
}

/// After controlling: project status rules, budget availability control and checks of the
/// document's own project record.
pub(crate) fn finalise(cfg: &Config, st: &State, d: &mut Draft, fy: i32, _period: u32) -> R<()> {
    if let Some(o) = &d.reverses {
        // A reversal undoes values: only closing blocks it (checked by controlling). The
        // reversal of a budget document must leave consistent budgets (PROJ-042, PROJ-043, PROJ-046).
        if let Some(rec) = st.documents.get(o).and_then(|x| x.projects.as_deref()).filter(|r| r.kind == ProjectsKind::Budget && !r.budget.is_empty())
        {
            budget::check_reversal(cfg, st, rec, d.date)?;
        }
        return Ok(());
    }
    if cfg.projects.projects.is_empty() && d.projects.is_none() {
        return Ok(());
    }
    // A cancelled resource-related billing request is not billed (PROJ-109).
    if let Some(crate::sales::SalesRecord::Billing(b)) = &d.sales {
        if b.items.iter().any(|i| st.projects.rrb_cancelled.contains(&i.order)) {
            return Err(err(ProjectsRejection::Invalid("the resource-related billing request is cancelled")));
        }
    }
    // Sales items only on billing elements of a project (PROJ-005).
    if let Some(crate::sales::SalesRecord::Order(o)) = &d.sales {
        for w in o.order.items.iter().filter_map(|i| i.wbs.as_ref()) {
            if project_of(cfg, w).is_some() && !cfg.controlling.projects.get(w).is_some_and(|m| m.billing) {
                return Err(err(ProjectsRejection::NotBillingElement(w.clone())));
            }
        }
    }
    let controlling_rec: Option<ControllingRecord> = d.controlling.clone();
    if let Some(rec) = &controlling_rec {
        status_events(cfg, st, rec)?;
        let t = match rec.kind {
            ControllingKind::Settlement => Business::Settlement,
            ControllingKind::Status => Business::Actual, // no entries
            _ if d.sales.is_some() => Business::Billing,
            _ => Business::Actual,
        };
        if rec.kind != ControllingKind::Status {
            let touched: BTreeSet<String> = rec
                .entries
                .iter()
                .filter(|e| !e.statistical || d.sales.is_some())
                .filter_map(|e| if let Obj::Wbs(w) = &e.object { Some(w.clone()) } else { None })
                .collect();
            for w in &touched {
                allowed(cfg, st, w, t)?;
                xco::check_company(cfg, w)?;
            }
            for e in rec.entries.iter().filter(|e| !e.statistical && !e.settled) {
                let Obj::Wbs(w) = &e.object else { continue };
                // Settlement receivers, allocations and confirmations only on account-assignment
                // elements (PROJ-004; ledger lines are checked by controlling).
                let revenue = cfg.controlling.cost_elements.get(&e.element).is_some_and(|c| c.category.revenue());
                if project_of(cfg, w).is_some() && cfg.controlling.projects.get(w).is_some_and(|m| !m.account_assignment && !(revenue && m.billing)) {
                    return Err(err(ProjectsRejection::NotAccountAssignment(w.clone())));
                }
            }
            for e in &rec.events {
                if let controlling::ControllingEvent::Settled { object: Obj::Wbs(w), .. } = e {
                    if master::is_statistical(cfg, w) {
                        return Err(err(ProjectsRejection::StatisticalElement(w.clone())));
                    }
                }
            }
            // Revenue only on billing elements of a project (PROJ-005).
            if rec.kind != ControllingKind::Settlement {
                for e in rec.entries.iter().filter(|e| !e.statistical && !e.settled) {
                    let Obj::Wbs(w) = &e.object else { continue };
                    let revenue = cfg.controlling.cost_elements.get(&e.element).is_some_and(|c| c.category.revenue());
                    if revenue && project_of(cfg, w).is_some() && !cfg.controlling.projects.get(w).is_some_and(|m| m.billing) {
                        return Err(err(ProjectsRejection::NotBillingElement(w.clone())));
                    }
                }
            }
        }
    }
    if let Some(rec) = &d.projects {
        plan::check(cfg, st, rec)?;
    }
    if let Err(e) = budget::availability(cfg, st, d, fy) {
        // An order invoice may be posted with a payment block instead (MAT-160).
        if !crate::materials_ext::assign::budget_block(cfg, d, &e) {
            return Err(e);
        }
    }
    Ok(())
}

/// Release parent-first, user statuses required for release / completion / close, and no
/// open commitments at close (PROJ-022, PROJ-024, PROJ-026).
fn status_events(cfg: &Config, st: &State, rec: &ControllingRecord) -> R<()> {
    let releasing: BTreeSet<String> = rec
        .events
        .iter()
        .filter_map(|e| match e {
            controlling::ControllingEvent::Status { object: Obj::Wbs(w), action: StatusAction::Release } => Some(w.clone()),
            _ => None,
        })
        .collect();
    for e in &rec.events {
        let controlling::ControllingEvent::Status { object: Obj::Wbs(w), action } = e else { continue };
        let Some((top, p)) = project_of(cfg, w) else { continue };
        if *action == StatusAction::Release {
            structure::check_structure(cfg, top)?;
        }
        // Settlement rule required at release / technical completion (PROJ-029).
        let needs = match action {
            StatusAction::Release => Some(Business::Release),
            StatusAction::TechnicallyComplete => Some(Business::TechnicallyComplete),
            _ => None,
        };
        if needs.is_some() && needs == p.settlement_rule_required {
            let m = cfg.controlling.projects.get(w);
            if m.is_some_and(|m| m.account_assignment && m.settlement.is_empty()) && !master::is_statistical(cfg, w) {
                return Err(err(ProjectsRejection::SettlementRuleMissing(w.clone())));
            }
        }
        match action {
            StatusAction::Release => {
                if p.parent_first_release {
                    if let Some(parent) = cfg.controlling.projects.get(w).and_then(|m| m.parent.clone()) {
                        let ps = st.controlling.status_of(&Obj::Wbs(parent.clone())).status;
                        if ps == Status::Created && !releasing.contains(&parent) {
                            return Err(err(ProjectsRejection::ParentNotReleased { element: w.clone(), parent }));
                        }
                    }
                }
                allowed(cfg, st, w, Business::Release)?;
                invest::check_release(cfg, w)?;
            }
            StatusAction::TechnicallyComplete => allowed(cfg, st, w, Business::TechnicallyComplete)?,
            StatusAction::Close => {
                allowed(cfg, st, w, Business::Close)?;
                let open = commit::open_commitment(cfg, st, w);
                if !open.is_zero() {
                    return Err(err(ProjectsRejection::OpenCommitments { element: w.clone(), amount: open }));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The latest standing (not reversed) document whose project record matches.
fn latest_projects_doc(st: &State, matches: impl Fn(&ProjectsRecord) -> bool) -> Option<&String> {
    st.order.iter().rev().find(|n| {
        !st.reversed.contains(*n) && st.documents.get(*n).is_some_and(|x| x.reverses.is_none() && x.projects.as_deref().is_some_and(&matches))
    })
}

/// Project documents are reversed by the standard reversal except budget documents of a
/// closed project; a reversal mirrors the record. Requisition changes and network status
/// changes are deltas of a state: only the latest standing change is reversed.
pub(crate) fn reversal_allowed(st: &State, d: &Document) -> R<()> {
    let Some(rec) = d.projects.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    for q in &rec.requisitions {
        if latest_projects_doc(st, |r| r.requisitions.iter().any(|x| x.number == q.number)).is_some_and(|n| n != &d.number) {
            return blocked("only the latest change of a requisition is reversed");
        }
    }
    for (n, _) in &rec.networks {
        if latest_projects_doc(st, |r| r.networks.iter().any(|(x, _)| x == n)).is_some_and(|x| x != &d.number) {
            return blocked("only the latest status change of a network is reversed");
        }
    }
    if rec.kind == ProjectsKind::Budget && rec.budget.iter().any(|b| st.controlling.status_of(&Obj::Wbs(b.element.clone())).status == Status::Closed)
    {
        return blocked("a budget document of a closed element is not reversed");
    }
    match rec.kind {
        ProjectsKind::UserStatus => blocked("a user status is changed by a new status change"),
        ProjectsKind::Milestone => blocked("a milestone billing event is not reversed"),
        ProjectsKind::ResourceBilling => blocked("resource-related billing is undone by cancelling its billing"),
        ProjectsKind::RrbCancellation => blocked("a cancelled resource-related billing stays cancelled"),
        ProjectsKind::MasterChange => blocked("a master change is undone by a new master change"),
        ProjectsKind::Interest => {
            for c in &rec.interest {
                if st.projects.interest_runs.get(&c.project).and_then(|v| v.last()).is_some_and(|(n, _)| n != &d.number) {
                    return blocked("only the latest project interest run of a project is reversed");
                }
            }
            Ok(())
        }
        ProjectsKind::BorrowingCost => {
            // Latest run of the project first.
            for c in &rec.capitalised {
                if st.projects.capitalised.get(&c.project).and_then(|v| v.last()).is_some_and(|(n, _)| n != &d.number) {
                    return blocked("only the latest borrowing-cost run of a project is reversed");
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Re-derive the project state from the documents; check budgets and confirmations.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = ProjectsState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        s.apply(d, &st.documents);
    }
    if s != st.projects {
        return Err("project state differs from the documents".into());
    }
    for ((w, y), b) in &s.budget {
        if *b < Decimal::ZERO {
            return Err(format!("negative budget on {w} {y:?}"));
        }
        if s.released.get(&(w.clone(), *y)).copied().unwrap_or_default() > *b {
            return Err(format!("released budget above budget on {w} {y:?}"));
        }
    }
    // Project values agree with the ledger (PROJ-129).
    if cfg.controlling.active() {
        for top in cfg.projects.projects.keys() {
            if let Some(r) = report::reconcile(cfg, st, top).into_iter().find(|r| !r.difference().is_zero()) {
                return Err(format!("project values of {} differ from the ledger by {}", r.element, r.difference()));
            }
        }
    }
    Ok(())
}
