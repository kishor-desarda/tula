//! Production planning (the production planning spec): the planning data of materials, bills of
//! material, work centres and routings (the quantity basis of cost estimates, production
//! orders, reservations and confirmations), the requirements planning run and its proposals
//! (planned orders and purchase requisitions), and the conversion of requisitions into
//! purchase orders.
//!
//! Design (the engine's rules):
//! * Master data is configuration (`Config.planning`).
//! * Explosion (`bom`) and the planning run (`mrp`) are pure functions of (configuration,
//!   state, request): the same input gives the same proposals, line by line.
//! * Proposals are kept because later documents rely on them (conversion, firming, the next
//!   run). A planning request posts a document without ledger lines that carries a
//!   `PlanningRecord`; `PlanningState` is derived from those records only and `audit`
//!   re-derives it from the documents.
//! * Planning documents are not reversed: a planning record is replaced by the next planning
//!   request (rerun, change, deletion), as in the reference system.

pub mod batch;
pub mod bom;
pub mod convert;
pub mod costing;
pub mod forecast;
pub mod kanban;
pub mod lotsize;
pub mod mrp;
pub mod object_stock;
pub mod order;
pub mod process;
pub mod repetitive;
pub mod staging;

use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type R<T> = Result<T, Rejection>;

pub(crate) fn rule(key: &str, reason: impl Into<String>) -> Rejection {
    Rejection::Planning { key: key.to_string(), reason: reason.into() }
}

fn is_zero(d: &Decimal) -> bool {
    d.is_zero()
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn hundred() -> Decimal {
    Decimal::ONE_HUNDRED
}

fn one() -> Decimal {
    Decimal::ONE
}

/// Quantities are kept with three decimals; requirements are rounded up (a part is never
/// short by a rounding).
pub const QTY_DP: u32 = 3;

pub fn round_up(q: Decimal) -> Decimal {
    let mut r = if q < Decimal::ZERO {
        q.round_dp_with_strategy(QTY_DP, RoundingStrategy::ToZero)
    } else {
        q.round_dp_with_strategy(QTY_DP, RoundingStrategy::AwayFromZero)
    };
    r.rescale(QTY_DP);
    r
}

pub(crate) fn pct(q: Decimal, p: Decimal) -> Decimal {
    q * p / Decimal::ONE_HUNDRED
}

/// `value x quantity / base` for a value given per base quantity of a bill of material or an
/// operation; a base quantity that is not positive is refused instead of divided by (#142).
pub(crate) fn per_base(value: Decimal, quantity: Decimal, base: Decimal, key: &str) -> R<Decimal> {
    if base <= Decimal::ZERO {
        return Err(rule(key, "base quantity must be positive"));
    }
    crate::engine::div(crate::engine::mul(value, quantity)?, base)
}

fn within(date: Date, from: Option<Date>, to: Option<Date>) -> bool {
    from.is_none_or(|f| date >= f) && to.is_none_or(|t| date <= t)
}

fn in_lot(q: Decimal, from: Option<Decimal>, to: Option<Decimal>) -> bool {
    from.is_none_or(|f| q >= f) && to.is_none_or(|t| q <= t)
}

// ---------------------------------------------------------------- material planning data

/// Procurement type (PLN-001).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Procurement {
    #[default]
    InHouse,
    External,
    /// Both allowed; planning proposes in-house production.
    Both,
    /// Not procured (planning creates no proposals).
    None,
}

/// What a special procurement key does (PLN-002, PLN-025, PLN-067).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpecialKind {
    /// External procurement with components provided to the vendor (job work).
    Subcontracting,
    /// Procured from another plant of the company (stock transfer).
    StockTransfer { from_plant: String },
    /// Phantom assembly: exploded into the parent, never produced or stocked on its own.
    Phantom,
    /// Vendor consignment: requisition for consignment stock (quantity only).
    Consignment,
    /// Production in another plant (PLN-002): planned in this plant (receipt here), produced
    /// with the bill of material and routing of `plant`, whose components are required there.
    ProductionInPlant { plant: String },
    /// Direct production of a component (collective order, PLN-002): the requirement is not
    /// netted against stock; a planned order is created for it, linked to the parent.
    DirectProduction,
    /// Direct procurement of a component (PLN-002): the requirement is not netted against
    /// stock; a requisition is created for it, linked to the parent.
    DirectProcurement,
    /// Withdrawal from an alternative plant (PLN-002, PLN-036): the component requirement lands
    /// in `plant` and is issued from its stock.
    Withdrawal { plant: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialProcurement {
    pub description: String,
    pub kind: SpecialKind,
}

/// Planning procedure (PLN-004).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Procedure {
    /// Deterministic requirements planning.
    #[default]
    Requirements,
    /// Reorder-point planning: a proposal when stock plus receipts falls below the level.
    ReorderPoint,
    /// No planning.
    None,
}

/// Period of a period lot size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Period {
    Day,
    /// Monday to Sunday.
    Week,
    Month,
    /// Posting period of the company's fiscal calendar (PLN-005).
    PostingPeriod,
}

/// Lot-size procedure (PLN-005).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LotKind {
    /// Exactly the shortage.
    #[default]
    LotForLot,
    /// Multiples of a fixed lot.
    Fixed(Decimal),
    /// Up to a maximum stock level.
    ReplenishToMax(Decimal),
    /// All shortages of a period in one lot, available on the first shortage date.
    Period(Period),
    /// Optimum lot-sizing procedure (PLN-005): later requirements are added to the lot while
    /// the procedure's cost rule says so (`lotsize`); needs the ordering cost and the storage
    /// cost rate of the lot size.
    Optimum(Optimum),
}

