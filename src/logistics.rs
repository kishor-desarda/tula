//! Logistics on top of the posting engine: purchase-order lines, receipts and invoices against
//! them, stock types and storage locations, delivery costs and invoice controls
//! (packages 1-5 in the materials spec).
//!
//! Design:
//! * One request variant (`Request::Logistics`) carries every logistics request, so the other
//!   areas' request enum stays untouched. Builders live in `po_receipt`, `po_invoice` and
//!   `stock_types`; this module holds the shared data model, the state it derives and the audit.
//! * Everything a logistics document changes besides ledger lines, stock value and GR/IR is
//!   recorded on the document itself (`Document::logistics`). `apply` derives the state from
//!   those records only, and `audit` re-derives it from the documents and compares.
//! * Order lines are keyed "<order>/<item>". Their GR/IR uses the engine's open receipts under
//!   that key, so regrouping, GR/IR maintenance and the GR/IR audit see them unchanged.
//! * Stock types and storage locations are quantity buckets below the plant stock, which
//!   keeps quantity and value. The default bucket (no storage location, unrestricted use) is
//!   implicit: plant stock minus every other valuated bucket. Requests that know nothing of
//!   buckets (the older movements) may only use that default bucket.
//! * Special stocks (consignment, at vendor, at customer, sales order, project) and stock
//!   transport orders plug in through the `special` / `owner` fields of `StockKey` and the
//!   `category` of an order line.

use crate::engine::{decimals, mul, round_to, share, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Add, Neg, Sub};

pub(crate) type R<T> = Result<T, Rejection>;

fn is_zero_dec(d: &Decimal) -> bool {
    d.is_zero()
}

fn is_zero_i32(d: &i32) -> bool {
    *d == 0
}

// ---------------------------------------------------------------- amounts

/// An amount in document, company and group currency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amt {
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

/// Negation without a negative zero (a negative zero does not survive a JSON round trip
/// unchanged, which would change the document hash).
pub(crate) fn flip(d: Decimal) -> Decimal {
    if d.is_zero() {
        Decimal::ZERO
    } else {
        -d
    }
}

impl std::ops::Neg for Amt {
    type Output = Self;
    fn neg(self) -> Self {
        Self { doc: flip(self.doc), local: flip(self.local), group: flip(self.group) }
    }
}

impl std::ops::Add for Amt {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self { doc: self.doc + o.doc, local: self.local + o.local, group: self.group + o.group }
    }
}

impl std::ops::Sub for Amt {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self { doc: self.doc - o.doc, local: self.local - o.local, group: self.group - o.group }
    }
}

impl Amt {
    pub fn is_zero(self) -> bool {
        self.doc.is_zero() && self.local.is_zero() && self.group.is_zero()
    }
    pub(crate) fn times(self, sign: Decimal) -> Self {
        if sign.is_sign_negative() {
            -self
        } else {
            self
        }
    }
}

/// Translation for one document: document currency, translation date, optional fixed rate.
pub(crate) struct Money<'a> {
    pub cfg: &'a Config,
    pub rt: &'a str,
    pub cur: String,
    pub date: Date,
    pub rate: Option<Decimal>,
    pub dd: u32,
    pub dl: u32,
    pub dg: u32,
}

impl<'a> Money<'a> {
    pub fn new(cfg: &'a Config, doc_type: &str, cur: &str, date: Date, rate: Option<Decimal>) -> R<Self> {
        Ok(Self {
            cfg,
            rt: crate::engine::rt_for(cfg, doc_type),
            cur: cur.to_string(),
            date,
            rate: if cur == cfg.local_currency { None } else { rate },
            dd: decimals(cfg, cur)?,
            dl: decimals(cfg, &cfg.local_currency)?,
            dg: decimals(cfg, &cfg.group_currency)?,
        })
    }
    /// A document-currency amount in all three currencies.
    pub fn doc(&self, d: Decimal) -> R<Amt> {
        let d = round_to(d, self.dd);
        let local = match self.rate {
            Some(r) => round_to(mul(d, r)?, self.dl),
            None => translate_rt(self.cfg, self.rt, d, &self.cur, &self.cfg.local_currency, self.date)?,
        };
        let group = to_group(self.cfg, self.rt, d, local, &self.cur, self.date)?;
        Ok(Amt { doc: d, local, group })
    }
    /// A company-currency amount in all three currencies.
    pub fn local(&self, l: Decimal) -> R<Amt> {
        let l = round_to(l, self.dl);
        let doc = match self.rate {
            Some(r) if !r.is_zero() => round_to(crate::engine::div(l, r)?, self.dd),
            _ => translate_rt(self.cfg, self.rt, l, &self.cfg.local_currency, &self.cur, self.date)?,
        };
        let group = translate_rt(self.cfg, self.rt, l, &self.cfg.local_currency, &self.cfg.group_currency, self.date)?;
        Ok(Amt { doc, local: l, group })
    }
    /// An amount in a given currency (delivery-cost conditions may have their own).
    pub fn in_currency(&self, cur: &str, a: Decimal) -> R<Amt> {
        if cur == self.cur {
            self.doc(a)
        } else if cur == self.cfg.local_currency {
            self.local(a)
        } else {
            let l = translate_rt(self.cfg, self.rt, a, cur, &self.cfg.local_currency, self.date)?;
            self.local(l)
        }
    }
    /// `part` of `whole` of an amount, per currency; the whole takes all.
    pub fn part(&self, total: Amt, part: Decimal, whole: Decimal) -> R<Amt> {
        if part == whole {
            return Ok(total);
        }
        if whole.is_zero() {
            return Ok(Amt::default());
        }
        Ok(Amt {
            doc: share(total.doc, part, whole, self.dd)?,
            local: share(total.local, part, whole, self.dl)?,
            group: share(total.group, part, whole, self.dg)?,
        })
    }
}

