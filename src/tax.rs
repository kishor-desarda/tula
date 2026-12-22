//! Tax: tax codes, tax calculation, tax items, plausibility checks and taxed postings.
//!
//! # How other modules use it (API)
//!
//! * **Pure calculation**: [`compute`] returns the tax of every component of a code on a
//!   base (signed: the tax follows the sign of the base, a liability component of a reverse
//!   charge code is opposite). [`extract`] does the same from a gross amount (base + taxes =
//!   gross exactly; the rounding remainder stays on the base). [`tax_account`] gives the
//!   account of a tax account key (account derivation key `AutoKey::Tax`, modifier
//!   `"<key>/<code>"` first, then `"<key>"`).
//! * **Taxed lines in a draft**: [`apply_to_lines`] takes the lines a request builder made,
//!   with a tax code per taxed line (`Line::tax_code`), and returns the tax lines, the tax
//!   items and the changes to the taxed lines (non-deductible tax spread onto cost). Sales
//!   billing, the materials invoice and down payments call it so all tax follows one rule set.
//! * **Requests**: a journal whose lines carry [`LineTax`] (or touch accounts with a tax
//!   category) is posted by [`journal`] automatically; [`TaxRequest`] covers the rest
//!   (taxed order invoice and credit, payment with withholding and charges, return,
//!   settlement, statutory events, runs).
//! * Every taxed document stores [`TaxItem`]s (base and tax in three currencies, code, key,
//!   rate, tax date, registration) - the return is read from them, never from balances -
//!   and `check::audit` proves that each tax account equals the sum of its tax items.
//!
//! Owner decisions (the tax spec, "Build decisions"): tax rounded per line by
//! default (e-invoice shows tax per item); cash discount on the gross amount without tax
//! adjustment unless configured; one company may hold several GSTINs (business places);
//! non-deductible tax is spread onto the cost or stock line; tax translated at the document
//! rate unless a tax rate (e.g. customs notified rate) is typed or configured.

use crate::engine::{
    account, check_scale, decimals, div, engine_message, factor, minor, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft,
};
use crate::model::*;
use crate::state::State;
use crate::tax_jurisdiction::{ExternalRelevance, Jurisdiction};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type R<T> = Result<T, Rejection>;

pub(crate) fn refuse<T>(r: TaxRefusal) -> R<T> {
    Err(Rejection::Tax(r))
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------- configuration

/// Input (purchases) or output (sales) tax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TaxKind {
    #[default]
    Input,
    Output,
}

/// What the return sees: taxable, exempt, nil-rated, outside GST, zero-rated (export / SEZ).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Supply {
    #[default]
    Taxable,
    Exempt,
    NilRated,
    NonGst,
    ZeroRated,
}

/// Calculation type of a component (TAX-003).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Calc {
    /// Percentage of the base.
    #[default]
    Percent,
    /// Percentage contained in the line amount (the line is gross for this component).
    Included,
    /// Fixed amount per taxed line (rate = amount).
    Fixed,
    /// Amount per unit of quantity (rate = amount per unit), e.g. compensation cess per tonne.
    PerUnit,
}

/// How a component is posted (TAX-034/035).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxPosting {
    /// Own tax line on the key's account (deductible input tax, output tax, liability).
    #[default]
    Separate,
    /// Non-deductible tax as a separate line on the key's (expense) account.
    NonDeductible,
    /// Non-deductible tax added to the taxed cost / stock lines.
    Distributed,
    /// Statistical: tax item only, no line.
    NoPosting,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxRounding {
    #[default]
    Commercial,
    Up,
    Down,
}

/// Tax rounded per taxed line (e-invoice) or per code and document (TAX-010).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundingLevel {
    #[default]
    Line,
    Document,
}

/// Cash discount on the gross amount or on the amount net of tax (TAX-070/071).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscountBase {
    #[default]
    Gross,
    Net,
}

/// Exchange rate for tax in foreign-currency documents (TAX-111).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxRateRule {
    /// The document's own translation.
    #[default]
    Document,
    /// Rate at the posting date (even when the document translates at another date).
    PostingDate,
    /// Rate at the tax date.
    TaxDate,
    /// A rate must be typed on the document (e.g. customs notified rate).
    Typed,
}

/// Date whose tax percentages apply (TAX-004): kept apart from the tax reporting date.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxRateDate {
    /// The posting date.
    #[default]
    PostingDate,
    /// The document date stated in the tax header (refused when it is missing).
    DocumentDate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxComponent {
    /// Tax account key: account derivation and return grouping (e.g. "OUT-IGST").
    pub key: String,
    /// GST head for set-off ("IGST", "CGST", "SGST", "CESS").
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub calc: Calc,
    /// Rates by valid-from date; the latest on or before the tax date applies (TAX-004).
    pub rates: Vec<(Date, Decimal)>,
    /// Base = the tax of these earlier components (tax on tax); empty = the net amount.
    #[serde(default)]
    pub on_steps: Vec<usize>,
    /// With `on_steps`: the net amount is part of the base too.
    #[serde(default)]
    pub with_net: bool,
    #[serde(default)]
    pub posting: TaxPosting,
    /// Liability side (reverse charge, refund receivable): sign opposite to the base.
    #[serde(default)]
    pub negative: bool,
    #[serde(default)]
    pub rounding: TaxRounding,
    /// Rounding unit (default: the currency's minor unit).
    #[serde(default)]
    pub unit: Option<Decimal>,
    /// Adjusted when cash discount is taken with tax adjustment (TAX-075).
    #[serde(default = "yes")]
    pub discount_relevant: bool,
    /// Input credit only after the supplier's statement shows the invoice (GSTR-2B).
    #[serde(default)]
    pub itc_2b: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxCode {
    pub description: String,
    pub kind: TaxKind,
    /// Tax country of the code; none = the company's.
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub supply: Supply,
    pub components: Vec<TaxComponent>,
    /// Allowed deviation of a manually entered tax (absolute, document currency).
    #[serde(default)]
    pub tolerance_abs: Option<Decimal>,
    /// Allowed deviation of a manually entered tax (% of the calculated tax).
    #[serde(default)]
    pub tolerance_pct: Option<Decimal>,
    /// Tax due on payment: posted to the key's interim account, moved by the transfer run.
    #[serde(default)]
    pub deferred: bool,
    /// GST code: statutory document data is checked.
    #[serde(default)]
    pub gst: bool,
    #[serde(default)]
    pub reverse_charge: bool,
    /// Export / SEZ supply under bond or letter of undertaking: LUT reference required.
    #[serde(default)]
    pub lut_required: bool,
    /// Input credit used for taxable and exempt supplies (apportionment run).
    #[serde(default)]
    pub common_credit: bool,
    #[serde(default)]
    pub valid_from: Option<Date>,
    #[serde(default)]
    pub valid_to: Option<Date>,
}

/// Tax category of a G/L account (TAX-170).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxCategory {
    /// "-": input codes only.
    InputOnly,
    /// "+": output codes only.
    OutputOnly,
    /// "*": any code.
    Any,
    /// Exactly this code.
    Fixed(String),
    /// "<": input tax account (only engine-generated tax lines).
    InputTax,
    /// ">": output tax account (only engine-generated tax lines).
    OutputTax,
}

impl TaxCategory {
    pub fn is_tax_account(&self) -> bool {
        matches!(self, TaxCategory::InputTax | TaxCategory::OutputTax)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountTax {
    pub category: TaxCategory,
    /// Posting without a tax code allowed (TAX-171); the company's non-taxable code applies.
    #[serde(default)]
    pub code_optional: bool,
}

/// A tax registration of a business place (GSTIN per state, ISD).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub gstin: String,
    /// State code (first two digits of the GSTIN).
    pub state: String,
    #[serde(default)]
    pub isd: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PartnerClass {
    #[default]
    Registered,
    Unregistered,
    Composition,
    Sez,
    Overseas,
}

/// Tax master data of a customer or vendor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartnerTax {
    pub gstin: Option<String>,
    pub state: Option<String>,
    /// Country; none = the company's.
    pub country: Option<String>,
    pub class: PartnerClass,
    pub pan: Option<String>,
    pub wht: Vec<crate::withholding::PartnerWht>,
}

/// Supply type for determination (place of supply against the registration's state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SupplyType {
    Intra,
    Inter,
    Export,
    ExportLut,
    Sez,
    SezLut,
    Import,
}

/// Tax code determination rule (TAX-018): first match wins; more specific rules first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Determination {
    pub kind: TaxKind,
    pub supply: SupplyType,
    #[serde(default)]
    pub partner_class: Option<PartnerClass>,
    #[serde(default)]
    pub item_class: Option<String>,
    pub code: String,
}

/// GST document kinds (TAX-180).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GstDocKind {
    TaxInvoice,
    BillOfSupply,
    ExportInvoice,
    CreditNote,
    DebitNote,
    SelfInvoice,
    BillOfEntry,
    IsdInvoice,
    DeliveryChallan,
}

/// Return form box for tax items (TAX-121); first matching rule wins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoxRule {
    pub box_id: String,
    #[serde(default)]
    pub kind: Option<TaxKind>,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub supply: Option<Supply>,
    #[serde(default)]
    pub doc_kind: Option<GstDocKind>,
    #[serde(default)]
    pub reverse_charge: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaxConfig {
    /// Company tax country (e.g. "IN").
    pub country: String,
    pub codes: BTreeMap<String, TaxCode>,
    pub accounts: BTreeMap<String, AccountTax>,
    pub rounding_level: RoundingLevel,
    pub discount_base: DiscountBase,
    /// Split the cash discount into net discount and tax correction (TAX-073; owner D2).
    pub discount_tax_adjustment: bool,
    /// Tax base reduced by the first cash discount at invoice (TAX-072).
    pub tax_base_net_of_discount: bool,
    pub rate_rule: TaxRateRule,
    /// Date whose tax percentages apply (TAX-004; default the posting date).
    pub rate_date: TaxRateDate,
    /// Non-taxable codes for accounts that allow posting without a code (TAX-015).
    pub default_input_code: Option<String>,
    pub default_output_code: Option<String>,
    /// Business place -> registration (GSTIN).
    pub registrations: BTreeMap<String, Registration>,
    pub default_business_place: Option<String>,
    pub partners: BTreeMap<String, PartnerTax>,
    pub determination: Vec<Determination>,
    pub boxes: Vec<BoxRule>,
    /// Tax periods closed up to and including this tax date (TAX-113).
    pub closed_through: Option<Date>,
    /// Difference reason -> tax code: the difference is gross and carries tax (TAX-076).
    pub reason_codes: BTreeMap<String, String>,
    /// HSN / SAC required on every line taxed with a GST code.
    pub hsn_required: bool,
    /// Days after which unpaid input credit is reversed (default 180, TAX-040).
    pub itc_days: Option<i64>,
    /// Refuse the settlement while unpaid invoices older than `itc_days` are not reversed.
    pub enforce_itc_days: bool,
    /// Pre-amendment behaviour, not current law: the whole credit of an invoice with an open
    /// vendor item is reversed after `itc_days` and re-claimed only when fully paid. Default
    /// (off): rule 37 as in force from 1 October 2022 reverses the credit in proportion to the
    /// part of the invoice still unpaid (residual items followed back to the invoice) and
    /// re-claims it in proportion to later payments.
    pub itc_pre_amendment: bool,
    /// Input tax of components marked `itc_2b` waits on an interim account until matched.
    pub enforce_gstr2b: bool,
    /// Set-off by rule 88A: the default plan splits the IGST credit over CGST and SGST so
    /// that their own credit still covers the rest. Off: the fixed order of TAX-123. (A manual
    /// set-off is always checked against rule 88A and section 49(5).)
    pub setoff_rule_88a: bool,
    /// Rounding unit of the cash paid per head in the settlement (e.g. 1 rupee).
    pub settlement_unit: Option<Decimal>,
    /// Job work: days after which goods not returned are a deemed supply (inputs, capital
    /// goods); default 365 and 1095.
    pub job_work_days: Option<(i64, i64)>,
    pub withholding: crate::withholding::WhtConfig,
    /// GR/IR regrouping also shows the input tax expected on goods received not invoiced on
    /// this account (TAX-033); the code is the order line's, else `grir_tax_code`.
    pub grir_expected_tax: Option<String>,
    pub grir_tax_code: Option<String>,
    /// Deferred tax (due on payment): a payment by bill of exchange or by cheque counts only
    /// once the bill item is cleared (honoured, collected, forfaited) or the cheque is cashed
    /// (TAX-103).
    pub deferred_on_encashment: bool,
    /// Tax type of use per code (sales, consumer use, service, lease; TAX-022); default sales.
    pub uses: BTreeMap<String, crate::tax_gaps::TaxUse>,
    /// Indicator per code for supplies to and acquisitions from other single-market member
    /// states (goods, services, triangular; TAX-064), read by the recapitulative statement.
    pub single_market: BTreeMap<String, crate::tax_gaps::MarketIndicator>,
    /// Tax jurisdictions with their own rates per component (TAX-020); none: off.
    pub jurisdictions: BTreeMap<String, crate::tax_jurisdiction::Jurisdiction>,
    /// Who decides the tax per code (TAX-021); a code not listed: the kernel.
    pub external: BTreeMap<String, crate::tax_jurisdiction::ExternalRelevance>,
    /// Level of each component key in the return by jurisdiction (TAX-020), e.g. "IN-ST" ->
    /// "state"; the levels' authorities come from `Config.localization.jurisdictions`.
    pub jurisdiction_levels: BTreeMap<String, String>,
}

// ---------------------------------------------------------------- request data

/// Tax data of a journal line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LineTax {
    /// Tax code; none = determined from `class`, the original invoice or the defaults.
    pub code: Option<String>,
    /// Item tax class for determination (e.g. "G18").
    pub class: Option<String>,
    pub hsn: Option<String>,
    /// Tax-only line on a tax account: the base (document currency) the tax is due on.
    pub base: Option<Decimal>,
    /// Quantity for per-unit components.
    pub quantity: Option<Decimal>,
    /// Business place of this line when it differs from the header (own registrations).
    pub business_place: Option<String>,
    /// Tax jurisdiction of this line (TAX-020): its rates replace the code's for the
    /// components it names; the line is taxed on its own.
    pub jurisdiction: Option<String>,
}