/// Optimum lot-sizing procedures (PLN-005, `lotsize::optimum_need`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Optimum {
    /// Least unit cost: add while the cost per unit (ordering + storage) does not rise.
    LeastUnitCost,
    /// Part period balancing: add while the cumulated storage cost stays within the ordering
    /// cost.
    PartPeriod,
    /// Groff: add a requirement while its storage cost per day of coverage stays within the
    /// ordering cost saved (r x days x (days + 1) x daily storage cost <= 2 x ordering cost).
    Groff,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotSize {
    #[serde(default)]
    pub kind: LotKind,
    /// Minimum lot.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub minimum: Decimal,
    /// Maximum lot (zero = none): larger quantities are split into several proposals.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub maximum: Decimal,
    /// Rounding value: lots are rounded up to a multiple of it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounding: Decimal,
    /// Ordering (setup) cost per lot in company currency (optimum procedures).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ordering_cost: Decimal,
    /// Storage cost rate in percent of the stock value per year (optimum procedures).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub storage_pct: Decimal,
}

/// Backflush indicator of the material (PLN-009).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Backflush {
    #[default]
    No,
    Always,
    /// The work centre of the operation decides.
    WorkCenter,
}

/// Requirements strategy (PLN-010).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Strategy {
    /// Net requirements against plant stock.
    #[default]
    MakeToStock,
    /// Each sales-order item is its own planning segment (sales-order stock).
    MakeToOrder,
}

/// Individual / collective requirements of a component (PLN-010).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReqKind {
    /// Follows the parent's segment.
    #[default]
    Both,
    Individual,
    /// Always planned against plant stock.
    Collective,
}

/// How the bill of material and routing are selected (PLN-011).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Selection {
    /// First alternative whose lot-size range holds the quantity (and valid on the date).
    #[default]
    OrderQuantity,
    /// First alternative valid on the explosion date.
    ExplosionDate,
    /// Production version valid on the date and for the quantity.
    ProductionVersion,
}

/// Transactions a plant-specific material status blocks (PLN-012).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Blocked {
    Planning,
    Production,
    Purchasing,
    Costing,
}

/// Planning data of a material in a plant.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPlanning {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub procurement: Procurement,
    /// Special procurement key for planning.
    #[serde(default)]
    pub special: Option<String>,
    /// Special procurement key for costing (default: the planning key) (PLN-003).
    #[serde(default)]
    pub costing_special: Option<String>,
    #[serde(default)]
    pub procedure: Procedure,
    #[serde(default)]
    pub lot: LotSize,
    /// In-house production time, planned delivery time, goods-receipt processing time (days).
    #[serde(default)]
    pub in_house_days: u32,
    #[serde(default)]
    pub delivery_days: u32,
    #[serde(default)]
    pub gr_days: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub safety_stock: Decimal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reorder_level: Decimal,
    /// Assembly scrap in percent of the yield (PLN-008).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub assembly_scrap_pct: Decimal,
    #[serde(default)]
    pub backflush: Backflush,
    #[serde(default)]
    pub strategy: Strategy,
    #[serde(default)]
    pub requirements: ReqKind,
    #[serde(default)]
    pub selection: Selection,
    #[serde(default)]
    pub blocked: BTreeSet<Blocked>,
    /// Follow-up material and the date from which requirements move to it (PLN-013).
    #[serde(default)]
    pub follow_up: Option<(String, Date)>,
    /// Under- / overdelivery tolerance of production orders in percent (PLN-014).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub under_tolerance_pct: Decimal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub over_tolerance_pct: Decimal,
    /// Long-lead item: planned in a long-lead run of a project (PLN-070).
    #[serde(default, skip_serializing_if = "is_false")]
    pub long_lead: bool,
    /// Master schedule item: planned in the first pass (PLN-075).
    #[serde(default, skip_serializing_if = "is_false")]
    pub master_schedule: bool,
    /// Planning time fence (days from the run date): proposals inside it are created firm.
    #[serde(default)]
    pub time_fence_days: u32,
    /// External procurement planned with planned orders instead of requisitions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub external_planned_orders: bool,
    /// Fixed vendor of external procurement.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Costing lot size: the quantity the cost estimate explodes and spreads setup over;
    /// required for an in-house or subcontracted material costed from planning data.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub costing_lot: Decimal,
}

// ---------------------------------------------------------------- bills of material

/// Usage of a bill of material (PLN-020).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BomUsage {
    #[default]
    Production,
    Engineering,
    Costing,
    Universal,
}

/// What a bill of material may be used for (status flags).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomStatus {
    pub planning: bool,
    pub costing: bool,
    pub production: bool,
}

impl Default for BomStatus {
    fn default() -> Self {
        Self { planning: true, costing: true, production: true }
    }
}

/// Item type (PLN-024).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemCategory {
    /// Kept in stock: reserved and issued.
    #[default]
    Stock,
    /// Bought for the order: requisition assigned to the order, not planned.
    NonStock,
    /// Quantity = pieces x product of the sizes (sheet 2.0 m x 1.5 m: 3.0 m2 per piece).
    VariableSize { pieces: Decimal, sizes: Vec<Decimal> },
    /// Information only.
    Text,
}

