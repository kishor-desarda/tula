//! Asset accounting configuration (rules as data): depreciation books of the company's chart of
//! depreciation, asset classes, depreciation keys, transaction types, account derivation
//! and the asset masters themselves (like materials and partners, masters are configuration;
//! values only change through documents).

use crate::model::Date;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

fn one() -> u32 {
    1
}

fn leading() -> String {
    "01".to_string()
}

fn doc_aa() -> String {
    "AT".to_string()
}

fn doc_af() -> String {
    "DP".to_string()
}

/// All asset settings of one company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetConfig {
    /// Name of the depreciation template (country template) the areas come from (AST-007).
    #[serde(default)]
    pub chart: String,
    /// Valuation (depreciation) areas by key, e.g. "01" book, "15" income tax (AST-008..013).
    #[serde(default)]
    pub areas: BTreeMap<String, Area>,
    /// The area whose postings carry the offsetting entry of a transaction (vendor, customer,
    /// clearing). Other areas that post in real time post against their own offset account.
    #[serde(default = "leading")]
    pub leading_area: String,
    #[serde(default)]
    pub classes: BTreeMap<String, AssetClass>,
    #[serde(default)]
    pub keys: BTreeMap<String, DepreciationKey>,
    #[serde(default)]
    pub transaction_types: BTreeMap<String, TransactionType>,
    /// Default transaction type per category when a request names none.
    #[serde(default)]
    pub default_types: BTreeMap<Category, String>,
    #[serde(default)]
    pub accounts: Vec<AssetAccountRule>,
    #[serde(default)]
    pub assets: BTreeMap<String, AssetMaster>,
    /// Statutory reason codes for asset transactions (AST-019).
    #[serde(default)]
    pub reasons: BTreeMap<String, String>,
    /// Document type of asset postings.
    #[serde(default = "doc_aa")]
    pub doc_type: String,
    /// Document type of depreciation runs and periodic postings.
    #[serde(default = "doc_af")]
    pub run_doc_type: String,
    /// Last asset year closed (AST-108); postings with a value date or posting date in or
    /// before it are refused.
    #[serde(default)]
    pub closed_year: Option<i32>,
    /// Current asset year (AST-109); postings into later years need the fiscal-year change.
    #[serde(default)]
    pub current_year: Option<i32>,
    /// Legacy data transfer still in progress (AST-114): back-dated legacy values allowed.
    #[serde(default)]
    pub legacy_open: bool,
    /// Short fiscal years: number of periods of the year (AST-097).
    #[serde(default)]
    pub short_years: BTreeMap<i32, u32>,
    /// Index series (year -> index) for replacement values (AST-071).
    #[serde(default)]
    pub indexes: BTreeMap<String, BTreeMap<i32, Decimal>>,
    /// Legacy data transfer during the year: depreciation was posted by the old system up to
    /// this fiscal year and period; the first run posts the period after it (AST-100).
    #[serde(default)]
    pub legacy_posted_until: Option<(i32, u32)>,
    /// Special-ledger indicator of vendor down payments on assets (AST-028; "M" in the sample).
    /// Its special reconciliation account must be the asset's down-payment account.
    #[serde(default = "dp_indicator")]
    pub down_payment_indicator: String,
    /// Output tax of asset sales to customers by the tax module (code or item tax class, HSN);
    /// none = sales carry only the tax lines typed on the request, as before.
    #[serde(default)]
    pub sale_tax: Option<super::sale_tax::SaleTax>,
    /// Reduction of the input tax credit taken on used capital goods when they are sold
    /// (AST-058, AST-117); none = no rule: a used-goods tax computation is refused (a
    /// country's rule is configuration, e.g. from its compliance pack).
    #[serde(default)]
    pub used_goods_rule: Option<super::gst::UsedGoodsRule>,
    /// Write-up cap (AST-068): unplanned depreciation with the same value date as the
    /// write-up counts toward the cap. Default (absent): on, the reference behaviour (owner rule
    /// 2026-12-14); `Some(false)`: only unplanned depreciation dated before the write-up counts
    /// (see the asset spec decision 26).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_up_cap_same_day: Option<bool>,
}

fn dp_indicator() -> String {
    "M".to_string()
}