impl LineTax {
    pub fn code(c: &str) -> Self {
        Self { code: Some(c.to_string()), ..Self::default() }
    }
    pub fn class(c: &str) -> Self {
        Self { class: Some(c.to_string()), ..Self::default() }
    }
    pub fn only(c: &str, base: Decimal) -> Self {
        Self { code: Some(c.to_string()), base: Some(base), ..Self::default() }
    }
}

/// Tax amount typed by the clerk (from the supplier's invoice), checked against the
/// calculated tax with the code's tolerance (TAX-007).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualTax {
    pub code: String,
    #[serde(default)]
    pub key: Option<String>,
    pub amount: Decimal,
}

/// Tax header of a taxed posting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaxHeader {
    /// Amounts include tax (gross entry, TAX-008).
    pub gross: bool,
    pub manual: Vec<ManualTax>,
    /// Tax reporting date (default: posting date).
    pub tax_date: Option<Date>,
    /// Document (invoice) date; the date of the tax percentages when the company sets
    /// `TaxRateDate::DocumentDate` (TAX-004).
    pub document_date: Option<Date>,
    /// Date of the tax percentages fixed by the posting itself (e.g. the assessment date of a
    /// bill of entry); overrides the company rule.
    pub rate_date: Option<Date>,
    /// Typed tax exchange rate (1 document currency = rate company currency).
    pub tax_rate: Option<Decimal>,
    pub business_place: Option<String>,
    /// Partner for determination when the document has no partner line.
    pub partner: Option<String>,
    /// Place of supply (state code) when it differs from the partner's state (ship-to).
    pub place_of_supply: Option<String>,
    pub doc_kind: Option<GstDocKind>,
    /// Letter of undertaking / bond reference (zero-rated supply).
    pub lut: Option<String>,
    /// Invoice this credit or debit note refers to (defaults: codes, rates, registration).
    pub original: Option<String>,
    /// Tax on an advance: partner lines are gross, tax posted against the down-payment
    /// clearing account (key "<key>:DP").
    pub down_payment: bool,
    /// Taxed advances whose tax this (final) invoice reverses.
    pub advances: Vec<String>,
    /// Manual withholding base or amount per type.
    pub wht: Vec<crate::withholding::WhtManual>,
    /// Documents whose withholding already covers this one (advance, provision).
    pub wht_offsets: Vec<String>,
    /// No withholding on this document.
    pub no_wht: bool,
    /// Withholding on a provision (no partner line): the deductee.
    pub wht_partner: Option<String>,
    /// Tax-only lines: the calculated tax is rounded to this unit before it is compared with
    /// the line (customs: IGST and cess on import to the rupee, Customs Act s. 154A).
    pub tax_only_unit: Option<Decimal>,
}

/// Journal with a tax header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxJournal {
    pub journal: Journal,
    #[serde(default)]
    pub header: TaxHeader,
}

/// A G/L line with its own tax code (delivery costs on an invoice, bank charges).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostLine {
    pub account: String,
    /// Net amount (positive = debit for costs).
    pub amount: Decimal,
    pub code: String,
    #[serde(default)]
    pub cost_center: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
}

/// Order-based vendor invoice with tax in the same document (TAX-031).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxedVendorInvoice {
    pub invoice: VendorInvoice,
    pub code: String,
    #[serde(default)]
    pub header: TaxHeader,
    /// Planned / unplanned delivery costs with their own codes (TAX-037).
    #[serde(default)]
    pub costs: Vec<CostLine>,
}

/// Vendor credit memo or subsequent debit/credit with tax (TAX-038); the code defaults to
/// the order's invoice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxedVendorCredit {
    pub credit: VendorCredit,
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub header: TaxHeader,
}

/// Payment or clearing with bank charges carrying tax and withholding at payment.
/// `clearing.bank` is the amount settled with the partner (before withholding and charges);
/// the bank line moves by what is left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxPayment {
    pub clearing: Clearing,
    #[serde(default)]
    pub charges: Vec<CostLine>,
    /// Apply the partner's payment-time withholding (and, for a payment on account, all its
    /// types: an advance is taxed at payment).
    #[serde(default)]
    pub withholding: bool,
    /// Withholding base of an advance when it differs from the amount paid.
    #[serde(default)]
    pub wht_base: Option<Decimal>,
    /// Tax deducted by the customer (receivable from the authority, TAX-149).
    #[serde(default)]
    pub customer_wht: Vec<crate::withholding::CustomerWht>,
}

/// Date and minute of the day (e-invoice acknowledgement and cancellation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Stamp {
    pub date: Date,
    /// Minutes after midnight.
    pub minute: u32,
}

impl Stamp {
    pub fn minutes(&self) -> i64 {
        self.date.day_number() * 1440 + i64::from(self.minute)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxRequest {
    Journal(Box<TaxJournal>),
    VendorInvoice(Box<TaxedVendorInvoice>),
    VendorCredit(Box<TaxedVendorCredit>),
    Payment(Box<TaxPayment>),
    Return(Box<crate::tax_gst::TaxReturn>),
    Settlement(Box<crate::tax_gst::Settlement>),
    Transfer(Box<crate::tax_gst::CodeTransfer>),
    Deferred(Box<crate::tax_gst::DeferredRun>),
    RateChange(Box<crate::tax_gst::RateChange>),
    Itc180(Box<crate::tax_gst::ItcRun>),
    Gstr2b(Box<crate::tax_gst::Gstr2bMatch>),
    Apportion(Box<crate::tax_gst::Apportion>),
    Isd(Box<crate::tax_gst::IsdDistribution>),
    EInvoice(Box<crate::tax_gst::EInvoice>),
    JobWork(Box<crate::tax_gst::JobWork>),
    Challan(Box<crate::withholding::Challan>),
    Certificates(Box<crate::withholding::CertificateRun>),
    CustomerCertificate(Box<crate::withholding::CustomerCertificate>),
    /// Payment of the settled cash due with interest and late fee (TAX-124).
    PayAuthority(Box<crate::tax_pay::TaxPaymentToAuthority>),
}

// ---------------------------------------------------------------- documents

/// Why a tax item exists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ItemKind {
    #[default]
    Normal,
    /// Tax on an advance.
    DownPayment,
    /// Advance tax reversed at the final invoice.
    AdvanceReversal,
    /// Settlement of tax accounts (not reported).
    Settlement,
    /// Deferred tax moved from the interim account at payment / 2B match.
    DeferredTransfer,
    /// Tax correction on cash discount.
    DiscountAdjustment,
    /// Input credit reversed for an invoice unpaid after the legal days.
    Reversal180,
    Reclaim180,
    /// Common credit reversed for exempt supplies.
    Apportionment,
    /// Input Service Distributor distribution between registrations.
    Isd,
    /// Tax rate change on open advances.
    RateChange,
    /// Correction of a tax code (base and tax moved between codes).
    Correction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Deferral {
    /// Tax due on payment.
    Cash,
    /// Input credit waiting for the supplier's statement (GSTR-2B).
    Gstr2b,
}

/// Reference to a tax or withholding item: document number and position in its list.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct TaxRef {
    pub document: String,
    pub index: u32,
}

/// One tax amount of a document: per code, component (key) and taxed unit (line or code).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxItem {
    pub code: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    pub kind: TaxKind,
    pub rate: Decimal,
    pub base_doc: Decimal,
    pub base_local: Decimal,
    pub base_group: Decimal,
    pub tax_doc: Decimal,
    pub tax_local: Decimal,
    pub tax_group: Decimal,
    /// Account the tax was posted to (none: distributed or statistical).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub posting: TaxPosting,
    pub tax_date: Date,
    /// GSTIN of the registration (business place) the item belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_place: Option<String>,
    #[serde(default)]
    pub item: ItemKind,
    #[serde(default)]
    pub supply: Supply,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub reverse_charge: bool,
    /// Liability that must be paid in cash (reverse charge).
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub cash_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deferred: Option<Deferral>,
    #[serde(default, skip_serializing_if = "crate::model::is_false")]
    pub manual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Decimal>,
    /// The item this one transfers, reverses or corrects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TaxRef>,
    /// The advance (down payment document) this item belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advance: Option<String>,
    /// Offsetting account of advance tax (down-payment tax clearing).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_kind: Option<GstDocKind>,
    /// Tax jurisdiction of the taxed line (TAX-020), for the return by jurisdiction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jurisdiction: Option<String>,
}

/// Statutory tax data of a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaxData {
    pub tax_date: Date,
    /// Date whose tax percentages applied, when it differs from the tax date (TAX-004).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_date: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business_place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner_gstin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_of_supply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_kind: Option<GstDocKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
}

/// Events recorded by tax documents (no value; the state indexes them).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxEvent {
    Reported { item: TaxRef, period: String },
    Unreported { item: TaxRef },
    EInvoice { document: String, irn: String, ack: Stamp },
    EInvoiceCancelled { document: String, at: Stamp },
    AdvanceReversed { document: String },
    AdvanceRestored { document: String },
    Itc180Reversed { document: String },
    Itc180Undone { document: String },
    Itc180Reclaimed { document: String },
    Itc180ReclaimUndone { document: String },
    Gstr2bMatched { document: String },
    Gstr2bUnmatched { document: String },
    JobWorkOut { challan: String, material: String, quantity: Decimal, value: Decimal, date: Date, capital: bool },
    JobWorkBack { challan: String, quantity: Decimal },
    JobWorkDeemed { challan: String },
    JobWorkReopened { challan: String },
    Challan { item: TaxRef, challan: String, date: Date },
    ChallanRemoved { item: TaxRef },
    Certificate { item: TaxRef, number: String, section: String, fiscal_year: i32, quarter: u32, seq: u64 },
    CertificateCancelled { number: String },
    CustomerCertificate { item: TaxRef, number: String },
}

// ---------------------------------------------------------------- refusals

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaxRefusal {
    UnknownCode(String),
    CodeNotValid { code: String, date: Date },
    NoRate { code: String, key: String, date: Date },
    CodeNotAllowed { account: String, code: String, reason: &'static str },
    CodeRequired { account: String },
    ForeignCode { code: String },
    ManualLineOnTaxAccount(String),
    Deviation { code: String, calculated: Decimal, entered: Decimal },
    PeriodClosed(Date),
    DataRequired(&'static str),
    NoTaxAccount { key: String, code: String },
    NoDetermination { kind: TaxKind, supply: SupplyType, class: Option<String> },
    IllegalSetOff { credit: String, liability: String, reason: &'static str },
    EInvoiceActive(String),
    CancelWindowPassed { document: String },
    NotFound(String),
    Nothing,
    Pending(String),
    AlreadyDone(String),
    Unsupported(&'static str),
    Withholding(String),
}

// ---------------------------------------------------------------- calculation

pub fn tax_code<'a>(cfg: &'a Config, code: &str) -> R<&'a TaxCode> {
    cfg.tax.codes.get(code).ok_or_else(|| Rejection::Tax(TaxRefusal::UnknownCode(code.to_string())))
}

/// The component's rate, the jurisdiction's where it names the component (TAX-020).
fn rate_in(code: &str, comp: &TaxComponent, jur: Option<&Jurisdiction>, date: Date) -> R<Decimal> {
    if let Some(r) = crate::tax_jurisdiction::rate(jur, code, &comp.key, date) {
        return r;
    }
    comp.rates
        .iter()
        .filter(|(d, _)| *d <= date)
        .max_by_key(|(d, _)| *d)
        .map(|(_, r)| *r)
        .ok_or_else(|| Rejection::Tax(TaxRefusal::NoRate { code: code.to_string(), key: comp.key.clone(), date }))
}

/// Round to the unit (default the minor unit) by the rule; symmetric around zero.
pub fn round_tax(x: Decimal, dp: u32, rule: TaxRounding, unit: Option<Decimal>) -> R<Decimal> {
    let unit = unit.filter(|u| *u > Decimal::ZERO).unwrap_or_else(|| minor(dp));
    let q = div(x, unit)?;
    let r = match rule {
        TaxRounding::Commercial => q.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero),
        TaxRounding::Up => q.round_dp_with_strategy(0, RoundingStrategy::AwayFromZero),
        TaxRounding::Down => q.trunc(),
    };
    Ok(round_to(mul(r, unit)?, dp))
}

/// Tax of one component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaxAmount {
    pub component: usize,
    pub key: String,
    pub head: Option<String>,
    pub rate: Decimal,
    pub base: Decimal,
    pub tax: Decimal,
    pub posting: TaxPosting,
    pub negative: bool,
}

fn sign_of(x: Decimal) -> Decimal {
    if x < Decimal::ZERO {
        Decimal::NEGATIVE_ONE
    } else {
        Decimal::ONE
    }
}

/// Tax of every component of `code` on `base` at `date`, rounded to `dp` decimals.
pub fn compute(cfg: &Config, code: &str, date: Date, base: Decimal, quantity: Option<Decimal>, dp: u32) -> R<Vec<TaxAmount>> {
    compute_in(cfg, code, None, date, base, quantity, dp)
}

/// [`compute`] with the rates of a tax jurisdiction (TAX-020).
fn compute_in(
    cfg: &Config,
    code: &str,
    jur: Option<&Jurisdiction>,
    date: Date,
    base: Decimal,
    quantity: Option<Decimal>,
    dp: u32,
) -> R<Vec<TaxAmount>> {
    let c = tax_code(cfg, code)?;
    let mut out: Vec<TaxAmount> = Vec::with_capacity(c.components.len());
    let mut raw_taxes: Vec<Decimal> = Vec::with_capacity(c.components.len());
    for (i, comp) in c.components.iter().enumerate() {
        let rate = rate_in(code, comp, jur, date)?;
        let b = if comp.on_steps.is_empty() {
            base
        } else {
            let mut b = if comp.with_net { base } else { Decimal::ZERO };
            for s in &comp.on_steps {
                b += raw_taxes.get(*s).copied().unwrap_or_default();
            }
            b
        };
        let raw = match comp.calc {
            Calc::Percent | Calc::Included => div(mul(b, rate)?, Decimal::ONE_HUNDRED)?,
            Calc::Fixed => mul(rate, sign_of(base))?,
            Calc::PerUnit => {
                let q = quantity.ok_or(Rejection::Tax(TaxRefusal::DataRequired("quantity")))?;
                mul(mul(rate, q.abs())?, sign_of(base))?
            }
        };
        let t = round_tax(raw, dp, comp.rounding, comp.unit)?;
        raw_taxes.push(t);
        out.push(TaxAmount {
            component: i,
            key: comp.key.clone(),
            head: comp.head.clone(),
            rate,
            base: b,
            tax: if comp.negative { -t } else { t },
            posting: comp.posting,
            negative: comp.negative,
        });
    }
    Ok(out)
}

