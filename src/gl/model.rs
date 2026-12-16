//! General-ledger extension data: requests, settings and document records for accruals,
//! reversal, recurring entries and templates, parked documents, document change, currencies,
//! G/L clearing, statements, regrouping, controls and fiscal-year variants
//! (the general-ledger spec, packages 1-7 and 11).

use crate::model::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

fn is_false(b: &bool) -> bool {
    !*b
}

// ---------------------------------------------------------------- line and account data

/// Business meaning of a line beyond its side: what a line key says (GL-004). Stored on
/// the line, mirrored by reversal, used by field status and reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LineCategory {
    Invoice,
    CreditMemo,
    Payment,
    PaymentDifference,
    /// Exchange difference: in a document with lines of several currencies it takes the
    /// group-currency remainder.
    ExchangeDifference,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Side {
    Debit,
    Credit,
}

/// Where an empty assignment is filled from (GL-037).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    PostingDate,
    DocumentDate,
    DocumentNumber,
    Reference,
    HeaderText,
    CostCenter,
    Partner,
}

// ---------------------------------------------------------------- requests

/// G/L entry with the data a plain journal lacks: document date, planned reversal (accrual),
/// and the recurring template it comes from. Lines may carry typed company/group amounts,
/// their own currency (currency exchange) and a category.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub journal: Journal,
    /// The partner's document date; default the posting date (GL-011).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_date: Option<Date>,
    /// Planned reversal date (accrual / deferral, GL-073).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_on: Option<Date>,
    /// Reason for the planned reversal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_reason: Option<String>,
    /// The recurring template and the scheduled date this entry posts (set by the recurring
    /// run; the engine refuses a second posting of the same date).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<TemplateRun>,
}

impl Entry {
    pub fn new(journal: Journal) -> Self {
        Self { journal, document_date: None, reverse_on: None, reverse_reason: None, template: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TemplateRun {
    pub id: String,
    pub date: Date,
}

/// Reversal with a target period (special periods 13-16, GL-060).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReverseInto {
    pub reversal: Reversal,
    pub period: u32,
}

/// Reset the clearing made by a document. Without `reverse_reason` the items open again and
/// the clearing document stays (its own partner line becomes an open item, e.g. a payment
/// on account); with a reason the clearing document is reversed too (GL-070, GL-071).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetClearing {
    pub date: Date,
    pub document: String,
    #[serde(default)]
    pub reverse_reason: Option<String>,
}

/// Park (or change) a document: stored, no number, no balance effect (GL-039, GL-040).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Park {
    pub date: Date,
    pub id: String,
    pub entry: Entry,
    /// Marked complete (ready for release or posting, GL-043).
    #[serde(default)]
    pub complete: bool,
}

/// Complete, release or delete a parked document; `reason` for deletion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkAction {
    pub date: Date,
    pub id: String,
    #[serde(default)]
    pub reason: Option<String>,
}

/// Post a parked document; the posting date may be updated (GL-041).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostParked {
    pub id: String,
    #[serde(default)]
    pub date: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub first: Date,
    #[serde(default)]
    pub last: Option<Date>,
    /// Every N months (default 1) ...
    #[serde(default)]
    pub every_months: u32,
    /// ... on this day (clamped to the month end); default the day of `first`.
    #[serde(default)]
    pub day: Option<u32>,
    /// Or explicit run dates (run calendar).
    #[serde(default)]
    pub calendar: Vec<Date>,
    /// At most this many runs.
    #[serde(default)]
    pub runs: Option<u32>,
    /// Keep the template's typed company-currency amounts instead of translating at the run
    /// date (GL-047).
    #[serde(default)]
    pub keep_local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TemplateKind {
    /// Sample document: a reference for entry, never posts (GL-044).
    Sample,
    /// Recurring entry (GL-045).
    Recurring(Schedule),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Template {
    pub kind: TemplateKind,
    pub entry: Entry,
}

/// Save (create or change) a template (GL-044, GL-045, GL-048).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveTemplate {
    pub date: Date,
    pub id: String,
    pub template: Template,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ChangeField {
    HeaderText,
    Reference,
    LineText,
    Assignment,
}

/// One field change of a posted document; `line` none = header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChange {
    pub document: String,
    #[serde(default)]
    pub line: Option<u32>,
    pub field: ChangeField,
    pub value: Option<String>,
}