/// Material provision indicator (PLN-028).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provision {
    #[default]
    Own,
    /// Provided by the customer: not issued from own stock, not costed, not planned.
    Customer,
    /// Provided by the vendor: as above.
    Vendor,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BomItem {
    pub item: u32,
    pub component: String,
    /// Quantity per base quantity of the header; negative = co-product or by-product.
    pub quantity: Decimal,
    #[serde(default)]
    pub category: ItemCategory,
    /// Phantom only in this list (else the component's special procurement decides).
    #[serde(default, skip_serializing_if = "is_false")]
    pub phantom: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scrap_pct: Decimal,
    /// Operation scrap (needs `net_scrap`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub operation_scrap_pct: Decimal,
    /// Net scrap: the header's assembly scrap is not applied to this item.
    #[serde(default, skip_serializing_if = "is_false")]
    pub net_scrap: bool,
    /// Co-product (negative quantity; cost apportioned). A negative item without the flag is
    /// a by-product received at its price.
    #[serde(default, skip_serializing_if = "is_false")]
    pub co_product: bool,
    /// Bulk material: expensed from the line stock, not reserved, not planned per order.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bulk: bool,
    #[serde(default)]
    pub provision: Provision,
    /// Share of the item relevant for costing in percent (100 = all, 0 = not relevant).
    #[serde(default = "hundred")]
    pub cost_pct: Decimal,
    /// Alternative item group and the usage probability of this item in it (PLN-030).
    #[serde(default)]
    pub alt_group: Option<String>,
    #[serde(default)]
    pub probability_pct: Option<Decimal>,
    /// Operation the component is used at (requirement date, backflush).
    #[serde(default)]
    pub operation: Option<u32>,
    /// Lead-time offset in days from the start of the parent (positive = later).
    #[serde(default)]
    pub lead_offset_days: i32,
    #[serde(default)]
    pub storage_location: Option<String>,
    /// Quantity per order regardless of the lot (PLN-035).
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed_quantity: bool,
    /// Special procurement of the item (overrides the component's key) (PLN-036).
    #[serde(default)]
    pub special: Option<String>,
    /// Backflush flag of the item (in addition to the material's indicator).
    #[serde(default, skip_serializing_if = "is_false")]
    pub backflush: bool,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
}

/// Planning segment: plant stock, a sales-order item or a project element.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Segment {
    #[default]
    Plant,
    SalesOrder {
        order: String,
        item: u32,
    },
    Project {
        wbs: String,
    },
    /// Stock provided to a subcontractor (components of subcontract requisitions).
    Vendor {
        vendor: String,
    },
}

impl Segment {
    pub fn is_plant(&self) -> bool {
        matches!(self, Segment::Plant)
    }
    /// Owner key of the special stock of the segment ("order/item", project element, vendor).
    pub fn owner(&self) -> String {
        match self {
            Segment::Plant => String::new(),
            Segment::SalesOrder { order, item } => format!("{order}/{item}"),
            Segment::Project { wbs } => wbs.clone(),
            Segment::Vendor { vendor } => vendor.clone(),
        }
    }
    /// Special stock kind of the segment's stock in the materials area.
    pub fn special(&self) -> &'static str {
        match self {
            Segment::Plant => "",
            Segment::SalesOrder { .. } => "sales_order",
            Segment::Project { .. } => "project",
            Segment::Vendor { .. } => "at_vendor",
        }
    }
}

/// Bill of material of a material in a plant (PLN-020…PLN-023, PLN-032).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bom {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub usage: BomUsage,
    #[serde(default = "first")]
    pub alternative: u32,
    #[serde(default = "one")]
    pub base_quantity: Decimal,
    #[serde(default)]
    pub lot_from: Option<Decimal>,
    #[serde(default)]
    pub lot_to: Option<Decimal>,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
    #[serde(default)]
    pub status: BomStatus,
    /// Order-specific list of a sales-order item or project element (preferred in that segment).
    #[serde(default)]
    pub segment: Option<Segment>,
    pub items: Vec<BomItem>,
    /// Equivalence numbers of the header material and its co-products (apportionment of the
    /// order variance, PLN-100); a material not listed weighs 1.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub apportionment: BTreeMap<String, Decimal>,
}

fn first() -> u32 {
    1
}

// ---------------------------------------------------------------- work centres, routings

/// One standard value of a work centre: the activity type it is charged with and whether it
/// is per lot (setup) or per quantity (PLN-040, PLN-041).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandardValue {
    pub name: String,
    pub activity: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub per_lot: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkCenter {
    pub plant: String,
    pub cost_center: String,
    /// Later cost-centre assignments (valid from the date).
    #[serde(default)]
    pub cost_center_changes: Vec<(Date, String)>,
    pub values: Vec<StandardValue>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub backflush: bool,
}

impl WorkCenter {
    pub fn cost_center_on(&self, date: Date) -> &str {
        let mut cc = self.cost_center.as_str();
        let mut best: Option<Date> = None;
        for (d, c) in &self.cost_center_changes {
            if *d <= date && best.is_none_or(|b| *d >= b) {
                best = Some(*d);
                cc = c.as_str();
            }
        }
        cc
    }
}

/// Confirmation rule of an operation (PLN-043).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Confirmation {
    #[default]
    Optional,
    Required,
    Milestone,
    Impossible,
}

/// Operation control key (PLN-043).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlKey {
    #[serde(default = "yes")]
    pub costing: bool,
    #[serde(default)]
    pub confirmation: Confirmation,
    /// Externally processed operation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub external: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_receipt: bool,
}

fn yes() -> bool {
    true
}