/// Effective rate of each component relative to the net base (tax on tax followed through).
fn effective(cfg: &Config, code: &str, jur: Option<&Jurisdiction>, date: Date) -> R<Vec<Decimal>> {
    let c = tax_code(cfg, code)?;
    let mut eff: Vec<Decimal> = Vec::new();
    for comp in &c.components {
        let rate = rate_in(code, comp, jur, date)?;
        let e = match comp.calc {
            Calc::Percent | Calc::Included => {
                let f = if comp.on_steps.is_empty() {
                    Decimal::ONE
                } else {
                    let mut f = if comp.with_net { Decimal::ONE } else { Decimal::ZERO };
                    for s in &comp.on_steps {
                        f += eff.get(*s).copied().unwrap_or_default();
                    }
                    f
                };
                div(mul(rate, f)?, Decimal::ONE_HUNDRED)?
            }
            Calc::Fixed | Calc::PerUnit => Decimal::ZERO,
        };
        eff.push(e);
    }
    Ok(eff)
}

/// Net base and taxes from an amount that contains the components `contained` selects.
/// The remainder of rounding stays on the base, so base + contained taxes = gross exactly.
#[allow(clippy::too_many_arguments)]
fn extract_with(
    cfg: &Config,
    code: &str,
    jur: Option<&Jurisdiction>,
    date: Date,
    gross: Decimal,
    quantity: Option<Decimal>,
    dp: u32,
    contained: &dyn Fn(&TaxComponent) -> bool,
) -> R<(Decimal, Vec<TaxAmount>)> {
    let c = tax_code(cfg, code)?;
    let eff = effective(cfg, code, jur, date)?;
    let mut f = Decimal::ONE;
    let mut consts = Decimal::ZERO;
    for (i, comp) in c.components.iter().enumerate() {
        if !contained(comp) {
            continue;
        }
        let s = if comp.negative { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
        match comp.calc {
            Calc::Percent | Calc::Included => f += s * eff.get(i).copied().unwrap_or_default(),
            Calc::Fixed => consts += s * mul(rate_in(code, comp, jur, date)?, sign_of(gross))?,
            Calc::PerUnit => {
                let q = quantity.ok_or(Rejection::Tax(TaxRefusal::DataRequired("quantity")))?;
                consts += s * mul(mul(rate_in(code, comp, jur, date)?, q.abs())?, sign_of(gross))?;
            }
        }
    }
    if f <= Decimal::ZERO {
        return refuse(TaxRefusal::Unsupported("tax code cannot be extracted from a gross amount"));
    }
    let base0 = round_to(div(gross - consts, f)?, dp);
    let taxes = compute_in(cfg, code, jur, date, base0, quantity, dp)?;
    let mut contained_tax = Decimal::ZERO;
    for t in &taxes {
        if c.components.get(t.component).is_some_and(contained) {
            contained_tax += t.tax;
        }
    }
    Ok((gross - contained_tax, taxes))
}

/// Base and taxes from a gross amount that includes every posted component (TAX-008).
pub fn extract(cfg: &Config, code: &str, date: Date, gross: Decimal, quantity: Option<Decimal>, dp: u32) -> R<(Decimal, Vec<TaxAmount>)> {
    extract_with(cfg, code, None, date, gross, quantity, dp, &|c: &TaxComponent| c.posting != TaxPosting::NoPosting)
}

/// Account of a tax account key: entry with modifier "<key>/<code>" first, then "<key>"
/// (TAX-005). Credit lines use the entry's credit account when it has one.
pub fn tax_account(cfg: &Config, key: &str, code: &str, credit: bool) -> R<String> {
    let find = |m: &str| cfg.account_determination.iter().find(|r| r.key == AutoKey::Tax && r.modifier.as_deref() == Some(m));
    let r = find(&format!("{key}/{code}"))
        .or_else(|| find(key))
        .ok_or_else(|| Rejection::Tax(TaxRefusal::NoTaxAccount { key: key.to_string(), code: code.to_string() }))?;
    Ok(match (&r.credit_account, credit) {
        (Some(c), true) => c.clone(),
        _ => r.account.clone(),
    })
}

/// Registration (GSTIN) of a business place.
pub fn registration<'a>(cfg: &'a Config, bp: Option<&str>) -> Option<&'a Registration> {
    bp.and_then(|b| cfg.tax.registrations.get(b))
}

pub(crate) fn check_tax_period(cfg: &Config, tax_date: Date) -> R<()> {
    if let Some(c) = cfg.tax.closed_through {
        if tax_date <= c {
            return refuse(TaxRefusal::PeriodClosed(tax_date));
        }
    }
    Ok(())
}

fn check_code_valid<'a>(cfg: &'a Config, code: &str, date: Date) -> R<&'a TaxCode> {
    let c = tax_code(cfg, code)?;
    if c.valid_from.is_some_and(|f| date < f) || c.valid_to.is_some_and(|t| date > t) {
        return refuse(TaxRefusal::CodeNotValid { code: code.to_string(), date });
    }
    if let Some(country) = &c.country {
        if !cfg.tax.country.is_empty() && *country != cfg.tax.country {
            return refuse(TaxRefusal::ForeignCode { code: code.to_string() });
        }
    }
    Ok(c)
}

