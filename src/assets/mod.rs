//! Fixed-asset accounting: asset register, depreciation calculation, depreciation run, asset
//! year close and reports (area assets and controlling part A, the assets and controlling spec).
//!
//! Design (same rules as the rest of the engine):
//! * Asset masters, classes, keys, areas and transaction types are configuration.
//! * Every value change of an asset is recorded on the posting document as `AssetValue`s (one
//!   per asset, depreciation book and value kind), next to the ledger lines it causes. The state
//!   keeps an index of them; `audit` re-derives it from the documents and reconciles every
//!   asset balance-sheet account with the register.
//! * Planned depreciation is never stored: `calc::simulate` recomputes it from the values and
//!   the terms, so a back-dated change or a changed key is always reflected; the run posts the
//!   difference between planned and posted.

mod bounds;
pub mod calc;
pub mod config;
mod derived;
pub mod gst;
pub mod post;
pub mod report;
pub mod run;
pub mod sale_tax;
pub mod sample;

pub use config::*;

use crate::engine::{fiscal, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) type R<T> = Result<T, Rejection>;

/// Why an asset request was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssetError {
    UnknownAsset(String),
    UnknownArea(String),
    UnknownClass(String),
    UnknownKey(String),
    UnknownType(String),
    NoTerms { asset: String, area: String },
    NoLife { asset: String, area: String },
    NoAccount { group: String, area: String, key: AssetKey },
    TypeNotAllowed { ttype: String, reason: &'static str },
    Blocked(String),
    MarkedForDeletion(String),
    ClassLocked(String),
    Deactivated(String),
    YearClosed(i32),
    YearNotOpen(i32),
    LegacyClosed,
    ReasonRequired,
    UnknownReason(String),
    NothingToRetire(String),
    ShareTooLarge,
    Sign { asset: String, area: String, value: &'static str, amount: Decimal },
    LowValueLimit { asset: String, area: String, amount: Decimal, limit: Decimal },
    WriteUpCap { asset: String, area: String, max: Decimal },
    RunSequence { expected: Option<(i32, u32)>, requested: (i32, u32) },
    NotPostingPeriod(u32),
    RunErrors(Vec<String>),
    NoOpenLines(String),
    NotFullyDistributed { line: ItemRef, rest: Decimal },
    NoReceipt(String),
    ReceiptExceeded { po: String, open: Decimal, requested: Decimal },
    DownPaymentExceeded { open: Decimal, requested: Decimal },
    LeaseNotCapitalised(String),
    LeasePayment { asset: String, due: Date, reason: &'static str },
    CurrencyMismatch,
    ReversalBlocked(String),
    Other(String),
}

pub(crate) fn fail<T>(e: AssetError) -> R<T> {
    Err(Rejection::Asset(e))
}

// ---------------------------------------------------------------- values on documents

/// Value kinds of the asset register.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    /// Acquisition and production cost.
    Cost,
    DownPayment,
    /// Investment support / grant deducted from cost (negative).
    Grant,
    /// Revaluation of the gross carrying amount (revaluation model).
    Revaluation,
    /// Accumulated ordinary depreciation (negative = depreciation).
    Ordinary,
    Special,
    Unplanned,
    WriteUp,
    /// Manual depreciation of a period: replaces the calculated amount (instruction only, it
    /// is posted by the run as ordinary depreciation).
    Manual,
    /// Revaluation reserve of the asset (equity; negative = credit balance).
    RevaluationReserve,
    /// Revaluation losses taken to profit and loss (positive), reversed first by later increases.
    RevaluationPl,
    /// Deferred government grant (liability; negative = credit balance).
    GrantDeferred,
    /// Ind AS 116 lease liability (negative = credit balance).
    LeaseLiability,
    /// Sale proceeds of a retirement (statistical; reduce an income-tax block).
    Proceeds,
    /// Gain (+) or loss (-) on retirement per area (statistical).
    GainLoss,
}

impl Kind {
    /// Kinds that make up the acquisition value (APC).
    pub fn is_apc(self) -> bool {
        matches!(self, Kind::Cost | Kind::Grant | Kind::Revaluation)
    }
    /// Balance-sheet kinds reconciled with the ledger and the account key they post to.
    pub fn key(self) -> Option<AssetKey> {
        Some(match self {
            Kind::Cost => AssetKey::Cost,
            Kind::DownPayment => AssetKey::DownPayment,
            Kind::Grant => AssetKey::Grant,
            Kind::Revaluation => AssetKey::Revaluation,
            Kind::Ordinary => AssetKey::AccOrdinary,
            Kind::Special => AssetKey::AccSpecial,
            Kind::Unplanned | Kind::WriteUp => AssetKey::AccUnplanned,
            Kind::RevaluationReserve => AssetKey::RevaluationReserve,
            Kind::GrantDeferred => AssetKey::GrantDeferred,
            Kind::LeaseLiability => AssetKey::LeaseLiability,
            Kind::Manual | Kind::RevaluationPl | Kind::Proceeds | Kind::GainLoss => return None,
        })
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One value change of one asset in one depreciation book.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetValue {
    pub asset: String,
    pub area: String,
    /// Transaction type.
    pub ttype: String,
    pub kind: Kind,
    pub column: Column,
    pub value_date: Date,
    /// Register value in area currency (signed: depreciation negative).
    pub amount: Decimal,
    /// Amount posted to the ledger by this document for this value (company currency).
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub ledger: Decimal,
    /// Calculated depreciation posted (counts as "posted" against the plan).
    #[serde(default, skip_serializing_if = "is_false")]
    pub expense: bool,
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub quantity: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    /// Construction-in-progress line (or scheduled lease payment) this value settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settles: Option<ItemRef>,
    /// Original capitalisation date carried by a transfer, legacy or affiliated acquisition:
    /// life already used is counted from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_date: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Partner (vendor, customer, affiliated company).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
}

impl AssetValue {
    pub fn new(asset: &str, area: &str, ttype: &str, kind: Kind, column: Column, value_date: Date, amount: Decimal) -> Self {
        Self {
            asset: asset.to_string(),
            area: area.to_string(),
            ttype: ttype.to_string(),
            kind,
            column,
            value_date,
            amount,
            ledger: Decimal::ZERO,
            expense: false,
            quantity: Decimal::ZERO,
            cost_center: None,
            settles: None,
            orig_date: None,
            reason: None,
            partner: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunMode {
    /// The next posting period.
    #[default]
    Next,
    /// The last period again: posts only differences.
    Repeat,
    /// After an interruption. Postings are atomic here, so a run never stops half-way;
    /// a restart posts what is missing, like a repeat.
    Restart,
    /// Only unplanned depreciation, in any open period; does not move the run sequence.
    Unplanned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    pub fiscal_year: i32,
    pub period: u32,
    pub mode: RunMode,
}

/// Goods received for an asset purchase order, not yet invoiced (company currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetGrir {
    pub po: String,
    pub asset: String,
    pub quantity: Decimal,
    pub local: Decimal,
}

/// Asset part of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetPosting {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<AssetValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grir: Vec<AssetGrir>,
}

/// A value in the state index, with the document that carried it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub document: String,
    /// 1-based position of the value on the document (line-item reference for settlement).
    pub index: u32,
    pub fiscal_year: i32,
    pub period: u32,
    pub date: Date,
    pub value: AssetValue,
}

impl Entry {
    pub fn item(&self) -> ItemRef {
        ItemRef { document: self.document.clone(), line: self.index }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrirBalance {
    pub asset: String,
    pub quantity: Decimal,
    pub local: Decimal,
}

// ---------------------------------------------------------------- requests

/// Input tax line of an invoice; non-deductible tax is capitalised (AST-033).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxLine {
    pub account: String,
    pub amount: Decimal,
    #[serde(default = "yes")]
    pub deductible: bool,
}

fn yes() -> bool {
    true
}

/// Offsetting entry of an acquisition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Offset {
    Vendor {
        account: String,
        partner: String,
    },
    /// Acquisition clearing account (open items), e.g. invoice entered elsewhere.
    Clearing,
    /// Own work capitalised.
    InHouse,
    /// Capitalised borrowing costs (Ind AS 23).
    BorrowingCost,
    /// Inter-company clearing with an affiliated company.
    Affiliated {
        company: String,
    },
    /// A typed account (bank, decommissioning provision, ...); must not be automatic-only.
    Account(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acquisition {
    pub asset: String,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    #[serde(default)]
    pub ttype: Option<String>,
    pub currency: String,
    /// Net amount in document currency; negative = credit memo (AST-031).
    pub amount: Decimal,
    pub offset: Offset,
    #[serde(default)]
    pub quantity: Option<Decimal>,
    /// Area amounts in area currency (AST-037); others follow the leading area.
    #[serde(default)]
    pub area_amounts: BTreeMap<String, Decimal>,
    /// Accumulated depreciation taken over with the asset (gross method, AST-026), positive.
    #[serde(default)]
    pub accumulated: Option<Decimal>,
    /// Original acquisition date of an asset taken over (life already used counts from it).
    #[serde(default)]
    pub orig_date: Option<Date>,
    #[serde(default)]
    pub tax: Vec<TaxLine>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Share {
    Full,
    /// Share of the acquisition value of the leading area.
    Amount(Decimal),
    Percent(Decimal),
    Quantity(Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireItem {
    pub asset: String,
    pub share: Share,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Proceeds {
    /// Scrapping: no revenue.
    Scrap,
    /// Sale with customer: net amount plus output tax lines.
    Customer { account: String, partner: String, amount: Decimal, tax: Vec<TaxLine> },
    /// Sale without customer: revenue against the retirement clearing account.
    Clearing(Decimal),
    /// Sale to an affiliated company against the inter-company clearing account.
    Affiliated { company: String, amount: Decimal },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevenueSplit {
    #[default]
    ByCost,
    ByNetBookValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retirement {
    pub items: Vec<RetireItem>,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    #[serde(default)]
    pub ttype: Option<String>,
    pub proceeds: Proceeds,
    #[serde(default)]
    pub split: RevenueSplit,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
    /// Output tax on the sale of used capital goods (AST-058): the higher of tax on the
    /// transaction value and the input tax credit taken reduced by
    /// `AssetConfig::used_goods_rule` since the invoice (e.g. India: 5 points per quarter or
    /// part); added to the customer's tax lines on the given account.
    #[serde(default)]
    pub used_goods_gst: Option<gst::UsedGoodsGst>,
    /// Output GST by the tax module on a sale to a customer (tax code or determination, tax
    /// lines and tax items for the return); fields given here win over the company default
    /// (`AssetConfig::sale_tax`). Not together with typed tax lines or `used_goods_gst`; for
    /// used capital goods by the tax module set `SaleTax::used_goods` (AST-117).
    #[serde(default)]
    pub output_tax: Option<sale_tax::SaleTax>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub from: String,
    pub to: String,
    pub share: Share,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    #[serde(default)]
    pub ttype: Option<String>,
    /// Move the values of this area only (AST-067).
    #[serde(default)]
    pub area: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChangeKind {
    /// Impairment (Ind AS 36); posted by the next depreciation run.
    Unplanned,
    /// Reversal of impairment, capped at the value without impairment (Ind AS 36 ¶117).
    WriteUp,
    /// Revaluation model (Ind AS 16 ¶31): positive increase, negative decrease.
    Revaluation,
    /// Manual ordinary depreciation for the period of the value date (replaces the plan).
    Manual,
    /// Adjustment of one value kind in selected areas (AST-067, 073, 074).
    Adjustment(Kind),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueChange {
    pub asset: String,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    #[serde(default)]
    pub ttype: Option<String>,
    pub kind: ChangeKind,
    pub amount: Decimal,
    /// Areas to change; empty = every area the transaction type allows.
    #[serde(default)]
    pub areas: Vec<String>,
    /// Offset account of an adjustment in an area that posts.
    #[serde(default)]
    pub offset_account: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    pub asset: String,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    /// Positive grant amount (company currency).
    pub amount: Decimal,
    /// Bank or receivable from the government (received) / payable (repaid).
    pub offset_account: String,
    /// Repayment of the grant (Ind AS 20 ¶32).
    #[serde(default)]
    pub repayment: bool,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPayment {
    pub asset: String,
    pub date: Date,
    pub vendor_account: String,
    pub vendor: String,
    pub amount: Decimal,
    /// Bank account paid from (payment); ignored when clearing.
    #[serde(default)]
    pub bank_account: String,
    /// Clear the down payment against the final invoice (vendor debit, capital advance credit).
    #[serde(default)]
    pub clear: bool,
    #[serde(default)]
    pub text: String,
    /// Special-ledger indicator; default `AssetConfig.down_payment_indicator`.
    #[serde(default)]
    pub indicator: Option<String>,
    /// Payment: the down-payment request it pays (cleared; a rest stays requested).
    #[serde(default)]
    pub request: Option<ItemRef>,
    /// Payment: input tax on the advance (special-ledger framework, reversed on clearing).
    #[serde(default)]
    pub tax: Vec<crate::special::DownPaymentTax>,
    /// Clearing: the final invoice (open vendor item on `vendor_account`); required.
    #[serde(default)]
    pub invoice: Option<ItemRef>,
    /// Clearing: the advances used, oldest first; empty = the open advances of this vendor
    /// for this asset, oldest first, until `amount` is used.
    #[serde(default)]
    pub advances: Vec<ItemRef>,
}

/// Costs or revenue after the asset was retired (AST-032).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AfterRetirement {
    pub asset: String,
    pub date: Date,
    pub revenue: bool,
    pub amount: Decimal,
    pub offset_account: String,
    #[serde(default)]
    pub partner: Option<String>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Receiver {
    Asset(String),
    CostCenter { account: String, cost_center: String },
    Account(String),
}

/// Settlement rule: percentage, equivalence number or amount (AST-042).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettleRule {
    pub receiver: Receiver,
    #[serde(default)]
    pub pct: Option<Decimal>,
    #[serde(default)]
    pub equivalence: Option<Decimal>,
    #[serde(default)]
    pub amount: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settlement {
    pub cwip: String,
    pub date: Date,
    /// Put-to-use date of the receivers.
    #[serde(default)]
    pub value_date: Option<Date>,
    /// Line items to settle; empty = all open lines (summary settlement).
    #[serde(default)]
    pub lines: Vec<ItemRef>,
    pub rules: Vec<SettleRule>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetGoodsReceipt {
    pub po: String,
    pub asset: String,
    pub date: Date,
    pub quantity: Decimal,
    /// Order value of the quantity, document currency.
    pub amount: Decimal,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetInvoice {
    pub po: String,
    pub asset: String,
    pub date: Date,
    pub vendor_account: String,
    pub vendor: String,
    pub quantity: Decimal,
    pub amount: Decimal,
    pub currency: String,
    /// The order line has a valuated goods receipt (GR/IR cleared); else the invoice posts
    /// the asset (AST-024).
    pub valuated_receipt: bool,
    #[serde(default)]
    pub tax: Vec<TaxLine>,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationRun {
    pub fiscal_year: i32,
    pub period: u32,
    #[serde(default)]
    pub mode: RunMode,
    /// Posting date; default the last day of the period.
    #[serde(default)]
    pub date: Option<Date>,
}

/// Post acquisition values of areas that post periodically (AST-106).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodicPosting {
    pub date: Date,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyValues {
    pub cost: Decimal,
    /// Accumulated ordinary depreciation at the start of the take-over year (positive).
    #[serde(default)]
    pub ordinary: Decimal,
    #[serde(default)]
    pub special: Decimal,
    #[serde(default)]
    pub unplanned: Decimal,
    /// Ordinary depreciation already posted in the take-over year before go-live (positive).
    #[serde(default)]
    pub current_ordinary: Decimal,
    #[serde(default)]
    pub quantity: Decimal,
}

/// Legacy asset data transfer (AST-114).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Legacy {
    pub asset: String,
    /// Take-over date (posting date of the transfer document).
    pub date: Date,
    pub areas: BTreeMap<String, LegacyValues>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseStart {
    pub asset: String,
    pub date: Date,
    /// Account paid from for initial direct costs.
    #[serde(default)]
    pub offset_account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasePayment {
    pub asset: String,
    pub date: Date,
    /// Due date of the scheduled payment paid.
    pub due: Date,
    pub offset_account: String,
}

/// Inter-company transfer variant (AST-065, 066).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IcVariant {
    /// Cost and accumulated depreciation move; no gain.
    Gross,
    /// Net book value becomes the new cost; no gain.
    Net,
    /// Sale at this price: gain or loss in the sender, acquisition at the price in the receiver.
    WithRevenue(Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcTransfer {
    pub asset: String,
    pub receiver_asset: String,
    pub date: Date,
    #[serde(default)]
    pub value_date: Option<Date>,
    pub share: Share,
    pub variant: IcVariant,
    #[serde(default)]
    pub sender_type: Option<String>,
    #[serde(default)]
    pub receiver_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetRequest {
    Acquisition(Acquisition),
    Retirement(Retirement),
    Transfer(Transfer),
    Change(ValueChange),
    Grant(Grant),
    DownPayment(DownPayment),
    AfterRetirement(AfterRetirement),
    Settlement(Settlement),
    GoodsReceipt(AssetGoodsReceipt),
    Invoice(AssetInvoice),
    Run(DepreciationRun),
    Periodic(PeriodicPosting),
    Legacy(Legacy),
    LeaseStart(LeaseStart),
    LeasePayment(LeasePayment),
}

/// Engine entry point for asset requests.
pub(crate) fn post(cfg: &Config, st: &State, r: &AssetRequest) -> R<Draft> {
    bounds::check(r)?;
    match r {
        AssetRequest::Acquisition(a) => post::acquisition(cfg, st, a),
        AssetRequest::Retirement(a) => post::retirement(cfg, st, a),
        AssetRequest::Transfer(a) => post::transfer(cfg, st, a),
        AssetRequest::Change(a) => post::value_change(cfg, st, a),
        AssetRequest::Grant(a) => post::grant(cfg, st, a),
        AssetRequest::DownPayment(a) => post::down_payment(cfg, st, a),
        AssetRequest::AfterRetirement(a) => post::after_retirement(cfg, st, a),
        AssetRequest::Settlement(a) => post::settlement(cfg, st, a),
        AssetRequest::GoodsReceipt(a) => post::goods_receipt(cfg, st, a),
        AssetRequest::Invoice(a) => post::invoice(cfg, st, a),
        AssetRequest::Run(a) => run::run(cfg, st, a),
        AssetRequest::Periodic(a) => run::periodic(cfg, st, a),
        AssetRequest::Legacy(a) => post::legacy(cfg, st, a),
        AssetRequest::LeaseStart(a) => post::lease_start(cfg, st, a),
        AssetRequest::LeasePayment(a) => post::lease_payment(cfg, st, a),
    }
}

// ---------------------------------------------------------------- lookups

pub fn master<'a>(cfg: &'a Config, id: &str) -> R<&'a AssetMaster> {
    cfg.assets.assets.get(id).ok_or_else(|| Rejection::Asset(AssetError::UnknownAsset(id.to_string())))
}

pub fn class_of<'a>(cfg: &'a Config, m: &AssetMaster) -> R<&'a AssetClass> {
    cfg.assets.classes.get(&m.class).ok_or_else(|| Rejection::Asset(AssetError::UnknownClass(m.class.clone())))
}

pub fn area<'a>(cfg: &'a Config, id: &str) -> R<&'a Area> {
    cfg.assets.areas.get(id).ok_or_else(|| Rejection::Asset(AssetError::UnknownArea(id.to_string())))
}

pub fn key<'a>(cfg: &'a Config, id: &str) -> R<&'a DepreciationKey> {
    cfg.assets.keys.get(id).ok_or_else(|| Rejection::Asset(AssetError::UnknownKey(id.to_string())))
}

/// Real (not derived) areas of the chart, in key order.
pub fn real_areas(cfg: &Config) -> Vec<(&String, &Area)> {
    cfg.assets.areas.iter().filter(|(_, a)| a.derived.is_empty() && a.purpose != AreaPurpose::Derived).collect()
}

/// Terms of an asset in an area: the asset's own, else the class's, else those of the area the
/// terms are taken from (AST-010).
pub fn terms<'a>(cfg: &'a Config, m: &'a AssetMaster, area_id: &str) -> R<&'a Terms> {
    let mut id = area_id.to_string();
    for _ in 0..8 {
        if let Some(t) = m.terms.get(&id) {
            return Ok(t);
        }
        if let Some(t) = cfg.assets.classes.get(&m.class).and_then(|c| c.terms.get(&id)) {
            return Ok(t);
        }
        match cfg.assets.areas.get(&id).and_then(|a| a.terms_from.clone()) {
            Some(next) => id = next,
            None => break,
        }
    }
    fail(AssetError::NoTerms { asset: m.description.clone(), area: area_id.to_string() })
}

/// The asset is managed in the area (it has terms there).
pub fn active(cfg: &Config, m: &AssetMaster, area_id: &str) -> bool {
    terms(cfg, m, area_id).is_ok()
}

/// Account of an asset for an area and key (exact match, no fallback).
pub fn account(cfg: &Config, m: &AssetMaster, area_id: &str, k: AssetKey) -> R<String> {
    let group = &class_of(cfg, m)?.account_group;
    cfg.assets
        .accounts
        .iter()
        .find(|r| &r.account_group == group && r.area == area_id && r.key == k)
        .map(|r| r.account.clone())
        .ok_or_else(|| Rejection::Asset(AssetError::NoAccount { group: group.clone(), area: area_id.to_string(), key: k }))
}

/// Entries of an asset (empty if none).
pub fn entries<'a>(st: &'a State, asset: &str) -> &'a [Entry] {
    st.asset_entries.get(asset).map_or(&[], Vec::as_slice)
}

/// Assets that are members of a group asset in an area.
pub fn members<'a>(cfg: &'a Config, group: &str, area_id: &str) -> Vec<&'a String> {
    cfg.assets.assets.iter().filter(|(_, m)| m.group.get(area_id).is_some_and(|g| g == group)).map(|(k, _)| k).collect()
}

/// Effective depreciation runs (not reversed), in posting order.
pub fn runs(st: &State) -> Vec<(String, RunRecord)> {
    st.asset_runs
        .iter()
        .filter(|n| !st.reversed.contains(*n))
        .filter_map(|n| st.documents.get(n).and_then(|d| d.assets.as_ref()).and_then(|a| a.run.clone()).map(|r| (n.clone(), r)))
        .collect()
}

/// The asset year of a date must be open for asset postings (AST-108, 109).
pub(crate) fn year_open(cfg: &Config, date: Date, legacy: bool) -> R<i32> {
    let (fy, _) = fiscal(cfg, date)?;
    if let Some(c) = cfg.assets.closed_year {
        if fy <= c && !(legacy && cfg.assets.legacy_open) {
            return fail(AssetError::YearClosed(fy));
        }
    }
    if let Some(cur) = cfg.assets.current_year {
        if fy > cur {
            return fail(AssetError::YearNotOpen(fy));
        }
    }
    Ok(fy)
}

// ---------------------------------------------------------------- state

/// Apply the asset part of a document to the state index.
pub(crate) fn apply(st: &mut State, d: &Document) {
    let Some(a) = &d.assets else { return };
    for (i, v) in a.values.iter().enumerate() {
        st.asset_entries.entry(v.asset.clone()).or_default().push(Entry {
            document: d.number.clone(),
            index: u32::try_from(i + 1).unwrap_or(u32::MAX),
            fiscal_year: d.fiscal_year,
            period: d.period,
            date: d.date,
            value: v.clone(),
        });
    }
    if a.run.is_some() {
        st.asset_runs.push(d.number.clone());
    }
    for g in &a.grir {
        let e = st.asset_grir.entry(g.po.clone()).or_insert_with(|| GrirBalance { asset: g.asset.clone(), ..GrirBalance::default() });
        e.quantity += g.quantity;
        e.local += g.local;
    }
}

/// Negation without a negative zero: "-0" is read back as "0", so a stored reversal would
/// not read back identical.
fn neg(x: Decimal) -> Decimal {
    let mut v = -x;
    if v.is_zero() {
        v.set_sign_positive(true);
    }
    v
}

/// Mirror of the asset part of a document for its reversal (AST-059, 115). A depreciation
/// run can be reversed only while it is the last run; a settled construction-in-progress line
/// cannot be reversed before its settlement.
pub(crate) fn reverse(cfg: &Config, st: &State, orig: &Document, date: Date) -> R<Option<AssetPosting>> {
    let Some(a) = &orig.assets else { return Ok(None) };
    year_open(cfg, date, false)?;
    if a.run.is_some() {
        if let Some((last, _)) = runs(st).last() {
            if *last != orig.number {
                return fail(AssetError::ReversalBlocked(format!("run {last} is later; reverse it first")));
            }
        }
    }
    for i in 0..a.values.len() {
        let item = ItemRef { document: orig.number.clone(), line: u32::try_from(i + 1).unwrap_or(u32::MAX) };
        let settled: Decimal = st
            .asset_entries
            .values()
            .flatten()
            .filter(|e| e.value.settles.as_ref() == Some(&item) && e.value.kind != Kind::LeaseLiability)
            .map(|e| e.value.amount)
            .sum();
        if !settled.is_zero() {
            return fail(AssetError::ReversalBlocked(format!("line {} is settled; reverse the settlement first", item.line)));
        }
    }
    let values: Vec<AssetValue> =
        a.values.iter().map(|v| AssetValue { amount: neg(v.amount), ledger: neg(v.ledger), quantity: neg(v.quantity), ..v.clone() }).collect();
    post::check_signs(cfg, st, &values)?;
    Ok(Some(AssetPosting {
        values,
        run: None,
        grir: a.grir.iter().map(|g| AssetGrir { quantity: neg(g.quantity), local: neg(g.local), ..g.clone() }).collect(),
    }))
}

// ---------------------------------------------------------------- audit

/// Asset part of the audit: the index agrees with the documents, and every asset
/// balance-sheet account of a posting area equals the ledger values of the register (AST-107).
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut derived = State::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            apply(&mut derived, d);
        }
    }
    if derived.asset_entries != st.asset_entries || derived.asset_runs != st.asset_runs || derived.asset_grir != st.asset_grir {
        return Err("asset register index differs from the documents".into());
    }
    for (acc, want) in &register_by_account(cfg, st)? {
        let got = st.balance(acc).local;
        if got != *want {
            return Err(format!("asset account {acc}: ledger {got} but register {want}"));
        }
    }
    Ok(())
}

/// What the asset register puts on each reconciled account of a posting area (company
/// currency): the register values of the assets and the open asset receipts. The audit and the
/// close certificate (`assurance::close`) compare it with the ledger.
pub fn register_by_account(cfg: &Config, st: &State) -> Result<BTreeMap<String, Decimal>, String> {
    let mut expected: BTreeMap<String, Decimal> = BTreeMap::new();
    // Every reconciled account of a posting area starts at zero.
    for r in &cfg.assets.accounts {
        let posts = cfg.assets.areas.get(&r.area).is_some_and(|a| a.posting != AreaPosting::None);
        let reconciled = matches!(
            r.key,
            AssetKey::Cost
                | AssetKey::AccOrdinary
                | AssetKey::AccSpecial
                | AssetKey::AccUnplanned
                | AssetKey::DownPayment
                | AssetKey::Revaluation
                | AssetKey::Grant
                | AssetKey::GrantDeferred
                | AssetKey::LeaseLiability
                | AssetKey::GrIr
        );
        if posts && reconciled {
            expected.entry(r.account.clone()).or_default();
        }
    }
    for (asset, list) in &st.asset_entries {
        let Some(m) = cfg.assets.assets.get(asset) else {
            return Err(format!("asset {asset} has values but no master"));
        };
        for e in list {
            let v = &e.value;
            if v.ledger.is_zero() {
                continue;
            }
            let Some(k) = v.kind.key() else {
                return Err(format!("asset {asset}: kind {:?} cannot carry a ledger amount", v.kind));
            };
            if k == AssetKey::RevaluationReserve {
                continue; // equity: also moved by the reserve transfer to retained earnings
            }
            let acc = account(cfg, m, &v.area, k).map_err(|e| format!("{e}"))?;
            *expected.entry(acc).or_default() += v.ledger;
        }
    }
    for (po, g) in &st.asset_grir {
        if g.quantity < Decimal::ZERO || g.local < Decimal::ZERO {
            return Err(format!("asset order {po}: negative open receipt"));
        }
        let m = cfg.assets.assets.get(&g.asset).ok_or_else(|| format!("asset {} unknown", g.asset))?;
        let acc = account(cfg, m, &cfg.assets.leading_area, AssetKey::GrIr).map_err(|e| format!("{e}"))?;
        *expected.entry(acc).or_default() -= g.local;
    }
    Ok(expected)
}