/// External processing data of an operation (PLN-045).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalProcessing {
    pub vendor: String,
    /// Price per operation base quantity, in `currency`.
    pub price: Decimal,
    pub currency: String,
    #[serde(default)]
    pub delivery_days: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SequenceKind {
    #[default]
    Standard,
    /// Parallel sequence: costed and confirmed like the standard one.
    Parallel,
    /// Alternative sequence: not costed (used instead of standard operations when chosen).
    Alternative,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Operation {
    pub number: u32,
    #[serde(default)]
    pub work_center: Option<String>,
    pub control_key: String,
    #[serde(default = "one")]
    pub base_quantity: Decimal,
    /// Standard values, in the order of the work centre's values.
    #[serde(default)]
    pub values: Vec<Decimal>,
    #[serde(default)]
    pub external: Option<ExternalProcessing>,
    #[serde(default)]
    pub sequence: SequenceKind,
    /// Rework operation (PLN-047).
    #[serde(default, skip_serializing_if = "is_false")]
    pub rework: bool,
    /// Operation scrap in percent of the operation's quantity: the following operations are
    /// planned for the quantity less this scrap (PLN-044).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scrap_pct: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routing {
    pub material: String,
    pub plant: String,
    #[serde(default = "first")]
    pub alternative: u32,
    #[serde(default)]
    pub lot_from: Option<Decimal>,
    #[serde(default)]
    pub lot_to: Option<Decimal>,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
    pub operations: Vec<Operation>,
}

/// Production version: a pair of bill of material alternative and routing alternative.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionVersion {
    pub material: String,
    pub plant: String,
    pub version: String,
    pub bom_alternative: u32,
    pub routing_alternative: u32,
    #[serde(default)]
    pub lot_from: Option<Decimal>,
    #[serde(default)]
    pub lot_to: Option<Decimal>,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
}

/// Source of supply for converting requisitions into purchase orders.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Source {
    pub material: String,
    pub plant: String,
    pub vendor: String,
    pub vendor_account: String,
    /// Price per base unit in `currency`.
    pub price: Decimal,
    pub currency: String,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
    /// Fixed source: chosen when several are valid.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fixed: bool,
    /// Scheduling agreement of the source (PLN-065).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreement: Option<String>,
    /// The planning run creates schedule lines of the agreement instead of requisitions.
    #[serde(default, skip_serializing_if = "is_false")]
    pub schedule_lines: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanningConfig {
    /// Document type of planning documents (default: the change document type).
    #[serde(default)]
    pub doc_type: Option<String>,
    #[serde(default)]
    pub materials: Vec<MaterialPlanning>,
    #[serde(default)]
    pub special_procurement: BTreeMap<String, SpecialProcurement>,
    #[serde(default)]
    pub boms: Vec<Bom>,
    /// Usages tried in this order for production and planning (default: production,
    /// universal).
    #[serde(default)]
    pub usage_priority: Vec<BomUsage>,
    #[serde(default)]
    pub work_centers: BTreeMap<String, WorkCenter>,
    #[serde(default)]
    pub control_keys: BTreeMap<String, ControlKey>,
    #[serde(default)]
    pub routings: Vec<Routing>,
    #[serde(default)]
    pub versions: Vec<ProductionVersion>,
    #[serde(default)]
    pub sources: Vec<Source>,
    /// Stock in quality inspection / blocked stock counts as available in planning.
    #[serde(default, skip_serializing_if = "is_false")]
    pub quality_available: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub blocked_available: bool,
    /// Missing-parts check at the release of a production order (PLN-086).
    #[serde(default)]
    pub missing_parts: order::MissingParts,
    /// Account (primary cost type) charged by external operations of production orders.
    #[serde(default)]
    pub external_account: Option<String>,
    /// Cost estimates read the planning data of a material (bill of material, routing,
    /// procurement) instead of controlling's product structure (company setting, PLN-003).
    /// Default (absent): on, the reference behaviour (owner rule 2026-12-14); `Some(false)`
    /// keeps controlling's product structure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub costing_from_planning: Option<bool>,
    /// Overhead sheet (overhead) of cost estimates built from planning data; default the sheet
    /// of the material's product structure in controlling.
    #[serde(default)]
    pub costing_sheet: Option<String>,
    /// Kanban control cycles (PLN-078).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kanban: Vec<kanban::ControlCycle>,
    /// Staging of components to production supply areas (PLN-105).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging: Option<staging::StagingSettings>,
    /// Secondary element settling orders of non-valuated sales-order or project stock to
    /// their object (PLN-099).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_settlement_element: Option<String>,
    /// Master recipes of process orders (PLN-108).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipes: Vec<process::MasterRecipe>,
    /// Converting requisitions keeps the source's price instead of pricing the order line from
    /// the vendor's price records (the earlier behaviour; default off, PLN-082).
    #[serde(default, skip_serializing_if = "is_false")]
    pub source_price_only: bool,
    /// Requisitions for the external operations and non-stock items of a production order
    /// are created only by request, not at the order's release (the earlier behaviour;
    /// default off: created at release, PLN-083).
    #[serde(default, skip_serializing_if = "is_false")]
    pub order_requisitions_by_request: bool,
    /// The variance of an order with co-products goes to price differences only, also for
    /// moving-price outputs (earlier behaviour); default: a moving-price output's stock takes
    /// its share by coverage (reference, MAT-109).
    #[serde(default)]
    pub co_product_variance_to_price_differences: bool,
}

impl PlanningConfig {
    pub(crate) fn doc_type(&self) -> String {
        self.doc_type.clone().unwrap_or_else(|| DOC_CHANGE.to_string())
    }
    pub fn material(&self, material: &str, plant: &str) -> Option<&MaterialPlanning> {
        self.materials.iter().find(|m| m.material == material && m.plant == plant)
    }
    pub(crate) fn usages(&self) -> Vec<BomUsage> {
        if self.usage_priority.is_empty() {
            vec![BomUsage::Production, BomUsage::Universal]
        } else {
            self.usage_priority.clone()
        }
    }
    /// The special procurement of a material (planning key).
    pub fn special(&self, material: &str, plant: &str) -> Option<&SpecialKind> {
        let key = self.material(material, plant)?.special.as_ref()?;
        self.special_procurement.get(key).map(|s| &s.kind)
    }
    pub fn is_phantom(&self, material: &str, plant: &str) -> bool {
        matches!(self.special(material, plant), Some(SpecialKind::Phantom))
    }
}