/// What a depreciation book is for (AST-012).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AreaPurpose {
    #[default]
    Book,
    Tax,
    SpecialReserve,
    NetWorth,
    Insurance,
    Group,
    CostAccounting,
    InvestmentSupport,
    Revaluation,
    HardCurrency,
    OtherGaap,
    Derived,
}

/// How an area reaches the ledger (AST-008; the seven posting indicators).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AreaPosting {
    /// Statistical only.
    #[default]
    None,
    /// Acquisition values and depreciation in real time.
    RealTime,
    /// Acquisition values periodically (periodic posting), depreciation by the run.
    Periodic,
    /// Depreciation only.
    DepreciationOnly,
    /// Acquisition values directly and depreciation.
    DirectAndDepreciation,
    /// Acquisition values only, periodically.
    AcquisitionOnlyPeriodic,
    /// Acquisition values only, directly.
    AcquisitionOnlyDirect,
}

impl AreaPosting {
    pub fn values_now(self) -> bool {
        matches!(self, Self::RealTime | Self::DirectAndDepreciation | Self::AcquisitionOnlyDirect)
    }
    pub fn values_periodic(self) -> bool {
        matches!(self, Self::Periodic | Self::AcquisitionOnlyPeriodic)
    }
    pub fn depreciation(self) -> bool {
        matches!(self, Self::RealTime | Self::Periodic | Self::DepreciationOnly | Self::DirectAndDepreciation)
    }
}

/// Allowed sign of a value (AST-009).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sign {
    #[default]
    Positive,
    Negative,
    Any,
    /// The value must stay zero (the area does not manage it).
    Zero,
}

impl Sign {
    pub fn allows(self, v: Decimal) -> bool {
        match self {
            Sign::Positive => v >= Decimal::ZERO,
            Sign::Negative => v <= Decimal::ZERO,
            Sign::Any => true,
            Sign::Zero => v.is_zero(),
        }
    }
}

fn neg() -> Sign {
    Sign::Negative
}

/// Sign rules of an area: acquisition value, net book value and the value kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signs {
    #[serde(default)]
    pub apc: Sign,
    #[serde(default)]
    pub nbv: Sign,
    /// Accumulated ordinary and special depreciation.
    #[serde(default = "neg")]
    pub depreciation: Sign,
    /// Accumulated unplanned depreciation net of write-ups.
    #[serde(default = "neg")]
    pub unplanned: Sign,
    #[serde(default)]
    pub revaluation: Sign,
}

impl Default for Signs {
    fn default() -> Self {
        Self { apc: Sign::Positive, nbv: Sign::Positive, depreciation: Sign::Negative, unplanned: Sign::Negative, revaluation: Sign::Any }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundMode {
    #[default]
    Arithmetic,
    Up,
    Down,
}

/// What the area rounds at the fiscal year end (AST-096).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundBasis {
    /// Round the net book value at the year end; the year's depreciation takes the difference.
    #[default]
    NetBookValue,
    /// Round the year's depreciation amount.
    Depreciation,
}

/// Rounding of calculated depreciation (AST-096): the year's depreciation is rounded at the
/// fiscal year end (by `basis`); the periods within the year carry the currency's decimals
/// and the last period of the year takes the rounding difference. Without a rounding the
/// cumulative planned value is rounded to the currency's decimals at every period end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rounding {
    pub decimals: u32,
    #[serde(default)]
    pub mode: RoundMode,
    #[serde(default)]
    pub basis: RoundBasis,
}

/// Low-value asset check (AST-015).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LvaCheck {
    #[default]
    None,
    Value,
    ValuePerUnit,
}

/// Ind AS 20 presentation of government grants (AST-029).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantMethod {
    /// Deducted from the carrying amount (reduces depreciation).
    #[default]
    ReduceCost,
    /// Deferred income, released in proportion to depreciation.
    DeferredIncome,
}