/// Split `total` over `weights` (largest remainder, exact sum). Zero weights get nothing.
pub(crate) fn allocate(total: Decimal, weights: &[Decimal], dp: u32) -> R<Vec<Decimal>> {
    let sum: Decimal = weights.iter().copied().sum();
    if sum.is_zero() {
        return Ok(weights.iter().map(|_| Decimal::ZERO).collect());
    }
    let mut out = Vec::with_capacity(weights.len());
    let mut left = total;
    let last = weights.iter().rposition(|w| !w.is_zero());
    for (i, w) in weights.iter().enumerate() {
        if Some(i) == last {
            out.push(left);
            left = Decimal::ZERO;
        } else if w.is_zero() {
            out.push(Decimal::ZERO);
        } else {
            let a = share(total, *w, sum, dp)?;
            left -= a;
            out.push(a);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- configuration

/// Stock type: what the stock may be used for. All but the receipt-blocked stock are valuated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum StockType {
    #[default]
    Unrestricted,
    /// Owned and valued, not usable until released.
    Quality,
    /// Owned and valued, not usable (damaged, claim).
    Blocked,
    /// Received with reservation: not owned, not valued, no liability until released.
    ReceiptBlocked,
}

impl StockType {
    pub fn valuated(self) -> bool {
        self != StockType::ReceiptBlocked
    }
}

/// A stock bucket below plant stock. `special` / `owner` identify special stocks (empty = own
/// stock) for the special-stock package.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct StockKey {
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub storage_location: String,
    #[serde(default)]
    pub stock_type: StockType,
    #[serde(default)]
    pub special: String,
    #[serde(default)]
    pub owner: String,
}

impl StockKey {
    pub fn new(material: &str, plant: &str, storage_location: &str, stock_type: StockType) -> Self {
        Self {
            material: material.to_string(),
            plant: plant.to_string(),
            storage_location: storage_location.to_string(),
            stock_type,
            special: String::new(),
            owner: String::new(),
        }
    }
    /// The implicit default bucket (plant stock minus all other valuated buckets).
    pub fn is_default(&self) -> bool {
        self.storage_location.is_empty() && self.stock_type == StockType::Unrestricted && self.special.is_empty()
    }
    /// Part of the valuated plant stock.
    pub fn valuated(&self) -> bool {
        self.stock_type.valuated() && crate::special_stock::in_plant_value(&self.special)
    }
}

/// `alt` units of `unit` equal `base` units of the material's base unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitConversion {
    pub unit: String,
    pub alt: Decimal,
    pub base: Decimal,
}

/// Delivery-cost condition (freight, customs, insurance): its own clearing account, which
/// works like GR/IR for that cost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostCondition {
    pub description: String,
    pub clearing_account: String,
}

/// Quantity-only transfer posting between storage locations and/or stock types (no value).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPosting {
    pub description: String,
    /// Stock type taken from; empty = the request's.
    #[serde(default)]
    pub from: Option<StockType>,
    /// Stock type put into; empty = the request's target (default: same as source).
    #[serde(default)]
    pub to: Option<StockType>,
}

/// Random blocking of invoices for audit: from `threshold` (company currency) up the
/// probability is `pct`; below it falls proportionally.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stochastic {
    pub threshold: Decimal,
    pub pct: Decimal,
}

/// Duplicate invoice check: same vendor, reference and currency (and amount unless ignored).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateCheck {
    #[serde(default)]
    pub off: bool,
    #[serde(default)]
    pub ignore_amount: bool,
    /// Warn instead of refusing.
    #[serde(default)]
    pub warn_only: bool,
    /// Per-vendor duplicate check with configurable criteria (MAT-136). When set, it replaces
    /// the check above (`off`, `ignore_amount` and `warn_only` are not read); when absent the
    /// company keeps the check above.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<DuplicateRules>,
}

/// Duplicate invoice check per vendor. It runs only for an invoice (not a credit memo) with
/// a reference, from a vendor that has the check switched on. A match has the same vendor
/// and reference (ignoring case and blanks) and, unless switched off, the same invoice date;
/// optionally also the same currency and, against posted invoices, the same amount. Posted
/// (not reversed), parked and held invoices are compared. The company is always the same: a
/// configuration is one company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DuplicateRules {
    /// Refuse a duplicate (default: a warning).
    #[serde(default)]
    pub error: bool,
    /// Vendors with the check switched on (none: the check never runs).
    #[serde(default)]
    pub vendors: std::collections::BTreeSet<String>,
    /// Leave the invoice date out of the criteria.
    #[serde(default)]
    pub ignore_date: bool,
    /// Compare the currency too.
    #[serde(default)]
    pub currency: bool,
    /// Compare the amount too (posted invoices only).
    #[serde(default)]
    pub amount: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogisticsConfig {
    /// Base unit per material (information; conversions are relative to it).
    #[serde(default)]
    pub base_units: BTreeMap<String, String>,
    /// Alternative units per material.
    #[serde(default)]
    pub units: BTreeMap<String, Vec<UnitConversion>>,
    /// Decimals of base quantities after unit conversion (default 3).
    #[serde(default)]
    pub quantity_decimals: Option<u32>,
    /// Document type for purchase-order and parked-invoice documents (no ledger lines);
    /// default the change document type.
    #[serde(default)]
    pub order_doc_type: Option<String>,
    #[serde(default)]
    pub conditions: BTreeMap<String, CostCondition>,
    /// Offsetting-key modifier for free-of-charge receipts (default "FOC").
    #[serde(default)]
    pub free_of_charge_modifier: Option<String>,
    /// Quantity-only transfer postings by movement type.
    #[serde(default)]
    pub transfer_postings: BTreeMap<String, TransferPosting>,
    /// Account for small differences between invoice total and lines.
    #[serde(default)]
    pub small_difference_account: Option<String>,
    /// Unplanned delivery costs to this account; none = distributed over the invoice lines.
    #[serde(default)]
    pub unplanned_cost_account: Option<String>,
    /// Invoice reduction (vendor billed too much) clearing account.
    #[serde(default)]
    pub reduction_account: Option<String>,
    /// Prepayment clearing account (vendor liability posted before verification).
    #[serde(default)]
    pub prepayment_account: Option<String>,
    /// Net method for cash discount on invoices against orders (default gross).
    #[serde(default)]
    pub net_discount: bool,
    #[serde(default)]
    pub discount_clearing_account: Option<String>,
    #[serde(default)]
    pub discount_lost_account: Option<String>,
    #[serde(default)]
    pub stochastic: Option<Stochastic>,
    #[serde(default)]
    pub duplicate_check: DuplicateCheck,
    /// Vendor tolerance profiles for small differences and automatic invoice reduction
    /// (MAT-118), by group name. A vendor without a group uses the small-difference key.
    #[serde(default)]
    pub vendor_tolerances: BTreeMap<String, VendorTolerance>,
    /// Tolerance profile of a vendor.
    #[serde(default)]
    pub vendor_tolerance_groups: BTreeMap<String, String>,
    /// Weights, volume and packing per material, for pricing elements calculated by weight,
    /// volume or shipping units (`pricing_bases`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub measures: BTreeMap<String, crate::pricing_bases::MaterialMeasures>,
}

/// Small-difference limits of a vendor tolerance profile (company currency) and its limits
/// for automatic invoice reduction: an invoice whose total is above the lines by more than
/// the small-difference limit is reduced to the lines when the difference is within every
/// reduction limit that is set (absolute in company currency, percentage of the invoice
/// total); none set = no automatic reduction.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorTolerance {
    /// Invoice total above the lines (vendor billed more).
    #[serde(default)]
    pub small_upper: Option<Decimal>,
    /// Invoice total below the lines.
    #[serde(default)]
    pub small_lower: Option<Decimal>,
    #[serde(default)]
    pub reduction_abs: Option<Decimal>,
    #[serde(default)]
    pub reduction_pct: Option<Decimal>,
}

