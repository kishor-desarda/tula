//! Consolidation settings, inputs and results (the consolidation spec).
//!
//! Amounts are debit positive, like the ledger. Inputs given "in group currency" are in the
//! presentation currency of the consolidation (`ConsConfig.currency`); inputs given "in unit
//! currency" are in the unit's functional currency (its company currency).

use super::capital::{CapitalChange, SaleGain};
use super::cashflow::CashFlowClass;
use super::control::{Disposal, DisposalResult, PreviousInterest, TreasuryShares};
use super::deferred::DeferredTax;
use super::movement::TranslationMovement;
use super::pooling::CommonControl;
use super::reversal::InvestmentImpairment;
use super::segment::SegmentRow;
use super::transfer::ShareTransfer;
use crate::model::Date;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- group chart

/// What a group item is (CON-002).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ItemKind {
    Asset,
    Liability,
    Equity,
    Income,
    Expense,
}

impl ItemKind {
    pub fn is_pl(self) -> bool {
        matches!(self, ItemKind::Income | ItemKind::Expense)
    }
}

/// An item of the group chart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub name: String,
    pub kind: ItemKind,
    /// Inter-company item: every reported line on it must carry a trading partner (CON-004).
    #[serde(default)]
    pub partner_required: bool,
    /// Equity item whose movement is other comprehensive income (translation reserve).
    #[serde(default)]
    pub oci: bool,
    /// Other comprehensive income never reclassified to profit or loss (remeasurements of
    /// defined benefit plans, equity instruments at fair value through OCI): on the dilution of
    /// an associate its share given up moves to retained earnings instead (CON-087).
    #[serde(default)]
    pub not_reclassified: bool,
    /// Section of the consolidated cash flow statement (CON-073); none = not classified.
    #[serde(default)]
    pub cash_flow: Option<CashFlowClass>,
}

/// Company accounts `from..=to` (same length, compared as text) belong to `item`; a rule with a
/// company applies to that company only and wins over a rule without one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapRule {
    #[serde(default)]
    pub company: Option<String>,
    pub from: String,
    pub to: String,
    pub item: String,
}

/// Items the consolidation posts to itself (not mapped from company accounts).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecialItems {
    /// Retained earnings: profit and loss of earlier years is reported here (CON-007).
    pub retained_earnings: String,
    /// Foreign currency translation reserve (OCI).
    pub translation_reserve: String,
    /// Non-controlling interest (equity).
    pub nci: String,
    /// Non-controlling interest's share of profit (equity, moves profit from owners to NCI).
    pub nci_profit: String,
    pub goodwill: String,
    /// Capital reserve from a bargain purchase (CON-051).
    pub capital_reserve: String,
    /// Fair-value adjustments at acquisition are credited here (eliminated with the equity).
    pub revaluation_reserve: String,
    /// Elimination differences that are not currency differences (CON-032).
    pub elimination_difference: String,
    /// Unrealised profit: stock and cost of sales (CON-036).
    pub inventory: String,
    pub cost_of_sales: String,
    /// Deferred tax on consolidation entries (CON-039).
    #[serde(default)]
    pub deferred_tax: Option<String>,
    #[serde(default)]
    pub tax_expense: Option<String>,
    /// Goodwill impairment expense (CON-056).
    #[serde(default)]
    pub impairment: Option<String>,
    /// Share of profit of associates and joint ventures (CON-061).
    #[serde(default)]
    pub associates_profit: Option<String>,
    /// Dividend income items of the group (eliminated against equity-method investments).
    #[serde(default)]
    pub dividend_income: Vec<String>,
    /// Consolidated imbalance within tolerance (CON-074).
    #[serde(default)]
    pub imbalance: Option<String>,
    /// Gain or loss on the disposal of a unit (profit and loss) (CON-059).
    #[serde(default)]
    pub disposal_result: Option<String>,
    /// Other comprehensive income reclassified to profit or loss on disposal (CON-018).
    #[serde(default)]
    pub reclassification: Option<String>,
    /// Gain or loss on remeasuring a previously held interest (profit and loss) (CON-060).
    #[serde(default)]
    pub remeasurement: Option<String>,
}

// ---------------------------------------------------------------- units