/// Change descriptive fields of posted documents; several (mass change) all or nothing
/// (GL-079 - GL-082).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChanges {
    pub date: Date,
    pub changes: Vec<FieldChange>,
}

/// Clear G/L open items of any currency in company currency (GL-137) or on an account
/// managed in company currency only (GL-038), optionally with a bank line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlClear {
    pub date: Date,
    pub doc_type: String,
    pub account: String,
    pub items: Vec<ItemRef>,
    /// Bank account and the company-currency amount that moved (positive).
    #[serde(default)]
    pub bank: Option<(String, Decimal)>,
    #[serde(default)]
    pub user_group: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub text: String,
}

/// Translate balances into the group currency at the key-date rate (GL-100).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Translation {
    pub key_date: Date,
    #[serde(default)]
    pub reversal_date: Option<Date>,
    /// Accounts to translate; empty = every balance-sheet account with a closing-rate class.
    #[serde(default)]
    pub accounts: Vec<String>,
}

/// Regroup receivables and payables for the balance sheet at a key date (GL-152 - GL-154).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Regroup {
    pub key_date: Date,
    /// Default: the day after the key date.
    #[serde(default)]
    pub reversal_date: Option<Date>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GlRequest {
    Entry(Entry),
    ReverseInto(ReverseInto),
    ResetClearing(ResetClearing),
    Park(Park),
    ChangeParked(Park),
    CompleteParked(ParkAction),
    ReleaseParked(ParkAction),
    PostParked(PostParked),
    DeleteParked(ParkAction),
    SaveTemplate(SaveTemplate),
    DeleteTemplate(ParkAction),
    ChangeFields(FieldChanges),
    Clear(GlClear),
    Translation(Translation),
    Regroup(Regroup),
    /// A journal with material lines (GL-007).
    MaterialEntry(super::material_entry::MaterialEntry),
    /// Inflation adjustment of account balances by price index (GL-170).
    Inflation(super::inflation::InflationRun),
    /// A journal with fixed-asset lines (GL-006).
    AssetEntry(super::asset_entry::AssetEntry),
}

impl GlRequest {
    /// Transaction name seen by validation rules.
    pub fn transaction(&self) -> &'static str {
        match self {
            GlRequest::Entry(_) | GlRequest::PostParked(_) | GlRequest::MaterialEntry(_) => "Journal",
            GlRequest::ReverseInto(_) => "Reversal",
            GlRequest::ResetClearing(_) => "ResetClearing",
            GlRequest::Park(_)
            | GlRequest::ChangeParked(_)
            | GlRequest::CompleteParked(_)
            | GlRequest::ReleaseParked(_)
            | GlRequest::DeleteParked(_) => "Park",
            GlRequest::SaveTemplate(_) | GlRequest::DeleteTemplate(_) => "Template",
            GlRequest::ChangeFields(_) => "ChangeFields",
            GlRequest::Clear(_) => "Clearing",
            GlRequest::Translation(_) => "Translation",
            GlRequest::Regroup(_) => "Regroup",
            GlRequest::Inflation(_) => "Inflation",
            GlRequest::AssetEntry(_) => "Journal",
        }
    }
}

// ---------------------------------------------------------------- document records

/// What a value-less record did (stored on its document, hashed with it).
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GlEvent {
    Park { id: String, entry: Entry, complete: bool },
    ParkChange { id: String, old: Entry, new: Entry, complete: bool },
    ParkComplete { id: String },
    ParkRelease { id: String },
    ParkDelete { id: String, reason: String },
    TemplateSave { id: String, template: Template },
    TemplateDelete { id: String },
    FieldChanges(Vec<FieldChangeRecord>),
    ResetClearing { document: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldChangeRecord {
    pub document: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub field: ChangeField,
    pub old: Option<String>,
    pub new: Option<String>,
}

/// General-ledger data of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocExt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_date: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_at: Option<String>,
    /// Reason of the planned reversal (accruals).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reverse_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<TemplateRun>,
    /// Parked document this document posted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked: Option<String>,
    /// Whether the approval rules in force when the parked document was posted required a
    /// release (issue 207). None on documents posted before it was recorded: the audit then
    /// judges by the rules it is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_required: Option<bool>,
    /// Hash of the previous document (hash chain, GL-188).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<GlEvent>,
}

impl DocExt {
    pub fn is_empty(&self) -> bool {
        *self == DocExt::default()
    }
}

// ---------------------------------------------------------------- settings

/// Account assignment model: an entered total split by ratio (GL-049).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignmentModel {
    pub description: String,
    pub lines: Vec<ModelLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelLine {
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Equivalence number (share of the total).
    pub ratio: Decimal,
}

/// Parked documents of these types at or above `min_amount` (company currency, total
/// debits) need release by another user of `approver_group` (GL-043).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRule {
    #[serde(default)]
    pub doc_types: Vec<String>,
    pub min_amount: Decimal,
    pub approver_group: String,
}

