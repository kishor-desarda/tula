//! Data model: configuration (rules as data), requests, documents and rejections.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;

pub const DOC_GOODS_RECEIPT: &str = "GRN";
pub const DOC_GOODS_ISSUE: &str = "GIN";
pub const DOC_VENDOR_INVOICE: &str = "PI";
/// Change documents (payment block release, baseline shift): no lines, no value.
pub const DOC_CHANGE: &str = "CHG";
/// Price changes and material debit/credit.
pub const DOC_PRICE_CHANGE: &str = "PCH";
/// GR/IR maintenance (write-off of old order differences).
pub const DOC_GRIR_MAINTENANCE: &str = "GM";

// ---------------------------------------------------------------- basics

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Date {
    pub y: i32,
    pub m: u32,
    pub d: u32,
}

impl Date {
    pub const fn new(y: i32, m: u32, d: u32) -> Self {
        Self { y, m, d }
    }

    pub fn is_leap(y: i32) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }

    pub fn days_in_month(y: i32, m: u32) -> u32 {
        match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            _ if Self::is_leap(y) => 29,
            _ => 28,
        }
    }

    /// A real calendar date.
    pub fn valid(&self) -> bool {
        (1..=12).contains(&self.m) && self.d >= 1 && self.d <= Self::days_in_month(self.y, self.m)
    }

    /// Days since 1970-01-01 (proleptic Gregorian calendar).
    pub fn day_number(&self) -> i64 {
        let y = i64::from(self.y) - i64::from(self.m <= 2);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let m = i64::from(self.m);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(self.d) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }

    pub fn from_day_number(z: i64) -> Self {
        let z = z + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        Self { y: i32::try_from(y).unwrap_or(i32::MAX), m: u32::try_from(m).unwrap_or(1), d: u32::try_from(d).unwrap_or(1) }
    }

    pub fn add_days(&self, n: i64) -> Self {
        Self::from_day_number(self.day_number() + n)
    }

    /// Days from `self` to `other` (positive if `other` is later).
    pub fn days_until(&self, other: Date) -> i64 {
        other.day_number() - self.day_number()
    }

    /// Same day `months` later, clamped to the month end (31 Jan + 1 month = 28/29 Feb).
    pub fn add_months(&self, months: u32, day: Option<u32>) -> Self {
        let total = i64::from(self.y) * 12 + i64::from(self.m) - 1 + i64::from(months);
        let y = i32::try_from(total.div_euclid(12)).unwrap_or(i32::MAX);
        let m = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
        let d = day.unwrap_or(self.d).min(Self::days_in_month(y, m)).max(1);
        Self { y, m, d }
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.y, self.m, self.d)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AccountKind {
    Gl,
    Vendor,
    Customer,
}

/// What a period can be opened or closed for (general ledger, vendors, customers, stock).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PeriodKind {
    Gl,
    Vendor,
    Customer,
    Material,
    /// Lines that carry an asset (GL-114): checked only when the table has an asset row.
    Asset,
}

impl From<AccountKind> for PeriodKind {
    fn from(k: AccountKind) -> Self {
        match k {
            AccountKind::Gl => PeriodKind::Gl,
            AccountKind::Vendor => PeriodKind::Vendor,
            AccountKind::Customer => PeriodKind::Customer,
        }
    }
}

// ---------------------------------------------------------------- configuration

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub name: String,
    pub kind: AccountKind,
    /// Only the engine may post here (stock, GR/IR, differences); manual journals are refused.
    pub automatic_only: bool,
    /// Blocked for posting: every line to it is refused.
    #[serde(default)]
    pub blocked: bool,
    /// Planned for deletion: postings still allowed (open items may need clearing) but warned.
    #[serde(default)]
    pub marked_for_deletion: bool,
    /// Account currency: only documents in this currency or in company currency may post.
    #[serde(default)]
    pub currency: Option<String>,
    /// Field rule set: which line fields are required, optional or hidden.
    #[serde(default)]
    pub field_status_group: Option<String>,
    /// General-ledger account managed by open items (bank clearing, GR/IR). Vendor and
    /// customer accounts always are.
    #[serde(default)]
    pub open_items: bool,
    /// Profit-and-loss statement account type: set for P&L accounts, whose balance is carried
    /// to the retained earnings account mapped to this type at year end (C3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pl_type: Option<String>,
    /// Authorisation group: only callers in this group may post to the account (GL-031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_group: Option<String>,
    /// G/L tolerance profile for clearing differences on this open-item account (GL-135).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance_group: Option<String>,
    /// Managed in company currency only: items of any currency clear and are valued on
    /// their company-currency amounts (GL-038).
    #[serde(default, skip_serializing_if = "is_false")]
    pub local_only: bool,
    /// Fills an empty assignment from header or line data (GL-037).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sort_key: Option<crate::gl::model::SortKey>,
    /// Alternative (country / statutory) account number for reports (GL-179).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_number: Option<String>,
    /// System-generated lines on this account receive the account assignment of the
    /// document's entered lines (GL-010).
    #[serde(default, skip_serializing_if = "is_false")]
    pub supplement_generated: bool,
}

impl Account {
    pub fn new(name: &str, kind: AccountKind, automatic_only: bool) -> Self {
        Self {
            name: name.to_string(),
            kind,
            automatic_only,
            blocked: false,
            marked_for_deletion: false,
            currency: None,
            field_status_group: None,
            open_items: false,
            pl_type: None,
            auth_group: None,
            tolerance_group: None,
            local_only: false,
            sort_key: None,
            alt_number: None,
            supplement_generated: false,
        }
    }
}

/// How a stored rate is quoted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quotation {
    /// `from_units` of `from` = `rate` x `to_units` of `to`.
    #[default]
    Direct,
    /// `to_units` of `to` = `rate` x `from_units` of `from`.
    Indirect,
}

fn one() -> Decimal {
    Decimal::ONE
}

/// Settings of a rate type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateType {
    /// If no rate from A to B exists, use the rate from B to A inverted.
    #[serde(default = "yes")]
    pub allow_inverse: bool,
    /// Translate through this currency (A -> base -> B) when no direct rate exists.
    #[serde(default)]
    pub base_currency: Option<String>,
}

fn yes() -> bool {
    true
}

pub(crate) fn is_false(b: &bool) -> bool {
    !*b
}

/// Where the group currency amount comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupSource {
    /// Translated from the document currency amount.
    #[default]
    Document,
    /// Translated from the company (local) currency amount.
    Local,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTranslation {
    #[serde(default)]
    pub source: GroupSource,
    /// Rate type for the group currency; empty = the company rate type.
    #[serde(default)]
    pub rate_type: Option<String>,
}

/// Field status of a line field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldStatus {
    Required,
    Optional,
    Hidden,
}

/// Line fields controlled by field status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LineField {
    CostCenter,
    Assignment,
    Text,
    /// Tax code of a line (field status per account group, TAX-175).
    TaxCode,
    /// Profit centre, segment and functional area (ledger dimensions, GL-034).
    ProfitCenter,
    Segment,
    FunctionalArea,
}

/// A reason for reversing a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReversalReason {
    pub description: String,
    /// The reversal may carry a posting date different from the original's.
    #[serde(default)]
    pub alternative_date: bool,
    /// Negative posting: account debit/credit totals are reduced instead of both increased.
    #[serde(default)]
    pub negative_posting: bool,
}

/// Current material (stock) period of the company. Movements may post only to this period,
/// or to the previous one while back-posting is allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPeriod {
    pub fiscal_year: i32,
    pub period: u32,
    #[serde(default)]
    pub back_posting: bool,
    /// Switch back-posting off automatically each time the period moves on.
    #[serde(default)]
    pub back_posting_off_after_change: bool,
}

/// Settings of an automatic account derivation key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySettings {
    /// Rules are per valuation category; the class must match exactly.
    #[serde(default)]
    pub uses_valuation_class: bool,
    /// Rules are per account modifier (sub-case of the key).
    #[serde(default)]
    pub uses_modifier: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rate {
    pub rate_type: String,
    pub from: String,
    pub to: String,
    pub valid_from: Date,
    /// 1 unit of `from` = `rate` units of `to`.
    pub rate: Decimal,
    #[serde(default = "one")]
    pub from_units: Decimal,
    #[serde(default = "one")]
    pub to_units: Decimal,
    #[serde(default)]
    pub quotation: Quotation,
}

/// Open periods. `kind: None` is the row for the document header ("all"); each line is also
/// checked against the rows of its own kind (and account range). A kind with no row is closed.
///
/// Interval 1 is `fiscal_year`/`from_period` .. `to_fiscal_year`/`to_period` and may be
/// limited to an authorisation group (e.g. the closing team); interval 2 is open to all.
/// A period is open if it is in either interval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodRule {
    pub kind: Option<PeriodKind>,
    pub fiscal_year: i32,
    pub from_period: u32,
    pub to_period: u32,
    /// End year of interval 1 (default: `fiscal_year`).
    #[serde(default)]
    pub to_fiscal_year: Option<i32>,
    /// Only callers in this group may post in interval 1.
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub second: Option<PeriodInterval>,
    /// Account range (inclusive); none = all accounts of the kind.
    #[serde(default)]
    pub from_account: Option<String>,
    #[serde(default)]
    pub to_account: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodInterval {
    pub from_year: i32,
    pub from_period: u32,
    pub to_year: i32,
    pub to_period: u32,
}