// ---------------------------------------------------------------- planning objects

/// Kind of a planned order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlannedKind {
    #[default]
    InHouse,
    External,
}

/// A dependent requirement of a planned order (component, quantity, date, segment).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependentReq {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    pub quantity: Decimal,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrder {
    pub number: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    #[serde(default)]
    pub kind: PlannedKind,
    /// Yield (counts as receipt) and assembly scrap on top (total = quantity + scrap).
    pub quantity: Decimal,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scrap: Decimal,
    pub start: Date,
    pub finish: Date,
    /// Date the quantity is available (finish + goods-receipt processing time).
    pub available: Date,
    #[serde(default, skip_serializing_if = "is_false")]
    pub firm: bool,
    /// Quantity converted into production orders.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub converted: Decimal,
    #[serde(default)]
    pub components: Vec<DependentReq>,
    /// Proposal this one was created for directly (direct production, PLN-002): not netted
    /// against stock, kept and replaced with its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Plant that produces the order (production in another plant, PLN-002).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub production_plant: Option<String>,
}

impl PlannedOrder {
    pub fn open(&self) -> Decimal {
        self.quantity - self.converted
    }
}

/// Kind of a purchase requisition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RequisitionKind {
    #[default]
    Standard,
    /// Subcontracting: components to be provided to the vendor.
    Subcontracting,
    StockTransfer {
        from_plant: String,
    },
    Consignment,
    /// Schedule line of a scheduling agreement (PLN-065).
    ScheduleLine {
        agreement: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requisition {
    pub number: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    #[serde(default)]
    pub kind: RequisitionKind,
    pub quantity: Decimal,
    /// Date the order must be placed and the date of delivery.
    pub release: Date,
    pub delivery: Date,
    /// Date the quantity is available (delivery + goods-receipt processing time).
    pub available: Date,
    #[serde(default)]
    pub vendor: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub firm: bool,
    /// Quantity converted into purchase orders.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ordered: Decimal,
    /// Components to provide (subcontracting).
    #[serde(default)]
    pub components: Vec<DependentReq>,
    /// Proposal this one was created for directly (direct procurement, item-level stock
    /// transfer, PLN-002, PLN-036): not netted against stock, kept and replaced with its parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Valuation and account assignment of a requisition entered by hand or created for a
    /// production order (AST-B12, PLN-083). An account-assigned requisition is consumption,
    /// not a receipt into stock: requirements planning neither nets nor deletes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purchase: Option<Box<RequisitionPurchase>>,
}

impl Requisition {
    pub fn open(&self) -> Decimal {
        self.quantity - self.ordered
    }
    /// Account-assigned (bought for an order, a cost centre or a project element).
    pub fn assigned(&self) -> bool {
        self.purchase.as_ref().is_some_and(|p| p.assignment.is_some())
    }
}

/// Valuation and account assignment of a purchase requisition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequisitionPurchase {
    /// Valuation price per base unit in `currency` (company currency when none): the value of
    /// the commitment, and the order price when no source of supply gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// G/L account with a cost centre, an order (internal, maintenance or production order) or
    /// a project element: the purchase order line is assigned the same way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<crate::logistics::AccountAssignment>,
    /// External operation of the production order the requisition was created for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<u32>,
    /// Text of a requisition without material (a service).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A planned independent requirement or a project component requirement (PLN-060).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndependentReq {
    pub id: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub segment: Segment,
    pub date: Date,
    /// Zero deletes the requirement.
    pub quantity: Decimal,
}

/// Requirement date of a sales-order item (its schedule line).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesSchedule {
    pub order: String,
    pub item: u32,
    pub date: Date,
}

// ---------------------------------------------------------------- requests

/// Run of requirements planning (PLN-060…PLN-077).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    /// Planning date ("today"): nothing is scheduled to start before it.
    pub date: Date,
    /// Plant planned; empty = all plants with planning data.
    #[serde(default)]
    pub plant: Option<String>,
    /// Only these materials (and what they need below them); empty = all.
    #[serde(default)]
    pub materials: Vec<String>,
    /// Only these segments (sales-order or project planning); empty = all.
    #[serde(default)]
    pub segments: Vec<Segment>,
    /// Long-lead run: only long-lead materials get proposals (PLN-070).
    #[serde(default, skip_serializing_if = "is_false")]
    pub long_lead_only: bool,
    /// Master-schedule pass only (PLN-075).
    #[serde(default, skip_serializing_if = "is_false")]
    pub master_schedule_only: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirements {
    pub date: Date,
    #[serde(default)]
    pub independent: Vec<IndependentReq>,
    #[serde(default)]
    pub schedules: Vec<SalesSchedule>,
}