/// A field that may change after posting, per account kind (none = header / any kind), and
/// when it stays frozen (GL-080).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRule {
    pub field: ChangeField,
    #[serde(default)]
    pub kind: Option<AccountKind>,
    #[serde(default)]
    pub not_if_cleared: bool,
    #[serde(default)]
    pub not_if_period_closed: bool,
}

/// Which date's rate translates into a currency (GL-089).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateBasis {
    /// The translation date (default: the posting date).
    #[default]
    TranslationDate,
    PostingDate,
    DocumentDate,
}

/// A rate type computed from another plus a spread (bank buying = average - spread, selling
/// = average + spread; GL-095). The spread is in units of the quoted rate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateSpread {
    pub base_type: String,
    pub spread: Decimal,
}

/// Use another rate type for one currency pair from a date (GL-096).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlternativeRateType {
    pub rate_type: String,
    pub from: String,
    pub to: String,
    pub valid_from: Date,
    pub use_type: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GainLoss {
    pub gain: String,
    pub loss: String,
}

/// How a balance is translated into the group currency (GL-100).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RateClass {
    /// Closing rate at the key date.
    #[default]
    Closing,
    /// Historical rate: equity, fixed assets at cost; never re-translated.
    Historical,
    /// Average rate (P&L): translated at posting, not re-translated.
    Average,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationSettings {
    pub doc_type: String,
    pub gain: String,
    pub loss: String,
    /// Class per account; balance-sheet accounts default to closing rate, P&L to average.
    #[serde(default)]
    pub classes: BTreeMap<String, RateClass>,
}

/// Financial statement structure (GL-174).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementVersion {
    pub nodes: Vec<StatementNode>,
    pub assignments: Vec<StatementAssignment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementNode {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub parent: Option<String>,
}

/// Accounts in a range go to `debit_node` when their balance is a debit, else to
/// `credit_node` (default the same node). `by_partner`: the sign is taken per partner
/// (a customer with a credit balance is a liability).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementAssignment {
    pub from_account: String,
    pub to_account: String,
    pub debit_node: String,
    #[serde(default)]
    pub credit_node: Option<String>,
    #[serde(default)]
    pub by_partner: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CashFlowSection {
    Operating,
    Investing,
    Financing,
    /// P&L accounts: non-cash expense or income added back; balance-sheet accounts: their
    /// movement is the other side of such items and is left out.
    NonCash,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashFlowRule {
    pub from_account: String,
    pub to_account: String,
    pub section: CashFlowSection,
    pub text: String,
}

/// Indirect cash-flow statement (GL-175).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashFlowSettings {
    pub cash_accounts: Vec<String>,
    pub rules: Vec<CashFlowRule>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegroupScope {
    /// Partners whose balance is a credit (customers with advances).
    CreditBalances,
    /// Partners whose balance is a debit (vendors we paid in advance).
    DebitBalances,
    /// Items whose net due date is more than `months` after the key date (non-current).
    DueAfterMonths(u32),
    /// Partners that are affiliated companies (trading partner known).
    Affiliated,
}

/// Move `scope` of a reconciliation account to `target`, against `adjustment` (a contra
/// account next to the reconciliation account).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegroupRule {
    pub account: String,
    pub scope: RegroupScope,
    pub adjustment: String,
    pub target: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegroupSettings {
    pub doc_type: String,
    pub rules: Vec<RegroupRule>,
}

/// Field status by side, category and account kind (the posting-key side of field status,
/// GL-033); combined with the account's and the line role's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyFieldStatus {
    #[serde(default)]
    pub side: Option<Side>,
    #[serde(default)]
    pub category: Option<LineCategory>,
    #[serde(default)]
    pub kind: Option<AccountKind>,
    pub fields: BTreeMap<LineField, FieldStatus>,
}