/// A depreciation book.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub description: String,
    #[serde(default)]
    pub purpose: AreaPurpose,
    #[serde(default)]
    pub posting: AreaPosting,
    /// Area currency; none = company currency (AST-013).
    #[serde(default)]
    pub currency: Option<String>,
    /// Acquisition values taken from this area (AST-010) ...
    #[serde(default)]
    pub values_from: Option<String>,
    /// ... always (true) or unless the request gives an amount for this area (false).
    #[serde(default)]
    pub values_identical: bool,
    /// Depreciation terms taken from this area when the asset has none of its own.
    #[serde(default)]
    pub terms_from: Option<String>,
    /// Derived area: signed sum of real areas (AST-011).
    #[serde(default)]
    pub derived: Vec<(String, i32)>,
    #[serde(default)]
    pub signs: Signs,
    /// Spread a change of planned depreciation over the rest of the year instead of posting it
    /// in the current period (AST-101). Default: catch-up.
    #[serde(default)]
    pub smoothing: bool,
    /// Posting rhythm in periods (1 monthly, 3 quarterly, 6, 12 yearly).
    #[serde(default = "one")]
    pub rhythm: u32,
    #[serde(default)]
    pub rounding: Option<Rounding>,
    #[serde(default)]
    pub lva_limit: Option<Decimal>,
    #[serde(default)]
    pub lva_check: LvaCheck,
    /// true: a low-value asset above the limit is refused; false: warned.
    #[serde(default)]
    pub lva_is_error: bool,
    /// Retirement posts revenue and net book value separately instead of a gain or loss.
    #[serde(default)]
    pub nbv_at_retirement: bool,
    #[serde(default)]
    pub grant_method: GrantMethod,
    /// Revaluation reserve is transferred to retained earnings as the asset is used.
    #[serde(default)]
    pub reserve_transfer: bool,
    /// Net book value may become negative (AST-089).
    #[serde(default)]
    pub below_zero: bool,
    /// Replacement values by this index series (AST-071).
    #[serde(default)]
    pub index_series: Option<String>,
    /// Derived area as a mean (AST-118): the weighted sum of `derived` divided by this
    /// number, e.g. 2 for (A + B) / 2 or 4 for (3 A + B) / 4, rounded to the area's
    /// currency. None: the plain weighted sum (AST-011), as before.
    #[serde(default)]
    pub derived_divisor: Option<Decimal>,
}

/// Kind of an asset class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClassKind {
    #[default]
    Normal,
    /// Capital work in progress: collects cost, no depreciation, settled to final assets.
    Construction,
    LowValue,
    /// Group asset (tax block of assets): depreciation calculated on the members' sum.
    Group,
    /// Ind AS 116 right-of-use asset.
    RightOfUse,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetClass {
    pub description: String,
    /// Decides the accounts (asset account rules are per account group and area).
    pub account_group: String,
    #[serde(default)]
    pub kind: ClassKind,
    /// Number range: new assets get this prefix and the next free number (AST-016).
    #[serde(default)]
    pub number_prefix: String,
    #[serde(default)]
    pub number_digits: u32,
    /// Default depreciation terms per area.
    #[serde(default)]
    pub terms: BTreeMap<String, Terms>,
    /// Locked class: no new assets, no postings.
    #[serde(default)]
    pub locked: bool,
}

/// Depreciation terms of an asset in one area.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    pub key: String,
    #[serde(default)]
    pub life_years: u32,
    #[serde(default)]
    pub life_periods: u32,
    /// Scrap (residual) value as an amount ...
    #[serde(default)]
    pub scrap: Option<Decimal>,
    /// ... or as a percentage of cost (Schedule II: up to 5 %).
    #[serde(default)]
    pub scrap_pct: Option<Decimal>,
    /// Key for special depreciation (e.g. income-tax additional depreciation).
    #[serde(default)]
    pub special_key: Option<String>,
    /// Total units for unit-of-production depreciation.
    #[serde(default)]
    pub total_units: Option<Decimal>,
    /// Ordinary depreciation start, if not derived from the acquisition.
    #[serde(default)]
    pub start: Option<Date>,
    /// Dated changes of life, key or scrap value: applied from that date on (prospective,
    /// Ind AS 16 ¶51). A change without a date is made in place and recalculates the past.
    #[serde(default)]
    pub changes: Vec<TermsChange>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermsChange {
    pub from: Date,
    #[serde(default)]
    pub life_years: Option<u32>,
    #[serde(default)]
    pub life_periods: Option<u32>,
    #[serde(default)]
    pub scrap: Option<Decimal>,
    #[serde(default)]
    pub key: Option<String>,
}