/// Plausibility of a code on a G/L line (TAX-016, 170-175).
fn check_line_code(cfg: &Config, acc_no: &str, acc: &Account, role: LineRole, code: Option<&str>, partner_line: bool, down_payment: bool) -> R<()> {
    // Field status of the tax code (TAX-175).
    let group = acc.field_status_group.as_ref().and_then(|g| cfg.field_status_groups.get(g));
    let a = group.and_then(|g| g.get(&LineField::TaxCode)).copied();
    let b = cfg.role_field_status.get(&role).and_then(|r| r.get(&LineField::TaxCode)).copied();
    let required = a == Some(FieldStatus::Required) || b == Some(FieldStatus::Required);
    let hidden = a == Some(FieldStatus::Hidden) || b == Some(FieldStatus::Hidden);
    if required && hidden {
        return Err(Rejection::FieldStatusConflict { line: 0, field: LineField::TaxCode });
    }
    if required && code.is_none() {
        return Err(Rejection::FieldRequired { line: 0, field: LineField::TaxCode });
    }
    if hidden && code.is_some() {
        return Err(Rejection::Tax(TaxRefusal::CodeNotAllowed {
            account: acc_no.to_string(),
            code: code.unwrap_or_default().to_string(),
            reason: "tax code hidden by field status",
        }));
    }
    let Some(code) = code else { return Ok(()) };
    let c = tax_code(cfg, code)?;
    let not = |reason: &'static str| Rejection::Tax(TaxRefusal::CodeNotAllowed { account: acc_no.to_string(), code: code.to_string(), reason });
    if partner_line {
        // Partner lines carry a code only for advances (down payments, TAX-084).
        return if down_payment { Ok(()) } else { Err(not("partner lines carry no tax code")) };
    }
    match cfg.tax.accounts.get(acc_no).map(|a| &a.category) {
        None => Err(not("account has no tax category")),
        Some(TaxCategory::InputOnly) if c.kind != TaxKind::Input => Err(not("account takes input codes only")),
        Some(TaxCategory::OutputOnly) if c.kind != TaxKind::Output => Err(not("account takes output codes only")),
        Some(TaxCategory::Fixed(f)) if f != code => Err(not("account takes one fixed code only")),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------- taxed lines

/// One taxed unit: lines taxed together (one line, or all lines of a code at document level).
#[derive(Clone, Debug)]
struct Unit {
    code: String,
    lines: Vec<usize>,
    bp: Option<String>,
    hsn: Option<String>,
    quantity: Option<Decimal>,
    /// Tax jurisdiction of the line (TAX-020).
    jur: Option<String>,
}

/// Context for building tax lines in one document.
#[derive(Clone, Debug)]
pub struct TaxContext<'a> {
    pub currency: &'a str,
    pub rt: &'a str,
    /// Date the document translates at.
    pub translation_date: Date,
    pub tax_date: Date,
    /// Date whose rates apply (the original invoice's tax date for credit notes).
    pub rate_date: Date,
    /// Company currency per document currency for tax (none: the document's translation).
    pub tax_factor: Option<Decimal>,
    pub business_place: Option<String>,
    pub doc_kind: Option<GstDocKind>,
    pub down_payment: bool,
    /// Tax base reduced by this cash discount percent (TAX-072).
    pub discount_pct: Option<Decimal>,
}

/// Result of [`apply_to_lines`].
#[derive(Clone, Debug, Default)]
pub struct TaxResult {
    /// Tax lines (and down-payment offset lines) to append.
    pub lines: Vec<Line>,
    pub items: Vec<TaxItem>,
}

fn clean_item(mut t: TaxItem, dd: u32, dl: u32, dg: u32) -> TaxItem {
    t.base_doc = round_to(t.base_doc, dd);
    t.tax_doc = round_to(t.tax_doc, dd);
    t.base_local = round_to(t.base_local, dl);
    t.tax_local = round_to(t.tax_local, dl);
    t.base_group = round_to(t.base_group, dg);
    t.tax_group = round_to(t.tax_group, dg);
    t.rate = t.rate.normalize();
    t
}

/// Tax in another currency (TAX-012): the translated amount, unless the document tax spread by
/// the base in that currency (`tax_doc * base / base_doc`) differs from it by more than one
/// currency unit; then the spread amount.
fn translated_or_proportional(translated: Decimal, tax_doc: Decimal, base: Decimal, base_doc: Decimal, dp: u32) -> R<Decimal> {
    if base_doc.is_zero() {
        return Ok(translated);
    }
    let spread = round_to(div(mul(tax_doc, base)?, base_doc)?, dp);
    let gap = spread.checked_sub(translated).ok_or(Rejection::Overflow)?;
    Ok(if gap.abs() > Decimal::ONE { spread } else { translated })
}

fn proportional(total: Decimal, weights: &[Decimal], dp: u32) -> R<Vec<Decimal>> {
    let sum: Decimal = weights.iter().copied().sum();
    let mut out = Vec::with_capacity(weights.len());
    let mut used = Decimal::ZERO;
    for (i, w) in weights.iter().enumerate() {
        let v = if i + 1 == weights.len() {
            total - used
        } else if sum.is_zero() {
            Decimal::ZERO
        } else {
            round_to(div(mul(total, *w)?, sum)?, dp)
        };
        used += v;
        out.push(v);
    }
    Ok(out)
}

/// Compute tax for the lines that carry `tax_code` (base lines) and return tax lines and
/// items; non-deductible distributed tax is added to the base lines in place; gross lines
/// (`gross[i]`) are reduced to their base first. `manual` replaces calculated amounts within
/// the code's tolerance. Lines on which `tax_code` is none are left alone.
pub fn apply_to_lines(
    cfg: &Config,
    ctx: &TaxContext,
    lines: &mut [Line],
    gross: &[bool],
    line_tax: &[Option<LineTax>],
    manual: &[ManualTax],
) -> R<TaxResult> {
    let cur = ctx.currency;
    let (dd, dl, dg) = (decimals(cfg, cur)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let tr_local = |doc: Decimal| translate_rt(cfg, ctx.rt, doc, cur, &cfg.local_currency, ctx.translation_date);
    // Units.
    let mut units: Vec<Unit> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Some(code) = &l.tax_code else { continue };
        if l.role == LineRole::Tax {
            continue;
        }
        let lt = line_tax.get(i).cloned().flatten().unwrap_or_default();
        let bp = lt.business_place.clone().or_else(|| ctx.business_place.clone());
        let doc_level = cfg.tax.rounding_level == RoundingLevel::Document && !ctx.down_payment;
        let existing =
            if doc_level && lt.jurisdiction.is_none() { units.iter_mut().find(|u| u.code == *code && u.bp == bp && u.jur.is_none()) } else { None };
        match existing {
            Some(u) => {
                u.lines.push(i);
                u.hsn = None;
                u.quantity = match (u.quantity, lt.quantity) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
            }
            None => {
                units.push(Unit { code: code.clone(), lines: vec![i], bp, hsn: lt.hsn.clone(), quantity: lt.quantity, jur: lt.jurisdiction.clone() })
            }
        }
    }
    // Per unit: (code, components, base three currencies).
    struct Calc1 {
        unit: usize,
        amounts: Vec<TaxAmount>,
        base: (Decimal, Decimal, Decimal),
        taxes: Vec<(Decimal, Decimal, Decimal)>,
        /// Base lines typed gross: a manual tax difference comes off them.
        gross: bool,
    }
    let mut calcs: Vec<Calc1> = Vec::new();
    for (ui, u) in units.iter().enumerate() {
        let c = check_code_valid(cfg, &u.code, ctx.tax_date)?;
        let jur = crate::tax_jurisdiction::jurisdiction(&cfg.tax.jurisdictions, u.jur.as_deref())?;
        // Tax base net of cash discount: the jurisdiction's rule, else the company's (TAX-020).
        let discount_pct = if crate::tax_jurisdiction::base_net_of_discount(cfg, jur) { ctx.discount_pct } else { None };
        let gross_unit = ctx.down_payment || u.lines.iter().any(|i| gross.get(*i).copied().unwrap_or(false));
        let included = c.components.iter().any(|x| x.calc == Calc::Included);
        let gross_doc: Decimal = u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.doc).sum();
        // Base in document currency.
        let (base_doc, amounts) = if gross_unit {
            extract_with(cfg, &u.code, jur, ctx.rate_date, gross_doc, u.quantity, dd, &|c: &TaxComponent| c.posting != TaxPosting::NoPosting)?
        } else if included {
            extract_with(cfg, &u.code, jur, ctx.rate_date, gross_doc, u.quantity, dd, &|x: &TaxComponent| x.calc == Calc::Included)?
        } else {
            let tb = match discount_pct {
                Some(p) => round_to(gross_doc - div(mul(gross_doc, p)?, Decimal::ONE_HUNDRED)?, dd),
                None => gross_doc,
            };
            (gross_doc, compute_in(cfg, &u.code, jur, ctx.rate_date, tb, u.quantity, dd)?)
        };
        // Gross lines (not advances) become their base: spread by weight, re-translate.
        if (gross_unit && !ctx.down_payment) || included {
            let weights: Vec<Decimal> = u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.doc).collect();
            let shares = proportional(base_doc, &weights, dd)?;
            for (i, v) in u.lines.iter().zip(shares) {
                if let Some(l) = lines.get_mut(*i) {
                    l.doc = v;
                    l.local = tr_local(v)?;
                    l.group = to_group(cfg, ctx.rt, v, l.local, cur, ctx.translation_date)?;
                }
            }
        }
        let tax_base_doc = match (discount_pct, gross_unit || included) {
            (Some(p), false) => round_to(base_doc - div(mul(base_doc, p)?, Decimal::ONE_HUNDRED)?, dd),
            _ => base_doc,
        };
        let base_line_local: Decimal =
            if ctx.down_payment { tr_local(base_doc)? } else { u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.local).sum() };
        let base_line_group: Decimal = if ctx.down_payment {
            to_group(cfg, ctx.rt, base_doc, base_line_local, cur, ctx.translation_date)?
        } else {
            u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.group).sum()
        };
        let scale = |v: Decimal, dp: u32| -> R<Decimal> {
            if tax_base_doc == base_doc || base_doc.is_zero() {
                Ok(v)
            } else {
                Ok(round_to(div(mul(v, tax_base_doc)?, base_doc)?, dp))
            }
        };
        let base_local = match ctx.tax_factor {
            Some(f) => round_to(mul(tax_base_doc, f)?, dl),
            None => scale(base_line_local, dl)?,
        };
        let base_group = scale(base_line_group, dg)?;
        let local_amounts = compute_in(cfg, &u.code, jur, ctx.rate_date, base_local, u.quantity, dl)?;
        let group_amounts = compute_in(cfg, &u.code, jur, ctx.rate_date, base_group, u.quantity, dg)?;
        // A rounding unit is a company-currency rule: the group amount follows the rounded tax.
        let unit_rounded = c.components.iter().any(|x| x.unit.is_some());
        let mut taxes = Vec::with_capacity(amounts.len());
        for (d, (l, g)) in amounts.iter().zip(local_amounts.iter().zip(group_amounts.iter())) {
            let by_rate = c.components.get(d.component).is_some_and(|x| matches!(x.calc, Calc::Percent | Calc::Included) && x.unit.is_none());
            if by_rate && !unit_rounded {
                // TAX-012 / TAX-110: the document tax translated at the document rate (or the
                // tax rate), unless that is more than one unit away from the tax spread by the
                // base in the other currency (source trace kept privately).
                let lt = match ctx.tax_factor {
                    Some(f) => round_to(mul(d.tax, f)?, dl),
                    None => tr_local(d.tax)?,
                };
                let lt = translated_or_proportional(lt, d.tax, base_local, tax_base_doc, dl)?;
                let gt = to_group(cfg, ctx.rt, d.tax, lt, cur, ctx.translation_date)?;
                let gt = translated_or_proportional(gt, d.tax, base_group, tax_base_doc, dg)?;
                taxes.push((d.tax, lt, gt));
                continue;
            }
            let gt = if unit_rounded { to_group(cfg, ctx.rt, d.tax, l.tax, cur, ctx.translation_date)? } else { g.tax };
            taxes.push((d.tax, l.tax, gt));
        }
        calcs.push(Calc1 { unit: ui, amounts, base: (tax_base_doc, base_local, base_group), taxes, gross: gross_unit && !ctx.down_payment });
    }
    // External tax engine (TAX-021): every component of an externally decided code needs its
    // amount from the request.
    for cc in &calcs {
        let Some(u) = units.get(cc.unit) else { continue };
        if cfg.tax.external.get(&u.code) != Some(&ExternalRelevance::Always) {
            continue;
        }
        for a in cc.amounts.iter().filter(|a| !a.negative) {
            if !manual.iter().any(|m| m.code == u.code && m.key.as_deref().is_none_or(|k| k == a.key)) {
                return refuse(TaxRefusal::DataRequired("tax amount from the external tax engine"));
            }
        }
    }
    // Manual tax (TAX-007): per code (and key), within the code's tolerance.
    for m in manual {
        let c = tax_code(cfg, &m.code)?;
        let relevance = cfg.tax.external.get(&m.code).copied().unwrap_or_default();
        if relevance == ExternalRelevance::Never {
            return refuse(TaxRefusal::Unsupported("manual tax on a code the kernel always calculates"));
        }
        let mut calculated = Decimal::ZERO;
        let mut slots: Vec<(usize, usize)> = Vec::new();
        for (ci, cc) in calcs.iter().enumerate() {
            let Some(u) = units.get(cc.unit) else { continue };
            if u.code != m.code {
                continue;
            }
            for (k, a) in cc.amounts.iter().enumerate() {
                if m.key.as_deref().is_none_or(|key| key == a.key) && !a.negative {
                    calculated += a.tax;
                    slots.push((ci, k));
                }
            }
        }
        if slots.is_empty() {
            return refuse(TaxRefusal::NotFound(format!("manual tax for code {} not on the document", m.code)));
        }
        // Entered amounts are positive; the calculated tax carries the line's sign.
        let entered = if calculated < Decimal::ZERO { -m.amount.abs() } else { m.amount.abs() };
        let dev = (entered - calculated).abs();
        let abs_ok = match c.tolerance_abs {
            Some(a) => dev <= a,
            None => c.tolerance_pct.is_some() || dev <= minor(dd) * Decimal::from(slots.len()),
        };
        let pct_ok = match c.tolerance_pct {
            Some(p) => !calculated.is_zero() && div(mul(dev, Decimal::ONE_HUNDRED)?, calculated.abs())? <= p,
            None => true,
        };
        if relevance != ExternalRelevance::Always && !(abs_ok && pct_ok) {
            return refuse(TaxRefusal::Deviation { code: m.code.clone(), calculated: calculated.abs(), entered: m.amount });
        }
        let delta = entered - calculated;
        if delta.is_zero() {
            continue;
        }
        let weights: Vec<Decimal> =
            slots.iter().map(|(ci, k)| calcs.get(*ci).and_then(|c| c.amounts.get(*k)).map(|a| a.tax).unwrap_or_default()).collect();
        let shares = proportional(delta, &weights, dd)?;
        let mut per_calc: BTreeMap<usize, Decimal> = BTreeMap::new();
        for ((ci, k), s) in slots.iter().zip(shares) {
            if let Some(cc) = calcs.get_mut(*ci) {
                if let (Some(a), Some(t)) = (cc.amounts.get_mut(*k), cc.taxes.get_mut(*k)) {
                    a.tax += s;
                    let sl = match ctx.tax_factor {
                        Some(f) => round_to(mul(s, f)?, dl),
                        None => tr_local(s)?,
                    };
                    let sg = to_group(cfg, ctx.rt, s, sl, cur, ctx.translation_date)?;
                    *t = (t.0 + s, t.1 + sl, t.2 + sg);
                    *per_calc.entry(*ci).or_default() += s;
                }
            }
        }
        // Gross entry: the typed gross stays, so the base lines give up the difference.
        for (ci, ds) in per_calc {
            let Some(cc) = calcs.get_mut(ci) else { continue };
            let Some(u) = units.get(cc.unit) else { continue };
            if !cc.gross || ds.is_zero() {
                continue;
            }
            let weights: Vec<Decimal> = u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.doc).collect();
            let shares = proportional(-ds, &weights, dd)?;
            let (mut dlocal, mut dgroup) = (Decimal::ZERO, Decimal::ZERO);
            for (i, v) in u.lines.iter().zip(shares) {
                if let Some(l) = lines.get_mut(*i) {
                    let (ol, og) = (l.local, l.group);
                    l.doc += v;
                    l.local = tr_local(l.doc)?;
                    l.group = to_group(cfg, ctx.rt, l.doc, l.local, cur, ctx.translation_date)?;
                    dlocal += l.local - ol;
                    dgroup += l.group - og;
                }
            }
            let base_doc = cc.base.0 - ds;
            let base_local = match ctx.tax_factor {
                Some(f) => round_to(mul(base_doc, f)?, dl),
                None => cc.base.1 + dlocal,
            };
            cc.base = (base_doc, base_local, cc.base.2 + dgroup);
        }
    }
    let manual_codes: BTreeSet<&str> = manual.iter().map(|m| m.code.as_str()).collect();
    // Lines and items.
    let mut out = TaxResult::default();
    let reg_of = |bp: &Option<String>| registration(cfg, bp.as_deref()).map(|r| r.gstin.clone());
    for cc in &calcs {
        let Some(u) = units.get(cc.unit) else { continue };
        let c = tax_code(cfg, &u.code)?;
        for (a, t) in cc.amounts.iter().zip(cc.taxes.iter()) {
            let Some(comp) = c.components.get(a.component) else { continue };
            let deferred = if c.deferred {
                Some(Deferral::Cash)
            } else if comp.itc_2b && cfg.tax.enforce_gstr2b && c.kind == TaxKind::Input {
                Some(Deferral::Gstr2b)
            } else {
                None
            };
            let mut posting = a.posting;
            if ctx.down_payment && posting != TaxPosting::NoPosting {
                posting = TaxPosting::Separate;
            }
            let credit = t.1 < Decimal::ZERO || (t.1.is_zero() && t.0 < Decimal::ZERO);
            let nonzero = !(t.0.is_zero() && t.1.is_zero() && t.2.is_zero());
            let mut account_used = None;
            let mut offset = None;
            match posting {
                TaxPosting::Separate | TaxPosting::NonDeductible if nonzero => {
                    let key = if deferred.is_some() && posting == TaxPosting::Separate { format!("{}:DEF", a.key) } else { a.key.clone() };
                    let acc = tax_account(cfg, &key, &u.code, credit)?;
                    let mut l = new_line(LineRole::Tax, acc.clone());
                    l.tax_code = Some(u.code.clone());
                    (l.doc, l.local, l.group) = *t;
                    out.lines.push(l);
                    account_used = Some(acc);
                    if ctx.down_payment {
                        let oacc = tax_account(cfg, &format!("{}:DP", a.key), &u.code, !credit)?;
                        let mut o = new_line(LineRole::Tax, oacc.clone());
                        o.tax_code = Some(u.code.clone());
                        (o.doc, o.local, o.group) = (-t.0, -t.1, -t.2);
                        out.lines.push(o);
                        offset = Some(oacc);
                    }
                }
                TaxPosting::Distributed if nonzero => {
                    let weights: Vec<Decimal> = u.lines.iter().filter_map(|i| lines.get(*i)).map(|l| l.doc).collect();
                    let sd = proportional(t.0, &weights, dd)?;
                    let sl = proportional(t.1, &weights, dl)?;
                    let sg = proportional(t.2, &weights, dg)?;
                    for (k, i) in u.lines.iter().enumerate() {
                        if let Some(l) = lines.get_mut(*i) {
                            l.doc += sd.get(k).copied().unwrap_or_default();
                            l.local += sl.get(k).copied().unwrap_or_default();
                            l.group += sg.get(k).copied().unwrap_or_default();
                        }
                    }
                }
                _ => {}
            }
            out.items.push(clean_item(
                TaxItem {
                    code: u.code.clone(),
                    key: a.key.clone(),
                    head: a.head.clone(),
                    kind: c.kind,
                    rate: a.rate,
                    base_doc: cc.base.0,
                    base_local: cc.base.1,
                    base_group: cc.base.2,
                    tax_doc: t.0,
                    tax_local: t.1,
                    tax_group: t.2,
                    account: account_used,
                    posting,
                    tax_date: ctx.tax_date,
                    registration: reg_of(&u.bp),
                    business_place: u.bp.clone(),
                    item: if ctx.down_payment { ItemKind::DownPayment } else { ItemKind::Normal },
                    supply: c.supply,
                    reverse_charge: c.reverse_charge,
                    cash_only: c.reverse_charge && a.negative,
                    deferred,
                    manual: manual_codes.contains(u.code.as_str()),
                    hsn: u.hsn.clone(),
                    quantity: u.quantity,
                    source: None,
                    advance: None,
                    offset_account: offset,
                    doc_kind: ctx.doc_kind,
                    jurisdiction: u.jur.clone(),
                },
                dd,
                dl,
                dg,
            ));
        }
    }
    // Merge tax lines per account, code and sign.
    let mut merged: Vec<Line> = Vec::new();
    for l in out.lines {
        let credit = l.local < Decimal::ZERO || (l.local.is_zero() && l.doc < Decimal::ZERO);
        match merged.iter_mut().find(|m| {
            m.account == l.account
                && m.tax_code == l.tax_code
                && ((m.local < Decimal::ZERO || (m.local.is_zero() && m.doc < Decimal::ZERO)) == credit)
        }) {
            Some(m) => {
                m.doc += l.doc;
                m.local += l.local;
                m.group += l.group;
            }
            None => merged.push(l),
        }
    }
    out.lines = merged;
    Ok(out)
}

// ---------------------------------------------------------------- taxed journal

/// A journal goes through the tax module when a line carries tax data, touches an account
/// with a tax category, or has a partner with withholding data.
pub fn routes_journal(cfg: &Config, j: &Journal) -> bool {
    j.lines.iter().any(|l| {
        l.tax.is_some()
            || cfg.tax.accounts.contains_key(&l.account)
            || cfg
                .accounts
                .get(&l.account)
                .and_then(|a| a.field_status_group.as_ref())
                .and_then(|g| cfg.field_status_groups.get(g))
                .is_some_and(|g| g.contains_key(&LineField::TaxCode))
            || l.partner.as_ref().is_some_and(|p| cfg.tax.partners.get(p).is_some_and(|t| !t.wht.is_empty()))
    })
}

fn partner_kind_of(cfg: &Config, l: &Line) -> Option<AccountKind> {
    cfg.accounts.get(&l.account).map(|a| a.kind).filter(|k| *k != AccountKind::Gl)
}