/// One fiscal year of a variant: its label, first day and the last day of each period
/// (GL-109 shortened years, GL-110 week-based periods).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiscalYearDef {
    pub label: i32,
    pub start: Date,
    pub period_ends: Vec<Date>,
}

/// Fiscal-year variant. Dates outside the listed years follow the monthly rule from
/// `fiscal_year_start_month`; `label_end` names those years after their end year (GL-111).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FiscalVariant {
    #[serde(default)]
    pub label_end: bool,
    #[serde(default)]
    pub years: Vec<FiscalYearDef>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlSettings {
    /// Irrevocably fixed conversion rates of legacy currencies to the euro (units of the
    /// legacy currency per euro, GL-094). Translations between these currencies and the euro
    /// use them, legacy to legacy through the euro rounded to 3 decimals; none = rate table.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fixed_euro_rates: BTreeMap<String, Decimal>,
    /// Value foreign-currency GR/IR per order against the adjustment account of its valuation
    /// rule (GL-148); off = GR/IR is valued as a balance, as before.
    #[serde(default, skip_serializing_if = "is_false")]
    pub grir_fx_valuation: bool,
    /// Inflation adjustment by price index (GL-170); none = off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inflation: Option<super::inflation::InflationSettings>,
    /// A reversal may itself be reversed (with a warning); default refused (GL-063).
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_reversal_of_reversal: bool,
    #[serde(default)]
    pub assignment_models: BTreeMap<String, AssignmentModel>,
    #[serde(default)]
    pub approval_rules: Vec<ApprovalRule>,
    #[serde(default)]
    pub change_rules: Vec<ChangeRule>,
    /// Date basis of the group-currency translation (GL-089).
    #[serde(default)]
    pub group_date_basis: DateBasis,
    /// Rate types whose rates are fixed (pegs): rows may not change once used (GL-093).
    #[serde(default)]
    pub fixed_rate_types: BTreeSet<String>,
    #[serde(default)]
    pub rate_spreads: BTreeMap<String, RateSpread>,
    #[serde(default)]
    pub alternative_rate_types: Vec<AlternativeRateType>,
    /// Clearing foreign-currency items in company currency values them at their booked
    /// company-currency amounts: no exchange difference (GL-098).
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_exchange_difference_local_clearing: bool,
    /// Group-currency remainder of a clearing on its own accounts (GL-098).
    #[serde(default)]
    pub translation_difference: Option<GainLoss>,
    /// Realised exchange accounts per cleared account and currency (GL-191).
    #[serde(default)]
    pub realised_fx_accounts: Vec<FxAccountRule>,
    /// G/L tolerance profiles (loss = debit difference, gain = credit difference; GL-135).
    #[serde(default)]
    pub gl_tolerances: BTreeMap<String, ToleranceGroup>,
    #[serde(default)]
    pub translation: Option<TranslationSettings>,
    #[serde(default)]
    pub statement_versions: BTreeMap<String, StatementVersion>,
    #[serde(default)]
    pub cash_flow: Option<CashFlowSettings>,
    #[serde(default)]
    pub regroup: Option<RegroupSettings>,
    /// Partner -> affiliated company (trading partner, GL-154).
    #[serde(default)]
    pub trading_partners: BTreeMap<String, String>,
    #[serde(default)]
    pub key_field_status: Vec<KeyFieldStatus>,
    /// Each document carries the hash of the one before (GL-188).
    #[serde(default, skip_serializing_if = "is_false")]
    pub hash_chain: bool,
    #[serde(default)]
    pub fiscal_variant: Option<FiscalVariant>,
    /// Message when a planned reversal date falls in the posting's own period (GL-073):
    /// none = warning (default), `Error` refuses, `Info` stays silent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_reversal_same_period: Option<crate::rules::Severity>,
    /// Further company currencies beside the group currency (GL-090): at most two; none = off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_currencies: Vec<super::extra_currency::ExtraCurrency>,
    /// Average daily balances: characteristics, day basis, calendar, accounts (GL-210 -
    /// GL-213); none = per account and currency on calendar days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub average_balances: Option<super::avg_balance::AvgBalanceSettings>,
}
