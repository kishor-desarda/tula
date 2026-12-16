//! Sales and distribution: pricing with sales account derivation, sales orders and
//! deliveries, billing (invoices, credit and debit memos, returns, corrections, pro forma,
//! cancellations, cash and payment-card sales), billing held for accounting and released
//! later, down payments and billing plans, revenue recognition, rebate agreements and
//! credit management enforced on orders, deliveries and billing.
//!
//! The engine design is kept: every sales request is a pure function of (configuration,
//! state, request) that returns one document; the sales facts (ordered, delivered, billed,
//! held, scheduled, accrued) are recorded on that document (`Document.sales`) and the sales
//! state is re-derived from the documents by `check::audit`. Inventory: the sales spec.

pub mod billing;
pub mod bom;
pub mod cancel_items;
pub mod credit;
pub mod freegoods;
pub mod guarantee;
pub mod individual;
pub mod lists;
pub mod plans;
pub mod pricing;
pub mod rebates;
pub mod retro;
pub mod revrec;
pub mod segment;
pub mod selfbill;
pub mod state;
pub mod subscription;
pub mod taxes;
pub mod tcs;
pub mod thirdparty;

use crate::engine::{decimals, mul, round_to, to_group, translate_rt, Draft};
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use state::{SalesState, Schedule};

pub(crate) type R<T> = Result<T, Rejection>;

pub(crate) fn yes() -> bool {
    true
}

pub(crate) fn sales_err(e: SalesRejection) -> Rejection {
    Rejection::Sales(e)
}

// ---------------------------------------------------------------- rejections