/// Time-dependent assignment of an asset (AST-005), valid from a date.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    pub from: Date,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    /// Extra shift share: 0.5 double shift, 1 triple shift (AST-093).
    #[serde(default)]
    pub shift: Decimal,
    /// Shut down: no depreciation, life not consumed (AST-094).
    #[serde(default)]
    pub shutdown: bool,
}

/// Ind AS 116 lease data of a right-of-use asset (AST-100).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub commencement: Date,
    /// Payments: (due date, amount).
    pub payments: Vec<(Date, Decimal)>,
    /// Incremental borrowing rate, % per year, compounded monthly.
    pub rate_pct: Decimal,
    /// false: short-term or low-value lease, not capitalised (payments are expensed).
    #[serde(default = "yes")]
    pub capitalise: bool,
    /// Initial direct costs and payments at or before commencement added to the asset.
    #[serde(default)]
    pub initial_costs: Decimal,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetMaster {
    pub class: String,
    pub description: String,
    /// Main asset number; sub-numbers share it (AST-002).
    pub main: String,
    #[serde(default)]
    pub sub: u32,
    /// Capitalisation (put-to-use) date.
    #[serde(default)]
    pub capitalised: Option<Date>,
    #[serde(default)]
    pub assignments: Vec<Assignment>,
    /// Terms per area; missing areas take the class defaults.
    #[serde(default)]
    pub terms: BTreeMap<String, Terms>,
    /// No new acquisitions (AST-006).
    #[serde(default)]
    pub blocked: bool,
    #[serde(default)]
    pub marked_for_deletion: bool,
    /// Ind AS 105 held for sale from this date: depreciation stops (AST-060).
    #[serde(default)]
    pub held_for_sale: Option<Date>,
    /// Group asset per area (tax block of assets, AST-003).
    #[serde(default)]
    pub group: BTreeMap<String, String>,
    /// Units produced per period for unit-of-production depreciation: (year, period, units).
    #[serde(default)]
    pub units: Vec<(i32, u32, Decimal)>,
    #[serde(default)]
    pub lease: Option<Lease>,
    /// Investment support measure / grant eligibility marker, free text.
    #[serde(default)]
    pub note: Option<String>,
}

/// Base method of a depreciation key (AST-076..084).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    /// No depreciation (construction in progress).
    #[default]
    None,
    /// Straight line: base / useful life.
    StraightLine,
    /// Straight line over the remaining life: (net book value - floor) / remaining periods,
    /// recalculated at each year start and after every value change.
    RemainingLife,
    /// Stated percentage of the base per year.
    Percentage(Decimal),
    /// Total percentage spread evenly over a concessionary period of years.
    TotalPercent {
        pct: Decimal,
        years: u32,
    },
    /// Declining balance: factor x straight-line rate, within min and max percent, on the net
    /// book value; changes over by the key's changeover rule.
    Declining {
        factor: Decimal,
        max_pct: Decimal,
        min_pct: Decimal,
    },
    /// Written-down value at a stated rate on the net book value (Companies Act WDV option),
    /// pro rata by period, no changeover.
    WrittenDown(Decimal),
    /// India income-tax WDV on the block: full rate, half rate for additions used less than
    /// 180 days in the year; sale proceeds reduce the block.
    IncomeTax(Decimal),
    /// India income-tax additional depreciation on new plant and machinery: rate on the cost
    /// in the first year, half if used less than 180 days and the other half the next year.
    IncomeTaxAdditional(Decimal),
    SumOfYearsDigits,
    /// Unit of production: units of the period / total units (or / remaining units).
    Units {
        remaining: bool,
    },
    /// Rate by years since start (AST-084).
    MultiLevel(Vec<Level>),
    /// Full depreciation in the first period (low-value assets).
    Immediate,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    /// First year (1 = year of depreciation start) the level applies from.
    pub from_year: u32,
    pub pct: Decimal,
    #[serde(default)]
    pub on_nbv: bool,
}