/// Tax kind a line implies: by the account's category, else by the partner of the document.
fn kind_for_line(cfg: &Config, acc_no: &str, partner_kinds: &BTreeSet<AccountKind>) -> R<TaxKind> {
    match cfg.tax.accounts.get(acc_no).map(|a| &a.category) {
        Some(TaxCategory::InputOnly | TaxCategory::InputTax) => Ok(TaxKind::Input),
        Some(TaxCategory::OutputOnly | TaxCategory::OutputTax) => Ok(TaxKind::Output),
        Some(TaxCategory::Fixed(c)) => Ok(tax_code(cfg, c)?.kind),
        _ => {
            if partner_kinds.contains(&AccountKind::Customer) {
                Ok(TaxKind::Output)
            } else if partner_kinds.contains(&AccountKind::Vendor) {
                Ok(TaxKind::Input)
            } else {
                refuse(TaxRefusal::DataRequired("tax kind (input or output) for determination"))
            }
        }
    }
}

/// Typed rate check, as for journals (B4).
fn typed_rate_check(cfg: &Config, j: &Journal, rt: &str, tdate: Date, messages: &mut Vec<crate::rules::Message>) -> R<()> {
    if let Some(typed) = j.rate {
        if typed <= Decimal::ZERO {
            return Err(Rejection::NotPositive("rate"));
        }
        if j.currency == cfg.local_currency {
            return Err(Rejection::Internal("a rate cannot be typed for a company-currency document".into()));
        }
        let table = factor(cfg, rt, &j.currency, &cfg.local_currency, tdate)?;
        if let Some(max) = cfg.max_rate_deviation_pct {
            let dev = div(mul((typed - table).abs(), Decimal::ONE_HUNDRED)?, table)?;
            if dev > max {
                if cfg.rate_deviation_is_error {
                    return Err(Rejection::RateDeviation { typed, table });
                }
                messages.push(engine_message("B4", format!("typed rate {typed} differs from table rate {} by more than {max}%", table.round_dp(6))));
            }
        }
    }
    Ok(())
}

/// Tax factor (company currency per document currency) for tax amounts (TAX-111).
fn tax_factor_for(cfg: &Config, rt: &str, cur: &str, posting: Date, tax_date: Date, typed: Option<Decimal>) -> R<Option<Decimal>> {
    if cur == cfg.local_currency {
        return Ok(None);
    }
    if let Some(t) = typed {
        if t <= Decimal::ZERO {
            return Err(Rejection::NotPositive("tax rate"));
        }
        return Ok(Some(t));
    }
    match cfg.tax.rate_rule {
        TaxRateRule::Document => Ok(None),
        TaxRateRule::PostingDate => Ok(Some(factor(cfg, rt, cur, &cfg.local_currency, posting)?)),
        TaxRateRule::TaxDate => Ok(Some(factor(cfg, rt, cur, &cfg.local_currency, tax_date)?)),
        TaxRateRule::Typed => refuse(TaxRefusal::DataRequired("tax exchange rate")),
    }
}

/// Date whose tax percentages apply (TAX-004): the posting date, or the document date when
/// the company sets it; never the tax reporting date.
fn rate_date_for(cfg: &Config, posting: Date, h: &TaxHeader) -> R<Date> {
    if let Some(d) = h.rate_date {
        return Ok(d);
    }
    match cfg.tax.rate_date {
        TaxRateDate::PostingDate => Ok(posting),
        TaxRateDate::DocumentDate => match h.document_date {
            Some(d) => Ok(d),
            None => refuse(TaxRefusal::DataRequired("document date")),
        },
    }
}

/// Code of a line on a credit or debit note from the original invoice: the code of the
/// original's line on the same account, else the original's only code.
fn code_from_original(orig: &Document, acc: &str) -> Option<String> {
    if let Some(c) = orig.lines.iter().find(|l| l.account == acc && l.role != LineRole::Tax && l.tax_code.is_some()).and_then(|l| l.tax_code.clone())
    {
        return Some(c);
    }
    let codes: BTreeSet<&String> = orig.tax_items.iter().map(|t| &t.code).collect();
    if codes.len() == 1 {
        codes.into_iter().next().cloned()
    } else {
        None
    }
}

/// The taxed journal: tax lines, tax items, statutory data and withholding (TAX-006..016,
/// 050-059, 080-084, 140-164).
pub(crate) fn journal(cfg: &Config, st: &State, j: &Journal, h: &TaxHeader) -> R<Draft> {
    if j.lines.len() < 2 {
        return Err(Rejection::TooFewLines);
    }
    let rt = rt_for(cfg, &j.doc_type);
    let tdate = j.translation_date.unwrap_or(j.date);
    let mut messages = Vec::new();
    typed_rate_check(cfg, j, rt, tdate, &mut messages)?;
    let tax_date = h.tax_date.unwrap_or(j.date);
    let original = match &h.original {
        Some(n) => Some(st.documents.get(n).ok_or_else(|| Rejection::DocumentNotFound(n.clone()))?),
        None => None,
    };
    // Rates of the original invoice on a note; documents posted before the rate date was kept
    // apart from the tax date applied their tax date.
    let rate_date = match original.and_then(|o| o.tax_data.as_ref()) {
        Some(t) => t.rate_date.unwrap_or(t.tax_date),
        None => rate_date_for(cfg, j.date, h)?,
    };
    let orig_data = original.and_then(|o| o.tax_data.clone());
    let bp = h
        .business_place
        .clone()
        .or_else(|| orig_data.as_ref().and_then(|t| t.business_place.clone()))
        .or_else(|| cfg.tax.default_business_place.clone());
    let partner = h
        .partner
        .clone()
        .or_else(|| j.lines.iter().find(|l| l.partner.is_some()).and_then(|l| l.partner.clone()))
        .or_else(|| orig_data.as_ref().and_then(|t| t.partner.clone()));
    let pos = h.place_of_supply.clone().or_else(|| orig_data.as_ref().and_then(|t| t.place_of_supply.clone()));
    let dl = decimals(cfg, &cfg.local_currency)?;
    let partner_kinds: BTreeSet<AccountKind> =
        j.lines.iter().filter_map(|l| cfg.accounts.get(&l.account).map(|a| a.kind)).filter(|k| *k != AccountKind::Gl).collect();

    let mut lines: Vec<Line> = Vec::with_capacity(j.lines.len() + 4);
    let mut gross: Vec<bool> = Vec::new();
    let mut lt_list: Vec<Option<LineTax>> = Vec::new();
    let mut tax_only: Vec<(usize, LineTax)> = Vec::new();
    let mut sum = Decimal::ZERO;
    let mut used_codes: BTreeSet<String> = BTreeSet::new();
    for (i, l) in j.lines.iter().enumerate() {
        let acc = account(cfg, &l.account)?;
        let cat = cfg.tax.accounts.get(&l.account);
        let is_tax_account = cat.is_some_and(|c| c.category.is_tax_account());
        let lt = l.tax.clone();
        let tax_only_line = is_tax_account && lt.as_ref().is_some_and(|t| t.base.is_some());
        if is_tax_account && !tax_only_line && !j.import {
            return refuse(TaxRefusal::ManualLineOnTaxAccount(l.account.clone()));
        }
        if acc.automatic_only && !tax_only_line {
            return Err(Rejection::AutomaticOnly(l.account.clone()));
        }
        let is_partner = matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer);
        if is_partner && l.partner.as_deref().is_none_or(str::is_empty) {
            return Err(Rejection::PartnerRequired(l.account.clone()));
        }
        if l.amount.is_zero() {
            return Err(Rejection::ZeroAmount { line: i + 1 });
        }
        check_scale(cfg, &j.currency, l.amount)?;
        sum = sum.checked_add(l.amount).ok_or(Rejection::Overflow)?;
        // Code: typed, determined from the class, from the original, or the default.
        let mut code = lt.as_ref().and_then(|t| t.code.clone()).filter(|c| !c.is_empty());
        if code.is_none() {
            if let Some(class) = lt.as_ref().and_then(|t| t.class.clone()) {
                let kind = kind_for_line(cfg, &l.account, &partner_kinds)?;
                let lbp = lt.as_ref().and_then(|t| t.business_place.clone()).or_else(|| bp.clone());
                code = Some(crate::tax_gst::determine_code(
                    cfg,
                    kind,
                    lbp.as_deref(),
                    partner.as_deref(),
                    pos.as_deref(),
                    Some(class.as_str()),
                    h.lut.is_some(),
                )?);
            } else if lt.is_some() && !tax_only_line {
                if let Some(o) = original {
                    code = code_from_original(o, &l.account);
                }
                if code.is_none() {
                    return refuse(TaxRefusal::CodeRequired { account: l.account.clone() });
                }
            }
        }
        let mut ln = new_line(if tax_only_line { LineRole::Tax } else { LineRole::Entered }, l.account.clone());
        // Accounts that need a code: optional ones take the non-taxable default (TAX-015/171).
        if code.is_none() && !is_partner && !is_tax_account {
            if let Some(c) = cat {
                if !matches!(c.category, TaxCategory::InputTax | TaxCategory::OutputTax) {
                    let default = match &c.category {
                        TaxCategory::Fixed(f) => Some(f.clone()),
                        TaxCategory::InputOnly => cfg.tax.default_input_code.clone(),
                        TaxCategory::OutputOnly => cfg.tax.default_output_code.clone(),
                        _ => {
                            if partner_kinds.contains(&AccountKind::Customer) {
                                cfg.tax.default_output_code.clone()
                            } else {
                                cfg.tax.default_input_code.clone()
                            }
                        }
                    };
                    if !c.code_optional && !matches!(c.category, TaxCategory::Fixed(_)) {
                        return refuse(TaxRefusal::CodeRequired { account: l.account.clone() });
                    }
                    code = default;
                }
            }
        }
        check_line_code(cfg, &l.account, acc, ln.role, if tax_only_line { None } else { code.as_deref() }, is_partner, h.down_payment).map_err(
            |e| match e {
                Rejection::FieldRequired { field, .. } => Rejection::FieldRequired { line: u32::try_from(i + 1).unwrap_or(0), field },
                Rejection::FieldStatusConflict { field, .. } => Rejection::FieldStatusConflict { line: u32::try_from(i + 1).unwrap_or(0), field },
                e => e,
            },
        )?;
        if let Some(c) = &code {
            used_codes.insert(c.clone());
        }
        ln.partner = l.partner.clone();
        ln.cost_center = l.cost_center.clone().filter(|x| !x.is_empty());
        // Cost objects and trading partner as a plain journal keeps them.
        ln.controlling = l.controlling.clone().filter(|a| !a.is_empty());
        ln.trading_partner = l.trading_partner.clone().filter(|x| !x.is_empty());
        ln.profit_center = l.profit_center.clone();
        ln.segment = l.segment.clone();
        ln.functional_area = l.functional_area.clone();
        ln.attrs = l.attrs.clone();
        ln.assignment = l.assignment.clone().filter(|x| !x.is_empty());
        ln.text = l.text.clone().filter(|x| !x.is_empty());
        ln.terms = l.terms.clone().filter(|x| !x.is_empty());
        ln.baseline = l.baseline;
        ln.invoice_ref = l.invoice_ref.clone();
        ln.payment_method = l.payment_method.clone().filter(|x| !x.is_empty());
        ln.quantity = lt.as_ref().and_then(|t| t.quantity);
        ln.doc = l.amount;
        ln.local = match j.rate {
            Some(r) => round_to(mul(l.amount, r)?, dl),
            None => translate_rt(cfg, rt, l.amount, &j.currency, &cfg.local_currency, tdate)?,
        };
        ln.group = to_group(cfg, rt, l.amount, ln.local, &j.currency, tdate)?;
        ln.tax_code = code.clone();
        if tax_only_line {
            if let Some(t) = &lt {
                tax_only.push((i, t.clone()));
            }
            ln.tax_code = lt.as_ref().and_then(|t| t.code.clone());
        }
        gross.push(h.gross && code.is_some() && !tax_only_line);
        lt_list.push(lt);
        lines.push(ln);
    }
    if h.down_payment && !lines.iter().any(|l| l.tax_code.is_some() && partner_kind_of(cfg, l).is_some()) {
        return refuse(TaxRefusal::DataRequired("tax code on the advance (partner line)"));
    }
    // Swapped codes on partner documents warn (TAX-172).
    for c in &used_codes {
        let tc = tax_code(cfg, c)?;
        if !tc.reverse_charge {
            if tc.kind == TaxKind::Input && partner_kinds.contains(&AccountKind::Customer) {
                messages.push(engine_message("TAX172", format!("input tax code {c} on a customer document")));
            }
            if tc.kind == TaxKind::Output && partner_kinds.contains(&AccountKind::Vendor) {
                messages.push(engine_message("TAX172", format!("output tax code {c} on a vendor document")));
            }
        }
    }
    if !used_codes.is_empty() || !tax_only.is_empty() {
        check_tax_period(cfg, tax_date)?;
    }
    // Statutory GST data (TAX-017, 180).
    let gst = used_codes.iter().any(|c| cfg.tax.codes.get(c).is_some_and(|x| x.gst))
        || tax_only.iter().any(|(_, t)| t.code.as_ref().is_some_and(|c| cfg.tax.codes.get(c).is_some_and(|x| x.gst)));
    let doc_kind = crate::tax_gst::doc_kind(cfg, h, &lines, &used_codes, original.is_some())?;
    let mut lut = h.lut.clone();
    for c in &used_codes {
        if tax_code(cfg, c)?.lut_required {
            if lut.as_deref().is_none_or(str::is_empty) {
                return refuse(TaxRefusal::DataRequired("LUT / bond reference"));
            }
        } else if lut.is_some() && used_codes.len() == 1 {
            lut = None;
        }
    }
    if gst {
        crate::tax_gst::check_gst_data(cfg, bp.as_deref(), partner.as_deref(), pos.as_deref(), &used_codes, &lines, &lt_list)?;
    }

    // Tax exchange rate and discount base.
    let tax_factor = tax_factor_for(cfg, rt, &j.currency, j.date, tax_date, h.tax_rate)?;
    let discount_pct = if cfg.tax.tax_base_net_of_discount || crate::tax_jurisdiction::any_base_net_of_discount(cfg) {
        crate::tax_gst::first_discount(cfg, &lines)?
    } else {
        None
    };
    let ctx = TaxContext {
        currency: &j.currency,
        rt,
        translation_date: tdate,
        tax_date,
        rate_date,
        tax_factor,
        business_place: bp.clone(),
        doc_kind,
        down_payment: h.down_payment,
        discount_pct,
    };
    // Rates typed on the document: base lines were translated with it.
    let mut ctx_rate = ctx.clone();
    if j.rate.is_some() && tax_factor.is_none() {
        ctx_rate.tax_factor = j.rate;
    }
    let res = apply_to_lines(cfg, &ctx_rate, &mut lines, &gross, &lt_list, &h.manual)?;
    let mut items = res.items;
    lines.extend(res.lines);
    // Tax-only lines (TAX-009): the amount must be the code's tax on the stated base.
    for (i, t) in &tax_only {
        let Some(code) = t.code.clone() else {
            return refuse(TaxRefusal::CodeRequired { account: j.lines.get(*i).map(|l| l.account.clone()).unwrap_or_default() });
        };
        let c = check_code_valid(cfg, &code, tax_date)?;
        let base = t.base.unwrap_or_default();
        let dd = decimals(cfg, &j.currency)?;
        let Some(l) = lines.get(*i).cloned() else { continue };
        let amounts = compute(cfg, &code, rate_date, base, t.quantity, dd)?;
        let mut hit = None;
        for a in &amounts {
            let credit = l.doc < Decimal::ZERO;
            let k = if c.deferred { format!("{}:DEF", a.key) } else { a.key.clone() };
            if tax_account(cfg, &k, &code, credit).is_ok_and(|acc| acc == l.account) {
                hit = Some(a.clone());
                break;
            }
        }
        let a = hit.ok_or_else(|| Rejection::Tax(TaxRefusal::NoTaxAccount { key: format!("account {}", l.account), code: code.clone() }))?;
        let tol = c.tolerance_abs.unwrap_or_else(|| minor(dd));
        let calculated = match h.tax_only_unit {
            Some(u) if u > Decimal::ZERO => round_tax(a.tax, dd, TaxRounding::Commercial, Some(u))?,
            _ => a.tax,
        };
        if (calculated - l.doc).abs() > tol {
            return refuse(TaxRefusal::Deviation { code: code.clone(), calculated, entered: l.doc });
        }
        let lbp = t.business_place.clone().or_else(|| bp.clone());
        let base_local = match tax_factor.or(j.rate) {
            Some(f) => round_to(mul(base, f)?, dl),
            None => translate_rt(cfg, rt, base, &j.currency, &cfg.local_currency, tdate)?,
        };
        let base_group = to_group(cfg, rt, base, base_local, &j.currency, tdate)?;
        let comp = c.components.get(a.component);
        items.push(clean_item(
            TaxItem {
                code: code.clone(),
                key: a.key.clone(),
                head: a.head.clone(),
                kind: c.kind,
                rate: a.rate,
                base_doc: base,
                base_local,
                base_group,
                tax_doc: l.doc,
                tax_local: l.local,
                tax_group: l.group,
                account: Some(l.account.clone()),
                posting: TaxPosting::Separate,
                tax_date,
                registration: registration(cfg, lbp.as_deref()).map(|r| r.gstin.clone()),
                business_place: lbp,
                item: ItemKind::Normal,
                supply: c.supply,
                reverse_charge: c.reverse_charge,
                cash_only: c.reverse_charge && comp.is_some_and(|x| x.negative),
                deferred: if c.deferred { Some(Deferral::Cash) } else { None },
                manual: (a.tax - l.doc).abs() > Decimal::ZERO,
                hsn: t.hsn.clone(),
                quantity: t.quantity,
                source: None,
                advance: None,
                offset_account: None,
                doc_kind,
                jurisdiction: None,
            },
            dd,
            dl,
            decimals(cfg, &cfg.group_currency)?,
        ));
    }
    let mut events = Vec::new();
    // Advance tax reversed by the final invoice (TAX-081).
    for adv in &h.advances {
        let (ls, its) = advance_reversal(cfg, st, adv, tax_date)?;
        lines.extend(ls);
        items.extend(its);
        events.push(TaxEvent::AdvanceReversed { document: adv.clone() });
    }
    // Withholding at invoice (TAX-140..164).
    let wht = crate::withholding::at_invoice(cfg, st, j, h, &mut lines, &items)?;
    // Tax exchange difference (TAX-111): what the tax rate leaves beyond rounding.
    exchange_difference(cfg, &mut lines)?;
    let sd: Decimal = lines.iter().map(|l| l.doc).sum();
    if !sd.is_zero() {
        return Err(Rejection::Unbalanced { currency: j.currency.clone(), difference: sd });
    }
    let tax_data = if items.is_empty() && h.business_place.is_none() && !gst {
        None
    } else {
        Some(TaxData {
            tax_date,
            rate_date: (rate_date != tax_date).then_some(rate_date),
            business_place: bp.clone(),
            registration: registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
            partner: partner.clone(),
            partner_gstin: partner.as_ref().and_then(|p| cfg.tax.partners.get(p)).and_then(|p| p.gstin.clone()),
            place_of_supply: pos.clone().or_else(|| partner.as_ref().and_then(|p| cfg.tax.partners.get(p)).and_then(|p| p.state.clone())),
            doc_kind,
            lut,
            original: h.original.clone(),
        })
    };
    Ok(Draft {
        doc_type: j.doc_type.clone(),
        date: j.date,
        currency: j.currency.clone(),
        text: j.text.clone(),
        lines,
        import: j.import,
        reference: j.reference.clone(),
        special_period: j.special_period,
        number: j.number.clone(),
        messages,
        tax_items: items,
        tax_data,
        wht_items: wht,
        tax_events: events,
        ..Draft::default()
    })
}