/// Why a sales request was refused (carried in `Rejection::Sales`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SalesRejection {
    /// No sales account rule for the account key and the customer / material account groups.
    NoSalesAccount {
        key: String,
        customer_group: Option<String>,
        material_group: Option<String>,
    },
    /// The rule for an accrual key has no accrual (balance sheet) account.
    NoAccrualAccount(String),
    /// A mandatory pricing element has no value (pricing incomplete).
    NoPrice {
        item: u32,
        condition: String,
    },
    ManualNotAllowed(String),
    Unknown {
        what: &'static str,
        id: String,
    },
    UnknownItem {
        order: String,
        item: u32,
    },
    NothingToBill,
    OverDelivery {
        order: String,
        item: u32,
        open: Decimal,
    },
    /// Documents that must not be billed together (different payer, currency, terms ...).
    BillingSplit(&'static str),
    /// The order (or the plan date) has a billing block.
    BillingBlocked(String),
    /// Credit limit exceeded: the document is blocked until a credit release.
    CreditBlocked {
        customer: String,
        exposure: Decimal,
        limit: Decimal,
    },
    ExportDataMissing(String),
    PostingBlocked,
    NoAuthority(String),
    NotHeld(String),
    CardNotAuthorised,
    CardExpired(Date),
    NotDue(Date),
    AlreadyBilled {
        order: String,
        item: u32,
    },
    WrongCategory(&'static str),
    NotABilling(String),
    NoOpenDownPayment,
    DownPaymentTooLarge {
        invoice: Decimal,
        down_payments: Decimal,
    },
    NothingDue,
    AgreementClosed(String),
    RebateLimit {
        open: Decimal,
        requested: Decimal,
    },
    NotConfigured(&'static str),
    SameMaterialTwice(String),
    /// A rate a condition cannot be calculated with (an included percentage of -100 or less).
    InvalidRate(Decimal),
    /// The same reference (delivery, order or plan date) listed twice in one billing request.
    DuplicateSource(String),
    /// The same order item listed twice in one delivery.
    DuplicateItem {
        order: String,
        item: u32,
    },
    /// The payer's sales need a letter of credit or payment guarantee and the order has none
    /// (SAL-120).
    GuaranteeMissing(String),
    /// The financial document is not valid for this delivery (customer, currency, dates).
    GuaranteeInvalid {
        document: String,
        reason: &'static str,
    },
    /// The delivery's value exceeds what is still open on the financial document.
    GuaranteeExceeded {
        document: String,
        open: Decimal,
        needed: Decimal,
    },
    /// The customer's self-billing settlement does not fit the billing (SAL-122).
    SelfBilling(&'static str),
    /// A sales bill of material is not consistent (SAL-123, SAL-125, SAL-126): a component
    /// without its header, a header of the wrong kind, or a delivery out of proportion.
    Structure {
        item: u32,
        reason: &'static str,
    },
    /// Subscription billing (SAL-070a to SAL-070h).
    Subscription(subscription::SubscriptionRejection),
}

// ---------------------------------------------------------------- configuration

/// Sales data of a customer (kept apart from `Partner` so the shared master stays small).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerSales {
    /// Account assignment group for sales account derivation (domestic, export, group).
    #[serde(default)]
    pub account_group: Option<String>,
    /// Price group (customer group) used by price records.
    #[serde(default)]
    pub price_group: Option<String>,
    /// Head office: items of this (branch) customer are posted to the head office.
    #[serde(default)]
    pub head_office: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialSales {
    /// Account assignment group for sales account derivation (machines, spares, services).
    #[serde(default)]
    pub account_group: Option<String>,
    /// Material pricing group used by price records.
    #[serde(default)]
    pub price_group: Option<String>,
    /// Gross weight per unit (header conditions distributed by weight, per-weight prices).
    #[serde(default)]
    pub weight: Decimal,
    /// Item tax class for tax code determination (TAX-018) when the order item has no code.
    #[serde(default)]
    pub tax_class: Option<String>,
}

/// What a pricing element is. The class decides its sign and where its value comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConditionClass {
    /// Gross price (revenue).
    #[default]
    Price,
    /// Deduction: the record rate is positive, the value negative.
    Discount,
    Surcharge,
    /// Freight, packing, insurance charged to the customer.
    Freight,
    /// Cost of the item from the material valuation (statistical by nature).
    Cost,
    /// Inclusive free goods (SAL-028): the value of the free part of the ordered quantity,
    /// found by the free-goods rules, as a 100 % deduction (negative).
    FreeGoods,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Calc {
    /// Percent of the base.
    #[default]
    Percent,
    /// Fixed amount per item (header conditions: for the document, distributed).
    Fixed,
    /// Amount per quantity unit (per `per` units).
    PerQuantity,
    /// Amount per weight unit (quantity x material weight).
    PerWeight,
    /// Percent included in the base (e.g. a price that includes tax): value = the included
    /// part, taken out of the base (negative).
    PercentIncluded,
    /// Per mille (thousandth) of the base.
    PerMille,
    /// Amount per net weight unit (quantity x net weight, `LogisticsConfig.measures`).
    PerNetWeight,
    /// Amount per volume unit (quantity x volume).
    PerVolume,
    /// Amount per distance unit (the item's distance), independent of the quantity.
    PerDistance,
    /// Amount per shipping unit (the item's number, else the quantity packed by the
    /// material's units per shipping unit, rounded up).
    PerShippingUnit,
    /// Quantity x rate x number of periods of the item's period (rental prices per day,
    /// week, month or year; `pricing_bases::periods`).
    PerPeriod(crate::pricing_bases::PeriodUnit),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Distribution {
    #[default]
    Value,
    Quantity,
    Weight,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScaleBase {
    #[default]
    Quantity,
    Value,
    GrossWeight,
    NetWeight,
    Volume,
    Distance,
    ShippingUnits,
}

impl ScaleBase {
    pub fn dimension(self) -> crate::pricing_bases::Dimension {
        use crate::pricing_bases::Dimension as D;
        match self {
            Self::Quantity => D::Quantity,
            Self::Value => D::Value,
            Self::GrossWeight => D::GrossWeight,
            Self::NetWeight => D::NetWeight,
            Self::Volume => D::Volume,
            Self::Distance => D::Distance,
            Self::ShippingUnits => D::ShippingUnits,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ManualRule {
    /// Records only; a manual value is refused.
    NotAllowed,
    /// Records, a manual value replaces them.
    #[default]
    Allowed,
    /// Only entered manually (no records).
    Only,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionType {
    pub description: String,
    #[serde(default)]
    pub class: ConditionClass,
    #[serde(default)]
    pub calc: Calc,
    /// Header condition: entered for the document and spread over the items.
    #[serde(default)]
    pub header: bool,
    #[serde(default)]
    pub distribution: Distribution,
    /// Group condition: the scale is read with the total of all items of the document.
    #[serde(default)]
    pub group: bool,
    #[serde(default)]
    pub scale_base: ScaleBase,
    #[serde(default)]
    pub manual: ManualRule,
    /// The value does not earn cash discount (left out of the discount base).
    #[serde(default)]
    pub no_cash_discount: bool,
    /// Unit of measure the per-quantity rate (and a quantity scale) is kept in, when it is not
    /// the base unit: the item quantity is converted with the material's unit conversions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Group condition: the rounding difference between the element calculated on the group
    /// total and the sum of the rounded item values goes to the item with the largest value,
    /// so the items add up to the group's value.
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub rounding_difference: bool,
}

/// One step of a pricing scheme.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub step: u32,
    pub condition: String,
    /// Base: the item subtotal up to and including this step (default: everything before).
    #[serde(default)]
    pub from: Option<u32>,
    /// Shown, never posted (except through its accrual key).
    #[serde(default)]
    pub statistical: bool,
    /// Pricing is incomplete without a value for this step.
    #[serde(default)]
    pub mandatory: bool,
    #[serde(default)]
    pub account_key: Option<String>,
    /// Accrual key: posts the value as expense against an accrued liability.
    #[serde(default)]
    pub accrual_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoundingRule {
    /// Round the document total to a multiple of this (1 = whole rupees).
    pub unit: Decimal,
    pub account_key: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Procedure {
    pub steps: Vec<Step>,
    #[serde(default)]
    pub rounding: Option<RoundingRule>,
}

/// A price record (price record). Access takes the most specific valid record:
/// customer before price group, material before material group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceRecord {
    pub condition: String,
    #[serde(default)]
    pub customer: Option<String>,
    #[serde(default)]
    pub price_group: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub material_group: Option<String>,
    pub valid_from: Date,
    #[serde(default)]
    pub valid_to: Option<Date>,
    /// Amount (per `per` units), percent, or fixed amount, by the condition's calculation.
    pub rate: Decimal,
    /// Currency of an amount record; default the document currency.
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub per: Option<Decimal>,
    /// Scale: (from, rate) ascending; the last entry whose `from` is reached applies.
    #[serde(default)]
    pub scales: Vec<(Decimal, Decimal)>,
    /// Two-dimensional scale (e.g. weight x distance); when set it replaces `scales`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid: Option<crate::pricing_bases::Grid>,
}

/// Sales account derivation entry: account key with optional customer account group,
/// material account group and sales unit.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesAccountRule {
    pub key: String,
    #[serde(default)]
    pub customer_group: Option<String>,
    #[serde(default)]
    pub material_group: Option<String>,
    #[serde(default)]
    pub sales_org: Option<String>,
    pub account: String,
    /// Accrued liability for accrual keys (rebates, commission, freight).
    #[serde(default)]
    pub accrual_account: Option<String>,
}

/// One level of the determination access: which fields the entry must match exactly
/// (fields not used must be empty in the entry).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessLevel {
    #[serde(default)]
    pub customer_group: bool,
    #[serde(default)]
    pub material_group: bool,
    #[serde(default)]
    pub sales_org: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Category {
    #[default]
    Invoice,
    CreditMemo,
    DebitMemo,
    /// Returns credit memo.
    Returns,
    /// Invoice correction: credits the original items and debits the corrected ones.
    Correction,
    /// Numbered and printed, never posted.
    ProForma,
    Cancellation,
    /// Noted item: no ledger value.
    DownPaymentRequest,
}

impl Category {
    /// Credit-type categories post every element with the opposite sign.
    pub fn sign(self) -> Decimal {
        match self {
            Category::CreditMemo | Category::Returns => Decimal::NEGATIVE_ONE,
            _ => Decimal::ONE,
        }
    }
}

/// Cancellation as a negative posting (turnover reduced instead of increased).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NegativeRule {
    #[default]
    Never,
    /// Only when the cancellation is in the period of the original.
    SamePeriod,
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PricingDate {
    /// Prices as at the order date (copied from the order).
    #[default]
    Order,
    /// New pricing at the billing date.
    Billing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RateSource {
    /// Ledger rate of the billing date (reference default).
    #[default]
    BillingDate,
    /// The rate fixed in the order, when it has one; else the billing date.
    Order,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingType {
    pub category: Category,
    /// Ledger document type (number range): RV, CN, DN, ...
    pub doc_type: String,
    /// Relevant for accounting (false: pro forma).
    #[serde(default = "yes")]
    pub accounting: bool,
    #[serde(default)]
    pub negative_posting: NegativeRule,
    /// Accounting only after a person releases the billing.
    #[serde(default)]
    pub posting_block: bool,
    /// Foreign-trade fields that must be filled before accounting.
    #[serde(default)]
    pub export_fields: Vec<String>,
    /// Authorisation group the caller needs to post this type.
    #[serde(default)]
    pub authority: Option<String>,
    #[serde(default)]
    pub pricing: PricingDate,
    #[serde(default)]
    pub rate_source: RateSource,
    /// A billing whose accounting fails (account rule, pricing, export data, block,
    /// authority) is kept with that status and released later (reference behaviour). False: refused.
    #[serde(default = "yes")]
    pub hold_on_error: bool,
    /// Cancellation of an invoice already cleared by a payment: the cancellation posts and its
    /// credit stays open against the payment (reference behaviour). False: refused until the clearing is undone.
    #[serde(default = "yes")]
    pub cancel_cleared_as_open_credit: bool,
    /// Cash sale: the cash account of the sales point is debited instead of the customer.
    #[serde(default)]
    pub cash: bool,
    /// Reversal reason used by a cancellation (date and negative rule come from here).
    #[serde(default)]
    pub reversal_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BillingRelevance {
    /// Bill what was delivered.
    #[default]
    Delivery,
    /// Bill what was ordered (services, erection).
    Order,
    /// Billed by the item's billing plan.
    Plan,
    /// Never billed (free of charge).
    None,
    /// Third-party item: billed for the quantity the supplier invoiced (SAL-105, SAL-106).
    ThirdParty,
}

/// How revenue of an item is recognised.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Recognition {
    /// At billing (default).
    #[default]
    AtBilling,
    /// Over the item's service period, month by month (deferred at billing, released by the
    /// period run).
    Time,
    /// Each invoice over its own service period.
    BillingTime,
    /// When the event is recorded (proof of delivery, acceptance, commissioning).
    Event(String),
    /// By progress (percentage of completion); unbilled receivable when ahead of billing.
    Progress,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCategory {
    #[serde(default)]
    pub billing: BillingRelevance,
    #[serde(default)]
    pub recognition: Recognition,
    /// Not priced (free goods, samples, replacements).
    #[serde(default)]
    pub free_of_charge: bool,
    /// Movement type of the delivery's goods movement.
    #[serde(default)]
    pub movement_type: Option<String>,
    /// The item earns no cash discount.
    #[serde(default)]
    pub no_cash_discount: bool,
    /// Special stock the delivery moves (customer consignment, packaging, sales-order stock).
    #[serde(default)]
    pub special: Option<crate::special_stock::SalesSpecial>,
    /// Returns valued at the original issue of the referenced invoice (else current price).
    #[serde(default)]
    pub value_by_reference: bool,
    /// Stock type a returns delivery receives into (blocked returns stock).
    #[serde(default)]
    pub stock_type: Option<crate::logistics::StockType>,
    /// Role in a sales bill of material (SAL-123, SAL-125): a header decides where the
    /// structure is priced and where its cost sits; a component belongs to the header named
    /// by its order item's `higher_level`. None: an ordinary item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure: Option<bom::Structure>,
}

/// Interim tax table (the tax area replaces it; see `TaxHook`): tax accounts and rates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterimTax {
    pub parts: Vec<(String, Decimal)>,
}

/// One part of an installment plan: share of the total with its own terms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installment {
    pub percent: Decimal,
    pub terms: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevenueConfig {
    pub doc_type: String,
    pub deferred_account: String,
    pub unbilled_account: String,
    /// Cost of sales deferred with the revenue (goods issued before the revenue).
    #[serde(default)]
    pub deferred_cost_account: Option<String>,
    #[serde(default)]
    pub cost_account: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPaymentConfig {
    /// Document type of received down payments.
    pub doc_type: String,
    /// Tax on advances is parked here until the final invoice (interim table codes; codes of
    /// the tax module use their key's ":DP" account).
    #[serde(default)]
    pub tax_clearing_account: Option<String>,
    /// Special-ledger indicator of sales down payments (customer down-payment class): the
    /// advance goes to its special reconciliation account and carries the indicator.
    #[serde(default)]
    pub indicator: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateAgreement {
    pub customer: String,
    #[serde(default)]
    pub material: Option<String>,
    pub valid_from: Date,
    pub valid_to: Date,
    /// Accrued with every invoice (percent of the item's net value).
    pub accrual_pct: Decimal,
    /// (above, percent): the last entry whose `above` the whole basis exceeds applies.
    pub scales: Vec<(Decimal, Decimal)>,
    /// Account key: expense account, with its accrual account.
    pub account_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesConfig {
    #[serde(default)]
    pub customers: BTreeMap<String, CustomerSales>,
    #[serde(default)]
    pub materials: BTreeMap<String, MaterialSales>,
    #[serde(default)]
    pub conditions: BTreeMap<String, ConditionType>,
    #[serde(default)]
    pub procedures: BTreeMap<String, Procedure>,
    #[serde(default)]
    pub default_procedure: String,
    #[serde(default)]
    pub prices: Vec<PriceRecord>,
    #[serde(default)]
    pub account_rules: Vec<SalesAccountRule>,
    /// Determination access, most specific first; empty = customer group + material group,
    /// customer group, material group, key only.
    #[serde(default)]
    pub access: Vec<AccessLevel>,
    #[serde(default)]
    pub billing_types: BTreeMap<String, BillingType>,
    #[serde(default)]
    pub item_categories: BTreeMap<String, ItemCategory>,
    /// Document type of sales orders, credit / debit memo requests, returns orders.
    #[serde(default)]
    pub order_doc_type: String,
    /// Document type of deliveries without a goods movement and of other records.
    #[serde(default)]
    pub record_doc_type: String,
    /// Document type of billings held for accounting (internal numbers: the legal invoice
    /// number is drawn when the billing is posted).
    #[serde(default)]
    pub held_doc_type: String,
    #[serde(default)]
    pub tax_codes: BTreeMap<String, InterimTax>,
    /// Sales tax code -> tax-module code it stands for (issue #267): a mapped code is taxed by
    /// the tax module only (its rates, accounts, tax items), never by `tax_codes`.
    #[serde(default)]
    pub tax_code_map: BTreeMap<String, String>,
    /// Refuse sales tax codes the tax module does not know (directly or through
    /// `tax_code_map`), so tax is worked out in one place. Off: the interim table applies to them.
    #[serde(default)]
    pub tax_module_only: bool,
    /// Customer reconciliation account -> down-payment (alternative reconciliation) account.
    #[serde(default)]
    pub down_payment_accounts: BTreeMap<String, String>,
    #[serde(default)]
    pub down_payments: Option<DownPaymentConfig>,
    #[serde(default)]
    pub installments: BTreeMap<String, Vec<Installment>>,
    #[serde(default)]
    pub revenue: Option<RevenueConfig>,
    #[serde(default)]
    pub rebates: BTreeMap<String, RebateAgreement>,
    #[serde(default)]
    pub rebate_doc_type: String,
    /// Sales point -> cash (or bank clearing) account for cash sales.
    #[serde(default)]
    pub cash_accounts: BTreeMap<String, String>,
    /// Card type -> card company clearing account (open-item G/L account).
    #[serde(default)]
    pub card_accounts: BTreeMap<String, String>,
    /// Block orders, deliveries and billing over the credit limit (reference static check).
    #[serde(default = "yes")]
    pub credit_check: bool,
    /// Inclusive free-goods rules (SAL-028).
    #[serde(default)]
    pub free_goods: Vec<freegoods::FreeGoodsRule>,
    /// Retroactive billing (SAL-041): billing types of the difference debit and credit memos.
    #[serde(default)]
    pub retro: Option<retro::RetroConfig>,
    /// Customer self-billing (SAL-122): tolerance and difference account.
    #[serde(default)]
    pub self_billing: Option<selfbill::SelfBillingConfig>,
    /// Letters of credit and payment guarantees checked before delivery (SAL-120).
    #[serde(default)]
    pub guarantees: Option<guarantee::GuaranteeConfig>,
    /// Billing collects tax at source for payers with a collection type of the withholding
    /// area (SAL-033). Off: tax collected at source is left to the withholding journal entry.
    #[serde(default)]
    pub collect_at_source: bool,
    /// Master bills of material that explode sales structure headers (SAL-128). None: the
    /// order lists the components itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boms: Option<bom::BomConfig>,
    /// Subscription billing (SAL-070a to SAL-070h): document types. None: not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscriptions: Option<subscription::SubscriptionConfig>,
}

impl Default for SalesConfig {
    fn default() -> Self {
        Self {
            customers: BTreeMap::new(),
            materials: BTreeMap::new(),
            conditions: BTreeMap::new(),
            procedures: BTreeMap::new(),
            default_procedure: String::new(),
            prices: Vec::new(),
            account_rules: Vec::new(),
            access: Vec::new(),
            billing_types: BTreeMap::new(),
            item_categories: BTreeMap::new(),
            order_doc_type: String::new(),
            record_doc_type: String::new(),
            held_doc_type: String::new(),
            tax_codes: BTreeMap::new(),
            tax_code_map: BTreeMap::new(),
            tax_module_only: false,
            down_payment_accounts: BTreeMap::new(),
            down_payments: None,
            installments: BTreeMap::new(),
            revenue: None,
            rebates: BTreeMap::new(),
            rebate_doc_type: String::new(),
            cash_accounts: BTreeMap::new(),
            card_accounts: BTreeMap::new(),
            credit_check: true,
            free_goods: Vec::new(),
            retro: None,
            self_billing: None,
            guarantees: None,
            collect_at_source: false,
            boms: None,
            subscriptions: None,
        }
    }
}

// ---------------------------------------------------------------- hooks for parallel areas

/// One tax line of a billing item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxPart {
    pub code: String,
    pub account: String,
    pub amount: Decimal,
    /// Tax account key of the tax module's component (none: interim table).
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub rate: Decimal,
    /// Base the component was computed on (document currency).
    #[serde(default)]
    pub base: Decimal,
}

/// Tax calculation used by billing. MERGE(tax): the tax area's calculation implements this
/// trait and replaces the interim table in `SalesConfig.tax_codes`; billing only posts the
/// parts it returns (one line per tax account).
pub trait TaxHook {
    fn tax(&self, code: &str, base: Decimal, dp: u32) -> R<Vec<TaxPart>>;
}

impl TaxHook for SalesConfig {
    fn tax(&self, code: &str, base: Decimal, dp: u32) -> R<Vec<TaxPart>> {
        let t = self.tax_codes.get(code).ok_or_else(|| sales_err(SalesRejection::Unknown { what: "tax code", id: code.to_string() }))?;
        let mut out = Vec::with_capacity(t.parts.len());
        for (account, pct) in &t.parts {
            let amount = round_to(mul(base, *pct)? / Decimal::ONE_HUNDRED, dp);
            out.push(TaxPart { code: code.to_string(), account: account.clone(), amount, key: None, rate: *pct, base });
        }
        Ok(out)
    }
}

/// Alternative reconciliation accounts for special items (down payments). MERGE(apar-items):
/// the special-ledger framework of the receivables area implements this and replaces
/// `SalesConfig.down_payment_accounts`.
pub trait SpecialLedger {
    fn down_payment_account(&self, reconciliation: &str) -> Option<String>;
}

impl SpecialLedger for SalesConfig {
    fn down_payment_account(&self, reconciliation: &str) -> Option<String> {
        self.down_payment_accounts.get(reconciliation).cloned()
    }
}

// ---------------------------------------------------------------- requests

/// A manually entered pricing element (rate as the price element reads it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualCondition {
    pub condition: String,
    pub rate: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderItem {
    pub item: u32,
    pub material: String,
    pub quantity: Decimal,
    pub category: String,
    #[serde(default)]
    pub plant: Option<String>,
    /// Tax code of the item (MERGE(tax): determined by the tax area from customer and
    /// material tax classification once it exists).
    #[serde(default)]
    pub tax_code: Option<String>,
    #[serde(default)]
    pub manual: Vec<ManualCondition>,
    #[serde(default)]
    pub plan: Option<plans::BillingPlan>,
    /// Service period (start, months) for time-based revenue recognition.
    #[serde(default)]
    pub service: Option<(Date, u32)>,
    /// Item of the referenced invoice (credit / debit memo requests, returns); default the
    /// same item number.
    #[serde(default)]
    pub reference_item: Option<u32>,
    /// project element (billing element) the item belongs to: billing, deliveries and down
    /// payments of the item carry it (project system, PROJ-100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    /// Header item of a sales bill of material this item is a component of (SAL-123).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub higher_level: Option<u32>,
    /// Transport distance of the item (distance-based elements and scales).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<Decimal>,
    /// Number of shipping units, when given instead of derived from the packing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipping_units: Option<Decimal>,
    /// Rental period (first and last day) for period prices; default the service period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<(Date, Date)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderKind {
    #[default]
    Standard,
    CreditMemoRequest,
    DebitMemoRequest,
    Returns,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesOrder {
    pub date: Date,
    #[serde(default)]
    pub kind: OrderKind,
    pub sold_to: String,
    /// Payer (open item); default the sold-to party.
    #[serde(default)]
    pub payer: Option<String>,
    pub currency: String,
    #[serde(default)]
    pub procedure: Option<String>,
    /// Payment terms (default the payer's); a key of `SalesConfig.installments` splits the
    /// customer line into installments.
    #[serde(default)]
    pub terms: Option<String>,
    /// Fixed value date (baseline of the customer line).
    #[serde(default)]
    pub value_date: Option<Date>,
    #[serde(default)]
    pub payment_method: Option<String>,
    /// Exchange rate fixed in the order (1 document currency = rate company currency).
    #[serde(default)]
    pub fixed_rate: Option<Decimal>,
    /// The customer's purchase order number (becomes the ledger reference).
    #[serde(default)]
    pub customer_reference: Option<String>,
    #[serde(default)]
    pub sales_org: Option<String>,
    /// Billing block (e.g. a credit memo request awaiting approval).
    #[serde(default)]
    pub billing_block: bool,
    /// Invoice this request refers to (credit / debit memo requests, returns).
    #[serde(default)]
    pub reference_invoice: Option<String>,
    #[serde(default)]
    pub header_conditions: Vec<ManualCondition>,
    /// Foreign-trade data (shipping bill, port, LUT, ...).
    #[serde(default)]
    pub export: BTreeMap<String, String>,
    /// Name, address and tax number of a one-time customer (SAL-050): required when the payer
    /// is a one-time account, refused otherwise; carried to the customer item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_time: Option<crate::items::OneTime>,
    /// Letter of credit or payment guarantee securing the order (SAL-120): a key of
    /// `GuaranteeConfig.documents`, checked at every delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub financial_document: Option<String>,
    pub items: Vec<OrderItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryItem {
    pub item: u32,
    pub quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub order: String,
    pub date: Date,
    #[serde(default)]
    pub plant: Option<String>,
    pub items: Vec<DeliveryItem>,
}

/// Payment card data on a billing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub card_type: String,
    #[serde(default)]
    pub authorisation: Option<String>,
    pub valid_to: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    /// Order-related items of an order (or a credit / debit memo request).
    Order(String),
    /// Delivered, not yet billed items of a delivery document.
    Delivery(String),
    /// One date of an item's billing plan.
    Plan { order: String, item: u32, index: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCondition {
    pub item: u32,
    pub condition: String,
    pub rate: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingRequest {
    pub billing_type: String,
    /// Billing date: legal invoice date, pricing and translation date.
    pub date: Date,
    #[serde(default)]
    pub sources: Vec<Source>,
    /// Billing document referred to (cancellation, correction).
    #[serde(default)]
    pub reference: Option<String>,
    /// Corrected pricing elements (correction billing).
    #[serde(default)]
    pub corrections: Vec<ItemCondition>,
    #[serde(default)]
    pub export: BTreeMap<String, String>,
    #[serde(default)]
    pub sales_point: Option<String>,
    #[serde(default)]
    pub card: Option<Card>,
    /// Deduct the order's received down payments (final invoice).
    #[serde(default)]
    pub clear_down_payments: bool,
    /// Posting date when it differs from the billing date (set by a release).
    #[serde(default)]
    pub posting_date: Option<Date>,
}

/// Post a held billing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseBilling {
    pub billing: String,
    /// Posting date; default the billing date.
    #[serde(default)]
    pub date: Option<Date>,
    /// Foreign-trade data completed for the release (added to the billing's).
    #[serde(default)]
    pub export: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesChange {
    /// Approve a credit / debit memo request (or lift any billing block of an order).
    ReleaseBillingBlock { order: String, date: Date, user: String },
    /// Credit representative releases a credit-blocked order.
    ReleaseCredit { order: String, date: Date, user: String },
}

/// An event on an order item: releases plan dates waiting for it and recognises revenue
/// waiting for it (or, with a percentage, by progress).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesEvent {
    pub order: String,
    pub item: u32,
    pub event: String,
    pub date: Date,
    #[serde(default)]
    pub percent: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesRequest {
    Order(Box<SalesOrder>),
    Delivery(Box<Delivery>),
    Billing(Box<BillingRequest>),
    Release(ReleaseBilling),
    Change(SalesChange),
    Event(SalesEvent),
    DownPayment(Box<plans::DownPayment>),
    RevenueRun(revrec::RevenueRun),
    Rebate(rebates::RebateSettlement),
    /// Supplier invoice of a third-party item (SAL-105).
    SupplierInvoice(Box<thirdparty::SupplierInvoice>),
    /// Invoice list or credit memo list (SAL-055, SAL-056).
    InvoiceList(lists::InvoiceList),
    /// Retroactive billing of one invoice at the prices now valid (SAL-041).
    Retro(retro::RetroBilling),
    /// Customer self-billing: the customer's settlement posted as our invoice (SAL-122).
    SelfBilling(Box<selfbill::SelfBilling>),
    /// Cancellation of selected items of a billing document; the rest stays valid (SAL-124).
    CancelItems(Box<cancel_items::ItemCancellation>),
    /// Subscription billing: contract, usage, billing run, changes, renewal (SAL-070a to SAL-070h).
    Subscription(Box<subscription::SubscriptionRequest>),
}

impl SalesRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            SalesRequest::Order(_) => "SalesOrder",
            SalesRequest::Delivery(_) => "Delivery",
            SalesRequest::Billing(_) => "Billing",
            SalesRequest::Release(_) => "ReleaseBilling",
            SalesRequest::Change(_) => "SalesChange",
            SalesRequest::Event(_) => "SalesEvent",
            SalesRequest::DownPayment(_) => "DownPayment",
            SalesRequest::RevenueRun(_) => "RevenueRun",
            SalesRequest::Rebate(_) => "RebateSettlement",
            SalesRequest::SupplierInvoice(_) => "SupplierInvoice",
            SalesRequest::InvoiceList(_) => "InvoiceList",
            SalesRequest::Retro(_) => "RetroBilling",
            SalesRequest::SelfBilling(_) => "SelfBilling",
            SalesRequest::CancelItems(_) => "CancelItems",
            SalesRequest::Subscription(r) => r.transaction(),
        }
    }
}

// ---------------------------------------------------------------- records on documents

/// Per item values of an order at order pricing (company currency).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemValue {
    pub item: u32,
    /// Net + tax of the whole ordered quantity (credit exposure).
    pub gross_local: Decimal,
    /// Net value in document and company currency (progress recognition, plans).
    pub net_doc: Decimal,
    pub net_local: Decimal,
    /// Revenue accounts of the net value (progress recognition before billing).
    #[serde(default)]
    pub accounts: Vec<(String, Decimal)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRecord {
    pub order: SalesOrder,
    pub values: Vec<ItemValue>,
    pub credit_block: bool,
    /// Pricing could not be completed (no value for a mandatory element).
    #[serde(default)]
    pub incomplete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveredItem {
    pub item: u32,
    pub quantity: Decimal,
    /// Cost moved to deferred cost of sales (company and group currency).
    #[serde(default)]
    pub deferred_cost: (Decimal, Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRecord {
    pub order: String,
    pub items: Vec<DeliveredItem>,
}

/// Change of a revenue schedule by a billing item (company and group currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevDelta {
    pub key: (String, u32, u32),
    pub recognition: Recognition,
    #[serde(default)]
    pub start: Option<Date>,
    #[serde(default)]
    pub months: u32,
    pub billed: (Decimal, Decimal),
    /// Part that went straight to revenue (a credit larger than what is still deferred).
    #[serde(default)]
    pub recognized: (Decimal, Decimal),
    /// Revenue accounts of the deferred part: account -> (local, group).
    pub accounts: Vec<(String, Decimal, Decimal)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateDelta {
    pub agreement: String,
    /// Accrual posted (company currency), signed like the billing.
    pub accrual: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BilledItem {
    pub order: String,
    pub item: u32,
    pub material: String,
    #[serde(default)]
    pub delivery: Option<String>,
    pub quantity: Decimal,
    #[serde(default)]
    pub plan_index: Option<usize>,
    /// Share of the item value billed by a plan date.
    #[serde(default)]
    pub fraction: Decimal,
    /// Share of the order item's pricing billed here.
    #[serde(default)]
    pub scale: Decimal,
    /// Service period (start, months) of the billed part.
    #[serde(default)]
    pub service: Option<(Date, u32)>,
    #[serde(default)]
    pub tax_code: Option<String>,
    #[serde(default)]
    pub conditions: Vec<pricing::ConditionValue>,
    /// Net value (document and company currency), positive for every category. In a
    /// correction `net` is the corrected value and `net_local` the signed change.
    #[serde(default)]
    pub net: Decimal,
    #[serde(default)]
    pub net_local: Decimal,
    #[serde(default)]
    pub rev: Option<RevDelta>,
    #[serde(default)]
    pub rebates: Vec<RebateDelta>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillingRecord {
    pub billing_type: String,
    pub category: Category,
    pub date: Date,
    pub payer: String,
    pub sold_to: String,
    /// Branch whose item went to its head office.
    #[serde(default)]
    pub branch: Option<String>,
    pub currency: String,
    pub items: Vec<BilledItem>,
    pub net: Decimal,
    pub tax: Decimal,
    pub gross: Decimal,
    #[serde(default)]
    pub from_held: Option<String>,
    #[serde(default)]
    pub dp_settled: Vec<ItemRef>,
    #[serde(default)]
    pub reference: Option<String>,
    pub pricing_date: Date,
    /// Rate at the pricing date (statistics) and the ledger rate used (1 doc = x local).
    #[serde(default)]
    pub pricing_rate: Option<Decimal>,
    #[serde(default)]
    pub ledger_rate: Option<Decimal>,
    #[serde(default)]
    pub card_authorisation: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum HoldReason {
    /// Posting block of the billing type.
    Blocked,
    /// Sales account derivation failed.
    AccountError,
    /// Pricing incomplete.
    PricingError,
    /// Foreign-trade data missing.
    ExportData,
    /// The caller may not post this billing type.
    Authority,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRecord {
    pub request: BillingRequest,
    pub reason: HoldReason,
    /// Error text of the accounting attempt.
    pub error: String,
    pub payer: String,
    /// Value (company currency) for credit exposure; zero when pricing failed.
    pub value: Decimal,
    pub items: Vec<BilledItem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpRequestRecord {
    pub order: String,
    pub item: u32,
    pub plan_index: usize,
    pub payer: String,
    pub currency: String,
    /// Requested amount including tax.
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DpRecord {
    pub order: String,
    #[serde(default)]
    pub request: Option<String>,
    /// Line of the down-payment item in this document.
    pub line: u32,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    /// Tax on the advance: (account, doc, local, group).
    #[serde(default)]
    pub tax: Vec<(String, Decimal, Decimal, Decimal)>,
}

/// Recognition posted for one schedule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recognised {
    pub key: (String, u32, u32),
    pub amount: (Decimal, Decimal),
    #[serde(default)]
    pub months: u32,
    #[serde(default)]
    pub cost: (Decimal, Decimal),
    #[serde(default)]
    pub event_done: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesRecord {
    Order(Box<OrderRecord>),
    Delivery(DeliveryRecord),
    Billing(Box<BillingRecord>),
    Held(Box<HeldRecord>),
    ReleaseBillingBlock {
        order: String,
        user: String,
    },
    ReleaseCredit {
        order: String,
        user: String,
        value: Decimal,
    },
    Event {
        order: String,
        item: u32,
        event: String,
        recognised: Vec<Recognised>,
    },
    DownPaymentRequest(DpRequestRecord),
    DownPayment(Box<DpRecord>),
    Recognition(Vec<Recognised>),
    Rebate(rebates::RebateRecord),
    /// Quantity a supplier invoiced for a third-party item.
    Supplied {
        order: String,
        item: u32,
        quantity: Decimal,
    },
    List(lists::ListRecord),
    /// Subscription contract, usage, billing or event (SAL-070a to SAL-070h).
    Subscription(Box<subscription::SubRecord>),
}

// ---------------------------------------------------------------- dispatcher

pub(crate) fn post(cfg: &Config, st: &State, r: &SalesRequest, ctx: &Context) -> R<Draft> {
    match r {
        SalesRequest::Order(o) => billing::order(cfg, st, o),
        SalesRequest::Delivery(d) => billing::delivery(cfg, st, d),
        SalesRequest::Billing(b) => billing::billing(cfg, st, b, ctx),
        SalesRequest::Release(b) => billing::release(cfg, st, b, ctx),
        SalesRequest::Change(c) => billing::change(cfg, st, c),
        SalesRequest::Event(e) => revrec::event(cfg, st, e),
        SalesRequest::DownPayment(d) => plans::down_payment(cfg, st, d),
        SalesRequest::RevenueRun(r) => revrec::run(cfg, st, r),
        SalesRequest::Rebate(r) => rebates::settle(cfg, st, r),
        SalesRequest::SupplierInvoice(r) => thirdparty::supplier_invoice(cfg, st, r),
        SalesRequest::InvoiceList(r) => lists::post(cfg, st, r),
        SalesRequest::Retro(r) => retro::post(cfg, st, r),
        SalesRequest::SelfBilling(r) => selfbill::post(cfg, st, r, ctx),
        SalesRequest::CancelItems(r) => cancel_items::post(cfg, st, r),
        SalesRequest::Subscription(r) => subscription::post(cfg, st, r),
    }
}

/// A document carrying a sales record may be reversed by a plain reversal only if the
/// record allows it; billing documents are cancelled by a cancellation billing.
pub(crate) fn reversal_allowed(st: &State, d: &Document) -> R<()> {
    let Some(rec) = d.sales.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    match rec {
        SalesRecord::Billing(_) => blocked("a billing document is cancelled by a cancellation billing"),
        SalesRecord::Order(_)
        | SalesRecord::Held(_)
        | SalesRecord::ReleaseBillingBlock { .. }
        | SalesRecord::ReleaseCredit { .. }
        | SalesRecord::DownPaymentRequest(_) => blocked("sales records are not reversed"),
        SalesRecord::Event { .. } => blocked("an event is not reversed"),
        SalesRecord::Delivery(dl) => {
            let billed = st.sales.deliveries.get(&d.number).is_some_and(|x| x.items.values().any(|(_, b)| !b.is_zero()));
            if billed || dl.items.iter().any(|i| !i.deferred_cost.0.is_zero() && st.sales.cost_released_for(&dl.order, i.item)) {
                return blocked("delivery already billed");
            }
            Ok(())
        }
        SalesRecord::DownPayment(dp) => {
            let it = ItemRef { document: d.number.clone(), line: dp.line };
            if st.sales.dp_items.get(&it).is_some_and(|x| x.settled) {
                return blocked("down payment already settled by an invoice");
            }
            Ok(())
        }
        SalesRecord::Recognition(_) | SalesRecord::Rebate(_) | SalesRecord::List(_) => Ok(()),
        SalesRecord::Subscription(r) => subscription::reversal_allowed(st, d, r),
        // A supplier invoice is reversed only while its quantity is not billed.
        SalesRecord::Supplied { order, item, quantity } => {
            let it = st.sales.orders.get(order).and_then(|o| o.items.get(item));
            if it.is_some_and(|it| it.supplied - *quantity < it.billed) {
                return blocked("the supplied quantity is already billed");
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------- helpers

pub(crate) fn customer_sales<'a>(cfg: &'a Config, c: &str) -> Option<&'a CustomerSales> {
    cfg.sales.customers.get(c)
}

pub(crate) fn material_sales<'a>(cfg: &'a Config, m: &str) -> Option<&'a MaterialSales> {
    cfg.sales.materials.get(m)
}

pub(crate) fn unknown(what: &'static str, id: &str) -> Rejection {
    sales_err(SalesRejection::Unknown { what, id: id.to_string() })
}

pub(crate) fn order_record<'a>(st: &'a State, order: &str) -> R<&'a OrderRecord> {
    match st.documents.get(order).and_then(|d| d.sales.as_deref()) {
        Some(SalesRecord::Order(o)) => Ok(o),
        _ => Err(unknown("order", order)),
    }
}

pub(crate) fn billing_record<'a>(st: &'a State, number: &str) -> R<(&'a Document, &'a BillingRecord)> {
    let d = st.documents.get(number).ok_or_else(|| Rejection::DocumentNotFound(number.to_string()))?;
    match d.sales.as_deref() {
        Some(SalesRecord::Billing(b)) => Ok((d, b)),
        _ => Err(sales_err(SalesRejection::NotABilling(number.to_string()))),
    }
}

pub(crate) fn item_category<'a>(cfg: &'a Config, c: &str) -> R<&'a ItemCategory> {
    cfg.sales.item_categories.get(c).ok_or_else(|| unknown("item type", c))
}

/// Company / group translation of a document amount, at a typed rate or the table rate.
#[derive(Clone, Debug)]
pub(crate) struct Fx<'a> {
    pub cfg: &'a Config,
    pub rt: &'a str,
    pub cur: &'a str,
    pub date: Date,
    pub rate: Option<Decimal>,
    pub dl: u32,
}

impl<'a> Fx<'a> {
    pub fn new(cfg: &'a Config, doc_type: &str, cur: &'a str, date: Date, rate: Option<Decimal>) -> R<Self> {
        Ok(Self { cfg, rt: crate::engine::rt_for(cfg, doc_type), cur, date, rate, dl: decimals(cfg, &cfg.local_currency)? })
    }
    pub fn local(&self, doc: Decimal) -> R<Decimal> {
        match self.rate {
            Some(r) if self.cur != self.cfg.local_currency => Ok(round_to(mul(doc, r)?, self.dl)),
            _ => translate_rt(self.cfg, self.rt, doc, self.cur, &self.cfg.local_currency, self.date),
        }
    }
    pub fn amt(&self, doc: Decimal) -> R<(Decimal, Decimal)> {
        let l = self.local(doc)?;
        Ok((l, to_group(self.cfg, self.rt, doc, l, self.cur, self.date)?))
    }
    pub fn fill(&self, l: &mut Line, doc: Decimal) -> R<()> {
        let (a, b) = self.amt(doc)?;
        (l.doc, l.local, l.group) = (doc, a, b);
        Ok(())
    }
}

/// Split `total` over `weights` in proportion; the largest weight takes the remainder.
pub(crate) fn spread(total: Decimal, weights: &[Decimal], dp: u32) -> R<Vec<Decimal>> {
    let sum: Decimal = weights.iter().copied().sum();
    let mut out = Vec::with_capacity(weights.len());
    if weights.is_empty() {
        return Ok(out);
    }
    if sum.is_zero() {
        out.resize(weights.len(), Decimal::ZERO);
        if let Some(f) = out.first_mut() {
            *f = total;
        }
        return Ok(out);
    }
    let mut largest = 0usize;
    let mut best = Decimal::MIN;
    for (i, w) in weights.iter().enumerate() {
        out.push(round_to(mul(total, *w)? / sum, dp));
        if w.abs() > best {
            best = w.abs();
            largest = i;
        }
    }
    let rest = total - out.iter().copied().sum::<Decimal>();
    if let Some(x) = out.get_mut(largest) {
        *x += rest;
    }
    Ok(out)
}

/// Re-derive the sales state from the documents and check it, the revenue schedules
/// against deferred revenue / unbilled receivables, and deferred cost of sales.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = SalesState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        s.apply(d, &st.documents);
    }
    if s != st.sales {
        return Err("sales state differs from the documents".into());
    }
    if let Some(rv) = &cfg.sales.revenue {
        let (mut deferred, mut unbilled, mut cost) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for sc in s.schedules.values() {
            let open = sc.billed.0 - sc.recognized.0;
            if open > Decimal::ZERO {
                deferred += open;
            } else {
                unbilled -= open;
            }
            cost += sc.cost_deferred.0 - sc.cost_released.0;
        }
        if st.balance(&rv.deferred_account).local != -deferred {
            return Err(format!("deferred revenue {} but schedules {}", st.balance(&rv.deferred_account).local, -deferred));
        }
        if rv.unbilled_account != rv.deferred_account && st.balance(&rv.unbilled_account).local != unbilled {
            return Err(format!("unbilled receivables {} but schedules {}", st.balance(&rv.unbilled_account).local, unbilled));
        }
        if let Some(a) = &rv.deferred_cost_account {
            if st.balance(a).local != cost {
                return Err(format!("deferred cost of sales {} but schedules {cost}", st.balance(a).local));
            }
        }
    }
    Ok(())
}