impl VendorTolerance {
    /// Automatic reduction of `small` (document currency; `local` in company currency) on an
    /// invoice total of `gross`.
    pub(crate) fn reduces(&self, local: Decimal, small: Decimal, gross: Decimal) -> R<bool> {
        if self.reduction_abs.is_none() && self.reduction_pct.is_none() {
            return Ok(false);
        }
        let abs_ok = self.reduction_abs.is_none_or(|x| local.abs() <= x);
        let pct_ok = match self.reduction_pct {
            None => true,
            Some(p) if gross.is_zero() => p >= Decimal::ZERO && small.is_zero(),
            Some(p) => crate::engine::div(mul(small.abs(), Decimal::ONE_HUNDRED)?, gross.abs())? <= p,
        };
        Ok(abs_ok && pct_ok)
    }
}

impl LogisticsConfig {
    pub(crate) fn order_doc_type(&self) -> String {
        self.order_doc_type.clone().unwrap_or_else(|| DOC_CHANGE.to_string())
    }
    pub(crate) fn qdp(&self) -> u32 {
        self.quantity_decimals.unwrap_or(3)
    }
}

// ---------------------------------------------------------------- purchase orders

/// Where a non-stock order line is charged: G/L account (default: consumption by the
/// material's class), cost centre and another object (order, project, sales order).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountAssignment {
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub object: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostBasis {
    /// Fixed amount for the whole order quantity (shared by received quantity).
    #[default]
    Fixed,
    /// Percent of the goods value.
    Percent,
    /// Amount per order unit.
    PerUnit,
    /// Per mille of the goods value.
    PerMille,
    /// Amount per gross weight unit of the received quantity (`LogisticsConfig.measures`).
    GrossWeight,
    NetWeight,
    /// Amount per volume unit of the received quantity.
    Volume,
    /// Amount per distance unit (`distance`) for the whole order quantity, shared by the
    /// received quantity like a fixed amount.
    Distance,
    /// Amount per shipping unit of the ordered quantity (packing rounded up), shared by the
    /// received quantity like a fixed amount.
    ShippingUnits,
}

/// Planned delivery cost on an order line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryCost {
    pub condition: String,
    #[serde(default)]
    pub basis: CostBasis,
    pub rate: Decimal,
    /// Vendor who bills the cost (carrier, customs); default the order's vendor.
    #[serde(default)]
    pub vendor: Option<String>,
    /// Currency of fixed / per-unit amounts; default the order currency.
    #[serde(default)]
    pub currency: Option<String>,
    /// Tax code of the cost when it is invoiced (planned delivery costs, MAT-122).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    /// Transport distance (distance-based costs and scales).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<Decimal>,
    /// Two-dimensional scale of the rate (e.g. weight x distance), read with the ordered
    /// quantity's bases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<crate::pricing_bases::Grid>,
}

/// Kind of order line; special procurement (consignment, subcontracting, stock transfer)
/// will add variants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ItemCategory {
    #[default]
    Standard,
    /// Subcontracting: the receipt consumes the components provided to the vendor.
    Subcontracting,
    /// Stock transport order: goods come from another plant of the company.
    StockTransport,
    /// Vendor consignment: the receipt puts the goods into the vendor's consignment stock
    /// (quantity only, no value, no liability); no price and no invoice, the withdrawal is
    /// settled (MAT-062…MAT-065).
    Consignment,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLine {
    pub item: u32,
    #[serde(default)]
    pub category: ItemCategory,
    #[serde(default)]
    pub material: Option<String>,
    pub plant: String,
    #[serde(default)]
    pub storage_location: Option<String>,
    /// Stock type a receipt goes to unless the receipt says otherwise.
    #[serde(default)]
    pub stock_type: StockType,
    /// Ordered quantity in the order unit.
    pub quantity: Decimal,
    /// Order unit; empty = the material's base unit.
    #[serde(default)]
    pub unit: Option<String>,
    /// Price per `price_unit` of `price_uom`, order currency.
    pub price: Decimal,
    #[serde(default)]
    pub price_unit: Option<Decimal>,
    /// Order price unit; empty = the order unit.
    #[serde(default)]
    pub price_uom: Option<String>,
    #[serde(default)]
    pub account_assignment: Option<AccountAssignment>,
    /// A goods receipt is expected (default yes).
    #[serde(default = "yes")]
    pub goods_receipt: bool,
    /// The receipt records quantity only; the invoice posts the cost (account-assigned lines).
    #[serde(default)]
    pub gr_non_valuated: bool,
    /// Receipt-based invoice verification: each invoice line clears specific receipts.
    #[serde(default)]
    pub gr_based: bool,
    #[serde(default)]
    pub free_of_charge: bool,
    /// Returns item: the "receipt" sends goods back, the invoice is a credit.
    #[serde(default)]
    pub returns_item: bool,
    #[serde(default)]
    pub over_tolerance_pct: Option<Decimal>,
    #[serde(default)]
    pub under_tolerance_pct: Option<Decimal>,
    #[serde(default)]
    pub unlimited_over: bool,
    /// No further receipts expected.
    #[serde(default)]
    pub delivery_completed: bool,
    /// Planned delivery date (date variance of invoices).
    #[serde(default)]
    pub delivery_date: Option<Date>,
    /// Price is an estimate (its own price tolerance).
    #[serde(default)]
    pub estimated_price: bool,
    #[serde(default)]
    pub conditions: Vec<DeliveryCost>,
    /// Value limit of a limit item (blanket order line, invoices without receipts).
    #[serde(default)]
    pub limit: Option<Decimal>,
    /// Tax code (used once the tax area is merged).
    #[serde(default)]
    pub tax_code: Option<String>,
    /// Components a subcontract line consumes (per base unit of the part).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<crate::special_stock::Component>,
    /// Supplying plant of a stock transport line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplying_plant: Option<String>,
}

fn yes() -> bool {
    true
}