/// How a unit enters the consolidated statements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Method {
    /// The parent.
    Parent,
    /// Subsidiary: line by line, non-controlling interest (Ind AS 110).
    #[default]
    Full,
    /// Joint operation: the group's share of each line (Ind AS 111.20).
    Proportional,
    /// Associate or joint venture: one line investment (Ind AS 28).
    Equity,
    /// Kept out of the consolidation.
    NotConsolidated,
}

impl Method {
    /// The unit's own values are part of the consolidated statements.
    pub fn line_by_line(self) -> bool {
        matches!(self, Method::Parent | Method::Full | Method::Proportional)
    }
}

/// Where translated values come from (CON-010, CON-020).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Translation {
    /// Company-currency balances at closing / average / historical rates (Ind AS 21.39).
    #[default]
    Rates,
    /// The group-currency amounts the ledger kept on every line (transaction rates).
    GroupLedger,
}

/// Rates of a currency into the presentation currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyRates {
    pub closing: Decimal,
    pub average: Decimal,
}

/// Average rate of one month of a currency into the presentation currency (decision C-D2).
/// When a currency has period rates, income and expenses of the current fiscal year are
/// translated month by month at the rate of the month they were posted in (periodic
/// translation, standard practice); a month without a rate takes the yearly average.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodRate {
    pub currency: String,
    pub year: i32,
    /// Calendar month 1-12.
    pub month: u32,
    pub average: Decimal,
}

/// Non-controlling interest at acquisition (Ind AS 103.19).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum NciMeasure {
    /// Proportionate share of the identifiable net assets.
    #[default]
    Proportionate,
    /// Fair value (group currency).
    FairValue(Decimal),
}

/// Fair-value adjustment of an asset at acquisition (CON-052).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FairValue {
    pub item: String,
    /// Unit currency.
    pub amount: Decimal,
    /// Remaining useful life in months; none = not depreciated (land).
    #[serde(default)]
    pub life_months: Option<u32>,
    #[serde(default)]
    pub depreciation_item: Option<String>,
}

/// Change of the direct share without change of control (CON-057, CON-058). Without a date
/// it takes effect at the start of the fiscal year of the key date; with a date inside the
/// year, the unit's reported profit before that date is attributed at the share before the
/// change (Ind AS 110.23, B94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StakeChange {
    /// Direct share after the change (%).
    pub share: Decimal,
    /// Change of the holder's investment item (group currency): + bought, - carrying amount sold.
    pub consideration: Decimal,
    /// Net assets of the unit at the change (group currency), for information: the run moves
    /// the NCI of the first consolidation pro rata and measures the post-acquisition equity at
    /// the new share itself (Ind AS 110 B96).
    #[serde(default)]
    pub net_assets: Decimal,
    /// Date of the change; none = the start of the fiscal year of the key date.
    #[serde(default)]
    pub date: Option<Date>,
    /// The holder's own gain on a sale, moved from profit or loss to equity (CON-058).
    #[serde(default)]
    pub gain: Option<SaleGain>,
    /// Group unit that bought or sold (its investment item changes); none = the unit's holder.
    /// After a partial transfer (CON-086) the seller of the transfer may be named: the change of
    /// the direct share is then its share.
    #[serde(default)]
    pub holder: Option<String>,
}

/// Acquisition data of a unit (CON-050).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acquisition {
    pub date: Date,
    /// Group currency (the holder's investment item).
    pub consideration: Decimal,
    /// Item of the holder that carries the investment.
    pub investment_item: String,
    /// Rate unit currency -> group currency at acquisition (1 for a unit in group currency).
    #[serde(default = "one")]
    pub rate: Decimal,
    /// Equity of the unit at acquisition per item (unit currency, credit negative).
    pub equity: BTreeMap<String, Decimal>,
    #[serde(default)]
    pub fair_value: Vec<FairValue>,
    #[serde(default)]
    pub nci: NciMeasure,
    #[serde(default)]
    pub changes: Vec<StakeChange>,
    /// Interest held before control was obtained (step acquisition, CON-060).
    #[serde(default)]
    pub previous: Option<PreviousInterest>,
    /// Capital increases and reductions after the acquisition (CON-080).
    #[serde(default)]
    pub capital: Vec<CapitalChange>,
    /// The holding was transferred from another group unit to the holder (CON-081).
    #[serde(default)]
    pub transfer: Option<ShareTransfer>,
    /// Combination under common control: pooling of interests at carrying amounts (CON-082).
    #[serde(default)]
    pub common_control: Option<CommonControl>,
}