/// Manual change of a planned order: create (new number), change quantity / dates, firm,
/// delete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlannedChange {
    /// Manual planned order: firm, components exploded on its start date.
    Create {
        material: String,
        plant: String,
        segment: Segment,
        quantity: Decimal,
        available: Date,
    },
    Firm {
        number: String,
    },
    Delete {
        number: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedOrderChange {
    pub date: Date,
    pub change: PlannedChange,
}

/// Convert requisitions into one purchase order (PLN-082).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRequisitions {
    pub po: String,
    pub date: Date,
    /// Vendor; default the requisitions' fixed vendor or the fixed / only valid source.
    #[serde(default)]
    pub vendor: Option<String>,
    pub items: Vec<RequisitionItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequisitionItem {
    pub requisition: String,
    /// Quantity to order; default the open quantity.
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanningRequest {
    Run(Run),
    Requirements(Requirements),
    PlannedOrder(PlannedOrderChange),
    OrderRequisitions(OrderRequisitions),
    /// Planned order of external procurement into a purchase requisition (PLN-082).
    PlannedToRequisition(convert::PlannedToRequisition),
    /// Requisition entered or changed by hand, with valuation and account assignment
    /// (AST-B12).
    Requisition(Box<convert::ManualRequisition>),
    /// Production orders built from planning master data (PLN-080…PLN-104).
    Production(order::ProductionRequest),
    /// Forecast of a material's consumption into planned independent requirements (PLN-076).
    Forecast(forecast::Forecast),
    /// Kanban signal: container empty (replenishment) or full (PLN-078).
    Kanban(kanban::Signal),
    /// Staging of a reservation item to the production supply area (PLN-105).
    Stage(staging::Stage),
    /// Issue from and receipt into batches (PLN-106).
    Batch(batch::BatchRequest),
    /// Process order from a master recipe (PLN-108).
    Process(process::ProcessOrder),
    /// Repetitive manufacturing: cost collector, backflush, period settlement (PLN-107).
    Repetitive(repetitive::RepetitiveRequest),
}

impl PlanningRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            Self::Run(_) => "PlanningRun",
            Self::Requirements(_) => "PlanningRequirements",
            Self::PlannedOrder(_) => "PlannedOrder",
            Self::OrderRequisitions(_) => "OrderRequisitions",
            Self::PlannedToRequisition(_) => "PlannedToRequisition",
            Self::Requisition(_) => "Requisition",
            Self::Production(x) => x.transaction(),
            Self::Forecast(_) => "PlanningForecast",
            Self::Kanban(_) => "Kanban",
            Self::Stage(_) => "ProductionStaging",
            Self::Batch(batch::BatchRequest::Issue(_)) => "ProductionBatchIssue",
            Self::Batch(batch::BatchRequest::Receive(_)) => "ProductionBatchReceipt",
            Self::Process(_) => "ProcessOrder",
            Self::Repetitive(x) => x.transaction(),
        }
    }
}

// ---------------------------------------------------------------- record and state

/// What a planning document changes (applied in this order: deletions, upserts, quantities
/// converted).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanningRecord {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub independent: Vec<IndependentReq>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<SalesSchedule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delete_planned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delete_requisitions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planned: Vec<PlannedOrder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requisitions: Vec<Requisition>,
    /// Requisition -> quantity ordered by this document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordered: Vec<(String, Decimal)>,
    /// Production orders: creation, withdrawals, confirmations, receipts, changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub production: Vec<order::ProductionEvent>,
    /// Number counter after this document.
    #[serde(default)]
    pub next: u64,
    /// Kanban containers changed by this document (PLN-078).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kanban: Vec<kanban::Container>,
    /// Quantities staged by this document: (order, reservation item, quantity) (PLN-105).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staged: Vec<(String, u32, Decimal)>,
    /// Process orders created by this document: (order, master recipe) (PLN-108).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process: Vec<(String, String)>,
    /// Cost collectors created by this document (PLN-107).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collectors: Vec<repetitive::Collector>,
    /// Quantities reported by this document: (collector, reporting point, quantity) (PLN-107).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reported: Vec<(String, u32, Decimal)>,
}

impl PlanningRecord {
    /// A record a reversal takes back exactly: production withdrawals, confirmations and
    /// receipts, and repetitive backflushes only.
    fn reversible(&self) -> bool {
        (!self.production.is_empty() || !self.reported.is_empty())
            && self.production.iter().all(order::ProductionEvent::reversible)
            && self.independent.is_empty()
            && self.schedules.is_empty()
            && self.delete_planned.is_empty()
            && self.delete_requisitions.is_empty()
            && self.planned.is_empty()
            && self.requisitions.is_empty()
            && self.ordered.is_empty()
            && self.kanban.is_empty()
            && self.staged.is_empty()
            && self.process.is_empty()
            && self.collectors.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanningState {
    pub planned: BTreeMap<String, PlannedOrder>,
    pub requisitions: BTreeMap<String, Requisition>,
    pub independent: BTreeMap<String, IndependentReq>,
    /// (sales order document, item) -> requirement date.
    pub schedules: BTreeMap<(String, u32), Date>,
    pub next: u64,
    /// Production orders with their reservations, operations and progress.
    pub orders: BTreeMap<String, order::OrderPlan>,
    /// Kanban containers by (control cycle, container number) (PLN-078).
    pub kanban: BTreeMap<(String, u32), kanban::Container>,
    /// Quantity staged per (production order, reservation item) (PLN-105).
    pub staged: BTreeMap<(String, u32), Decimal>,
    /// Process orders and their master recipes (PLN-108).
    pub process: BTreeMap<String, String>,
    /// Cost collectors (PLN-107).
    pub collectors: BTreeMap<String, repetitive::Collector>,
    /// Quantity reported per (collector, reporting point) (PLN-107).
    pub reported: BTreeMap<(String, u32), Decimal>,
}

impl PlanningState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(r) = d.reverses.as_ref().and_then(|o| docs.get(o)).and_then(|o| o.planning.as_deref()) {
            for e in &r.production {
                order::apply(&mut self.orders, e, Decimal::NEGATIVE_ONE);
            }
            for (c, p, q) in &r.reported {
                *self.reported.entry((c.clone(), *p)).or_default() -= *q;
            }
        }
        if let Some(r) = d.planning.as_deref() {
            self.record(r);
        }
    }