impl PeriodRule {
    pub fn new(kind: Option<PeriodKind>, fiscal_year: i32, from_period: u32, to_period: u32) -> Self {
        Self { kind, fiscal_year, from_period, to_period, to_fiscal_year: None, group: None, second: None, from_account: None, to_account: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Series {
    pub prefix: String,
    pub digits: u32,
    /// Legally required gapless series (e.g. GST tax invoices): max 16 characters, and the
    /// storage layer must never skip numbers for it.
    pub legal: bool,
    /// Document type used when a document of this type is reversed (e.g. invoice -> credit note).
    pub reversal_doc_type: Option<String>,
    /// Account kinds a document of this type may post to; empty = all.
    #[serde(default)]
    pub allowed_kinds: Vec<AccountKind>,
    #[serde(default)]
    pub require_text: bool,
    /// e.g. the supplier's invoice number.
    #[serde(default)]
    pub require_reference: bool,
    /// At most one customer or vendor (with a non-zero amount) per document.
    #[serde(default)]
    pub single_partner: bool,
    /// Only interfaces and imports may post this type.
    #[serde(default)]
    pub interface_only: bool,
    /// This type may carry negative postings (with a reversal reason that asks for them).
    #[serde(default)]
    pub negative_postings: bool,
    /// Exchange-rate type for this document type; empty = the company rate type.
    #[serde(default)]
    pub rate_type: Option<String>,
    /// Draw numbers from another type's series (several types sharing one range).
    #[serde(default)]
    pub number_range: Option<String>,
    /// One range for all years (no restart, no year in the number).
    #[serde(default)]
    pub continuous: bool,
    /// The caller supplies the number (e.g. documents taken over from another system).
    #[serde(default)]
    pub external: bool,
    /// Highest sequence number; when used up, postings are refused (never wrap around).
    #[serde(default)]
    pub last_number: Option<u64>,
    /// Warn when only this share (%) of the range is left (10: warn from 90 % used).
    #[serde(default)]
    pub warn_percent: Option<u32>,
    /// Entries of this type are accruals: a planned reversal date and reason are required
    /// (GL-073).
    #[serde(default)]
    pub reverse_date_required: bool,
    /// Authorisation group: only callers in this group may post this type (GL-031).
    #[serde(default)]
    pub auth_group: Option<String>,
    /// Numbers come from blocks buffered by the storage layer (GL-105): when a block is lost
    /// unused, the caller reports the lost numbers (`Context.numbers_lost`) and the range
    /// keeps that gap. Ignored for legal series, which never buffer.
    #[serde(default)]
    pub buffered: bool,
}

impl Series {
    pub fn new(prefix: &str, digits: u32, legal: bool, reversal_doc_type: Option<&str>) -> Self {
        Self {
            prefix: prefix.to_string(),
            digits,
            legal,
            reversal_doc_type: reversal_doc_type.map(str::to_string),
            allowed_kinds: Vec::new(),
            require_text: false,
            require_reference: false,
            single_partner: false,
            interface_only: false,
            negative_postings: false,
            rate_type: None,
            number_range: None,
            continuous: false,
            external: false,
            last_number: None,
            warn_percent: None,
            reverse_date_required: false,
            auth_group: None,
            buffered: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Material {
    pub description: String,
    pub valuation_class: String,
    /// Moving average (default) or standard price.
    #[serde(default)]
    pub price_control: PriceControl,
    /// Initial standard price per unit in company currency (standard-price materials);
    /// price changes replace it per plant.
    #[serde(default)]
    pub standard_price: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriceControl {
    #[default]
    Moving,
    Standard,
}

/// What a movement type does (the posting pattern behind it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MovementKind {
    /// Issue from stock to an offsetting account (consumption, scrapping).
    Issue,
    /// Receipt with an entered value against an offsetting account (initial entry, receipt
    /// without order).
    Receipt,
    /// Plant to plant: value follows the goods.
    Transfer,
}

/// A movement type: data that decides direction, offsetting account (key + modifier) and
/// checks of a goods movement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovementType {
    pub description: String,
    pub kind: MovementKind,
    /// Refinement of the offsetting key (consumption, scrapping, initial entry, ...).
    #[serde(default)]
    pub modifier: Option<String>,
    #[serde(default)]
    pub reason_required: bool,
    /// A typed account may replace the determined offsetting account.
    #[serde(default)]
    pub account_override_allowed: bool,
    #[serde(default)]
    pub cost_center_required: bool,
}

/// Accounts for presenting GR/IR balances at a key date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirRegroup {
    pub doc_type: String,
    /// Contra account to GR/IR (offsets the GR/IR balance on the balance sheet).
    pub adjustment_account: String,
    /// Goods received, not invoiced (liability).
    pub received_target: String,
    /// Invoiced, goods not received (asset).
    pub invoiced_target: String,
}

/// Keys for automatic account derivation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AutoKey {
    Stock,
    GrIr,
    Consumption,
    PriceDifference,
    ExchangeDifference,
    /// Cash discount we take from vendors.
    DiscountReceived,
    /// Cash discount we give to customers.
    DiscountGranted,
    /// Unexplained payment difference (debit = loss, credit account = gain).
    PaymentDifference,
    /// Realised exchange difference at clearing (debit = loss, credit account = gain).
    RealisedExchange,
    /// Offsetting entry of a goods movement, refined by the movement type's modifier.
    Offsetting,
    /// Revaluation of stock by a price change (debit = loss, credit account = gain).
    Revaluation,
    /// Tax accounts by tax account key; modifier = "<key>" or "<key>/<tax code>" (tax module).
    Tax,
    /// Withholding tax accounts; modifier = withholding type (withholding module).
    Withholding,
}

/// One entry of automatic account derivation. Matching is exact on the refinements the
/// key uses (see `KeySettings`); there is no silent fallback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRule {
    pub key: AutoKey,
    pub valuation_class: Option<String>,
    /// Debit account (and credit account unless `credit_account` is set).
    pub account: String,
    /// Separate account for credit lines (e.g. price difference gains vs losses).
    #[serde(default)]
    pub credit_account: Option<String>,
    #[serde(default)]
    pub modifier: Option<String>,
}

/// Reference to one line of one document (an open item).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ItemRef {
    pub document: String,
    pub line: u32,
}

/// Vendor or customer master data used by payments, clearing, credit and interest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Partner {
    pub name: String,
    pub kind: AccountKind,
    /// Reconciliation account (customer or vendor account) for payments on account.
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub tolerance_group: Option<String>,
    #[serde(default)]
    pub payment_terms: Option<String>,
    /// Bank account (number + IFSC) for payments and statement matching.
    #[serde(default)]
    pub bank_account: Option<String>,
    #[serde(default)]
    pub credit: Option<CreditData>,
    #[serde(default)]
    pub interest: Option<String>,
}

/// Limits for payment differences and cash discount. All amounts in company currency.
/// `None` = no limit of that kind (unlimited); a group used for clearing must exist.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToleranceGroup {
    #[serde(default)]
    pub max_per_document: Option<Decimal>,
    #[serde(default)]
    pub max_per_item: Option<Decimal>,
    #[serde(default)]
    pub max_discount_pct: Option<Decimal>,
    #[serde(default)]
    pub gain_abs: Option<Decimal>,
    #[serde(default)]
    pub gain_pct: Option<Decimal>,
    #[serde(default)]
    pub loss_abs: Option<Decimal>,
    #[serde(default)]
    pub loss_pct: Option<Decimal>,
    /// Differences up to these amounts are absorbed into the cash-discount line.
    #[serde(default)]
    pub discount_adjust_gain: Option<Decimal>,
    #[serde(default)]
    pub discount_adjust_loss: Option<Decimal>,
    /// Days added to every discount deadline (bank float).
    #[serde(default)]
    pub grace_days: u32,
    /// Payment terms for residual items; `None` = copy the invoice's terms.
    #[serde(default)]
    pub residual_terms: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BaselineRule {
    #[default]
    DocumentDate,
    PostingDate,
}

/// One day-limit entry of a payment term: applies when the baseline day of month is
/// <= `up_to_day` (the first entry that fits is used).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermEntry {
    #[serde(default = "day31")]
    pub up_to_day: u32,
    /// Move the baseline to this day (clamped to month end) ...
    #[serde(default)]
    pub fixed_day: Option<u32>,
    /// ... in this many months later.
    #[serde(default)]
    pub add_months: u32,
    #[serde(default)]
    pub discount1: Option<(u32, Decimal)>,
    #[serde(default)]
    pub discount2: Option<(u32, Decimal)>,
    #[serde(default)]
    pub net_days: u32,
}