fn one() -> Decimal {
    Decimal::ONE
}

fn hundred() -> Decimal {
    Decimal::ONE_HUNDRED
}

/// A consolidation unit (CON-001).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unit {
    pub company: String,
    #[serde(default)]
    pub method: Method,
    /// Direct share held by `held_by` (or the parent) at acquisition, in %.
    #[serde(default = "hundred")]
    pub share: Decimal,
    /// Holding unit for an indirect holding (CON-063); none = the parent.
    #[serde(default)]
    pub held_by: Option<String>,
    /// Trading partner id of the unit on other companies' lines (default the company).
    #[serde(default)]
    pub trading_partner: Option<String>,
    #[serde(default)]
    pub translation: Translation,
    /// Reporting date of the unit when it differs from the group's (CON-006).
    #[serde(default)]
    pub key_date: Option<Date>,
    /// Historical rate per equity item (unit currency -> group currency).
    #[serde(default)]
    pub historical: BTreeMap<String, Decimal>,
    /// Translated opening amount per equity item (group currency, debit positive), e.g. retained earnings at
    /// the translated amounts of earlier years (CON-014); from `ConsResult::carry_forward`.
    #[serde(default)]
    pub opening: BTreeMap<String, Decimal>,
    /// Income tax rate (%) for deferred tax on eliminations where the unit is the buyer.
    #[serde(default)]
    pub tax_rate: Option<Decimal>,
    #[serde(default)]
    pub acquisition: Option<Acquisition>,
    /// Disposal of the unit with loss of control (CON-018, CON-059).
    #[serde(default)]
    pub disposal: Option<Disposal>,
    /// Hyperinflationary functional currency: restated by the price index first (CON-019).
    #[serde(default)]
    pub hyperinflation: Option<super::hyper::Hyperinflation>,
}

// ---------------------------------------------------------------- eliminations

/// Which unit carries an elimination difference (CON-032).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DifferenceSide {
    /// The unit of the left items (receivable, revenue).
    #[default]
    Left,
    /// The unit with the lower absolute value.
    Lower,
    /// The unit with the higher absolute value.
    Higher,
}

/// Two-sided elimination by item sets (CON-031, CON-033, CON-034, CON-035, CON-041): the left
/// items of one unit carrying the other unit as trading partner against the right items of
/// the other unit carrying the first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EliminationSet {
    pub id: String,
    pub left: Vec<String>,
    pub right: Vec<String>,
    /// Item for the part of a difference that is not explained by exchange rates (default
    /// `SpecialItems.elimination_difference`).
    #[serde(default)]
    pub difference: Option<String>,
    /// Item for the currency part of a difference (both sides agree in transaction
    /// currency); default the translation reserve.
    #[serde(default)]
    pub currency_difference: Option<String>,
    #[serde(default)]
    pub side: DifferenceSide,
}

/// How the seller's margin is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Margin {
    /// % of the transfer price.
    OnPrice(Decimal),
    /// % mark-up on the seller's cost.
    OnCost(Decimal),
}

/// Goods of `seller` in `buyer`'s stock (group currency, at transfer price) (CON-036/037).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryProfit {
    pub seller: String,
    pub buyer: String,
    pub closing: Decimal,
    #[serde(default)]
    pub opening: Decimal,
    pub margin: Margin,
    /// Margin of the opening stock (default the closing margin).
    #[serde(default)]
    pub opening_margin: Option<Margin>,
}

/// Asset sold by `seller` to `buyer` at a gain (group currency) (CON-038).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetProfit {
    pub seller: String,
    pub buyer: String,
    pub date: Date,
    pub gain: Decimal,
    pub life_months: u32,
    pub asset_item: String,
    pub gain_item: String,
    pub depreciation_item: String,
}

/// Goodwill impairment (group currency) (CON-056).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Impairment {
    pub unit: String,
    /// Recognised this year.
    pub current: Decimal,
    /// Recognised in earlier years.
    #[serde(default)]
    pub prior: Decimal,
}