/// Base value of a method (AST-085).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BaseValue {
    /// Acquisition and production cost (incl. revaluation, less grants deducted).
    #[default]
    Cost,
    HalfCost,
    CostLessUnplanned,
    CostLessSpecial,
    NetBookValue,
    /// Replacement value: each year's acquisitions times index(current year) /
    /// index(acquisition year) of the area's index series (AST-071).
    ReplacementValue,
    /// Half the replacement value.
    HalfReplacementValue,
    /// Cost less unplanned depreciation, write-ups not added back.
    CostLessUnplannedBeforeWriteUps,
    /// Net book value without special depreciation (cost less ordinary and unplanned).
    NbvWithoutSpecial,
    /// Net book value without the current year's ordinary and special depreciation.
    NbvBeforeYearDepreciation,
    /// Mean of the opening net book value of the year and the net book value without the
    /// current year's depreciation (the year's acquisitions and retirements count half).
    MeanNbv,
    /// Acquisitions (and retirements) of the current fiscal year only.
    YearAcquisitions,
}

/// Changeover of a declining method (AST-081).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Changeover {
    #[default]
    None,
    /// To straight line over the remaining life when that is higher.
    StraightLineHigher,
    /// As above, but never in the year depreciation starts.
    StraightLineHigherNotStartYear,
    /// In the year after the straight line became higher.
    NextYearStraightLineHigher,
    /// When the net book value reaches this percentage of cost.
    NbvPercentOfCost(Decimal),
    /// When the net book value falls below this amount.
    NbvBelow(Decimal),
    /// After the end of the useful life (the rest is written off over one year). Values that
    /// arrive after the life (index revaluation in inflation accounting) are written off the
    /// same way.
    AfterLife,
    /// When the declining amount falls below the straight-line amount on the original base
    /// ((base - scrap) / life): from then on that straight-line amount, down to the floor.
    BelowStraightLineAmount,
    /// When the net book value reaches this percentage of the key's base value (as
    /// `NbvPercentOfCost`, but on the base value: half cost, replacement value, ...).
    NbvPercentOfBase(Decimal),
}

/// Period control rule: from when (or until when) an event is depreciated (AST-086/087).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timing {
    /// From the start of the period of the value date.
    #[default]
    ProRata,
    /// Up to the 15th: this period; later: next period.
    UpToMidPeriod,
    /// From the middle of the period.
    MidPeriod,
    StartOfYear,
    MidYear,
    /// First half of the year: start of year; second half: mid-year.
    HalfYear,
    StartOfNextYear,
    /// From the middle of the quarter of the value date.
    MidQuarter,
    /// From the value date, to the day.
    Daily,
}

/// Period control per event kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodControl {
    #[serde(default)]
    pub acquisition: Timing,
    #[serde(default)]
    pub post_capitalisation: Timing,
    #[serde(default)]
    pub retirement: Timing,
    #[serde(default)]
    pub transfer: Timing,
    #[serde(default)]
    pub intercompany: Timing,
    #[serde(default)]
    pub revaluation: Timing,
}

/// Effect of the shift factor (AST-093).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShiftRule {
    #[default]
    None,
    /// Raises depreciation; life is consumed at the normal pace.
    Increase,
    /// Raises depreciation and consumes life faster.
    IncreaseShortenLife,
}

/// Scrap value rule (AST-090).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScrapRule {
    /// The scrap value reduces the base; depreciation stops at it.
    #[default]
    ReducesBase,
    /// Full base, depreciation stops at the scrap value.
    StopAtScrap,
    /// No scrap value.
    Ignore,
    /// The residual value is the key's cut-off percentage of cost (instead of the asset's
    /// scrap terms); it reduces the base and depreciation stops at it.
    ByCutOff,
}