fn day31() -> u32 {
    31
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentTerm {
    pub description: String,
    #[serde(default)]
    pub baseline: BaselineRule,
    pub entries: Vec<TermEntry>,
    #[serde(default)]
    pub customers_only: bool,
    #[serde(default)]
    pub vendors_only: bool,
    /// Proposed payment block (e.g. "payment against documents").
    #[serde(default)]
    pub payment_block: bool,
}

/// Why a payment difference arose; may carry its own account and mark the item disputed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DifferenceReason {
    pub text: String,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub disputed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreditData {
    pub limit: Decimal,
    #[serde(default)]
    pub risk_category: Option<String>,
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub next_review: Option<Date>,
    /// Seasonal change of the limit (%), valid between two dates.
    #[serde(default)]
    pub seasonal: Option<(Decimal, Date, Date)>,
}

/// Credit checks of a risk category and what they do (warn or refuse).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskCategory {
    #[serde(default)]
    pub refuse: bool,
    #[serde(default)]
    pub max_document_value: Option<Decimal>,
    #[serde(default)]
    pub review_tolerance_days: Option<u32>,
    #[serde(default)]
    pub max_overdue_pct: Option<Decimal>,
    #[serde(default)]
    pub max_oldest_item_days: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DayCount {
    /// Actual days; year base 365, 366 in leap years, blended across years.
    #[default]
    ActualActual,
    /// Actual days over a fixed 365-day year. A kernel option; the reference has no such method.
    Actual365,
    /// 30-day months (European 30E rule with the end-of-February rule), 360-day year.
    Thirty360,
    /// Actual days over a 360-day year.
    Actual360,
    /// 30-day months as `Thirty360`, over a year base of 365 or 366, blended across years.
    Thirty365,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestTerms {
    #[serde(default)]
    pub day_count: DayCount,
    /// Rate (% per year) changes: (valid from, rate).
    pub rates: Vec<(Date, Decimal)>,
    /// No interest when an item is at most this many days late.
    #[serde(default)]
    pub tolerance_days: i64,
    #[serde(default)]
    pub minimum_amount: Option<Decimal>,
    /// Only debit items (customer invoices), not credit memos.
    #[serde(default)]
    pub only_debit_items: bool,
    /// How interest compounds; none = simple interest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compounding: Option<Compounding>,
}

/// Compounding of item interest (`InterestTerms::compounding`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compounding {
    /// Monthly rests from the due date: each whole month's interest is added to the amount
    /// (`interest::compound_monthly`).
    MonthlyRests,
}

/// How a bank transaction code is posted and interpreted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankRule {
    /// Bank G/L account -> this clearing account (area 1).
    pub clearing_account: String,
    pub doc_type: String,
    #[serde(default)]
    pub interpretation: Interpretation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interpretation {
    /// Post to the clearing account only.
    #[default]
    None,
    /// Look for our document numbers (within the range) and references in the note.
    Standard,
    /// Outgoing cheque: a cheque number of the register in the note; clears the cheque's
    /// payment line on the outgoing clearing account (encashment).
    ChequeNumber,
    /// Our payment document number in the note; clears its line on the clearing account.
    PaymentDocument,
    /// An assignment of open items on the clearing account in the note (card settlements,
    /// deposits, cash in transit); clears them.
    Assignment,
    /// Returned payment (bounced cheque, direct-debit return): the partner is debited again.
    Return,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentMethod {
    pub code: String,
    /// Bank G/L account paid from.
    pub bank_account: String,
    #[serde(default)]
    pub currencies: Vec<String>,
    #[serde(default)]
    pub min_amount: Option<Decimal>,
    #[serde(default)]
    pub max_amount: Option<Decimal>,
    /// The partner's bank details are needed (transfers).
    #[serde(default)]
    pub needs_bank_details: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub company: String,
    pub local_currency: String,
    pub group_currency: String,
    pub currency_decimals: BTreeMap<String, u32>,
    pub fiscal_year_start_month: u32,
    pub rate_type: String,
    pub rates: Vec<Rate>,
    pub accounts: BTreeMap<String, Account>,
    pub periods: Vec<PeriodRule>,
    pub series: BTreeMap<String, Series>,
    pub materials: BTreeMap<String, Material>,
    pub account_determination: Vec<AccountRule>,
    pub rounding_account: String,
    /// false (default): an exchange-rate difference between goods receipt and invoice is part
    /// of the price difference. true: it goes to its own exchange-difference account.
    pub exchange_difference_separate: bool,
    pub tolerances: Vec<Tolerance>,
    /// Company validation and substitution rules (data, not code).
    #[serde(default)]
    pub rules: crate::rules::Rules,
    /// Field rule sets: group -> field -> status (account side of field status).
    #[serde(default)]
    pub field_status_groups: BTreeMap<String, BTreeMap<LineField, FieldStatus>>,
    /// Field status per line role (transaction side of field status).
    #[serde(default)]
    pub role_field_status: BTreeMap<LineRole, BTreeMap<LineField, FieldStatus>>,
    #[serde(default)]
    pub rate_types: BTreeMap<String, RateType>,
    #[serde(default)]
    pub group_translation: GroupTranslation,
    /// Maximum deviation (%) of a typed exchange rate from the table rate.
    #[serde(default)]
    pub max_rate_deviation_pct: Option<Decimal>,
    /// true: a larger deviation refuses the posting; false: it warns.
    #[serde(default)]
    pub rate_deviation_is_error: bool,
    /// Number of special periods (13..) for year-end adjustments, 0-4.
    #[serde(default)]
    pub special_periods: u32,
    #[serde(default)]
    pub material_period: Option<MaterialPeriod>,
    #[serde(default)]
    pub account_keys: BTreeMap<AutoKey, KeySettings>,
    #[serde(default)]
    pub reversal_reasons: BTreeMap<String, ReversalReason>,
    /// Company allows negative postings at all.
    #[serde(default)]
    pub negative_postings_allowed: bool,
    /// Maximum lines per document (default 999).
    #[serde(default)]
    pub max_lines: Option<u32>,
    /// Localization data: neutral attributes of the company, partners, materials and plants,
    /// and tax jurisdictions (`locale`; read by compliance packs).
    #[serde(default, skip_serializing_if = "crate::locale::LocaleConfig::is_empty")]
    pub localization: crate::locale::LocaleConfig,
    #[serde(default)]
    pub partners: BTreeMap<String, Partner>,
    /// Tolerance profiles of users (clerks); the caller says which applies.
    #[serde(default)]
    pub user_tolerances: BTreeMap<String, ToleranceGroup>,
    /// Tolerance profiles of partners; "" is the default group.
    #[serde(default)]
    pub partner_tolerances: BTreeMap<String, ToleranceGroup>,
    #[serde(default)]
    pub payment_terms: BTreeMap<String, PaymentTerm>,
    #[serde(default)]
    pub difference_reasons: BTreeMap<String, DifferenceReason>,
    #[serde(default)]
    pub risk_categories: BTreeMap<String, RiskCategory>,
    #[serde(default)]
    pub interest_terms: BTreeMap<String, InterestTerms>,
    /// Bank transaction code (with sign "+"/"-" suffix, e.g. "NEFT+") -> posting rule.
    #[serde(default)]
    pub bank_rules: BTreeMap<String, BankRule>,
    #[serde(default)]
    pub payment_methods: Vec<PaymentMethod>,
    /// Days added to due dates in the payment run (bank transfer time).
    #[serde(default)]
    pub payment_tolerance_days: i64,
    /// Smallest discount (%) worth paying early for.
    #[serde(default)]
    pub min_discount_pct: Option<Decimal>,
    /// Always take the best discount, whatever the minimum.
    #[serde(default)]
    pub always_max_discount: bool,
    #[serde(default)]
    pub movement_types: BTreeMap<String, MovementType>,
    /// Largest change (%) of a moving average price by one posting before it is reported.
    #[serde(default)]
    pub moving_price_tolerance_pct: Option<Decimal>,
    /// true: a larger change refuses the posting; false: it warns.
    #[serde(default)]
    pub moving_price_change_is_error: bool,
    #[serde(default)]
    pub grir_regroup: Option<GrirRegroup>,
    /// Foreign currency valuation methods by name (V1, V14).
    #[serde(default)]
    pub fx_methods: BTreeMap<String, FxMethod>,
    /// Adjustment and unrealised gain/loss accounts by valued account and currency (V20, V21).
    #[serde(default)]
    pub fx_accounts: Vec<FxAccountRule>,
    /// Retained earnings account per P&L statement account type (C3).
    #[serde(default)]
    pub retained_earnings: BTreeMap<String, String>,
    /// Payment program, house banks, cheques and cash journals (the payables and receivables spec WP5-WP7).
    #[serde(default)]
    pub banking: crate::banking::Banking,
    /// Payables and receivables settings: special-ledger transactions, partner controls,
    /// dunning, interest posting, value adjustments, bills of exchange (the payables and receivables spec).
    #[serde(default)]
    pub apar: crate::items::AparSettings,
    /// Tax codes, tax accounts, GST registrations and withholding (tax module).
    #[serde(default)]
    pub tax: crate::tax::TaxConfig,
    /// Sales and distribution: pricing, billing, revenue recognition, rebates (the sales spec).
    #[serde(default)]
    pub sales: crate::sales::SalesConfig,
    /// General-ledger extension settings (accruals, templates, approval, document change,
    /// currencies, G/L clearing, statements, regrouping, controls, fiscal-year variants).
    #[serde(default)]
    pub gl: crate::gl::model::GlSettings,
    /// Purchase-order lines, stock types, delivery costs and invoice controls.
    #[serde(default)]
    pub logistics: crate::logistics::LogisticsConfig,
    /// Foreign trade and customs: licences, incentive accounts, legal periods (the trade spec).
    #[serde(default)]
    pub trade: crate::trade::TradeConfig,
    /// Settlement documents: shipment costs, agency business, variance transfer to
    /// profitability (`commerce`); `None` = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commerce: Option<Box<crate::commerce::CommerceConfig>>,
    /// Indian statutory reporting settings: MSME data, thresholds, statutory dues (the statutory spec).
    #[serde(default)]
    pub statutory: crate::statutory::StatutoryConfig,
    /// Approvals, access control and internal controls (the controls spec); `None` =
    /// no controls (every caller may do everything, as before).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<Box<crate::controls::Controls>>,
    /// Inspection set-up, usage-decision movements, quality gates (the quality spec).
    #[serde(default)]
    pub quality: crate::quality::QualityConfig,
    /// Plant maintenance: technical objects, order types, task lists, plans (the maintenance spec).
    #[serde(default)]
    pub maint: crate::maint::MaintConfig,
    /// Payroll posting interface (the payroll spec); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll: Option<Box<crate::payroll::PayrollConfig>>,
    /// Employee benefits and share-based payment plans (the benefits spec); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub benefits: Option<Box<crate::benefits::BenefitsConfig>>,
    /// Grants management: awards received and grants given (the grants spec); `None` =
    /// not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants: Option<Box<crate::grants::GrantsConfig>>,
    /// Asset accounting: depreciation template, classes, keys, transaction types, masters.
    #[serde(default)]
    pub assets: crate::assets::AssetConfig,
    /// Production planning master data: planning data, bills of material, work centres,
    /// routings, sources (the production planning spec).
    #[serde(default)]
    pub planning: crate::planning::PlanningConfig,
    /// Controlling and production postings (the assets and controlling spec part B).
    #[serde(default)]
    pub controlling: crate::controlling::ControllingConfig,
    /// Project system (the project system spec): projects, budgets, networks, borrowing cost.
    #[serde(default)]
    pub projects: crate::projects::ProjectsConfig,
    /// Treasury: loans, deposits, forwards and hedges, LCs, guarantees, cash (the treasury spec).
    #[serde(default)]
    pub treasury: crate::treasury::TreasuryConfig,
    /// Leases under Ind AS 116 (the lease spec).
    #[serde(default)]
    pub lease: crate::lease::LeaseConfig,
    /// Real estate: lettings, service charges, investment property, assets held for sale
    /// (the property spec); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub property: Option<crate::property::PropertyConfig>,
    /// The company's own income tax: authorities, enacted rates and accounts for current and
    /// deferred tax (the income-tax spec); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub income_tax: Option<crate::income_tax::IncomeTaxConfig>,
    /// Accrual objects spread over their term (the general-ledger spec GL-195 to GL-199); `None` =
    /// not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accrual_objects: Option<crate::accrual_objects::AccrualObjects>,
    /// Encumbrance accounting and budgetary control on any ledger account (the general-ledger spec
    /// GL-220 to GL-227); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encumbrance: Option<Box<crate::encumbrance::EncumbranceConfig>>,
    /// Investment programme positions with budgets for capital orders and projects
    /// (the assets and controlling spec AST-B56, B63 to B65); `None` = not used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub programmes: Option<crate::programme::ProgrammeConfig>,
    /// Ledger dimensions: cost centres, profit centres, segments, derivation, document
    /// splitting, allocations and parallel ledgers (the dimensions design spec).
    #[serde(default)]
    pub dims: crate::dims::DimSettings,
    /// Special stocks, transfers, physical inventory and valuation (materials packages 6-13).
    #[serde(default)]
    pub inventory: crate::inventory_state::InventoryConfig,
    /// Revenue accounting at contract level (Ind AS 115; the revenue spec).
    #[serde(default)]
    pub contracts: crate::revenue::ContractConfig,
    /// Customer service and warranty (the service spec).
    #[serde(default)]
    pub service: crate::service::ServiceConfig,
    /// Materials options: previous-period valuation, LIFO, multiple and unknown account
    /// assignment, invoice block on a project budget, third-party receipts (`materials_ext`).
    #[serde(default)]
    pub materials_options: crate::materials_ext::MaterialsOptions,
    /// Employee expenses: advances, expense claims, allowances, corporate cards
    /// (the expenses spec); `None` = the area is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expenses: Option<Box<crate::expenses::ExpenseConfig>>,
    /// Assurance: replayable postings. Off by default.
    #[serde(default, skip_serializing_if = "crate::assurance::AssuranceConfig::is_off")]
    pub assurance: crate::assurance::AssuranceConfig,
}

/// Which differences a valuation posts (V14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FxPrinciple {
    /// Gains and losses (Ind AS 21 / IFRS closing-rate method).
    #[default]
    Always,
    /// Losses only (lowest value principle).
    LowestValue,
    /// Losses only, and a loss once taken is never written back by a later run.
    StrictLowestValue,
    /// Gains only.
    RevalueOnly,
}

/// Where the principle is tested (V15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FxLevel {
    /// An invoice with the payments and credits that refer to it.
    #[default]
    Invoice,
    /// All items of an account in one currency; item differences are forced to add up to the
    /// difference of the account total (V17).
    Account,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxMethod {
    pub description: String,
    pub doc_type: String,
    #[serde(default)]
    pub principle: FxPrinciple,
    #[serde(default)]
    pub level: FxLevel,
    /// Differences up to this amount (company currency) are not posted (V13).
    #[serde(default)]
    pub min_difference: Decimal,
    /// Rate type for debit positions; empty = the company rate type (V11).
    #[serde(default)]
    pub rate_type_debit: Option<String>,
    /// Rate type for credit positions; empty = the debit rate type.
    #[serde(default)]
    pub rate_type_credit: Option<String>,
    /// One line pair per item, or (default) per partner with the item detail in the
    /// document's valuation records (V24).
    #[serde(default)]
    pub per_item: bool,
    /// Balance valuations are reversed too (open-item valuations are, unless
    /// `reverse_items` is false or `delta` is set, V25).
    #[serde(default)]
    pub reverse_balances: bool,
    /// Delta mode (GL-146): nothing is reversed; each run posts only the change since the
    /// valuation still standing on the item or balance, and resets the valuation of items
    /// cleared since then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delta: bool,
    /// `Some(false)`: open-item valuations are not reversed (year-end valuation that stays in
    /// the new year, GL-149); the next run counts the standing valuation. Default: reversed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_items: Option<bool>,
    /// Valuation lines on the item's (or the balance's) profit centre and segment (GL-200).
    /// Default (none): split, as standard practice; `Some(false)`: one line pair without
    /// characteristics (the earlier behaviour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split_by_dims: Option<bool>,
}

/// Accounts for valuing an account in a currency; `currency` empty = any currency (V20).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxAccountRule {
    pub account: String,
    #[serde(default)]
    pub currency: Option<String>,
    /// Balance-sheet adjustment account for open items; balance-valued accounts adjust
    /// themselves (V19, V21).
    #[serde(default)]
    pub adjustment: Option<String>,
    pub gain: String,
    pub loss: String,
}