impl OrderLine {
    pub fn price_unit(&self) -> Decimal {
        self.price_unit.filter(|p| !p.is_zero()).unwrap_or(Decimal::ONE)
    }
    pub fn is_stock(&self) -> bool {
        self.account_assignment.is_none() && self.material.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PurchaseOrder {
    pub po: String,
    pub date: Date,
    pub vendor: String,
    pub vendor_account: String,
    pub currency: String,
    /// Exchange rate fixed on the order (1 order currency = rate company currency).
    #[serde(default)]
    pub fixed_rate: Option<Decimal>,
    #[serde(default)]
    pub terms: Option<String>,
    /// Validity period of a blanket order.
    #[serde(default)]
    pub validity: Option<(Date, Date)>,
    pub lines: Vec<OrderLine>,
}

pub fn line_key(po: &str, item: u32) -> String {
    format!("{po}/{item}")
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogisticsRequest {
    /// Create or change a purchase order (no ledger lines).
    PurchaseOrder(Box<PurchaseOrder>),
    /// Goods receipt, return, cancellation, receipt into / release from receipt-blocked stock.
    Receipt(Box<crate::po_receipt::OrderReceipt>),
    /// Invoice, credit memo, subsequent debit or credit against order lines.
    Invoice(Box<crate::po_invoice::OrderInvoice>),
    /// Park (or hold) an invoice: no ledger posting unless it is a prepayment.
    Park(Box<crate::po_invoice::ParkInvoice>),
    PostParked(crate::po_invoice::PostParked),
    DeleteParked(crate::po_invoice::DeleteParked),
    /// The credit memo that follows an invoice reduction.
    ReductionCreditMemo(crate::po_invoice::ReductionCreditMemo),
    /// Goods movement with storage location and stock type.
    StockMovement(Box<crate::stock_types::StockMovement>),
    /// Movement into, out of or between special stocks.
    Special(Box<crate::special_stock::SpecialMovement>),
    /// Settlement of consignment / pipeline withdrawals with the vendor.
    SpecialSettlement(Box<crate::special_stock::SpecialSettlement>),
    /// More or less component consumption on a subcontract receipt.
    SubcontractAdjustment(crate::special_stock::SubcontractAdjustment),
    /// Two-step transfer between plants or storage locations.
    TwoStep(Box<crate::stock_transfer::TwoStepTransfer>),
    /// Material to material, valuation type to valuation type, batch to batch.
    MaterialTransfer(Box<crate::stock_transfer::MaterialTransfer>),
    /// Goods issue for a stock transport order.
    TransportIssue(Box<crate::stock_transfer::TransportIssue>),
    /// Physical inventory: create a count document, enter counts, post differences.
    CountCreate(Box<crate::phys_inventory::CreateCount>),
    CountEnter(Box<crate::phys_inventory::EnterCount>),
    CountPost(crate::phys_inventory::PostDifferences),
    /// Valuation: price control change, write-down, retroactive revaluation, invoicing plan.
    PriceControlChange(Box<crate::valuation_run::PriceControlChange>),
    WriteDown(Box<crate::valuation_run::WriteDown>),
    Revaluation(Box<crate::valuation_run::Revaluation>),
    InvoicingPlan(Box<crate::valuation_run::InvoicingPlan>),
    /// Goods issue (or its return) charged to an order, project element, sales order or asset.
    Assigned(Box<crate::materials_assign::AssignedMovement>),
    /// GR/IR maintenance with a chosen offset account (MAT-150).
    GrirClear(Box<crate::materials_grir::GrirClear>),
    /// GR/IR regrouping with expected input tax and foreign-currency valuation (MAT-152, 153).
    GrirRegroupRun(crate::materials_regroup::GrirRegroupRun),
    /// Priced orders, contracts, scheduling agreements and vendor rebates (MAT-154..MAT-157).
    Purchasing(Box<crate::purchasing::PurchasingRequest>),
}

pub(crate) fn build(cfg: &Config, st: &State, r: &LogisticsRequest) -> R<Draft> {
    match r {
        LogisticsRequest::PurchaseOrder(o) => {
            crate::materials_nonval::check_order(cfg, o)?;
            crate::po_receipt::purchase_order(cfg, st, &crate::materials_empties::order(cfg, o)?)
        }
        LogisticsRequest::Receipt(x) => {
            let mut d = crate::po_receipt::receipt(cfg, st, &crate::materials_empties::receipt(cfg, st, x)?)?;
            crate::materials_nonval::after_receipt(cfg, st, &mut d)?;
            Ok(d)
        }
        LogisticsRequest::Invoice(x) => {
            let mut d = crate::po_invoice::invoice(cfg, st, x)?;
            crate::withholding::on_order_invoice(cfg, st, &mut d)?;
            Ok(d)
        }
        LogisticsRequest::Park(x) => crate::po_invoice::park(cfg, st, x),
        LogisticsRequest::PostParked(x) => crate::po_invoice::post_parked(cfg, st, x),
        LogisticsRequest::DeleteParked(x) => crate::po_invoice::delete_parked(cfg, st, x),
        LogisticsRequest::ReductionCreditMemo(x) => crate::po_invoice::reduction_credit_memo(cfg, st, x),
        LogisticsRequest::StockMovement(x) => crate::stock_types::movement(cfg, st, x),
        LogisticsRequest::Special(x) => {
            crate::service::loaner::plain_movement_allowed(st, x)?;
            crate::special_stock::movement(cfg, st, x)
        }
        LogisticsRequest::SpecialSettlement(x) => crate::special_stock::settlement(cfg, st, x),
        LogisticsRequest::SubcontractAdjustment(x) => crate::special_stock::adjustment(cfg, st, x),
        LogisticsRequest::TwoStep(x) => crate::stock_transfer::two_step(cfg, st, x),
        LogisticsRequest::MaterialTransfer(x) => crate::stock_transfer::material_transfer(cfg, st, x),
        LogisticsRequest::TransportIssue(x) => crate::stock_transfer::transport_issue(cfg, st, x),
        LogisticsRequest::CountCreate(x) => crate::phys_inventory::create(cfg, st, x),
        LogisticsRequest::CountEnter(x) => crate::phys_inventory::enter(cfg, st, x),
        LogisticsRequest::CountPost(x) => crate::phys_inventory::post(cfg, st, x),
        LogisticsRequest::PriceControlChange(x) => crate::valuation_run::price_control_change(cfg, st, x),
        LogisticsRequest::WriteDown(x) => crate::valuation_run::write_down(cfg, st, x),
        LogisticsRequest::Revaluation(x) => crate::valuation_run::revaluation(cfg, st, x),
        LogisticsRequest::InvoicingPlan(x) => crate::valuation_run::invoicing_plan(cfg, st, x),
        LogisticsRequest::Assigned(x) => crate::materials_assign::movement(cfg, st, x),
        LogisticsRequest::GrirClear(x) => crate::materials_grir::clear(cfg, st, x),
        LogisticsRequest::GrirRegroupRun(x) => crate::materials_regroup::run(cfg, st, x),
        LogisticsRequest::Purchasing(x) => crate::purchasing::build(cfg, st, x),
    }
}

// ---------------------------------------------------------------- document records

/// Change of an order line's quantities.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineDelta {
    pub key: String,
    /// Received (net of returns and cancellations), base unit.
    #[serde(default, skip_serializing_if = "is_zero_dec")]
    pub received: Decimal,
    /// In receipt-blocked stock.
    #[serde(default, skip_serializing_if = "is_zero_dec")]
    pub blocked: Decimal,
    #[serde(default, skip_serializing_if = "is_zero_dec")]
    pub invoiced: Decimal,
    /// Invoiced value in order currency (invoices +, credits -).
    #[serde(default, skip_serializing_if = "is_zero_dec")]
    pub invoiced_amount: Decimal,
    /// Received into quality inspection.
    #[serde(default, skip_serializing_if = "is_zero_dec")]
    pub quality: Decimal,
    /// +1 sets "delivery completed", -1 (its reversal) takes it back.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub completed: i32,
    /// +1 final invoice posted, -1 its reversal.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub final_invoice: i32,
}

/// Change of a receipt item (the open item of one receipt under an order line). The document
/// "" means the document carrying the record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptDelta {
    pub receipt: ItemRef,
    pub key: String,
    pub date: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bill_of_lading: Option<String>,
    #[serde(default)]
    pub storage_location: String,
    #[serde(default)]
    pub stock_type: StockType,
    #[serde(default)]
    pub quantity: Decimal,
    /// GR/IR value of the receipt (goods only).
    #[serde(default)]
    pub value: Amt,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub costs: Vec<(String, Amt)>,
    #[serde(default)]
    pub invoiced: Decimal,
    #[serde(default)]
    pub cleared: Amt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketDelta {
    pub key: StockKey,
    pub quantity: Decimal,
}

/// Change of a delivery-cost position (order line x condition), works like GR/IR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostDelta {
    pub key: String,
    pub condition: String,
    pub vendor: String,
    pub account: String,
    #[serde(default)]
    pub received: Decimal,
    #[serde(default)]
    pub received_value: Amt,
    #[serde(default)]
    pub invoiced: Decimal,
    /// Open (received, not invoiced) value: receipts +, invoices -.
    #[serde(default)]
    pub open: Amt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedInvoice {
    pub invoice: crate::po_invoice::OrderInvoice,
    pub date: Date,
    /// Saved incomplete: not checked.
    #[serde(default)]
    pub held: bool,
    /// Prepayment: vendor item posted at parking, and its amount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prepaid: Option<(ItemRef, Amt)>,
}

/// Add (park) or remove (post, delete) a parked invoice. id "" = this document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkDelta {
    pub id: String,
    pub add: bool,
    pub entry: Box<ParkedInvoice>,
}

/// Invoice reduction awaiting its credit memo.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingReduction {
    pub vendor: String,
    pub vendor_account: String,
    pub currency: String,
    pub amount: Amt,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReductionDelta {
    /// Invoice document ("" = this document).
    pub invoice: String,
    pub add: bool,
    pub entry: PendingReduction,
}

/// Net-method discount held on the discount clearing account for a vendor item
/// (line 0 of document "" = the vendor line of this document).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscountDelta {
    pub item: ItemRef,
    pub amount: Amt,
}