    fn record(&mut self, r: &PlanningRecord) {
        for i in &r.independent {
            if i.quantity.is_zero() {
                self.independent.remove(&i.id);
            } else {
                self.independent.insert(i.id.clone(), i.clone());
            }
        }
        for s in &r.schedules {
            self.schedules.insert((s.order.clone(), s.item), s.date);
        }
        for n in &r.delete_planned {
            self.planned.remove(n);
        }
        for n in &r.delete_requisitions {
            self.requisitions.remove(n);
        }
        for p in &r.planned {
            self.planned.insert(p.number.clone(), p.clone());
        }
        for q in &r.requisitions {
            self.requisitions.insert(q.number.clone(), q.clone());
        }
        for (n, q) in &r.ordered {
            if let Some(x) = self.requisitions.get_mut(n) {
                x.ordered += *q;
            }
        }
        for e in &r.production {
            order::apply(&mut self.orders, e, Decimal::ONE);
        }
        for c in &r.kanban {
            self.kanban.insert((c.cycle.clone(), c.number), c.clone());
        }
        for (o, i, q) in &r.staged {
            *self.staged.entry((o.clone(), *i)).or_default() += *q;
        }
        for (o, recipe) in &r.process {
            self.process.insert(o.clone(), recipe.clone());
        }
        for c in &r.collectors {
            self.collectors.insert(c.collector.clone(), c.clone());
        }
        for (c, p, q) in &r.reported {
            *self.reported.entry((c.clone(), *p)).or_default() += *q;
        }
        self.next = self.next.max(r.next);
    }
}

// ---------------------------------------------------------------- dispatcher

pub(crate) fn build(cfg: &Config, st: &State, r: &PlanningRequest) -> R<Draft> {
    match r {
        PlanningRequest::Run(x) => mrp::run(cfg, st, x),
        PlanningRequest::Requirements(x) => requirements(cfg, st, x),
        PlanningRequest::PlannedOrder(x) => mrp::planned_change(cfg, st, x),
        PlanningRequest::OrderRequisitions(x) => convert::order_requisitions(cfg, st, x),
        PlanningRequest::PlannedToRequisition(x) => convert::planned_to_requisition(cfg, st, x),
        PlanningRequest::Requisition(x) => convert::manual_requisition(cfg, st, x),
        // Orders of non-valuated sales-order or project stock receive quantity only and settle
        // to their object (PLN-099).
        PlanningRequest::Production(order::ProductionRequest::Receive(x))
            if object_stock::applies(cfg, st, &x.order)
                && x.material.as_ref().is_none_or(|m| st.planning.orders.get(&x.order).is_some_and(|p| p.material == *m)) =>
        {
            object_stock::receive(cfg, st, x)
        }
        // A quantity change of a process order explodes its master recipe again (PLN-108).
        PlanningRequest::Production(c @ order::ProductionRequest::ChangeQuantity(x)) if st.planning.process.contains_key(&x.order) => {
            process::rebuild(cfg, st, &x.order, c)
        }
        PlanningRequest::Production(c @ order::ProductionRequest::Confirm(x)) if object_stock::receives_at_confirmation(cfg, st, x) => {
            object_stock::confirm(cfg, st, c, x)
        }
        PlanningRequest::Production(order::ProductionRequest::Settle(x)) if object_stock::applies(cfg, st, &x.order) => {
            object_stock::settle(cfg, st, x)
        }
        PlanningRequest::Production(x) => order::build(cfg, st, x),
        PlanningRequest::Stage(x) => staging::build(cfg, st, x),
        PlanningRequest::Batch(x) => batch::build(cfg, st, x),
        PlanningRequest::Forecast(x) => forecast::build(cfg, st, x),
        PlanningRequest::Kanban(x) => kanban::build(cfg, st, x),
        PlanningRequest::Process(x) => process::create(cfg, st, x),
        PlanningRequest::Repetitive(x) => repetitive::build(cfg, st, x),
    }
}