/// Value one account in one currency at a key date (classic mode: posted on the key date,
/// reversed on the reversal date).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxValuation {
    pub method: String,
    pub key_date: Date,
    /// Default: the key date.
    #[serde(default)]
    pub posting_date: Option<Date>,
    /// Default: the day after the key date.
    #[serde(default)]
    pub reversal_date: Option<Date>,
    pub account: String,
    pub currency: String,
}

/// The valuation of one item (or one account balance) recorded on the valuation document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemRef>,
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    pub currency: String,
    pub method: String,
    pub key_date: Date,
    /// Amount in the valued currency.
    pub foreign: Decimal,
    pub booked_local: Decimal,
    pub booked_group: Decimal,
    /// Posted differences (zero where the principle posted nothing).
    pub diff_local: Decimal,
    pub diff_group: Decimal,
    /// Profit centre and segment of a balance position valued per characteristic (GL-200).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToleranceKey {
    /// Invoice price differs from the price the goods were received at.
    PriceVariance,
    /// More invoiced than received.
    QuantityVariance,
    /// Invoice with no goods received at all (absolute value).
    QuantityNoReceipt,
    /// Price variance of a line whose order price is an estimate.
    EstimatedPrice,
    /// Invoice before the planned delivery date: amount x days early (absolute).
    DateVariance,
    /// Amount of an invoice line with order reference (absolute).
    ItemAmountWithOrder,
    /// Amount of a G/L line without order reference (absolute).
    ItemAmountWithoutOrder,
    /// Invoiced value above a limit item's value limit.
    LimitAmount,
    /// Invoice outside the blanket order's validity (days).
    LimitTime,
    /// Billed quantity in the order price unit vs the received quantity converted (percent).
    OrderPriceQuantity,
    /// Planned delivery cost billed vs accrued.
    DeliveryCostVariance,
    /// Invoice total vs its lines, posted automatically as small difference (absolute).
    SmallDifference,
}