/// What an invoice was, for the duplicate check and the release of blocks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceIndex {
    pub vendor: String,
    #[serde(default)]
    pub reference: Option<String>,
    pub currency: String,
    pub gross: Decimal,
    pub keys: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogisticsRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<PurchaseOrder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<LineDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub receipts: Vec<ReceiptDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stock: Vec<BucketDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub costs: Vec<CostDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parked: Vec<ParkDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reductions: Vec<ReductionDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discounts: Vec<DiscountDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice: Option<InvoiceIndex>,
    /// Special stocks, transfers, inventory and valuation (second materials half).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory: Option<Box<crate::inventory_state::InventoryRecord>>,
}

impl LogisticsRecord {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// Change the delta of an order line (created on first use).
    pub(crate) fn with_line(&mut self, key: &str, f: impl FnOnce(&mut LineDelta)) {
        if let Some(l) = self.lines.iter_mut().find(|l| l.key == key) {
            f(l);
            return;
        }
        let mut l = LineDelta { key: key.to_string(), ..Default::default() };
        f(&mut l);
        self.lines.push(l);
    }
    pub(crate) fn bucket(&mut self, key: StockKey, q: Decimal) {
        if q.is_zero() || key.is_default() {
            return;
        }
        match self.stock.iter_mut().find(|b| b.key == key) {
            Some(b) => b.quantity += q,
            None => self.stock.push(BucketDelta { key, quantity: q }),
        }
        self.stock.retain(|b| !b.quantity.is_zero());
    }
}