/// After the planned life (AST-088).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AfterLife {
    /// Stop (net book value stays).
    #[default]
    Stop,
    /// Continue until the floor (scrap or zero) is reached.
    Continue,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepreciationKey {
    pub description: String,
    pub method: Method,
    #[serde(default)]
    pub base: BaseValue,
    #[serde(default)]
    pub changeover: Changeover,
    #[serde(default)]
    pub periods: PeriodControl,
    #[serde(default)]
    pub shift: ShiftRule,
    /// Shutdown periods are not depreciated.
    #[serde(default)]
    pub shutdown: bool,
    #[serde(default)]
    pub scrap: ScrapRule,
    /// Memo (cut-off) value: depreciation stops at this remaining value (AST-091) ...
    #[serde(default)]
    pub memo_value: Option<Decimal>,
    /// ... or at this percentage of cost.
    #[serde(default)]
    pub cutoff_pct: Option<Decimal>,
    #[serde(default)]
    pub after_life: AfterLife,
    /// Depreciation may continue below zero (needs an area that allows it).
    #[serde(default)]
    pub below_zero: bool,
    /// Maximum base amounts valid from a date (e.g. passenger cars, AST-095).
    #[serde(default)]
    pub max_base: Vec<(Date, Decimal)>,
    /// No depreciation on an acquisition retired in the same year.
    #[serde(default)]
    pub skip_same_year_retirement: bool,
    /// Reduce annual-rate methods in a short fiscal year.
    #[serde(default)]
    pub short_year_reduction: bool,
    /// Short fiscal year of the calendar (fewer than 12 periods) without reduction: the
    /// year's full depreciation is spread over its periods and the year consumes a full year
    /// of life (AST-097). Off = the short year depreciates its periods only (reduced in
    /// proportion), as before.
    #[serde(default)]
    pub short_year_full: bool,
    /// Classification: straight-line / declining / other (AST-075), information only.
    #[serde(default)]
    pub classification: String,
}

/// Transaction type category: which request a type may be used with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Category {
    Acquisition,
    PostCapitalisation,
    CreditMemo,
    Retirement,
    TransferOut,
    TransferIn,
    Unplanned,
    ManualDepreciation,
    WriteUp,
    Revaluation,
    Grant,
    DownPayment,
    RetirementCosts,
    SubsequentRevenue,
    Adjustment,
    Settlement,
    Legacy,
    Depreciation,
    Lease,
    /// Receiving side of a construction-in-progress settlement.
    SettlementIn,
}

/// History-sheet column a transaction type reports in (AST-017, AST-111).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Column {
    /// Opening values (legacy data transfer).
    Opening,
    #[default]
    Acquisition,
    Retirement,
    TransferIn,
    TransferOut,
    PostCapitalisation,
    Depreciation,
    Transfer,
    Statistical,
    GainLoss,
    WriteUp,
    Revaluation,
    DownPayment,
    Grant,
}

/// Which acquisitions a type is for (AST-030, 052, 064).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum YearRule {
    #[default]
    Any,
    CurrentYear,
    PriorYear,
}

/// Proportional value rule (AST-017): none, entered, calculated, write-up only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Proportional {
    #[default]
    None,
    Entered,
    Calculated,
    WriteUpOnly,
}

/// Which period-control rule of the key applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventKind {
    #[default]
    Acquisition,
    PostCapitalisation,
    Retirement,
    Transfer,
    Intercompany,
    Revaluation,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransactionType {
    pub description: String,
    pub category: Option<Category>,
    #[serde(default)]
    pub column: Column,
    #[serde(default)]
    pub event: EventKind,
    #[serde(default)]
    pub year: YearRule,
    #[serde(default)]
    pub proportional: Proportional,
    /// Restricted to these areas; empty = all areas (AST-018).
    #[serde(default)]
    pub areas: Vec<String>,
    /// Transaction with an affiliated company.
    #[serde(default)]
    pub affiliated: bool,
    #[serde(default)]
    pub reason_required: bool,
    /// Type used for the part that concerns current-year acquisitions (retirement, transfer).
    #[serde(default)]
    pub current_year_type: Option<String>,
    #[serde(default)]
    pub locked: bool,
}

/// Account derivation keys for assets (AST-014).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum AssetKey {
    Cost,
    AccOrdinary,
    AccSpecial,
    AccUnplanned,
    ExpOrdinary,
    ExpSpecial,
    ExpUnplanned,
    WriteUpRevenue,
    Gain,
    Loss,
    RetirementClearing,
    SaleRevenue,
    SaleRevenueAffiliated,
    NbvRetired,
    DownPayment,
    AcquisitionClearing,
    OwnWork,
    BorrowingCost,
    Revaluation,
    RevaluationReserve,
    RetainedEarnings,
    RevaluationLoss,
    Grant,
    GrantDeferred,
    GrantIncome,
    GrIr,
    LeaseLiability,
    LeaseInterest,
    LeaseExpense,
    Intercompany,
    LegacyClearing,
    /// Offset of an area that posts besides the leading area (delta area, periodic posting).
    AreaOffset,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetAccountRule {
    pub account_group: String,
    pub area: String,
    pub key: AssetKey,
    pub account: String,
}