/// Level of a value or entry (CON-008, CON-070 columns).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Level {
    /// Reported data, translated.
    Reported,
    /// Adjustments to reported data (CON-005, CON-006).
    Adjustment,
    /// Standardising entries: uniform accounting policies (CON-005).
    Standardising,
    /// Translation differences (CON-015).
    Translation,
    /// Fair-value adjustments at acquisition and their depreciation (CON-052).
    FairValue,
    /// Two-sided inter-company eliminations (CON-031..035, 041).
    Elimination,
    /// Unrealised profit (CON-036..040, 062).
    Unrealised,
    /// Investment against equity, goodwill, stake changes, impairment (CON-050..058).
    Investment,
    /// Non-controlling interest in post-acquisition equity and profit (CON-054).
    Nci,
    /// Equity method (CON-061).
    EquityMethod,
    /// Manual consolidation entries and the imbalance within tolerance (CON-074).
    Consolidation,
    /// Treasury shares (CON-065).
    TreasuryShares,
    /// Deconsolidation of disposed units (CON-018, CON-059).
    Divestiture,
}

impl Level {
    /// Levels that belong to the unit's own data (they enter the statements only for units
    /// consolidated line by line, and are the base of NCI and of the equity method).
    pub fn unit_level(self) -> bool {
        matches!(self, Level::Reported | Level::Adjustment | Level::Standardising | Level::Translation | Level::FairValue)
    }

    /// Levels in the base of the non-controlling interest and of the equity method.
    pub fn in_basis(self) -> bool {
        self.unit_level() || self == Level::Unrealised
    }
}

/// One line of a consolidation entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryLine {
    /// The unit the line is attributed to.
    pub unit: String,
    pub item: String,
    #[serde(default)]
    pub partner: Option<String>,
    pub amount: Decimal,
}

/// A manual entry (group currency, must balance) (CON-005).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualEntry {
    pub level: Level,
    pub text: String,
    pub lines: Vec<EntryLine>,
}

/// Values carried from the previous year's result (CON-076).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    /// Consolidated equity at the end of the previous year per presentation row (credit
    /// positive): equity items, retained earnings including the profit of the year, NCI.
    pub equity: BTreeMap<String, Decimal>,
    /// NCI share in OCI items at the end of the previous year (credit positive).
    pub nci_oci: Decimal,
    /// Translated opening equity per unit and item (for `Unit.opening`).
    pub units: BTreeMap<String, BTreeMap<String, Decimal>>,
}

/// Consolidation settings and the inputs of one run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsConfig {
    /// Presentation (group) currency.
    pub currency: String,
    #[serde(default = "two")]
    pub decimals: u32,
    pub items: BTreeMap<String, Item>,
    pub mapping: Vec<MapRule>,
    pub special: SpecialItems,
    pub units: Vec<Unit>,
    /// Rates per unit currency into the presentation currency.
    #[serde(default)]
    pub rates: BTreeMap<String, CurrencyRates>,
    /// Monthly average rates for periodic translation of income and expenses (C-D2); none =
    /// the yearly average of `rates` on the year-to-date values, as before.
    #[serde(default)]
    pub period_rates: Vec<PeriodRate>,
    #[serde(default)]
    pub eliminations: Vec<EliminationSet>,
    #[serde(default)]
    pub inventory: Vec<InventoryProfit>,
    #[serde(default)]
    pub assets: Vec<AssetProfit>,
    #[serde(default)]
    pub impairments: Vec<Impairment>,
    /// Hedges of net investments in foreign units (TRY-059).
    #[serde(default)]
    pub net_investment_hedges: Vec<super::net_investment::NetInvestmentHedge>,
    #[serde(default)]
    pub entries: Vec<ManualEntry>,
    /// Largest consolidated imbalance posted to the imbalance item (CON-074).
    #[serde(default)]
    pub tolerance: Decimal,
    #[serde(default)]
    pub opening: Option<Opening>,
    /// Closing rate of the previous key date per currency, for the movement-wise translation
    /// (CON-017); default the current closing rate.
    #[serde(default)]
    pub opening_rates: BTreeMap<String, Decimal>,
    /// Shares of the parent held by units of the group (CON-065).
    #[serde(default)]
    pub treasury: Vec<TreasuryShares>,
    /// Operating segment per unit (CON-079); units without one are "unallocated".
    #[serde(default)]
    pub segments: BTreeMap<String, String>,
    /// Impairments of investments taken back, and of equity-accounted investments (CON-083).
    #[serde(default)]
    pub investment_impairments: Vec<InvestmentImpairment>,
    /// Deferred tax on fair-value adjustments and eliminations (CON-084); none = as before.
    #[serde(default)]
    pub deferred_tax: Option<DeferredTax>,
}