// ---------------------------------------------------------------- state

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineStatus {
    pub received: Decimal,
    pub blocked: Decimal,
    pub invoiced: Decimal,
    pub invoiced_amount: Decimal,
    pub quality: Decimal,
    pub completed: i32,
    pub final_invoice: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptItem {
    pub key: String,
    pub date: Date,
    pub delivery_note: Option<String>,
    pub bill_of_lading: Option<String>,
    pub storage_location: String,
    pub stock_type: StockType,
    pub quantity: Decimal,
    pub value: Amt,
    pub costs: BTreeMap<String, Amt>,
    pub invoiced: Decimal,
    pub cleared: Amt,
}

impl ReceiptItem {
    pub fn open_quantity(&self) -> Decimal {
        self.quantity - self.invoiced
    }
    pub fn open_value(&self) -> Amt {
        self.value.sub(self.cleared)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostOpen {
    pub vendor: String,
    pub account: String,
    pub received: Decimal,
    pub received_value: Amt,
    pub invoiced: Decimal,
    pub open: Amt,
}

impl CostOpen {
    pub fn open_quantity(&self) -> Decimal {
        self.received - self.invoiced
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogisticsState {
    pub orders: BTreeMap<String, PurchaseOrder>,
    pub lines: BTreeMap<String, LineStatus>,
    pub receipts: BTreeMap<ItemRef, ReceiptItem>,
    /// Quantity per stock bucket (the default bucket is implicit).
    pub stock: BTreeMap<StockKey, Decimal>,
    pub costs: BTreeMap<(String, String), CostOpen>,
    pub parked: BTreeMap<String, ParkedInvoice>,
    pub reductions: BTreeMap<String, PendingReduction>,
    pub discounts: BTreeMap<ItemRef, Amt>,
    pub invoices: BTreeMap<String, InvoiceIndex>,
    pub inventory: crate::inventory_state::InventoryState,
}

impl LogisticsState {
    /// Order and line of a key.
    pub fn order_line(&self, key: &str) -> Option<(&PurchaseOrder, &OrderLine)> {
        let (po, item) = key.rsplit_once('/')?;
        let item: u32 = item.parse().ok()?;
        let o = self.orders.get(po)?;
        let l = o.lines.iter().find(|l| l.item == item)?;
        Some((o, l))
    }
    pub fn line(&self, key: &str) -> LineStatus {
        self.lines.get(key).cloned().unwrap_or_default()
    }
    /// Quantity of a stock bucket; the default bucket is derived from plant stock.
    pub fn bucket(&self, st: &State, key: &StockKey) -> Decimal {
        if key.is_default() {
            let total = st.stock_of(&key.material, &key.plant).quantity;
            return total - self.explicit_valuated(&key.material, &key.plant);
        }
        self.stock.get(key).copied().unwrap_or_default()
    }
    pub fn explicit_valuated(&self, material: &str, plant: &str) -> Decimal {
        self.stock.iter().filter(|(k, _)| k.material == material && k.plant == plant && k.valuated()).map(|(_, q)| *q).sum()
    }
    /// Quantity of a material in a plant in one stock type (all storage locations).
    pub fn of_type(&self, st: &State, material: &str, plant: &str, t: StockType) -> Decimal {
        let explicit: Decimal = self
            .stock
            .iter()
            .filter(|(k, _)| k.material == material && k.plant == plant && k.stock_type == t && k.special.is_empty())
            .map(|(_, q)| *q)
            .sum();
        if t == StockType::Unrestricted {
            explicit + self.bucket(st, &StockKey::new(material, plant, "", StockType::Unrestricted))
        } else {
            explicit
        }
    }
    /// Receipt items of a line, oldest first.
    pub fn receipts_of(&self, key: &str) -> Vec<(&ItemRef, &ReceiptItem)> {
        let mut v: Vec<_> = self.receipts.iter().filter(|(_, r)| r.key == key).collect();
        v.sort_by(|a, b| (a.1.date, a.0).cmp(&(b.1.date, b.0)));
        v
    }
}

fn resolve(r: &ItemRef, doc: &Document) -> ItemRef {
    if r.document.is_empty() {
        let line = if r.line == 0 { vendor_line(doc).unwrap_or(0) } else { r.line };
        ItemRef { document: doc.number.clone(), line }
    } else {
        r.clone()
    }
}

fn vendor_line(doc: &Document) -> Option<u32> {
    doc.lines.iter().find(|l| l.role == LineRole::Vendor).map(|l| l.no)
}

fn self_or(id: &str, doc: &Document) -> String {
    if id.is_empty() {
        doc.number.clone()
    } else {
        id.to_string()
    }
}

/// Apply a document's logistics record (also used by the audit to re-derive the state).
pub fn apply(s: &mut LogisticsState, d: &Document) {
    let Some(rec) = &d.logistics else { return };
    if let Some(o) = &rec.order {
        s.orders.insert(o.po.clone(), o.clone());
    }
    for l in &rec.lines {
        let e = s.lines.entry(l.key.clone()).or_default();
        e.received += l.received;
        e.blocked += l.blocked;
        e.invoiced += l.invoiced;
        e.invoiced_amount += l.invoiced_amount;
        e.quality += l.quality;
        e.completed += l.completed;
        e.final_invoice += l.final_invoice;
    }
    for r in &rec.receipts {
        let id = resolve(&r.receipt, d);
        let e = s.receipts.entry(id.clone()).or_insert_with(|| ReceiptItem {
            key: r.key.clone(),
            date: r.date,
            delivery_note: r.delivery_note.clone(),
            bill_of_lading: r.bill_of_lading.clone(),
            storage_location: r.storage_location.clone(),
            stock_type: r.stock_type,
            quantity: Decimal::ZERO,
            value: Amt::default(),
            costs: BTreeMap::new(),
            invoiced: Decimal::ZERO,
            cleared: Amt::default(),
        });
        e.quantity += r.quantity;
        e.value = e.value.add(r.value);
        e.invoiced += r.invoiced;
        e.cleared = e.cleared.add(r.cleared);
        for (c, a) in &r.costs {
            let x = e.costs.entry(c.clone()).or_default();
            *x = x.add(*a);
            if x.is_zero() {
                e.costs.remove(c);
            }
        }
        if e.quantity.is_zero() && e.value.is_zero() && e.invoiced.is_zero() && e.cleared.is_zero() && e.costs.is_empty() {
            s.receipts.remove(&id);
        }
    }
    for b in &rec.stock {
        let e = s.stock.entry(b.key.clone()).or_default();
        *e += b.quantity;
        if e.is_zero() {
            s.stock.remove(&b.key);
        }
    }
    for c in &rec.costs {
        let k = (c.key.clone(), c.condition.clone());
        let e = s.costs.entry(k.clone()).or_insert_with(|| CostOpen { vendor: c.vendor.clone(), account: c.account.clone(), ..Default::default() });
        e.received += c.received;
        e.received_value = e.received_value.add(c.received_value);
        e.invoiced += c.invoiced;
        e.open = e.open.add(c.open);
        if e.received.is_zero() && e.invoiced.is_zero() && e.open.is_zero() && e.received_value.is_zero() {
            s.costs.remove(&k);
        }
    }
    for p in &rec.parked {
        let id = self_or(&p.id, d);
        if p.add {
            let mut entry = (*p.entry).clone();
            if let Some((it, a)) = &entry.prepaid {
                entry.prepaid = Some((resolve(it, d), *a));
            }
            s.parked.insert(id, entry);
        } else {
            s.parked.remove(&id);
        }
    }
    for r in &rec.reductions {
        let id = self_or(&r.invoice, d);
        if r.add {
            s.reductions.insert(id, r.entry.clone());
        } else {
            s.reductions.remove(&id);
        }
    }
    for x in &rec.discounts {
        let id = resolve(&x.item, d);
        let e = s.discounts.entry(id.clone()).or_default();
        *e = e.add(x.amount);
        if e.is_zero() {
            s.discounts.remove(&id);
        }
    }
    if let Some(i) = &rec.invoice {
        s.invoices.insert(d.number.clone(), i.clone());
    }
    if let Some(m) = &rec.inventory {
        crate::inventory_state::apply(&mut s.inventory, m, d);
    }
}

// ---------------------------------------------------------------- reversal mirror

/// The record of a reversal: every quantity and value negated; references to "this document"
/// point at the original.
fn mirror(orig: &Document, rec: &LogisticsRecord) -> R<LogisticsRecord> {
    if rec.order.is_some() {
        return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "an order is changed by a new order version, not reversed" });
    }
    let fix = |r: &ItemRef| resolve(r, orig);
    Ok(LogisticsRecord {
        order: None,
        lines: rec
            .lines
            .iter()
            .map(|l| LineDelta {
                key: l.key.clone(),
                received: flip(l.received),
                blocked: flip(l.blocked),
                invoiced: flip(l.invoiced),
                invoiced_amount: flip(l.invoiced_amount),
                quality: flip(l.quality),
                completed: -l.completed,
                final_invoice: -l.final_invoice,
            })
            .collect(),
        receipts: rec
            .receipts
            .iter()
            .map(|r| ReceiptDelta {
                receipt: fix(&r.receipt),
                quantity: flip(r.quantity),
                value: r.value.neg(),
                costs: r.costs.iter().map(|(c, a)| (c.clone(), a.neg())).collect(),
                invoiced: flip(r.invoiced),
                cleared: r.cleared.neg(),
                ..r.clone()
            })
            .collect(),
        stock: rec.stock.iter().map(|b| BucketDelta { key: b.key.clone(), quantity: flip(b.quantity) }).collect(),
        costs: rec
            .costs
            .iter()
            .map(|c| CostDelta {
                received: flip(c.received),
                received_value: c.received_value.neg(),
                invoiced: flip(c.invoiced),
                open: c.open.neg(),
                ..c.clone()
            })
            .collect(),
        parked: rec
            .parked
            .iter()
            .map(|p| {
                let mut entry = (*p.entry).clone();
                if let Some((it, a)) = &entry.prepaid {
                    entry.prepaid = Some((fix(it), *a));
                }
                ParkDelta { id: self_or(&p.id, orig), add: !p.add, entry: Box::new(entry) }
            })
            .collect(),
        reductions: rec
            .reductions
            .iter()
            .map(|r| ReductionDelta { invoice: self_or(&r.invoice, orig), add: !r.add, entry: r.entry.clone() })
            .collect(),
        discounts: rec.discounts.iter().map(|x| DiscountDelta { item: fix(&x.item), amount: x.amount.neg() }).collect(),
        invoice: None,
        inventory: rec.inventory.as_ref().map(|m| Box::new(crate::inventory_state::mirror(orig, m))),
    })
}

// ---------------------------------------------------------------- hook into every posting

fn order_line_refused(st: &State, po: &str) -> R<()> {
    if st.logistics.order_line(po).is_some() {
        return Err(Rejection::PurchaseOrderMismatch {
            po: po.to_string(),
            reason: "order line managed by the order: use the order receipt or invoice request",
        });
    }
    Ok(())
}

/// Runs on every draft before the common checks: keeps the older requests off order lines,
/// mirrors logistics records in reversals, applies the net discount method at payment and
/// checks the stock buckets.
pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    match req {
        Request::GoodsReceipt(r) => order_line_refused(st, &r.po)?,
        Request::VendorInvoice(r) => order_line_refused(st, &r.po)?,
        Request::ReturnToVendor(r) => order_line_refused(st, &r.po)?,
        Request::VendorCredit(r) => order_line_refused(st, &r.po)?,
        Request::GrirMaintenance(r) => grir_maintenance(st, &r.po, d)?,
        Request::Clearing(r) => crate::po_invoice::net_discount_at_clearing(cfg, st, r, d)?,
        _ => {}
    }
    // Every kind of reversal (also into a special period, or a clearing reset and reversed in
    // one step) mirrors the original's logistics record.
    let reversed = crate::engine::reversed_document(req);
    if let Some(orig) = reversed.and_then(|n| st.documents.get(n)) {
        if let Some(rec) = &orig.logistics {
            let m = mirror(orig, rec)?;
            check_reversal(st, rec, &m, &orig.number)?;
            d.logistics = Some(Box::new(m));
        }
    }
    // Vendor rebates accrue with each invoice of the vendor (MAT-157).
    if matches!(req, Request::Logistics(_)) {
        crate::purchasing::accrue_with_invoice(cfg, st, d)?;
    }
    crate::valuation::check_split(cfg, d)?;
    crate::phys_inventory::check_block(st, req, d)?;
    if reversed.is_none() {
        crate::valuation::negative_true_up(cfg, st, d)?;
    }
    check_buckets(cfg, st, d)
}

/// GR/IR maintenance of an order line: not for account-assigned lines; receipt-based lines
/// close their receipt items too.
pub(crate) fn grir_maintenance(st: &State, po: &str, d: &mut Draft) -> R<()> {
    let Some((_, line)) = st.logistics.order_line(po) else { return Ok(()) };
    if !line.is_stock() {
        return Err(Rejection::PurchaseOrderMismatch { po: po.to_string(), reason: "GR/IR maintenance of account-assigned lines is not supported" });
    }
    if line.gr_based {
        let mut rec = LogisticsRecord::default();
        for (id, r) in st.logistics.receipts_of(po) {
            let (q, v) = (r.open_quantity(), r.open_value());
            if q.is_zero() && v.is_zero() {
                continue;
            }
            rec.receipts.push(ReceiptDelta {
                receipt: id.clone(),
                key: po.to_string(),
                date: r.date,
                delivery_note: None,
                bill_of_lading: None,
                storage_location: r.storage_location.clone(),
                stock_type: r.stock_type,
                quantity: Decimal::ZERO,
                value: Amt::default(),
                costs: vec![],
                invoiced: q,
                cleared: v,
            });
        }
        if !rec.is_empty() {
            d.logistics = Some(Box::new(rec));
        }
    }
    Ok(())
}

fn check_reversal(st: &State, rec: &LogisticsRecord, m: &LogisticsRecord, doc: &str) -> R<()> {
    let s = &st.logistics;
    if let Some(x) = &m.inventory {
        crate::inventory_state::check_reversal(st, x, doc)?;
    }
    // A receipt that was invoiced (receipt-based) or returned in part cannot be reversed.
    for r in &rec.receipts {
        if r.quantity > Decimal::ZERO && r.invoiced.is_zero() {
            let id = ItemRef { document: doc.to_string(), line: r.receipt.line };
            let id = if r.receipt.document.is_empty() { id } else { r.receipt.clone() };
            if let Some(item) = s.receipts.get(&id) {
                if !item.invoiced.is_zero() || item.quantity != r.quantity {
                    return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "receipt already invoiced, returned or cancelled" });
                }
            }
        }
    }
    for l in &m.lines {
        let cur = s.line(&l.key);
        if cur.received + l.received < Decimal::ZERO || cur.blocked + l.blocked < Decimal::ZERO || cur.invoiced + l.invoiced < Decimal::ZERO {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "later movements on the order line" });
        }
    }
    for p in &m.parked {
        if !p.add && !s.parked.contains_key(&p.id) {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "parked invoice already posted or deleted" });
        }
    }
    for r in &m.reductions {
        if !r.add && !s.reductions.contains_key(&r.invoice) {
            return Err(Rejection::ReversalBlocked { document: doc.to_string(), reason: "reverse the reduction credit memo first" });
        }
    }
    Ok(())
}