/// Limits in company currency (absolute) and percent. `None` = that limit is not checked.
/// Exceeding any active limit blocks the invoice for payment; it does not refuse it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tolerance {
    pub key: ToleranceKey,
    pub lower_abs: Option<Decimal>,
    pub upper_abs: Option<Decimal>,
    pub lower_pct: Option<Decimal>,
    pub upper_pct: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BlockReason {
    /// Set by a person; never released automatically.
    Manual,
    Price,
    Quantity,
    /// Invoiced before the planned delivery date, or outside a blanket order's validity.
    Date,
    /// Line amount or limit exceeded.
    Amount,
    /// Quality inspection still open.
    Quality,
    /// Stochastic (random) block for audit.
    Random,
    /// Billed order-price quantity differs from the received quantity converted.
    OrderPriceQuantity,
    /// The invoice would exceed a project budget (MAT-160).
    Budget,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalLine {
    pub account: String,
    pub partner: Option<String>,
    /// Positive = debit, negative = credit, in document currency.
    pub amount: Decimal,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub assignment: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Payment terms of a vendor/customer line (default: the partner's).
    #[serde(default)]
    pub terms: Option<String>,
    #[serde(default)]
    pub baseline: Option<Date>,
    #[serde(default)]
    pub invoice_ref: Option<ItemRef>,
    #[serde(default)]
    pub payment_method: Option<String>,
    /// Special-ledger indicator of a customer/vendor line (down payment, bill, guarantee...):
    /// the line goes to the indicator's special reconciliation account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub special: Option<String>,
    /// Further data of a customer/vendor item (payee, one-time data, document date, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<crate::items::ItemExtra>,
    /// Tax data of the line: tax code (or class for determination), tax-only base (tax module).
    #[serde(default)]
    pub tax: Option<crate::tax::LineTax>,
    /// Typed company-currency amount (instead of translation); with `amount` zero a
    /// company-currency-only line (GL-022, GL-023). Entry requests only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Decimal>,
    /// Typed group-currency amount. Entry requests only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Decimal>,
    /// Transaction currency of this line when it differs from the document's (currency
    /// exchange in a company-currency document, GL-022). Entry requests only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Business meaning of the line (posting-key category, GL-004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<crate::gl::model::LineCategory>,
    /// Trading partner (affiliated company) of the line (GL-056); default derived from the
    /// partner master data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trading_partner: Option<String>,
    /// Order, project element or profitability segment of the line (controlling).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlling: Option<crate::controlling::ControllingAssign>,
    /// Profit centre typed on the line (default: derived, ledger dimensions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    /// Segment typed on the line (default: from the profit centre).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    /// Functional area typed on the line (cost-of-sales P&L, GL-189; default: derived).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_area: Option<String>,
    /// Neutral attributes of the line, copied to the posted line (`locale`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: crate::locale::Attrs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Journal {
    pub doc_type: String,
    pub date: Date,
    pub currency: String,
    pub text: String,
    pub lines: Vec<JournalLine>,
    /// Data migration or bulk load: rules marked `skip_on_import` do not run.
    #[serde(default)]
    pub import: bool,
    /// Header reference (e.g. the partner's document number).
    #[serde(default)]
    pub reference: Option<String>,
    /// Year-end adjustment period (13..12+special periods); posting date must be in period 12.
    #[serde(default)]
    pub special_period: Option<u32>,
    /// Date whose exchange rate is used; default the posting date.
    #[serde(default)]
    pub translation_date: Option<Date>,
    /// Exchange rate typed on the document (1 document currency = rate company currency).
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// For document types with external numbering.
    #[serde(default)]
    pub number: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReceipt {
    pub date: Date,
    pub po: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub unit_price: Decimal,
    pub currency: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsIssue {
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub cost_center: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClearingMode {
    /// Clear all items; a difference must be within tolerance.
    #[default]
    Full,
    /// Clear all items; the difference becomes a new open item. Only parts charged off through a
    /// difference reason are written off, within the user's tolerance.
    Residual,
    /// Clear nothing; the payment is an open item referring to the (first) invoice.
    Partial,
    /// Clear nothing; payment not yet matched.
    OnAccount,
}

/// Payment or clearing of open items of one partner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clearing {
    pub date: Date,
    pub doc_type: String,
    pub currency: String,
    /// Vendor or customer account (or open-item G/L account).
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    #[serde(default)]
    pub items: Vec<ItemRef>,
    /// Bank G/L account and the amount that moved (always positive; direction follows the
    /// partner: money in from customers, out to vendors).
    #[serde(default)]
    pub bank: Option<(String, Decimal)>,
    #[serde(default)]
    pub mode: ClearingMode,
    /// Tolerance profile of the user posting.
    #[serde(default)]
    pub user_group: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub reference: Option<String>,
    /// Assignment on the bank line (e.g. the statement line), used to match bank clearing
    /// account items automatically.
    #[serde(default)]
    pub assignment: Option<String>,
    /// Discount percent per item fixed by the caller (the payment run decides the tier with
    /// its tolerance days); other items get the tier of their payment terms.
    #[serde(default)]
    pub discount_override: Vec<(ItemRef, Decimal)>,
    /// Posted by the payment run: the company's "no exchange differences on payments"
    /// setting applies only then; manual payments always post them (APAR-091).
    #[serde(default, skip_serializing_if = "is_false")]
    pub payment_run: bool,
}

/// Change payment blocks or the baseline date of an open item (no value change).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeItem {
    pub date: Date,
    pub item: ItemRef,
    #[serde(default)]
    pub release: Vec<BlockReason>,
    #[serde(default)]
    pub block: Vec<BlockReason>,
    #[serde(default)]
    pub baseline: Option<Date>,
    pub user: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorInvoice {
    pub date: Date,
    pub po: String,
    pub vendor_account: String,
    pub vendor: String,
    pub quantity: Decimal,
    pub amount: Decimal,
    /// From the order line: invoice only against goods received (refuse any excess).
    pub gr_based: bool,
    /// The supplier's invoice number.
    #[serde(default)]
    pub reference: Option<String>,
    /// Payment terms (default: the vendor's).
    #[serde(default)]
    pub terms: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reversal {
    pub date: Date,
    pub document: String,
    /// Reversal reason (must exist in the company's list).
    #[serde(default)]
    pub reason: String,
}

/// Goods movement by movement type.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsMovement {
    pub movement_type: String,
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    /// External value in company currency (receipts); default quantity x current price.
    #[serde(default)]
    pub value: Option<Decimal>,
    #[serde(default)]
    pub cost_center: Option<String>,
    /// Typed offsetting account (only if the movement type allows it).
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub to_plant: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Return of received goods to the vendor (against the order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnToVendor {
    pub date: Date,
    pub po: String,
    pub quantity: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CreditKind {
    /// Vendor credit memo: reduces the invoiced quantity.
    CreditMemo,
    /// Price-only correction upward; the quantity is information only.
    SubsequentDebit,
    /// Price-only correction downward.
    SubsequentCredit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorCredit {
    pub date: Date,
    pub po: String,
    pub vendor_account: String,
    pub vendor: String,
    pub kind: CreditKind,
    pub quantity: Decimal,
    /// Positive amount in order currency.
    pub amount: Decimal,
    #[serde(default)]
    pub reference: Option<String>,
}

/// New price for a material in a plant (company currency per unit).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceChange {
    pub date: Date,
    pub material: String,
    pub plant: String,
    pub price: Decimal,
}

/// Debit (+) or credit (-) the value of a material (e.g. late freight), against an account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialValue {
    pub date: Date,
    pub material: String,
    pub plant: String,
    /// The quantity the amount relates to.
    pub quantity: Decimal,
    /// Company currency; positive raises the value.
    pub amount: Decimal,
    pub offset_account: String,
}

/// Write off what is left open on GR/IR for an order (old differences).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirMaintenance {
    pub date: Date,
    pub po: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    Journal(Journal),
    GoodsReceipt(GoodsReceipt),
    GoodsIssue(GoodsIssue),
    VendorInvoice(VendorInvoice),
    Reversal(Reversal),
    Clearing(Clearing),
    ChangeItem(ChangeItem),
    GoodsMovement(GoodsMovement),
    ReturnToVendor(ReturnToVendor),
    VendorCredit(VendorCredit),
    PriceChange(PriceChange),
    MaterialValue(MaterialValue),
    GrirMaintenance(GrirMaintenance),
    /// Present GR/IR balances at a key date (received-not-invoiced vs invoiced-not-received);
    /// reversed by the caller at the start of the next period.
    GrirRegroup(KeyDate),
    FxValuation(FxValuation),
    /// Cheque register: payment by cheque, manual cheque, void, reissue, cancellation,
    /// post-dated cheques received and cheque deposits.
    Cheque(crate::cheques::ChequeRequest),
    /// Payables/receivables transactions beyond plain clearing (special ledger, down
    /// payments, netting, dunning, interest, value adjustments, bills of exchange).
    Items(crate::items::ItemRequest),
    /// Tax postings and runs: taxed journals and invoices, payments with withholding, return,
    /// settlement, e-invoice and other statutory events (tax module).
    Tax(crate::tax::TaxRequest),
    /// Sales orders, deliveries, billing, down payments, revenue recognition, rebates.
    Sales(Box<crate::sales::SalesRequest>),
    /// General-ledger extension requests (the general-ledger spec).
    Gl(crate::gl::model::GlRequest),
    /// Purchase orders, receipts and invoices against order lines, stock types.
    Logistics(crate::logistics::LogisticsRequest),
    /// Revenue contracts: creation, modification, fulfilment, contract costs, period run.
    Revenue(Box<crate::revenue::RevenueRequest>),
    /// Warranty provision, service orders and their costs, settlement, claims.
    Service(Box<crate::service::ServiceRequest>),
    /// Foreign trade, customs and e-way bills (the trade spec).
    Trade(Box<crate::trade::TradeRequest>),
    /// Settlement documents: shipment costs, agency business, variance transfer (`commerce`).
    Commerce(Box<crate::commerce::CommerceRequest>),
    /// Releases, rejections, submissions, master-data and configuration change records,
    /// confirmations of sensitive changes (the controls spec).
    Controls(crate::controls::ControlsRequest),
    /// Inspection lots, inspection decisions, certificates, quality notifications and recovery
    /// claims (the quality spec).
    Quality(Box<crate::quality::QualityRequest>),
    /// Plant maintenance: installations, maintenance orders, components, confirmations,
    /// refurbishment receipts and settlement (the maintenance spec).
    Maint(Box<crate::maint::MaintRequest>),
    /// Asset accounting (asset register, depreciation run).
    Asset(crate::assets::AssetRequest),
    /// Payroll results posted (the payroll spec).
    Payroll(Box<crate::payroll::PayrollRequest>),
    /// Employee benefits and share-based payment (the benefits spec).
    Benefits(Box<crate::benefits::BenefitsRequest>),
    /// Grants management (the grants spec).
    Grants(Box<crate::grants::GrantsRequest>),
    /// Requirements planning, planned orders, requisitions and their conversion.
    Planning(crate::planning::PlanningRequest),
    /// Controlling and production (the assets and controlling spec part B).
    Controlling(crate::controlling::ControllingRequest),
    /// Project system (the project system spec).
    Projects(crate::projects::ProjectsRequest),
    Treasury(Box<crate::treasury::TreasuryRequest>),
    Lease(Box<crate::lease::LeaseRequest>),
    /// Real estate (the property spec).
    Property(Box<crate::property::PropertyRequest>),
    /// A request posted to one ledger set only (parallel ledgers, GL-118).
    Ledger(crate::dims::ledgers::LedgerPosting),
    /// Budgets, encumbrances and their relief (the general-ledger spec GL-220 to GL-227).
    Encumbrance(Box<crate::encumbrance::EncRequest>),
    /// Materials extensions: line assignments, LIFO valuation, price carry-forward (`materials_ext`).
    Materials(Box<crate::materials_ext::MaterialsRequest>),
    /// Employee expenses: advances, claims, corrections, card statements, recoveries
    /// (the expenses spec).
    Expenses(Box<crate::expenses::ExpenseRequest>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDate {
    pub date: Date,
}

/// Price set for a material in a plant by a price change document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceSet {
    pub material: String,
    pub plant: String,
    pub price: Decimal,
}

// ---------------------------------------------------------------- documents

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemChange {
    pub item: ItemRef,
    /// Payment blocks after the change.
    pub payment_block: Vec<BlockReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Date>,
    pub user: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LineRole {
    /// Customer item (invoice, residual, payment on account).
    Customer,
    /// Bank side of a payment.
    Payment,
    /// Partner line of a clearing: settles the cleared items, born cleared.
    Clearing,
    Discount,
    PaymentDifference,
    ExchangeRealised,
    Entered,
    Stock,
    GrIr,
    Consumption,
    PriceDifference,
    ExchangeDifference,
    Rounding,
    Vendor,
    /// Offsetting line of a goods movement (consumption, scrapping, initial entry, ...).
    Offsetting,
    Revaluation,
    /// Unrealised exchange difference of a foreign currency valuation.
    FxValuation,
    /// Interest on arrears charged or owed (never itself earns interest).
    Interest,
    /// Dunning charge.
    DunningCharge,
    /// Tax on a down payment and its clearing line (reversed when the advance is used).
    DownPaymentTax,
    /// Tax line generated by the tax calculation (input, output, non-deductible, settlement).
    Tax,
    /// Withholding tax (TDS payable, TCS payable, TDS receivable, grossing-up expense).
    Withholding,
    /// Line generated by sales billing: revenue, deductions, charges, tax, accruals, deferrals.
    Sales,
    /// Cost charged to an order line's account-assignment object (cost centre, order, ...).
    AccountAssignment,
    /// Delivery-cost clearing (planned freight, customs) of an order line.
    DeliveryCost,
    /// Invoice total vs lines, posted automatically.
    SmallDifference,
    /// Invoice reduction clearing (vendor billed too much).
    InvoiceReduction,
    /// Net-method cash discount held until payment.
    DiscountClearing,
    /// Net-method cash discount not taken.
    DiscountLost,
    /// Prepayment clearing (vendor liability before verification).
    Prepayment,
    /// Unplanned delivery cost to its own account.
    UnplannedCost,
    /// Line of an asset transaction (asset accounts, depreciation, gains and losses).
    Asset,
    /// Line generated by controlling (settlement, WIP, project result valuation, variances, ...).
    Controlling,
    /// Clearing line that balances a document per profit centre / segment (document
    /// splitting, GL-124).
    ZeroBalance,
    /// Liability for withdrawals from vendor consignment or pipeline stock.
    SpecialLiability,
    /// Allowance for the write-down of stock (lowest value, net realisable value).
    WriteDownAllowance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub no: u32,
    pub role: LineRole,
    pub account: String,
    pub partner: Option<String>,
    pub material: Option<String>,
    pub plant: Option<String>,
    pub quantity: Option<Decimal>,
    pub po: Option<String>,
    pub cost_center: Option<String>,
    /// Payment blocks on a vendor line: posted and valid, but not payable until released.
    pub payment_block: Vec<BlockReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Negative posting: the amount reduces the turnover of its side instead of adding to the
    /// other side (only in reversals whose reason asks for it).
    #[serde(default, skip_serializing_if = "is_false")]
    pub negative: bool,
    /// Payment terms and baseline date of an open item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<Date>,
    /// The invoice this item belongs to (credit memo, partial payment, residual item).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_ref: Option<ItemRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<String>,
    /// Difference reason code; the item is in dispute if the reason says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Open item: customer, vendor or open-item G/L line with a value; settled by clearing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub open_item: bool,
    /// Tax code of a taxed line or of a tax line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_code: Option<String>,
    /// Document currency, company (local) currency, group currency. Debit positive.
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    /// Special-ledger indicator (the account is then the indicator's special account).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub special: Option<String>,
    /// Noted item: the value is shown here only; the line's amounts are zero, so it never
    /// touches balances (down-payment requests, bill requests, hand-entered noted items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted: Option<crate::items::Noted>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<crate::items::ItemExtra>,
    /// Cash discount base of a customer item when part of it earns no discount (document
    /// currency, signed like the item); none = the whole amount (SAL-015).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discount_base: Option<Decimal>,
    /// Transaction currency of the line when it differs from the document currency (only in
    /// company-currency documents); `doc` is then in this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Business meaning of the line (GL-004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<crate::gl::model::LineCategory>,
    /// Asset the line belongs to (asset transactions).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Trading partner: the affiliated company this line is with (GL-056).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trading_partner: Option<String>,
    /// Order, project element or profitability segment of the line (controlling).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlling: Option<crate::controlling::ControllingAssign>,
    /// Profit centre and segment of the line (ledger dimensions, GL-122).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profit_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment: Option<String>,
    /// General-ledger view of a split line: its parts per characteristic (balance splitting,
    /// GL-123); they sum to the line. Empty: the line is its own single part.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub split: Vec<crate::dims::Part>,
    /// Functional area of a P&L line (cost-of-sales P&L, GL-189).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub functional_area: Option<String>,
    /// Amounts in the further company currencies (GL-090), in the order of
    /// `gl.extra_currencies`; empty when none is configured.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<Decimal>,
    /// Neutral attributes of the line (copied from the request line or derived by a compliance
    /// pack; `locale`). Not stored when empty, so older documents hash as before.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: crate::locale::Attrs,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockDelta {
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirDelta {
    /// Receipt side (goods receipt, return, their reversals): also counts as received.
    #[serde(default, skip_serializing_if = "is_false")]
    pub receipt: bool,
    pub po: String,
    pub currency: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub number: String,
    pub doc_type: String,
    pub legal_numbering: bool,
    pub company: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub date: Date,
    pub currency: String,
    pub text: String,
    pub reverses: Option<String>,
    /// Open items this document clears (including its own clearing lines).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clears: Vec<ItemRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearing_date: Option<Date>,
    /// Items re-opened (the reversal of a clearing document).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reopens: Vec<ItemRef>,
    /// Changes to open items (payment blocks, baseline) recorded by a change document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<ItemChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal_reason: Option<String>,
    /// Number range key when it differs from the document type (shared ranges); year 0 for
    /// continuous ranges.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<(String, i32)>,
    /// Prices set by this document (price change).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub price_changes: Vec<PriceSet>,
    /// Foreign currency valuations recorded by this document (reversals carry them negated).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fx_values: Vec<FxValue>,
    /// Date on which this document is to be reversed (valuations, regrouping).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_on: Option<Date>,
    /// Number supplied by the caller (external range): not counted in any sequence.
    #[serde(default, skip_serializing_if = "is_false")]
    pub external_number: bool,
    /// Numbers of a buffered range lost right before this document's number (GL-105).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numbers_skipped: Option<u64>,
    /// Records about open items kept by this document (dunning levels, interest runs, item
    /// data changes, bill usage).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub records: Vec<crate::items::ItemRecord>,
    /// Tax items: per tax code and component the base and tax in three currencies.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tax_items: Vec<crate::tax::TaxItem>,
    /// Statutory tax data of the document (registration, place of supply, document kind).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_data: Option<crate::tax::TaxData>,
    /// Withholding tax items (TDS / TCS) with base, rate and accumulation period.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wht_items: Vec<crate::withholding::WhtItem>,
    /// Tax events recorded by this document (reported marks, e-invoice, challan, certificate).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tax_events: Vec<crate::tax::TaxEvent>,
    pub lines: Vec<Line>,
    pub stock: Vec<StockDelta>,
    pub grir: Vec<GrirDelta>,
    pub hash: String,
    /// Cheque register events recorded by this document (issue, void, post-dated cheques).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cheques: Vec<crate::cheques::ChequeEvent>,
    /// Sales facts recorded by this document (order, delivery, billing, ...); the sales
    /// state is re-derived from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sales: Option<Box<crate::sales::SalesRecord>>,
    /// General-ledger data: document date, entered by/at, planned reversal reason, template
    /// and parked origin, hash chain, and the record of non-value events (general ledger).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<Box<crate::gl::model::DocExt>>,
    /// Order, receipt, stock-type and invoice-control effects (logistics documents only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logistics: Option<Box<crate::logistics::LogisticsRecord>>,
    /// Revenue-contract facts recorded by this document; the contract state is re-derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revenue: Option<Box<crate::revenue::RevenueRecord>>,
    /// Service and warranty facts recorded by this document; the service state is re-derived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<Box<crate::service::ServiceRecord>>,
    /// Foreign-trade facts: bill of entry, shipping bill, incentive, licence, e-way bill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade: Option<Box<crate::trade::TradeRecord>>,
    /// Settlement-document facts (shipment costs, agency business, variance transfer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commerce: Option<Box<crate::commerce::CommerceRecord>>,
    /// Controls record: audit-trail mark, approval / change / confirmation events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<Box<crate::controls::ControlsRecord>>,
    /// Inspection lots, decisions and quality records (quality module).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<Box<crate::quality::QualityRecord>>,
    /// Plant-maintenance facts (orders, installations, component movements, confirmations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maint: Option<Box<crate::maint::MaintRecord>>,
    /// Asset register values of the document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<crate::assets::AssetPosting>,
    /// Payroll run posted by this document (payroll register).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll: Option<Box<crate::payroll::PayrollRecord>>,
    /// Employee benefit and share-based payment events (benefits register).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub benefits: Vec<crate::benefits::BenefitRecord>,
    /// Grant events (awards received and grants given).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<crate::grants::GrantRecord>,
    /// Planned orders, requisitions and requirements recorded by planning documents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<Box<crate::planning::PlanningRecord>>,
    /// Link to the inter-company transaction this document is part of (group layer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<Box<crate::group::GroupLink>>,
    /// Controlling record: cost-object entries and events (controlling state is re-derived
    /// from them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controlling: Option<Box<crate::controlling::ControllingRecord>>,
    /// Project-system record (budget, user statuses, requisitions, confirmations, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<Box<crate::projects::ProjectsRecord>>,
    /// Treasury events (loans, deposits, deals, LCs, guarantees, overdraft runs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub treasury: Vec<crate::treasury::TrRecord>,
    /// Lease events (commencement, segments, runs, payments, termination).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lease: Vec<crate::lease::LeaseRecord>,
    /// Real-estate events (lettings, settlements, investment property, held for sale).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub property: Vec<crate::property::PropertyRecord>,
    /// Ledger dimensions of the document: ledger set (parallel ledgers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dims: Option<Box<crate::dims::DocDims>>,
    /// Budget and encumbrance facts (a balance type outside the actual ledger); the
    /// encumbrance state is re-derived from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encumbrance: Option<Box<crate::encumbrance::EncRecord>>,
    /// Neutral header attributes derived by a compliance pack (`locale`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub attrs: crate::locale::Attrs,
    /// The compliance pack and version that checked the document; none for the neutral hook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localization: Option<crate::locale::PackStamp>,
    /// Materials record (`materials_ext`): line assignment, LIFO layers, price carry-forward.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materials: Option<Box<crate::materials_ext::MaterialsRecord>>,
    /// Employee-expense facts (advance, claim version, card statement, recovery); the expense
    /// state is re-derived from them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expenses: Option<Box<crate::expenses::ExpenseRecord>>,
    /// Hashes of the request and configuration that produced the document, when the company
    /// keeps replayable postings; absent otherwise, so the hash of every
    /// other document is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<crate::assurance::ReplayStamp>,
}

impl Document {
    /// How far the document moves its range's counter: its own number plus the buffered
    /// numbers lost before it (GL-105).
    pub fn counter_step(&self) -> u64 {
        self.numbers_skipped.unwrap_or(0).saturating_add(1)
    }

    /// Sequence the document counts in: (range, year). None for externally numbered documents.
    pub fn counter_key(&self) -> Option<(String, i32)> {
        if self.external_number {
            return None;
        }
        Some(self.range.clone().unwrap_or_else(|| (self.doc_type.clone(), self.fiscal_year)))
    }

    /// SHA-256 of the document's canonical JSON (with an empty hash field).
    pub fn compute_hash(&self) -> Result<String, Rejection> {
        let mut c = self.clone();
        c.hash.clear();
        let bytes = serde_json::to_vec(&c).map_err(|e| Rejection::Internal(e.to_string()))?;
        let mut out = String::with_capacity(64);
        for b in Sha256::digest(bytes) {
            let _ = write!(out, "{b:02x}");
        }
        Ok(out)
    }

    pub fn verify(&self) -> bool {
        self.compute_hash().map(|h| h == self.hash).unwrap_or(false)
    }

    /// Transaction currency of a line: its own, else the document's.
    pub fn line_currency<'a>(&'a self, l: &'a Line) -> &'a str {
        l.currency.as_deref().unwrap_or(&self.currency)
    }

    /// General-ledger data of the document, if any.
    pub fn gl(&self) -> Option<&crate::gl::model::DocExt> {
        self.ext.as_deref()
    }
}

// ---------------------------------------------------------------- rejections

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    UnknownAccount(String),
    AutomaticOnly(String),
    PartnerRequired(String),
    WrongAccountKind {
        account: String,
        expected: AccountKind,
    },
    ZeroAmount {
        line: usize,
    },
    TooFewLines,
    TooManyDecimals {
        currency: String,
        amount: Decimal,
    },
    UnknownCurrency(String),
    Unbalanced {
        currency: String,
        difference: Decimal,
    },
    RoundingTooLarge {
        currency: String,
        difference: Decimal,
    },
    NoRate {
        from: String,
        to: String,
        date: Date,
    },
    BadDate(Date),
    PeriodClosed {
        fiscal_year: i32,
        period: u32,
        kind: PeriodKind,
    },
    UnknownDocType(String),
    NumberTooLong {
        number: String,
    },
    UnknownMaterial(String),
    NotPositive(&'static str),
    InsufficientStock {
        material: String,
        plant: String,
        available: Decimal,
        requested: Decimal,
    },
    NoOpenGoodsReceipt(String),
    GrBasedQuantityExceeded {
        po: String,
        received: Decimal,
        invoiced: Decimal,
    },
    PurchaseOrderMismatch {
        po: String,
        reason: &'static str,
    },
    NoAccountDetermination {
        key: AutoKey,
        valuation_class: Option<String>,
    },
    DocumentNotFound(String),
    AlreadyReversed(String),
    CannotReverseReversal(String),
    ReversalBlocked {
        document: String,
        reason: &'static str,
    },
    AccountBlocked(String),
    AccountCurrency {
        account: String,
        currency: String,
    },
    KindNotAllowed {
        doc_type: String,
        account: String,
    },
    HeaderFieldRequired {
        field: &'static str,
    },
    MultiplePartners,
    InterfaceOnly(String),
    TooManyLines {
        max: u32,
    },
    FieldRequired {
        line: u32,
        field: LineField,
    },
    FieldStatusConflict {
        line: u32,
        field: LineField,
    },
    SpecialPeriodNotAllowed {
        period: u32,
    },
    MaterialPeriodClosed {
        fiscal_year: i32,
        period: u32,
    },
    MaterialPeriodStep {
        current: (i32, u32),
        requested: (i32, u32),
    },
    RangeExhausted {
        doc_type: String,
    },
    NumberRequired,
    NumberNotAllowed,
    NumberTaken(String),
    /// A document with this number is already part of the state; applying it again would
    /// count it twice.
    AlreadyApplied(String),
    /// The document's hash does not match its content: it was changed after posting.
    DocumentAltered(String),
    /// A stored document belongs to a different company than the one being restored.
    WrongCompany {
        expected: String,
        actual: String,
    },
    ExternalReversalType(String),
    RateDeviation {
        typed: Decimal,
        table: Decimal,
    },
    ReversalReasonUnknown(String),
    ReversalDateNotAllowed {
        original: Date,
    },
    ReversalBeforeOriginal {
        original: Date,
    },
    UnknownTerms(String),
    TermNotAllowed {
        terms: String,
        kind: AccountKind,
    },
    NoDayLimit {
        terms: String,
        day: u32,
    },
    ItemNotOpen(ItemRef),
    ItemMismatch {
        item: ItemRef,
        reason: &'static str,
    },
    ItemCleared {
        item: ItemRef,
        by: String,
    },
    NoToleranceGroup(String),
    OutsideTolerance {
        difference: Decimal,
        limit: Decimal,
    },
    DiscountTooHigh {
        pct: Decimal,
        max: Decimal,
    },
    AmountAboveUserLimit {
        amount: Decimal,
        max: Decimal,
    },
    UnknownReason(String),
    NothingToClear,
    NotAnItem(ItemRef),
    PaymentBlocked(ItemRef),
    NotOpenItemAccount(String),
    UnknownMovementType(String),
    AccountOverrideNotAllowed(String),
    SamePlant,
    ReturnExceedsReceived {
        po: String,
        received: Decimal,
        requested: Decimal,
    },
    CreditExceedsInvoiced {
        po: String,
        invoiced: Decimal,
        requested: Decimal,
    },
    MovingPriceChange {
        material: String,
        old: Decimal,
        new: Decimal,
    },
    NoStandardPrice(String),
    GrirHistoryInconsistent(String),
    UnknownFxMethod(String),
    NoFxAccounts {
        account: String,
        currency: String,
    },
    NothingToValue,
    AlreadyValued(String),
    NothingToChange,
    StatementMismatch {
        expected: Decimal,
        got: Decimal,
    },
    UnmappedBankCodes(Vec<String>),
    NoInterestRate(Date),
    /// One or more validation rules raised an error message.
    Validation(Vec<crate::rules::Message>),
    /// A substitution tried to change something it may not.
    SubstitutionRefused {
        rule: String,
        reason: String,
    },
    /// The rule configuration is faulty; nothing posts until it is fixed.
    RuleError(String),
    Overflow,
    Internal(String),
    /// A cheque cannot be used this way (number, lot or status).
    Cheque {
        number: String,
        reason: &'static str,
    },
    /// The cash journal would go below zero at this entry (1-based).
    NegativeCash {
        entry: usize,
        balance: Decimal,
    },
    /// Agreed payment period of a micro/small enterprise supplier beyond the legal maximum.
    MsmeTermsTooLong {
        terms: String,
        days: i64,
    },
    /// An edited payment proposal no longer holds.
    ProposalInvalid(String),
    /// A bank statement line cannot be posted as given.
    BankLine {
        line: usize,
        reason: &'static str,
    },
    /// No special-ledger transaction for this account kind and indicator.
    UnknownSpecial {
        kind: AccountKind,
        indicator: String,
    },
    /// The indicator has no special account for this reconciliation account.
    NoSpecialAccount {
        indicator: String,
        account: String,
    },
    /// The line or request does not fit the special-ledger transaction.
    SpecialNotAllowed {
        indicator: String,
        reason: &'static str,
    },
    /// Posting (or payment) block on the partner.
    PartnerBlocked(String),
    PayeeNotAllowed(String),
    OneTimeData {
        partner: String,
        reason: &'static str,
    },
    /// Same partner, reference, document date and amount as this document.
    DuplicateInvoice(String),
    /// Tax on down payments is computed by the tax area (hook not filled yet).
    NoTaxCalculation(String),
    UnknownDunningProcedure(String),
    UnknownBillReason(String),
    NothingToPost,
    /// A tax or withholding rule refused the posting (tax module).
    Tax(crate::tax::TaxRefusal),
    /// A sales request was refused (pricing, billing, credit, revenue, rebates).
    Sales(crate::sales::SalesRejection),
    /// The document carries a planned reversal date; a reversal on another date is refused.
    PlannedReversalDate {
        planned: Date,
    },
    /// The caller lacks the authorisation group of an account or document type.
    NotAuthorised(String),
    /// A parked document needs release (approval) by another user before posting.
    ReleaseRequired(String),
    /// Unknown parked document, template or model id.
    UnknownId(String),
    /// A posted document's field may not be changed (rule, cleared item, closed period).
    NotChangeable {
        field: String,
        reason: String,
    },
    /// A general-ledger request is structurally invalid (the text says why).
    GlInvalid(String),
    UnknownOrderLine(String),
    OrderLineRule {
        key: String,
        reason: &'static str,
    },
    OverDelivery {
        key: String,
        ordered: Decimal,
        limit: Decimal,
        requested: Decimal,
    },
    UnknownUnit {
        material: String,
        unit: String,
    },
    UnknownCondition(String),
    UnknownReceipt(ItemRef),
    SmallDifferenceTooLarge {
        difference: Decimal,
        limit: Decimal,
    },
    ParkedNotFound(String),
    /// A foreign-trade request is invalid (the text says why).
    TradeInvalid(String),
    /// A settlement-document request is invalid (`commerce`; the text says why).
    CommerceInvalid(String),
    /// An internal control refused the request (the text says which).
    Controls(String),
    /// A quality rule refused the request (inspection lot, certificate, quality gate).
    Quality {
        key: String,
        reason: &'static str,
    },
    /// A plant-maintenance rule refused the request (technical object, order, gate).
    Maint {
        key: String,
        reason: &'static str,
    },
    /// Asset accounting.
    Asset(crate::assets::AssetError),
    /// Production planning rule (key: material, order, requisition; reason).
    Planning {
        key: String,
        reason: String,
    },
    /// The document is one part of an inter-company transaction: only the group reverses
    /// all its parts together (GL-054).
    CrossCompanyPart(String),
    Controlling(crate::controlling::ControllingRejection),
    Projects(crate::projects::ProjectsRejection),
    /// A payroll result was refused (the payroll spec).
    PayrollInvalid(String),
    /// An employee benefits or share-based payment request was refused (the benefits spec).
    BenefitsInvalid(String),
    /// A grants request was refused (the grants spec).
    GrantsInvalid(String),
    TreasuryInvalid(String),
    LeaseInvalid(String),
    PropertyInvalid(String),
    /// A profit centre, segment or cost centre is unknown, invalid, locked or inconsistent, or a
    /// document does not split or balance per characteristic (ledger dimensions).
    Dimension(String),
    /// A special-stock, transfer, inventory or valuation rule refused the request.
    StockRule {
        key: String,
        reason: &'static str,
    },
    /// A revenue-contract request was refused (the revenue spec).
    Revenue(crate::revenue::RevenueRejection),
    /// A service or warranty request was refused (the service spec).
    Service(crate::service::ServiceRejection),
    /// The fiscal-year variant defines no period for the date: it lies after the last listed
    /// year, or the monthly rule would put it into a listed year it does not belong to.
    NoFiscalPeriod {
        date: Date,
    },
    /// The fiscal-year variant has gaps, overlaps or bad periods (`gl::fiscal::variant_problems`).
    FiscalVariantInvalid(String),
    /// An accrual-object plan was refused (the text says why; GL-195 to GL-199).
    Accrual(String),
    /// Investment programme: availability control at a programme position or an inconsistent
    /// programme (the text says which; AST-B56, B63 to B65).
    Programme(String),
    /// A dispute-case request was refused (the text says why; APAR-183 to APAR-187).
    Dispute(String),
    /// A budget or encumbrance request was refused, or a posting failed the funds check
    /// (the general-ledger spec GL-220 to GL-227).
    Encumbrance(crate::encumbrance::EncRejection),
    /// A customer deduction or claim request was refused (the text says why; APAR-188 to
    /// APAR-195).
    Deduction(String),
    /// A compliance pack's localization hook refused the request (`locale`).
    Localization {
        pack: String,
        reason: String,
    },
    /// An employee-expense request was refused (the expenses spec).
    ExpenseInvalid(String),
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Rejection {}