fn two() -> u32 {
    2
}

// ---------------------------------------------------------------- results

/// Why a run stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsError {
    /// Validation problems: nothing is consolidated (CON-004).
    Problems(Vec<String>),
}

impl std::fmt::Display for ConsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConsError::Problems(p) => write!(f, "consolidation refused: {}", p.join("; ")),
        }
    }
}

/// A consolidation entry (CON-008): kept in the result, never in a company ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsEntry {
    /// `CE` + 6 digits, in the order of the run.
    pub number: String,
    pub level: Level,
    pub text: String,
    pub lines: Vec<EntryLine>,
}

/// A step of the run, in order (CON-077).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Collect,
    Validate,
    Translate,
    ManualEntries,
    /// Hedges of net investments in foreign units (TRY-059); only when some are given.
    NetInvestmentHedges,
    FairValues,
    Eliminations,
    UnrealisedProfit,
    Investments,
    NonControllingInterest,
    EquityMethod,
    Checks,
    /// Treasury shares held by units (CON-065).
    TreasuryShares,
    /// Deconsolidation of units disposed of (CON-018, CON-059).
    Divestitures,
}

/// One row of the consolidated statements (CON-070).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementRow {
    pub item: String,
    pub kind: ItemKind,
    pub levels: BTreeMap<Level, Decimal>,
    pub total: Decimal,
}

/// Statement of changes in equity, one row (credit positive) (CON-072).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquityChange {
    /// Equity item, or the NCI item.
    pub item: String,
    pub opening: Decimal,
    pub profit: Decimal,
    pub oci: Decimal,
    /// Other movements (transactions with owners, ...).
    pub other: Decimal,
    pub closing: Decimal,
}

/// Kind of entity for the additional information (CON-078).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    Parent,
    IndianSubsidiary,
    ForeignSubsidiary,
    JointOperation,
    Associate,
    NonControllingInterest,
}

/// Share of an entity in consolidated net assets and profit (CON-078).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityShare {
    pub unit: String,
    pub kind: EntityKind,
    pub net_assets: Decimal,
    pub net_assets_pct: Decimal,
    pub profit: Decimal,
    pub profit_pct: Decimal,
}

/// Residual of an eliminated pair after all entries (CON-075).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Residual {
    pub set: String,
    pub left_unit: String,
    pub right_unit: String,
    pub amount: Decimal,
}

/// Key of a value: level, unit, item, trading partner.
pub type ValueKey = (Level, String, String, Option<String>);

/// The result of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsResult {
    pub currency: String,
    pub key_date: Date,
    pub steps: Vec<Step>,
    pub values: BTreeMap<ValueKey, Decimal>,
    pub entries: Vec<ConsEntry>,
    pub statement: Vec<StatementRow>,
    /// Profit for the year, and its attribution (CON-071).
    pub profit: Decimal,
    pub profit_owners: Decimal,
    pub profit_nci: Decimal,
    /// Other comprehensive income of the year (credit positive) and its attribution.
    pub oci: Decimal,
    pub oci_owners: Decimal,
    pub oci_nci: Decimal,
    pub equity_changes: Vec<EquityChange>,
    pub entities: Vec<EntityShare>,
    /// Imbalance before the check (CON-074).
    pub imbalance: Decimal,
    pub residuals: Vec<Residual>,
    pub warnings: Vec<String>,
    /// Inter-company reconciliation by pair (CON-030), when run on a group.
    pub reconciliation: Vec<crate::group::report::PairReconciliation>,
    /// Units consolidated line by line.
    pub(crate) included: Vec<String>,
    /// NCI share in OCI items at the key date (credit positive).
    pub(crate) nci_oci_closing: Decimal,
    /// Translated equity per unit (for the carry forward).
    pub(crate) unit_equity: BTreeMap<String, BTreeMap<String, Decimal>>,
    /// Movement-wise translation per foreign unit and item (CON-017).
    pub movements: Vec<TranslationMovement>,
    /// Units deconsolidated in the run (CON-018, CON-059).
    pub disposals: Vec<DisposalResult>,
    /// Segment information by unit (CON-079).
    pub segments: Vec<SegmentRow>,
}