pub(crate) fn draft(cfg: &Config, date: Date, text: String, rec: PlanningRecord) -> Draft {
    Draft {
        doc_type: cfg.planning.doc_type(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        event: true,
        planning: Some(Box::new(rec)),
        ..Draft::default()
    }
}

fn requirements(cfg: &Config, st: &State, r: &Requirements) -> R<Draft> {
    if r.independent.is_empty() && r.schedules.is_empty() {
        return Err(Rejection::TooFewLines);
    }
    let mut ids = BTreeSet::new();
    for i in &r.independent {
        if i.id.trim().is_empty() || !ids.insert(i.id.as_str()) {
            return Err(rule(&i.id, "requirement id missing or used twice"));
        }
        crate::engine::material(cfg, &i.material)?;
        if i.quantity < Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        if i.quantity > crate::engine::MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
        if matches!(i.segment, Segment::Vendor { .. }) {
            return Err(rule(&i.id, "a requirement is planned for plant stock, a sales-order item or a project element"));
        }
        if cfg.planning.material(&i.material, &i.plant).is_none() {
            return Err(rule(&i.id, format!("no planning data for {} in plant {}", i.material, i.plant)));
        }
    }
    for s in &r.schedules {
        let ok = st.sales.orders.get(&s.order).is_some_and(|o| o.items.contains_key(&s.item));
        if !ok {
            return Err(rule(&format!("{}/{}", s.order, s.item), "unknown sales-order item"));
        }
    }
    let rec = PlanningRecord { independent: r.independent.clone(), schedules: r.schedules.clone(), next: st.planning.next, ..Default::default() };
    Ok(draft(cfg, r.date, "Planning requirements".to_string(), rec))
}

/// Planning documents are not reversed (a planning record is replaced by the next request),
/// except production withdrawals, confirmations and receipts.
pub(crate) fn reversal_allowed(st: &State, orig: &Document) -> R<()> {
    let Some(rec) = orig.planning.as_deref() else { return Ok(()) };
    if !rec.reversible() {
        return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a planning record is changed by a new planning request" });
    }
    // A confirmation whose failed backflush was postprocessed since (PLN-093): reverse the
    // postprocessing first, so the kept quantity never goes below zero.
    for e in &rec.production {
        if let order::ProductionEvent::BackflushFailed { order, item, quantity } = e {
            let kept = st.planning.orders.get(order).and_then(|o| o.failed.get(item)).copied().unwrap_or_default();
            if *quantity > Decimal::ZERO && kept < *quantity {
                return Err(Rejection::ReversalBlocked {
                    document: orig.number.clone(),
                    reason: "its failed backflush was postprocessed; reverse the postprocessing first",
                });
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- configuration check

/// Consistency of the planning master data: known materials and plants, work centres and
/// control keys; operation scrap only with net scrap; alternative groups adding up to 100 %;
/// no bill of material that contains its own material (directly or below).
pub fn check_config(cfg: &Config) -> Result<(), String> {
    let p = &cfg.planning;
    let mut seen = BTreeSet::new();
    for m in &p.materials {
        if !cfg.materials.contains_key(&m.material) {
            return Err(format!("planning data for unknown material {}", m.material));
        }
        if !seen.insert((m.material.as_str(), m.plant.as_str())) {
            return Err(format!("planning data for {} in {} given twice", m.material, m.plant));
        }
        for k in [&m.special, &m.costing_special].into_iter().flatten() {
            if !p.special_procurement.contains_key(k) {
                return Err(format!("{}: unknown special procurement key {k}", m.material));
            }
        }
    }
    for b in &p.boms {
        if b.base_quantity <= Decimal::ZERO {
            return Err(format!("bill of material {}: base quantity must be positive", b.material));
        }
        let mut groups: BTreeMap<&str, Decimal> = BTreeMap::new();
        for i in &b.items {
            if !cfg.materials.contains_key(&i.component) {
                return Err(format!("bill of material {}: unknown component {}", b.material, i.component));
            }
            if !i.operation_scrap_pct.is_zero() && !i.net_scrap {
                return Err(format!("bill of material {} item {}: operation scrap needs net scrap", b.material, i.item));
            }
            if i.co_product && i.quantity >= Decimal::ZERO {
                return Err(format!("bill of material {} item {}: a co-product has a negative quantity", b.material, i.item));
            }
            if let Some(g) = &i.alt_group {
                *groups.entry(g.as_str()).or_default() += i.probability_pct.unwrap_or_default();
            }
            if let Some(k) = &i.special {
                if !p.special_procurement.contains_key(k) {
                    return Err(format!("bill of material {} item {}: unknown special procurement key {k}", b.material, i.item));
                }
            }
        }
        for (g, s) in groups {
            if s != Decimal::ONE_HUNDRED {
                return Err(format!("bill of material {}: alternative group {g} adds up to {s} %", b.material));
            }
        }
    }
    lotsize::check_config(cfg)?;
    kanban::check_config(cfg)?;
    process::check_config(cfg)?;
    for (id, w) in &p.work_centers {
        if w.cost_center.trim().is_empty() || w.values.is_empty() {
            return Err(format!("work centre {id} has no standard values"));
        }
    }
    for r in &p.routings {
        for o in &r.operations {
            let key = p.control_keys.get(&o.control_key).ok_or_else(|| format!("routing {}: unknown control key {}", r.material, o.control_key))?;
            if o.base_quantity <= Decimal::ZERO {
                return Err(format!("routing {} operation {}: base quantity must be positive", r.material, o.number));
            }
            if key.external {
                if o.external.is_none() {
                    return Err(format!("routing {} operation {}: external processing data missing", r.material, o.number));
                }
                continue;
            }
            let w = o.work_center.as_ref().ok_or_else(|| format!("routing {} operation {}: work centre missing", r.material, o.number))?;
            let wc = p.work_centers.get(w).ok_or_else(|| format!("routing {}: unknown work centre {w}", r.material))?;
            if o.values.len() > wc.values.len() {
                return Err(format!("routing {} operation {}: more standard values than work centre {w} has", r.material, o.number));
            }
        }
    }
    bom::low_level_codes(cfg).map(|_| ()).map_err(|e| format!("{e}"))
}

// ---------------------------------------------------------------- audit

/// Re-derive the planning state from the documents and compare; check that no requisition is
/// ordered beyond its quantity and that each conversion has its purchase-order line.
pub fn audit(st: &State) -> Result<(), String> {
    let mut derived = PlanningState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            derived.apply(d, &st.documents);
        }
    }
    if derived != st.planning {
        return Err("planning state differs from the planning records of the documents".to_string());
    }
    for r in st.planning.requisitions.values() {
        if r.ordered > r.quantity || r.ordered < Decimal::ZERO {
            return Err(format!("requisition {} ordered {} of {}", r.number, r.ordered, r.quantity));
        }
    }
    for p in st.planning.planned.values() {
        if p.converted > p.quantity || p.converted < Decimal::ZERO {
            return Err(format!("planned order {} converted {} of {}", p.number, p.converted, p.quantity));
        }
    }
    // A conversion carries the purchase order it created, with one line per requisition at
    // the quantity ordered.
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let Some(r) = d.planning.as_deref() else { continue };
        if r.ordered.is_empty() {
            continue;
        }
        let Some(po) = d.logistics.as_deref().and_then(|l| l.order.as_ref()) else {
            return Err(format!("{n}: requisitions ordered without a purchase order"));
        };
        let total: Decimal = r.ordered.iter().map(|(_, q)| *q).sum();
        let lines: Decimal = po.lines.iter().map(|l| l.quantity).sum();
        if total != lines || r.ordered.len() != po.lines.len() {
            return Err(format!("{n}: requisition quantities {total} differ from the purchase order {lines}"));
        }
    }
    Ok(())
}