/// A local-currency difference larger than translation rounding (tax at its own rate) goes
/// to the exchange-difference account (TAX-111).
pub(crate) fn exchange_difference(cfg: &Config, lines: &mut Vec<Line>) -> R<()> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let sl: Decimal = lines.iter().map(|l| l.local).sum();
    let n = Decimal::from(lines.len() + 1);
    if sl.abs() > n * minor(dl) {
        let acc = crate::engine::determine_side(cfg, AutoKey::ExchangeDifference, None, sl > Decimal::ZERO)?;
        let mut x = new_line(LineRole::ExchangeDifference, acc);
        x.local = -sl;
        x.group = Decimal::ZERO;
        lines.push(x);
    }
    Ok(())
}

/// Lines and items that reverse the tax of an advance (its own and any rate-change items).
pub(crate) fn advance_reversal(cfg: &Config, st: &State, adv: &str, tax_date: Date) -> R<(Vec<Line>, Vec<TaxItem>)> {
    let d = st.documents.get(adv).ok_or_else(|| Rejection::DocumentNotFound(adv.to_string()))?;
    if st.reversed.contains(adv) {
        return refuse(TaxRefusal::AlreadyDone(format!("advance {adv} is reversed")));
    }
    if let Some(by) = st.tax.advances_reversed.get(adv) {
        return refuse(TaxRefusal::AlreadyDone(format!("advance {adv} tax reversed by {by}")));
    }
    let mut sources: Vec<&TaxItem> = d.tax_items.iter().filter(|t| t.item == ItemKind::DownPayment).collect();
    if sources.is_empty() {
        return refuse(TaxRefusal::NotFound(format!("no advance tax on {adv}")));
    }
    for n in &st.order {
        if let Some(o) = st.documents.get(n) {
            if st.reversed.contains(n) || o.reverses.is_some() {
                continue;
            }
            sources.extend(o.tax_items.iter().filter(|t| t.advance.as_deref() == Some(adv) && t.item == ItemKind::RateChange));
        }
    }
    let (dd, dl, dg) = (decimals(cfg, &d.currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for t in sources {
        if let Some(acc) = &t.account {
            let mut l = new_line(LineRole::Tax, acc.clone());
            l.tax_code = Some(t.code.clone());
            (l.doc, l.local, l.group) = (-t.tax_doc, -t.tax_local, -t.tax_group);
            lines.push(l);
        }
        if let Some(acc) = &t.offset_account {
            let mut l = new_line(LineRole::Tax, acc.clone());
            l.tax_code = Some(t.code.clone());
            (l.doc, l.local, l.group) = (t.tax_doc, t.tax_local, t.tax_group);
            lines.push(l);
        }
        let mut m = negate_item(t);
        m.item = ItemKind::AdvanceReversal;
        m.advance = Some(adv.to_string());
        m.tax_date = tax_date;
        items.push(clean_item(m, dd, dl, dg));
    }
    Ok((lines, items))
}

pub(crate) fn negate_item(t: &TaxItem) -> TaxItem {
    TaxItem {
        base_doc: -t.base_doc,
        base_local: -t.base_local,
        base_group: -t.base_group,
        tax_doc: -t.tax_doc,
        tax_local: -t.tax_local,
        tax_group: -t.tax_group,
        ..t.clone()
    }
}

fn zero_clean(v: Decimal) -> Decimal {
    let mut v = v;
    if v.is_zero() {
        v.set_sign_positive(true);
    }
    v
}

/// Reversal: the tax items mirrored (TAX-130).
pub(crate) fn mirror_items(orig: &Document) -> Vec<TaxItem> {
    orig.tax_items
        .iter()
        .map(|t| {
            let mut m = negate_item(t);
            for v in [&mut m.base_doc, &mut m.base_local, &mut m.base_group, &mut m.tax_doc, &mut m.tax_local, &mut m.tax_group] {
                *v = zero_clean(*v);
            }
            m
        })
        .collect()
}

/// A document may be reversed unless an e-invoice is active for it (TAX-181) or it records
/// events that are corrected by new events instead.
pub(crate) fn check_reversal(_cfg: &Config, st: &State, orig: &Document) -> R<()> {
    if let Some(e) = st.tax.einvoice.get(&orig.number) {
        if e.cancelled.is_none() {
            return refuse(TaxRefusal::EInvoiceActive(orig.number.clone()));
        }
    }
    for e in &orig.tax_events {
        if matches!(
            e,
            TaxEvent::EInvoice { .. }
                | TaxEvent::EInvoiceCancelled { .. }
                | TaxEvent::JobWorkOut { .. }
                | TaxEvent::JobWorkBack { .. }
                | TaxEvent::CustomerCertificate { .. }
        ) {
            return refuse(TaxRefusal::Unsupported("statutory events are corrected by a new event, not reversed"));
        }
    }
    if let Some(by) = st.tax.advances_reversed.get(&orig.number) {
        return refuse(TaxRefusal::AlreadyDone(format!("advance tax already reversed by {by}")));
    }
    Ok(())
}

/// Events of a reversal: each event of the original undone; certificates of reversed
/// withholding cancelled (TAX-156).
pub(crate) fn reversal_events(st: &State, orig: &Document) -> Vec<TaxEvent> {
    let mut out = Vec::new();
    for e in &orig.tax_events {
        let undo = match e {
            TaxEvent::Reported { item, .. } => Some(TaxEvent::Unreported { item: item.clone() }),
            TaxEvent::AdvanceReversed { document } => Some(TaxEvent::AdvanceRestored { document: document.clone() }),
            TaxEvent::Itc180Reversed { document } => Some(TaxEvent::Itc180Undone { document: document.clone() }),
            TaxEvent::Itc180Reclaimed { document } => Some(TaxEvent::Itc180ReclaimUndone { document: document.clone() }),
            TaxEvent::Gstr2bMatched { document } => Some(TaxEvent::Gstr2bUnmatched { document: document.clone() }),
            TaxEvent::JobWorkDeemed { challan } => Some(TaxEvent::JobWorkReopened { challan: challan.clone() }),
            TaxEvent::Challan { item, .. } => Some(TaxEvent::ChallanRemoved { item: item.clone() }),
            TaxEvent::Certificate { number, .. } => Some(TaxEvent::CertificateCancelled { number: number.clone() }),
            _ => None,
        };
        if let Some(u) = undo {
            if !out.contains(&u) {
                out.push(u);
            }
        }
    }
    for (i, _) in orig.wht_items.iter().enumerate() {
        let r = TaxRef { document: orig.number.clone(), index: u32::try_from(i).unwrap_or(u32::MAX) };
        if let Some(n) = st.tax.certificates.get(&r) {
            let u = TaxEvent::CertificateCancelled { number: n.clone() };
            if !out.contains(&u) && !st.tax.cancelled_certificates.contains(n) {
                out.push(u);
            }
        }
    }
    out
}

/// Tax accounts are kept in company currency and not revalued (TAX-112).
pub(crate) fn check_valuation(cfg: &Config, acc: &str) -> R<()> {
    if cfg.tax.accounts.get(acc).is_some_and(|a| a.category.is_tax_account()) {
        return refuse(TaxRefusal::Unsupported("tax accounts are not revalued"));
    }
    Ok(())
}

// ---------------------------------------------------------------- order invoice and credit

fn three(cfg: &Config, rt: &str, doc: Decimal, cur: &str, date: Date) -> R<(Decimal, Decimal, Decimal)> {
    let l = translate_rt(cfg, rt, doc, cur, &cfg.local_currency, date)?;
    let g = to_group(cfg, rt, doc, l, cur, date)?;
    Ok((doc, l, g))
}

/// Share of a value difference the stock takes for an order line (as price variances).
fn coverage(cfg: &Config, st: &State, material: &str, plant: &str, quantity: Decimal) -> R<Decimal> {
    let have = st.stock_of(material, plant);
    if crate::engine::standard_price(cfg, st, material, plant)?.is_some() || quantity <= Decimal::ZERO || have.quantity <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    Ok(if have.quantity >= quantity { Decimal::ONE } else { div(have.quantity, quantity)? })
}

/// Tax on an order-based document (invoice or credit) built by another module: the whole
/// net amount is one taxed unit; the vendor line takes the tax; non-deductible distributed
/// tax goes to stock by coverage and the rest to price differences (TAX-031, 035, 038).
fn tax_on_order_document(cfg: &Config, st: &State, d: &mut Draft, code: &str, h: &TaxHeader, costs: &[CostLine], order: (&str, Decimal)) -> R<()> {
    let (po, quantity) = order;
    let tax_date = h.tax_date.unwrap_or(d.date);
    let rate_date = rate_date_for(cfg, d.date, h)?;
    check_tax_period(cfg, tax_date)?;
    let c = check_code_valid(cfg, code, tax_date)?;
    if c.kind != TaxKind::Input {
        return refuse(TaxRefusal::CodeNotAllowed {
            account: "vendor invoice".into(),
            code: code.to_string(),
            reason: "an invoice from a vendor takes input codes",
        });
    }
    let cur = d.currency.clone();
    let rt = rt_for(cfg, &d.doc_type).to_string();
    let (dd, dl, dg) = (decimals(cfg, &cur)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let vi = d.lines.iter().position(|l| l.role == LineRole::Vendor).ok_or(Rejection::Internal("order document without vendor line".into()))?;
    let vendor = d.lines.get(vi).cloned().ok_or(Rejection::Internal("vendor line".into()))?;
    // Work lines: [0] the order value (stand-in for the goods lines), then the cost lines.
    let mut work: Vec<Line> = Vec::new();
    let mut base_line = new_line(LineRole::Entered, String::new());
    (base_line.doc, base_line.local, base_line.group) = (-vendor.doc, -vendor.local, -vendor.group);
    base_line.tax_code = Some(code.to_string());
    work.push(base_line);
    let mut cost_lines = Vec::new();
    for cl in costs {
        let acc = account(cfg, &cl.account)?;
        check_scale(cfg, &cur, cl.amount)?;
        if acc.automatic_only || acc.kind != AccountKind::Gl {
            return Err(Rejection::AutomaticOnly(cl.account.clone()));
        }
        check_line_code(cfg, &cl.account, acc, LineRole::Entered, Some(&cl.code), false, false)?;
        let mut l = new_line(LineRole::Entered, cl.account.clone());
        let sign = if vendor.doc < Decimal::ZERO { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
        (l.doc, l.local, l.group) = three(cfg, &rt, cl.amount * sign, &cur, d.date)?;
        l.tax_code = Some(cl.code.clone());
        l.cost_center = cl.cost_center.clone();
        l.text = cl.text.clone();
        l.po = Some(po.to_string());
        work.push(l.clone());
        cost_lines.push(l);
    }
    let tax_factor = tax_factor_for(cfg, &rt, &cur, d.date, tax_date, h.tax_rate)?;
    let bp = h.business_place.clone().or_else(|| cfg.tax.default_business_place.clone());
    let ctx = TaxContext {
        currency: &cur,
        rt: &rt,
        translation_date: d.date,
        tax_date,
        rate_date,
        tax_factor,
        business_place: bp.clone(),
        doc_kind: None,
        down_payment: false,
        discount_pct: None,
    };
    let before: Vec<(Decimal, Decimal, Decimal)> = work.iter().map(|l| (l.doc, l.local, l.group)).collect();
    let res = apply_to_lines(cfg, &ctx, &mut work, &[], &[], &h.manual)?;
    // Distributed tax on the order value: stock by coverage, rest price differences.
    let (od, ol, og) = before.first().copied().unwrap_or_default();
    let w0 = work.first().cloned().unwrap_or_else(|| new_line(LineRole::Entered, String::new()));
    let nd = (w0.doc - od, w0.local - ol, w0.group - og);
    if !(nd.0.is_zero() && nd.1.is_zero() && nd.2.is_zero()) {
        let open = st.open_receipts.get(po).ok_or_else(|| Rejection::NoOpenGoodsReceipt(po.to_string()))?;
        let matched = if vendor.doc < Decimal::ZERO { quantity.min(open.quantity.max(Decimal::ZERO)) } else { quantity };
        let ratio = coverage(cfg, st, &open.material, &open.plant, matched)?;
        let class = crate::valuation::class_for(cfg, &open.material, Some(&open.plant))?;
        let have = st.stock_of(&open.material, &open.plant);
        let mut s = (round_to(mul(nd.0, ratio)?, dd), round_to(mul(nd.1, ratio)?, dl), round_to(mul(nd.2, ratio)?, dg));
        if !ratio.is_zero() && have.local + s.1 < Decimal::ZERO {
            s.1 = -have.local;
        }
        if !ratio.is_zero() && have.group + s.2 < Decimal::ZERO {
            s.2 = -have.group;
        }
        let p = (nd.0 - s.0, nd.1 - s.1, nd.2 - s.2);
        let tag = |mut l: Line| {
            l.po = Some(po.to_string());
            l.material = Some(open.material.clone());
            l.plant = Some(open.plant.clone());
            l.tax_code = Some(code.to_string());
            l
        };
        if !(s.0.is_zero() && s.1.is_zero() && s.2.is_zero()) {
            let mut sl = tag(new_line(LineRole::Stock, crate::engine::determine(cfg, AutoKey::Stock, Some(&class))?));
            (sl.doc, sl.local, sl.group) = s;
            d.lines.push(sl);
            if !s.1.is_zero() || !s.2.is_zero() {
                d.stock.push(StockDelta {
                    material: open.material.clone(),
                    plant: open.plant.clone(),
                    quantity: Decimal::ZERO,
                    local: s.1,
                    group: s.2,
                });
                d.material_movement = true;
            }
        }
        if !(p.0.is_zero() && p.1.is_zero() && p.2.is_zero()) {
            let mut pl = tag(new_line(LineRole::PriceDifference, crate::engine::determine(cfg, AutoKey::PriceDifference, Some(&class))?));
            (pl.doc, pl.local, pl.group) = p;
            d.lines.push(pl);
        }
    }
    // Cost lines (with their own distributed tax already added).
    for l in work.iter().skip(1) {
        d.lines.push(l.clone());
    }
    d.lines.extend(res.lines);
    // The vendor takes base + tax of everything.
    let others: (Decimal, Decimal, Decimal) = d
        .lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != vi)
        .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, (_, l)| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    if let Some(v) = d.lines.get_mut(vi) {
        v.doc = -others.0;
        v.local = -others.1;
        v.group = -others.2;
    }
    d.tax_items.extend(res.items);
    d.tax_data = Some(TaxData {
        tax_date,
        rate_date: (rate_date != tax_date).then_some(rate_date),
        business_place: bp.clone(),
        registration: registration(cfg, bp.as_deref()).map(|r| r.gstin.clone()),
        partner: vendor.partner.clone(),
        partner_gstin: vendor.partner.as_ref().and_then(|p| cfg.tax.partners.get(p)).and_then(|p| p.gstin.clone()),
        place_of_supply: None,
        doc_kind: None,
        lut: None,
        original: None,
    });
    Ok(())
}

fn vendor_invoice(cfg: &Config, st: &State, r: &TaxedVendorInvoice) -> R<Draft> {
    let mut d = crate::engine::vendor_invoice(cfg, st, &r.invoice)?;
    tax_on_order_document(cfg, st, &mut d, &r.code, &r.header, &r.costs, (&r.invoice.po, r.invoice.quantity))?;
    let wht = crate::withholding::on_draft(cfg, st, &mut d, &r.header)?;
    d.wht_items = wht;
    exchange_difference(cfg, &mut d.lines)?;
    Ok(d)
}

/// Code of the order's last invoice (default for credits).
fn order_code(st: &State, po: &str) -> Option<String> {
    st.order.iter().rev().filter_map(|n| st.documents.get(n)).find_map(|d| {
        let on_order = d.lines.iter().any(|l| l.role == LineRole::Vendor && l.po.as_deref() == Some(po));
        if on_order && d.reverses.is_none() && !st.reversed.contains(&d.number) {
            d.tax_items.iter().find(|t| t.item == ItemKind::Normal).map(|t| t.code.clone())
        } else {
            None
        }
    })
}

fn vendor_credit(cfg: &Config, st: &State, r: &TaxedVendorCredit) -> R<Draft> {
    let mut d = crate::materials::vendor_credit(cfg, st, &r.credit)?;
    let code = r
        .code
        .clone()
        .or_else(|| order_code(st, &r.credit.po))
        .ok_or_else(|| Rejection::Tax(TaxRefusal::CodeRequired { account: r.credit.vendor_account.clone() }))?;
    tax_on_order_document(cfg, st, &mut d, &code, &r.header, &[], (&r.credit.po, r.credit.quantity))?;
    let wht = crate::withholding::on_draft(cfg, st, &mut d, &r.header)?;
    d.wht_items = wht;
    exchange_difference(cfg, &mut d.lines)?;
    Ok(d)
}

// ---------------------------------------------------------------- clearing

/// Net amount of an open item: gross less its share of the document's tax (TAX-071).
pub(crate) fn item_net(cfg: &Config, st: &State, it: &ItemRef, l: &Line) -> R<Decimal> {
    let Some(d) = st.documents.get(&it.document) else { return Ok(l.doc) };
    let tax: Decimal =
        d.tax_items.iter().filter(|t| t.item == ItemKind::Normal && t.posting != TaxPosting::NoPosting && !t.reverse_charge).map(|t| t.tax_doc).sum();
    if tax.is_zero() {
        return Ok(l.doc);
    }
    let partner_total: Decimal = d.lines.iter().filter(|x| x.open_item && x.account == l.account).map(|x| x.doc).sum();
    if partner_total.is_zero() {
        return Ok(l.doc);
    }
    let dd = decimals(cfg, &d.currency)?;
    Ok(l.doc + round_to(div(mul(tax, l.doc)?, partner_total)?, dd))
}

/// Discount base of an item: gross, or net of tax when the company says so.
pub(crate) fn discount_basis(cfg: &Config, st: &State, it: &ItemRef, l: &Line) -> R<Decimal> {
    // Jurisdictions with their own discount base (TAX-020).
    if let Some(b) = crate::tax_jurisdiction::discount_basis(cfg, st, it, l)? {
        return Ok(b);
    }
    match cfg.tax.discount_base {
        DiscountBase::Gross => Ok(l.doc),
        DiscountBase::Net => item_net(cfg, st, it, l),
    }
}

/// After a clearing is built: tax correction on cash discount (TAX-073/075) and tax on a
/// payment difference whose reason carries a code (TAX-076).
pub(crate) fn after_clearing(cfg: &Config, st: &State, r: &Clearing, d: &mut Draft) -> R<()> {
    let rt = rt_for(cfg, &r.doc_type).to_string();
    let cur = r.currency.clone();
    let (dd, dl, dg) = (decimals(cfg, &cur)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    if cfg.tax.discount_tax_adjustment {
        if let Some(di) = d.lines.iter().position(|l| l.role == LineRole::Discount) {
            if cfg.tax.discount_base == DiscountBase::Net {
                return refuse(TaxRefusal::Unsupported("tax adjustment needs the gross discount base"));
            }
            let disc = d.lines.get(di).map(|l| l.doc).unwrap_or_default();
            // Gross of the cleared items that carry tax, and their relevant tax items.
            let mut gross_total = Decimal::ZERO;
            let mut parts: Vec<(TaxItem, Decimal, Decimal)> = Vec::new();
            for it in &r.items {
                let Some(doc) = st.documents.get(&it.document) else { continue };
                let Some(l) = doc.lines.iter().find(|x| x.no == it.line) else { continue };
                gross_total += l.doc;
                let partner_total: Decimal = doc.lines.iter().filter(|x| x.open_item && x.account == l.account).map(|x| x.doc).sum();
                for t in doc.tax_items.iter().filter(|t| t.item == ItemKind::Normal && t.posting == TaxPosting::Separate && t.deferred.is_none()) {
                    let relevant =
                        cfg.tax.codes.get(&t.code).and_then(|c| c.components.iter().find(|x| x.key == t.key)).is_none_or(|x| x.discount_relevant);
                    // A jurisdiction whose discount is on the net amount: no tax in the discount.
                    let gross_discount = crate::tax_jurisdiction::item_discount_base(cfg, t) == DiscountBase::Gross;
                    if relevant && gross_discount {
                        parts.push((t.clone(), l.doc, partner_total));
                    }
                }
            }
            let mut corr_total = Decimal::ZERO;
            let mut new_lines = Vec::new();
            for (t, item_doc, partner_total) in parts {
                if gross_total.is_zero() || partner_total.is_zero() {
                    continue;
                }
                // Discount share of this item, then the tax part of it.
                let item_disc = div(mul(disc, item_doc)?, gross_total)?;
                let f = div(item_disc, partner_total)?;
                let corr = round_to(-mul(t.tax_doc, f)?, dd);
                let base = round_to(-mul(t.base_doc, f)?, dd);
                if corr.is_zero() {
                    continue;
                }
                let (cd, cl, cg) = three(cfg, &rt, corr, &cur, r.date)?;
                let (bd, bl, bg) = three(cfg, &rt, base, &cur, r.date)?;
                let acc = t.account.clone().ok_or(Rejection::Internal("tax item without account".into()))?;
                let mut l = new_line(LineRole::Tax, acc.clone());
                l.tax_code = Some(t.code.clone());
                (l.doc, l.local, l.group) = (cd, cl, cg);
                new_lines.push(l);
                corr_total += cd;
                d.tax_items.push(clean_item(
                    TaxItem {
                        base_doc: bd,
                        base_local: bl,
                        base_group: bg,
                        tax_doc: cd,
                        tax_local: cl,
                        tax_group: cg,
                        account: Some(acc),
                        tax_date: r.date,
                        item: ItemKind::DiscountAdjustment,
                        manual: false,
                        ..t.clone()
                    },
                    dd,
                    dl,
                    dg,
                ));
            }
            if !corr_total.is_zero() {
                if let Some(l) = d.lines.get_mut(di) {
                    l.doc -= corr_total;
                    l.local = translate_rt(cfg, &rt, l.doc, &cur, &cfg.local_currency, r.date)?;
                    l.group = to_group(cfg, &rt, l.doc, l.local, &cur, r.date)?;
                }
                d.lines.extend(new_lines);
            }
        }
    }
    // Payment difference with a tax code (TAX-076): each difference line whose reason carries
    // a tax code (the clearing's reason, or the reasons a difference is split over).
    let taxed: Vec<(usize, String)> = d
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.role == LineRole::PaymentDifference)
        .filter_map(|(i, l)| l.reason.as_ref().and_then(|x| cfg.tax.reason_codes.get(x)).map(|c| (i, c.clone())))
        .collect();
    for (pi, code) in taxed {
        let mut work = vec![d.lines.get(pi).cloned().unwrap_or_else(|| new_line(LineRole::PaymentDifference, String::new()))];
        if let Some(w) = work.first_mut() {
            w.tax_code = Some(code);
        }
        let ctx = TaxContext {
            currency: &cur,
            rt: &rt,
            translation_date: r.date,
            tax_date: r.date,
            rate_date: r.date,
            tax_factor: None,
            business_place: cfg.tax.default_business_place.clone(),
            doc_kind: None,
            down_payment: false,
            discount_pct: None,
        };
        let res = apply_to_lines(cfg, &ctx, &mut work, &[true], &[], &[])?;
        if let (Some(l), Some(w)) = (d.lines.get_mut(pi), work.first()) {
            (l.doc, l.local, l.group, l.tax_code) = (w.doc, w.local, w.group, w.tax_code.clone());
        }
        d.lines.extend(res.lines);
        d.tax_items.extend(res.items);
    }
    Ok(())
}

/// Payment with charges (tax on the charges) and withholding at payment (TAX-077, 141, 149).
fn payment(cfg: &Config, st: &State, r: &TaxPayment) -> R<Draft> {
    let mut d = crate::clearing::clearing(cfg, st, &r.clearing)?;
    after_clearing(cfg, st, &r.clearing, &mut d)?;
    let pi = d.lines.iter().position(|l| l.role == LineRole::Payment).ok_or(Rejection::Tax(TaxRefusal::DataRequired("bank line")))?;
    let first_new = d.lines.len();
    let rt = rt_for(cfg, &r.clearing.doc_type).to_string();
    let cur = r.clearing.currency.clone();
    if !r.charges.is_empty() {
        let mut work = Vec::new();
        for c in &r.charges {
            let acc = account(cfg, &c.account)?;
            check_scale(cfg, &cur, c.amount)?;
            check_line_code(cfg, &c.account, acc, LineRole::Entered, Some(&c.code), false, false)?;
            let mut l = new_line(LineRole::Entered, c.account.clone());
            (l.doc, l.local, l.group) = three(cfg, &rt, c.amount, &cur, r.clearing.date)?;
            l.tax_code = Some(c.code.clone());
            l.cost_center = c.cost_center.clone();
            l.text = c.text.clone();
            work.push(l);
        }
        let ctx = TaxContext {
            currency: &cur,
            rt: &rt,
            translation_date: r.clearing.date,
            tax_date: r.clearing.date,
            rate_date: r.clearing.date,
            tax_factor: None,
            business_place: cfg.tax.default_business_place.clone(),
            doc_kind: None,
            down_payment: false,
            discount_pct: None,
        };
        let res = apply_to_lines(cfg, &ctx, &mut work, &[], &[], &[])?;
        d.lines.extend(work);
        d.lines.extend(res.lines);
        d.tax_items.extend(res.items);
    }
    let wht = crate::withholding::at_payment(cfg, st, r, &mut d)?;
    d.wht_items.extend(wht);
    let (nd, nl, ng) =
        d.lines.iter().skip(first_new).fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    if let Some(p) = d.lines.get_mut(pi) {
        p.doc -= nd;
        p.local -= nl;
        p.group -= ng;
        if p.doc.is_zero() || (p.doc > Decimal::ZERO) != (p.doc + nd > Decimal::ZERO) {
            return Err(Rejection::NotPositive("payment amount after withholding and charges"));
        }
    }
    if !d.tax_items.is_empty() && d.tax_data.is_none() {
        d.tax_data = Some(TaxData {
            tax_date: r.clearing.date,
            rate_date: None,
            business_place: cfg.tax.default_business_place.clone(),
            registration: registration(cfg, cfg.tax.default_business_place.as_deref()).map(|x| x.gstin.clone()),
            partner: r.clearing.partner.clone(),
            partner_gstin: None,
            place_of_supply: None,
            doc_kind: None,
            lut: None,
            original: None,
        });
    }
    Ok(d)
}

/// Entry point for `Request::Tax`.
pub(crate) fn post(cfg: &Config, st: &State, r: &TaxRequest) -> R<Draft> {
    match r {
        TaxRequest::Journal(j) => journal(cfg, st, &j.journal, &j.header),
        TaxRequest::VendorInvoice(v) => vendor_invoice(cfg, st, v),
        TaxRequest::VendorCredit(v) => vendor_credit(cfg, st, v),
        TaxRequest::Payment(p) => payment(cfg, st, p),
        TaxRequest::Return(x) => crate::tax_gst::post_return(cfg, st, x),
        TaxRequest::Settlement(x) => crate::tax_gst::settlement(cfg, st, x),
        TaxRequest::Transfer(x) => crate::tax_gst::code_transfer(cfg, st, x),
        TaxRequest::Deferred(x) => crate::tax_gst::deferred_run(cfg, st, x),
        TaxRequest::RateChange(x) => crate::tax_gst::rate_change(cfg, st, x),
        TaxRequest::Itc180(x) => crate::tax_gst::itc_run(cfg, st, x),
        TaxRequest::Gstr2b(x) => crate::tax_gst::gstr2b(cfg, st, x),
        TaxRequest::Apportion(x) => crate::tax_gst::apportion(cfg, st, x),
        TaxRequest::Isd(x) => crate::tax_gst::isd(cfg, st, x),
        TaxRequest::EInvoice(x) => crate::tax_gst::einvoice(cfg, st, x),
        TaxRequest::JobWork(x) => crate::tax_gst::job_work(cfg, st, x),
        TaxRequest::Challan(x) => crate::withholding::challan(cfg, st, x),
        TaxRequest::Certificates(x) => crate::withholding::certificates(cfg, st, x),
        TaxRequest::CustomerCertificate(x) => crate::withholding::customer_certificate(cfg, st, x),
        TaxRequest::PayAuthority(x) => crate::tax_pay::post(cfg, st, x),
    }
}

// ---------------------------------------------------------------- state and audit

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EInvoiceState {
    pub irn: String,
    pub ack: Stamp,
    pub cancelled: Option<Stamp>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobWorkState {
    pub material: String,
    pub quantity: Decimal,
    pub returned: Decimal,
    pub value: Decimal,
    pub date: Date,
    pub capital: bool,
    pub deemed: Option<String>,
}

/// Withholding accumulation key: partner, withholding type, period.
pub type AccumKey = (String, String, String);
/// Certificate counter key: section, fiscal year, quarter.
pub type CertKey = (String, i32, u32);

/// Tax indexes kept by the state; all re-derived from documents by `audit`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaxState {
    /// Tax item -> return document that reported it.
    pub reported: BTreeMap<TaxRef, String>,
    pub einvoice: BTreeMap<String, EInvoiceState>,
    /// Advance -> document that reversed its tax.
    pub advances_reversed: BTreeMap<String, String>,
    /// Invoice -> document that reversed its input credit (unpaid after the legal days).
    pub itc180: BTreeMap<String, String>,
    pub itc180_reclaimed: BTreeMap<String, String>,
    pub gstr2b: BTreeMap<String, String>,
    pub job_work: BTreeMap<String, JobWorkState>,
    pub challans: BTreeMap<TaxRef, String>,
    pub certificates: BTreeMap<TaxRef, String>,
    pub cancelled_certificates: BTreeSet<String>,
    pub cert_counters: BTreeMap<CertKey, u64>,
    pub customer_certificates: BTreeMap<TaxRef, String>,
    /// Withholding base per partner, type and period: (base, base taxed).
    pub wht_accum: BTreeMap<AccumKey, (Decimal, Decimal)>,
    /// Lower-deduction certificate -> base used.
    pub wht_cert_used: BTreeMap<String, Decimal>,
    /// Deferred source item -> (document, company currency) tax moved off the interim account.
    pub deferred_done: BTreeMap<TaxRef, (Decimal, Decimal)>,
}

impl TaxState {
    pub fn apply(&mut self, d: &Document) {
        for t in &d.tax_items {
            if let (Some(src), Some(_)) = (&t.source, t.deferred) {
                if t.item == ItemKind::DeferredTransfer {
                    let e = self.deferred_done.entry(src.clone()).or_default();
                    e.0 -= t.tax_doc;
                    e.1 -= t.tax_local;
                }
            }
        }
        for w in &d.wht_items {
            if !w.receivable {
                let e = self.wht_accum.entry((w.partner.clone(), w.wtype.clone(), w.period.clone())).or_default();
                e.0 += w.base_local;
                e.1 += w.taxed_base;
            }
            if let Some(c) = &w.certificate {
                *self.wht_cert_used.entry(c.clone()).or_default() += w.cert_base;
            }
        }
        for e in &d.tax_events {
            match e {
                TaxEvent::Reported { item, .. } => {
                    self.reported.insert(item.clone(), d.number.clone());
                }
                TaxEvent::Unreported { item } => {
                    self.reported.remove(item);
                }
                TaxEvent::EInvoice { document, irn, ack } => {
                    self.einvoice.insert(document.clone(), EInvoiceState { irn: irn.clone(), ack: *ack, cancelled: None });
                }
                TaxEvent::EInvoiceCancelled { document, at } => {
                    if let Some(x) = self.einvoice.get_mut(document) {
                        x.cancelled = Some(*at);
                    }
                }
                TaxEvent::AdvanceReversed { document } => {
                    self.advances_reversed.insert(document.clone(), d.number.clone());
                }
                TaxEvent::AdvanceRestored { document } => {
                    self.advances_reversed.remove(document);
                }
                TaxEvent::Itc180Reversed { document } => {
                    self.itc180.insert(document.clone(), d.number.clone());
                }
                TaxEvent::Itc180Undone { document } => {
                    self.itc180.remove(document);
                }
                TaxEvent::Itc180Reclaimed { document } => {
                    self.itc180_reclaimed.insert(document.clone(), d.number.clone());
                }
                TaxEvent::Itc180ReclaimUndone { document } => {
                    self.itc180_reclaimed.remove(document);
                }
                TaxEvent::Gstr2bMatched { document } => {
                    self.gstr2b.insert(document.clone(), d.number.clone());
                }
                TaxEvent::Gstr2bUnmatched { document } => {
                    self.gstr2b.remove(document);
                }
                TaxEvent::JobWorkOut { challan, material, quantity, value, date, capital } => {
                    self.job_work.insert(
                        challan.clone(),
                        JobWorkState {
                            material: material.clone(),
                            quantity: *quantity,
                            returned: Decimal::ZERO,
                            value: *value,
                            date: *date,
                            capital: *capital,
                            deemed: None,
                        },
                    );
                }
                TaxEvent::JobWorkBack { challan, quantity } => {
                    if let Some(x) = self.job_work.get_mut(challan) {
                        x.returned += *quantity;
                    }
                }
                TaxEvent::JobWorkDeemed { challan } => {
                    if let Some(x) = self.job_work.get_mut(challan) {
                        x.deemed = Some(d.number.clone());
                    }
                }
                TaxEvent::JobWorkReopened { challan } => {
                    if let Some(x) = self.job_work.get_mut(challan) {
                        x.deemed = None;
                    }
                }
                TaxEvent::Challan { item, challan, .. } => {
                    self.challans.insert(item.clone(), challan.clone());
                }
                TaxEvent::ChallanRemoved { item } => {
                    self.challans.remove(item);
                }
                TaxEvent::Certificate { item, number, section, fiscal_year, quarter, seq } => {
                    self.certificates.insert(item.clone(), number.clone());
                    let c = self.cert_counters.entry((section.clone(), *fiscal_year, *quarter)).or_default();
                    *c = (*c).max(*seq);
                }
                TaxEvent::CertificateCancelled { number } => {
                    self.certificates.retain(|_, n| n != number);
                    self.cancelled_certificates.insert(number.clone());
                }
                TaxEvent::CustomerCertificate { item, number } => {
                    self.customer_certificates.insert(item.clone(), number.clone());
                }
            }
        }
    }
}

/// Tax invariants: every tax account moves only with tax items (per document, the lines on
/// an input or output tax account add up to the items on it, TAX-127); withholding lines add
/// up to withholding items; the tax indexes equal what the documents say.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut rebuilt = TaxState::default();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        rebuilt.apply(d);
        let mut accounts: BTreeMap<&str, (Decimal, Decimal)> = BTreeMap::new();
        for l in &d.lines {
            if cfg.tax.accounts.get(&l.account).is_some_and(|a| a.category.is_tax_account()) {
                accounts.entry(l.account.as_str()).or_default().0 += l.local;
            }
        }
        for t in &d.tax_items {
            if let Some(a) = &t.account {
                if cfg.tax.accounts.get(a).is_some_and(|x| x.category.is_tax_account()) {
                    accounts.entry(a.as_str()).or_default().1 += t.tax_local;
                }
            }
            if let Some(a) = &t.offset_account {
                if cfg.tax.accounts.get(a).is_some_and(|x| x.category.is_tax_account()) {
                    accounts.entry(a.as_str()).or_default().1 -= t.tax_local;
                }
            }
        }
        for (a, (lines, items)) in &accounts {
            if lines != items {
                return Err(format!("document {n}: tax account {a} lines {lines} but tax items {items}"));
            }
        }
        let mut wht: BTreeMap<&str, (Decimal, Decimal)> = BTreeMap::new();
        for w in &d.wht_items {
            if let Some(a) = &w.account {
                wht.entry(a.as_str()).or_default().1 += w.amount_local;
            }
        }
        for l in d.lines.iter().filter(|l| l.role == LineRole::Withholding) {
            if let Some(e) = wht.get_mut(l.account.as_str()) {
                e.0 += l.local;
            }
        }
        for (a, (lines, items)) in &wht {
            if lines != items {
                return Err(format!("document {n}: withholding account {a} lines {lines} but items {items}"));
            }
        }
        for (i, w) in d.wht_items.iter().enumerate() {
            if let Some(no) = w.line {
                let ok = d.lines.iter().any(|l| l.no == no && Some(&l.account) == w.account.as_ref());
                if !ok {
                    return Err(format!("document {n}: withholding item {i} points to line {no} not on its account"));
                }
            }
        }
    }
    if rebuilt != st.tax {
        return Err("tax indexes differ from the documents".into());
    }
    Ok(())
}