/// Every bucket stays non-negative, and the implicit default bucket too: plant stock minus
/// the other valuated buckets. Requests without buckets (older movements) use it alone.
pub(crate) fn check_buckets(cfg: &Config, st: &State, d: &Draft) -> R<()> {
    let s = &st.logistics;
    let empty = Vec::new();
    let buckets = d.logistics.as_ref().map_or(&empty, |r| &r.stock);
    let mut touched: BTreeSet<(String, String)> = BTreeSet::new();
    for x in &d.stock {
        touched.insert((x.material.clone(), x.plant.clone()));
    }
    for b in buckets {
        touched.insert((b.key.material.clone(), b.key.plant.clone()));
        let now = s.stock.get(&b.key).copied().unwrap_or_default();
        if now + b.quantity < Decimal::ZERO {
            return Err(Rejection::InsufficientStock {
                material: b.key.material.clone(),
                plant: b.key.plant.clone(),
                available: now,
                requested: -b.quantity,
            });
        }
    }
    for (m, p) in touched {
        let total = st.stock_of(&m, &p).quantity;
        let explicit = s.explicit_valuated(&m, &p);
        let dq: Decimal = d.stock.iter().filter(|x| x.material == m && x.plant == p).map(|x| x.quantity).sum();
        let db: Decimal = buckets.iter().filter(|b| b.key.material == m && b.key.plant == p && b.key.valuated()).map(|b| b.quantity).sum();
        let after = total + dq - explicit - db;
        if after < Decimal::ZERO && !crate::valuation::negative_allowed(cfg, &m, &p) {
            return Err(Rejection::InsufficientStock { material: m, plant: p, available: total - explicit, requested: (total - explicit) - after });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- audit

fn bal(st: &State, acc: &str) -> (Decimal, Decimal) {
    let b = st.balance(acc);
    (b.local, b.group)
}

/// Re-derive the logistics state from the documents and check its invariants.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = LogisticsState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            apply(&mut s, d);
        }
    }
    if s != st.logistics {
        return Err("logistics state differs from the documents".into());
    }
    // Buckets: none negative; the other valuated buckets fit into plant stock.
    let mut plants: BTreeSet<(String, String)> = BTreeSet::new();
    for (k, q) in &s.stock {
        if *q < Decimal::ZERO {
            return Err(format!("negative stock bucket {k:?}: {q}"));
        }
        plants.insert((k.material.clone(), k.plant.clone()));
    }
    for (m, p) in &plants {
        let total = st.stock_of(m, p).quantity;
        if s.explicit_valuated(m, p) > total && !crate::valuation::negative_allowed(cfg, m, p) {
            return Err(format!("stock buckets of {m}/{p} exceed plant stock {total}"));
        }
    }
    // Receipt-blocked stock equals what the order lines hold in it.
    let mut blocked: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for (key, l) in &s.lines {
        if l.received < Decimal::ZERO || l.blocked < Decimal::ZERO || l.invoiced < Decimal::ZERO {
            return Err(format!("order line {key} has negative quantities: {l:?}"));
        }
        let Some((_, ol)) = s.order_line(key) else {
            return Err(format!("order line {key} has movements but no order"));
        };
        if let Some(m) = &ol.material {
            *blocked.entry((m.clone(), ol.plant.clone())).or_default() += l.blocked;
        }
        // Receipt items add up to the received quantity.
        let items = s.receipts_of(key);
        let q: Decimal = items.iter().map(|(_, r)| r.quantity).sum();
        if q != l.received {
            return Err(format!("order line {key}: receipts {q} but received {}", l.received));
        }
        // Receipt-based lines: the receipts' open values are the line's GR/IR.
        if ol.gr_based && !ol.gr_non_valuated && !ol.free_of_charge {
            let (oq, ov) = items.iter().fold((Decimal::ZERO, Amt::default()), |a, (_, r)| (a.0 + r.open_quantity(), a.1.add(r.open_value())));
            let o = st.open_receipts.get(key);
            let (gq, gv) = o.map_or((Decimal::ZERO, Amt::default()), |o| (o.quantity, Amt { doc: o.doc, local: o.local, group: o.group }));
            if oq != gq || ov != gv {
                return Err(format!("order line {key}: receipt items {oq}/{ov:?} differ from GR/IR {gq}/{gv:?}"));
            }
        }
    }
    let mut bucket_blocked: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for (k, q) in &s.stock {
        if k.stock_type == StockType::ReceiptBlocked {
            *bucket_blocked.entry((k.material.clone(), k.plant.clone())).or_default() += *q;
        }
    }
    blocked.retain(|_, q| !q.is_zero());
    if blocked != bucket_blocked {
        return Err(format!("receipt-blocked stock {bucket_blocked:?} differs from the order lines {blocked:?}"));
    }
    // Clearing accounts equal their open positions.
    let mut expect: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for c in cfg.logistics.conditions.values() {
        expect.entry(c.clearing_account.clone()).or_default();
    }
    for c in s.costs.values() {
        let e = expect.entry(c.account.clone()).or_default();
        e.0 -= c.open.local;
        e.1 -= c.open.group;
    }
    let mut add = |acc: &Option<String>, l: Decimal, g: Decimal| {
        if let Some(a) = acc {
            let e = expect.entry(a.clone()).or_default();
            e.0 += l;
            e.1 += g;
        }
    };
    let lc = &cfg.logistics;
    add(&lc.reduction_account, Decimal::ZERO, Decimal::ZERO);
    add(&lc.prepayment_account, Decimal::ZERO, Decimal::ZERO);
    add(&lc.discount_clearing_account, Decimal::ZERO, Decimal::ZERO);
    for r in s.reductions.values() {
        add(&lc.reduction_account, r.amount.local, r.amount.group);
    }
    for p in s.parked.values() {
        if let Some((_, a)) = &p.prepaid {
            add(&lc.prepayment_account, a.local, a.group);
        }
    }
    for a in s.discounts.values() {
        add(&lc.discount_clearing_account, a.local, a.group);
    }
    for (acc, e) in &expect {
        if bal(st, acc) != *e {
            return Err(format!("clearing account {acc}: ledger {:?} but open positions {e:?}", bal(st, acc)));
        }
    }
    crate::inventory_state::audit(cfg, st)
}

// ---------------------------------------------------------------- units

/// Convert a quantity in `unit` of a material to its base unit (rounded to the quantity
/// decimals). No unit, or the base unit, converts 1:1.
pub fn to_base(cfg: &Config, material: Option<&str>, unit: Option<&str>, q: Decimal) -> R<Decimal> {
    let Some(u) = unit.filter(|u| !u.is_empty()) else { return Ok(q) };
    let Some(m) = material else { return Ok(q) };
    if cfg.logistics.base_units.get(m).is_some_and(|b| b == u) {
        return Ok(q);
    }
    let c = cfg
        .logistics
        .units
        .get(m)
        .and_then(|v| v.iter().find(|c| c.unit == u))
        .ok_or_else(|| Rejection::UnknownUnit { material: m.to_string(), unit: u.to_string() })?;
    if c.alt.is_zero() {
        return Err(Rejection::UnknownUnit { material: m.to_string(), unit: u.to_string() });
    }
    Ok(round_to(crate::engine::div(mul(q, c.base)?, c.alt)?, cfg.logistics.qdp()).normalize())
}

/// Convert a base quantity into `unit` (not rounded: used for values).
pub fn from_base(cfg: &Config, material: Option<&str>, unit: Option<&str>, q: Decimal) -> R<Decimal> {
    let Some(u) = unit.filter(|u| !u.is_empty()) else { return Ok(q) };
    let Some(m) = material else { return Ok(q) };
    if cfg.logistics.base_units.get(m).is_some_and(|b| b == u) {
        return Ok(q);
    }
    let c = cfg
        .logistics
        .units
        .get(m)
        .and_then(|v| v.iter().find(|c| c.unit == u))
        .ok_or_else(|| Rejection::UnknownUnit { material: m.to_string(), unit: u.to_string() })?;
    if c.base.is_zero() {
        return Err(Rejection::UnknownUnit { material: m.to_string(), unit: u.to_string() });
    }
    crate::engine::div(mul(q, c.alt)?, c.base)
}

/// Order value of a base quantity: quantity in the order price unit x price / price unit.
pub fn line_value(cfg: &Config, line: &OrderLine, q_base: Decimal, dp: u32) -> R<Decimal> {
    let m = line.material.as_deref();
    let pu = line.price_uom.as_deref().or(line.unit.as_deref());
    let qp = from_base(cfg, m, pu, q_base)?;
    Ok(round_to(crate::engine::div(mul(qp, line.price)?, line.price_unit())?, dp))
}

/// Ordered quantity in base units.
pub fn ordered_base(cfg: &Config, line: &OrderLine) -> R<Decimal> {
    to_base(cfg, line.material.as_deref(), line.unit.as_deref(), line.quantity)
}
