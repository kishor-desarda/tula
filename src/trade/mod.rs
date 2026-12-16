//! Foreign trade and customs (the trade spec).
//!
//! * Bills of entry: customs valuation (cost, insurance and freight at the customs rate),
//!   basic duty, social welfare surcharge, other duties, IGST and cess on import as input
//!   credit, landed cost into a clearing, asset, expense or material account, warehousing and
//!   ex-bond clearance, duty paid by scrip, duty foregone under a licence.
//! * Licences (advance authorisation, capital goods): import entitlement, export obligation,
//!   contingent liability, redemption and default.
//! * Shipping bills: free-on-board value at the customs rate, export incentives (duty drawback,
//!   remission of duties) accrued as receivables, their receipt, recovery and scrip sale.
//! * E-way bills of goods movements (record, validity, cancellation window).
//!
//! Every fact is a record on its document (`Document.trade`); the registers and reports in
//! `report` are derived from the documents that are neither reversed nor reversals, and
//! `audit` re-checks the records against their lines.

pub mod customs;
pub mod export;
pub mod fema;
pub mod grant;
pub mod licence;
pub mod regime;
pub mod report;

use crate::engine::Draft;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

pub(crate) fn invalid<T>(text: impl Into<String>) -> R<T> {
    Err(Rejection::TradeInvalid(text.into()))
}

// ---------------------------------------------------------------- configuration

/// Accounts of the trade postings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TradeAccounts {
    pub drawback_receivable: String,
    pub drawback_income: String,
    pub remission_receivable: String,
    pub remission_income: String,
    /// Refund of IGST paid on exports (the receivable the export invoice posted, TAX-054).
    pub igst_refund_receivable: String,
    /// Refund received above or below the claim.
    pub refund_difference: String,
    /// Electronic scrips held (remission / drawback scrips usable for customs duty).
    pub scrip: String,
    pub scrip_loss: String,
    /// Interest on customs duty (warehoused goods, licence default).
    pub interest_expense: String,
}

/// Duty-exemption scheme of a licence.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Scheme {
    /// Duty-free import of inputs against an export obligation in value.
    #[default]
    AdvanceAuthorisation,
    /// Duty-free import of capital goods against an obligation of a multiple of the duty saved.
    CapitalGoods,
}

/// Status of a licence as the licensing authority set it (TRD-030). Closed (redeemed or
/// defaulted) follows from the documents, not from this setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LicenceState {
    #[default]
    Active,
    /// Suspended or put on hold: no imports until it is active again.
    Suspended,
    /// Cancelled: no further imports.
    Cancelled,
}

/// One item of a licence (TRD-030, TRD-032): what may be imported, in quantity and / or in
/// value. A licence with items needs every import under it to name its item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LicenceItem {
    pub no: u32,
    pub description: String,
    /// Material the item allows; none = any (imports charged to an account).
    pub material: Option<String>,
    /// Unit of the quantity entitlement.
    pub unit: Option<String>,
    /// Quantity entitlement; none = the item is not quantity based.
    pub quantity: Option<Decimal>,
    /// Value entitlement (assessable value, company currency); none = not value based.
    pub value: Option<Decimal>,
}

/// A licence (TRD-030).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Licence {
    pub scheme: Scheme,
    pub issued: Date,
    /// Status set by the licensing authority (default active).
    pub status: LicenceState,
    /// Last day imports may be made under the licence; none = the issue date plus the import
    /// validity of the scheme (`TradeConfig::aa_validity_months`, `epcg_validity_months`).
    pub valid_until: Option<Date>,
    /// Validity as extended by the licensing authority (applies when later).
    pub extended_until: Option<Date>,
    /// Items with quantity and / or value entitlements; empty = the licence is limited only
    /// by `import_limit`.
    pub items: Vec<LicenceItem>,
    /// Import entitlement: assessable value in company currency; none = no limit.
    pub import_limit: Option<Decimal>,
    /// Export obligation (free-on-board value, company currency) of an advance authorisation.
    pub obligation: Option<Decimal>,
    /// Capital goods: obligation = multiple x duty saved (default 6).
    pub multiple: Option<Decimal>,
    /// Obligation period in months (default 18 advance authorisation, 72 capital goods).
    pub months: Option<u32>,
    /// Capital goods: share of the obligation (default 50 %) due within the first block
    /// (default 48 months).
    pub block_pct: Option<Decimal>,
    pub block_months: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TradeConfig {
    /// Rate type of the customs notified exchange rate (TRD-074); none = the company's.
    pub customs_rate_type: Option<String>,
    /// Deemed freight and insurance in % of the free-on-board value when not known
    /// (defaults 20 and 1.125).
    pub deemed_freight_pct: Option<Decimal>,
    pub deemed_insurance_pct: Option<Decimal>,
    /// Rounding unit of each customs duty (default 1).
    pub duty_unit: Option<Decimal>,
    /// Warehoused goods: free days (default 90) and interest % a year after them (default 15).
    pub warehouse_free_days: Option<i64>,
    pub warehouse_interest_pct: Option<Decimal>,
    /// Interest % a year on duty paid on a licence default (default 15).
    pub default_interest_pct: Option<Decimal>,
    /// Months to realise export proceeds, to ship against an export advance, to pay for an
    /// import (from its shipment). Set, they apply to every date; none = the foreign-exchange
    /// regulations in force at the date of shipment, invoice or advance (`fema`, T-D3).
    pub realisation_months: Option<u32>,
    pub advance_months: Option<u32>,
    pub import_payment_months: Option<u32>,
    /// Months from an advance paid abroad to the import (TRD-021), and for advances of capital
    /// goods (down-payment indicators listed here); none = the regulations (`fema`).
    pub import_advance_months: Option<u32>,
    pub capital_advance_months: Option<u32>,
    pub capital_advance_indicators: BTreeSet<String>,
    /// Import validity of a licence from its issue date in months: advance authorisation
    /// (default 12, Handbook of Procedures 2023 para 4.41) and capital goods (default 24,
    /// para 5.17).
    pub aa_validity_months: Option<u32>,
    pub epcg_validity_months: Option<u32>,
    /// Months from the bill of entry within which imported goods re-exported earn drawback of
    /// the duty paid (default 24; TRD-024).
    pub reexport_months: Option<u32>,
    /// Incentives recognised when received instead of at export (owner decision T-D1).
    pub incentives_on_receipt: bool,
    pub accounts: TradeAccounts,
    pub licences: BTreeMap<String, Licence>,
    /// E-way bill: consignment value above which one is required (default 50,000).
    pub eway_limit: Option<Decimal>,
    /// Bonds and letters of undertaking for exports without payment of tax (TRD-039).
    pub bonds: BTreeMap<String, regime::Bond>,
    /// Net foreign exchange of a unit in a special economic zone (TRD-040): accounts that
    /// receive imported capital goods and the years their value is spread over (default 10).
    pub capital_accounts: BTreeSet<String>,
    pub capital_years: Option<u32>,
    /// Merchanting trades (TRD-069) with the completion period and the outlay limit (no
    /// defaults: without them no time limit is checked).
    pub merchanting: BTreeMap<String, regime::Merchanting>,
    pub merchanting_months: Option<u32>,
    pub merchanting_outlay_months: Option<u32>,
    /// Merchanting limits dated by the rules in force (the limit with the latest `from` on or
    /// before the trade's earlier invoice applies); empty = no time limits (a country's dated limits come from its compliance
    /// pack, e.g. the India pack's `merchanting_limits`). The
    /// two fields above, when set, replace the dated months (issue #231).
    pub merchanting_limits: Vec<regime::MerchantingLimit>,
    /// Duty saved under the capital-goods scheme accounted as a government grant (TRD-038,
    /// owner option T-D2); none = disclosure as a contingent liability only.
    pub grant: Option<grant::GrantAccounts>,
}

impl TradeConfig {
    fn pct(v: Option<Decimal>, default: i64, scale: u32) -> Decimal {
        v.unwrap_or_else(|| Decimal::new(default, scale))
    }
    pub fn deemed_freight(&self) -> Decimal {
        Self::pct(self.deemed_freight_pct, 20, 0)
    }
    pub fn deemed_insurance(&self) -> Decimal {
        Self::pct(self.deemed_insurance_pct, 1125, 3)
    }
    pub fn duty_unit(&self) -> Decimal {
        self.duty_unit.unwrap_or(Decimal::ONE)
    }
}

// ---------------------------------------------------------------- requests

/// Kind of a bill of entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BoeKind {
    #[default]
    HomeConsumption,
    /// Goods into a bonded warehouse: duty assessed, not paid (record only).
    Warehousing,
    /// Clearance from the warehouse: duty paid now, with interest after the free period.
    ExBond { warehousing: String },
}

/// Where the non-creditable duty of an item goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DutyTarget {
    /// A G/L account: delivery-cost clearing of the receipt (planned customs), asset,
    /// capital work in progress, expense.
    Account {
        account: String,
        #[serde(default)]
        cost_center: Option<String>,
    },
    /// The material: stock value for the quantity still in stock, the rest to price
    /// differences (stock coverage).
    Material { material: String, plant: String, quantity: Decimal },
}

/// A further duty: a percentage of the assessable value or an amount; never creditable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtherDuty {
    pub name: String,
    #[serde(default)]
    pub pct: Option<Decimal>,
    #[serde(default)]
    pub amount: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoeItem {
    pub description: String,
    #[serde(default)]
    pub hsn: Option<String>,
    /// Free-on-board value in the bill's currency.
    pub fob: Decimal,
    /// Freight and insurance in the bill's currency; none = deemed percentages of FOB.
    #[serde(default)]
    pub freight: Option<Decimal>,
    #[serde(default)]
    pub insurance: Option<Decimal>,
    /// Basic customs duty % (effective rate).
    pub bcd_pct: Decimal,
    /// Social welfare surcharge % of basic duty (default 10).
    #[serde(default)]
    pub sws_pct: Option<Decimal>,
    #[serde(default)]
    pub other: Vec<OtherDuty>,
    /// Tax code of IGST on import (input credit) and of compensation cess.
    #[serde(default)]
    pub igst_code: Option<String>,
    #[serde(default)]
    pub cess_code: Option<String>,
    /// Licence the item is imported under (duty foregone, TRD-031).
    #[serde(default)]
    pub licence: Option<String>,
    /// Item of the licence (required when the licence has items) and the quantity imported
    /// in the licence item's unit (default: the quantity of a material target).
    #[serde(default)]
    pub licence_item: Option<u32>,
    #[serde(default)]
    pub quantity: Option<Decimal>,
    #[serde(default)]
    pub unit: Option<String>,
    pub target: DutyTarget,
}

/// A charge on the bill of entry that is never landed cost (demurrage, late fee, penalty).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    pub account: String,
    pub amount: Decimal,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillOfEntry {
    pub doc_type: String,
    /// Posting date.
    pub date: Date,
    pub number: String,
    pub be_date: Date,
    pub port: String,
    #[serde(default)]
    pub kind: BoeKind,
    /// Currency of the import invoice (values of the items).
    pub currency: String,
    /// Customs notified rate typed on the bill; none = the customs rate type at the bill date.
    #[serde(default)]
    pub rate: Option<Decimal>,
    pub items: Vec<BoeItem>,
    #[serde(default)]
    pub charges: Vec<Charge>,
    /// Who is paid: customs vendor (account + partner) or the electronic cash ledger account.
    pub payable_account: String,
    #[serde(default)]
    pub payable_partner: Option<String>,
    /// Duty paid by scrip (credits the scrip account).
    #[serde(default)]
    pub scrip: Decimal,
    /// The foreign supplier's invoice item (import payment tracking).
    #[serde(default)]
    pub supplier_item: Option<ItemRef>,
    /// Date of shipment (bill of lading or airway bill): the import payment period runs from
    /// it (TRD-020); none = the bill-of-entry date.
    #[serde(default)]
    pub shipped: Option<Date>,
    #[serde(default)]
    pub business_place: Option<String>,
}

/// Where an export goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Destination {
    #[default]
    Export,
    /// Supply to a special-economic-zone unit (bill of export).
    Sez,
    /// Deemed export (licence holder, export-oriented unit).
    DeemedExport,
    /// Export of services: no shipping bill, the invoice is the evidence.
    Services,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShippingBill {
    pub doc_type: String,
    pub date: Date,
    pub number: String,
    /// Date of export (let-export order).
    pub sb_date: Date,
    #[serde(default)]
    pub port: String,
    #[serde(default)]
    pub destination: Destination,
    /// Export invoice items (customer items) the shipment covers.
    pub invoices: Vec<ItemRef>,
    pub currency: String,
    /// Free-on-board value in `currency`.
    pub fob: Decimal,
    #[serde(default)]
    pub rate: Option<Decimal>,
    #[serde(default)]
    pub licence: Option<String>,
    /// Duty drawback % of FOB, optional cap (company currency).
    #[serde(default)]
    pub drawback_pct: Option<Decimal>,
    #[serde(default)]
    pub drawback_cap: Option<Decimal>,
    /// Remission of duties % of FOB, optional cap (company currency).
    #[serde(default)]
    pub remission_pct: Option<Decimal>,
    #[serde(default)]
    pub remission_cap: Option<Decimal>,
    /// IGST paid on the export invoice and claimed as refund (company currency).
    #[serde(default)]
    pub igst_refund: Decimal,
    /// Re-export of imported goods with drawback of the duty paid on their import (TRD-024).
    #[serde(default)]
    pub reexport: Option<ReExportClaim>,
}

/// Drawback on re-export of goods imported on a bill of entry (TRD-024).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReExportClaim {
    /// The bill of entry the goods were imported on.
    pub bill: String,
    /// Share of the bill's goods (and so of its duty) re-exported, in %.
    pub share_pct: Decimal,
    /// The goods were used in India.
    #[serde(default)]
    pub used: bool,
    /// Drawback in % of the duty: 98 for unused goods by default; for used goods the rate
    /// notified for the time of use, stated here.
    #[serde(default)]
    pub drawback_pct: Option<Decimal>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IncentiveKind {
    Drawback,
    Remission,
    IgstRefund,
    /// Drawback of import duty on re-export (TRD-024).
    ReExport,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncentiveReceipt {
    pub doc_type: String,
    pub date: Date,
    pub shipping_bill: String,
    pub kind: IncentiveKind,
    pub amount: Decimal,
    /// Bank account, or the scrip account when credited as a scrip.
    pub account: String,
    /// Part payment: the rest of the claim stays outstanding.
    #[serde(default)]
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncentiveRecovery {
    pub doc_type: String,
    pub date: Date,
    pub shipping_bill: String,
    pub kind: IncentiveKind,
    pub amount: Decimal,
    /// Bank or customs payable account for the part already received.
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScripSale {
    pub doc_type: String,
    pub date: Date,
    pub face: Decimal,
    pub proceeds: Decimal,
    pub bank: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenceRedeem {
    pub doc_type: String,
    pub date: Date,
    pub licence: String,
    pub reference: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LicenceDefault {
    pub doc_type: String,
    pub date: Date,
    pub licence: String,
    /// Account the duty on the unfulfilled share goes to (asset for capital goods, expense or
    /// stock-related account for inputs).
    pub duty_account: String,
    pub payable_account: String,
    #[serde(default)]
    pub payable_partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EwayBill {
    pub doc_type: String,
    pub date: Date,
    pub number: String,
    /// Document of the movement (invoice, delivery challan, stock transfer).
    pub document: String,
    pub generated: crate::tax::Stamp,
    pub distance_km: u32,
    #[serde(default)]
    pub vehicle: Option<String>,
    #[serde(default)]
    pub over_dimensional: bool,
    /// Consignment value (company currency).
    pub value: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EwayCancel {
    pub doc_type: String,
    pub date: Date,
    pub number: String,
    pub at: crate::tax::Stamp,
}

/// Final assessment of a provisionally assessed bill of entry (TRD-016): the items as finally
/// assessed, in the order of the bill; where the duty goes is taken from the bill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoeFinal {
    pub doc_type: String,
    pub date: Date,
    /// Number of the provisionally assessed bill.
    pub bill: String,
    pub items: Vec<BoeItem>,
    /// Customs rate of the final assessment; none = the rate of the bill.
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// Who is paid a short levy.
    pub payable_account: String,
    #[serde(default)]
    pub payable_partner: Option<String>,
    /// Refund of duty paid in excess (receivable from customs).
    pub refund_account: String,
    #[serde(default)]
    pub business_place: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeRequest {
    BillOfEntry(BillOfEntry),
    BoeFinal(BoeFinal),
    ShippingBill(ShippingBill),
    IncentiveReceipt(IncentiveReceipt),
    IncentiveRecovery(IncentiveRecovery),
    ScripSale(ScripSale),
    LicenceRedeem(LicenceRedeem),
    LicenceDefault(LicenceDefault),
    EwayBill(EwayBill),
    EwayCancel(EwayCancel),
    /// Capital-goods grant run (TRD-038).
    CapitalGrant(grant::CapitalGrant),
}

// ---------------------------------------------------------------- records

/// One item of a bill of entry as assessed (company currency, duties rounded).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoeItemRecord {
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hsn: Option<String>,
    /// Cost, insurance and freight in the bill's currency.
    pub cif: Decimal,
    /// Assessable value (company currency).
    pub value: Decimal,
    pub bcd: Decimal,
    pub sws: Decimal,
    pub other: Decimal,
    pub igst: Decimal,
    pub cess: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub igst_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cess_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    /// Licence item and quantity imported against it (TRD-032).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence_item: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Decimal>,
    /// Duties assessed but not paid (licence).
    #[serde(default, skip_serializing_if = "is_false")]
    pub foregone: bool,
    pub target: DutyTarget,
}

impl BoeItemRecord {
    /// Duties that are cost (not creditable).
    pub fn cost_duty(&self) -> Decimal {
        self.bcd + self.sws + self.other
    }
    pub fn total(&self) -> Decimal {
        self.cost_duty() + self.igst + self.cess
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoeRecord {
    pub number: String,
    pub be_date: Date,
    pub port: String,
    pub kind: BoeKind,
    pub currency: String,
    /// Customs rate used (1 bill currency = rate company currency).
    pub rate: Decimal,
    pub items: Vec<BoeItemRecord>,
    /// Posted amounts (company currency): cost duties, IGST, cess, charges, interest, scrip,
    /// payable (credit, positive).
    pub duty: Decimal,
    pub igst: Decimal,
    pub cess: Decimal,
    pub charges: Decimal,
    pub interest: Decimal,
    pub scrip: Decimal,
    pub payable: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplier_item: Option<ItemRef>,
    /// Date of shipment, when stated on the request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SbRecord {
    pub number: String,
    pub sb_date: Date,
    pub port: String,
    pub destination: Destination,
    pub invoices: Vec<ItemRef>,
    pub currency: String,
    pub fob: Decimal,
    pub rate: Decimal,
    /// FOB in company currency.
    pub fob_local: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
    /// Claimed incentives (company currency) and whether they were accrued at export.
    pub drawback: Decimal,
    pub remission: Decimal,
    pub igst_refund: Decimal,
    pub accrued: bool,
    /// Re-export drawback claimed and the bill of entry and share (%) it refers to.
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub reexport: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reexport_of: Option<(String, Decimal)>,
}

impl SbRecord {
    pub fn claimed(&self, kind: IncentiveKind) -> Decimal {
        match kind {
            IncentiveKind::Drawback => self.drawback,
            IncentiveKind::Remission => self.remission,
            IncentiveKind::IgstRefund => self.igst_refund,
            IncentiveKind::ReExport => self.reexport,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IncentiveEvent {
    /// Amount received and the part of it that cleared the receivable.
    Received {
        shipping_bill: String,
        kind: IncentiveKind,
        amount: Decimal,
        cleared: Decimal,
    },
    /// Recovered: claim cancelled (`cancelled`) and refund paid back (`repaid`).
    Recovered {
        shipping_bill: String,
        kind: IncentiveKind,
        cancelled: Decimal,
        repaid: Decimal,
    },
    ScripSold {
        face: Decimal,
        proceeds: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LicenceEvent {
    Redeemed { licence: String, reference: String },
    Defaulted { licence: String, unfulfilled_pct: Decimal, duty: Decimal, igst: Decimal, interest: Decimal },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EwayRecord {
    pub number: String,
    pub document: String,
    pub generated: crate::tax::Stamp,
    pub distance_km: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle: Option<String>,
    pub over_dimensional: bool,
    pub value: Decimal,
    /// Last day of validity (valid until midnight).
    pub valid_until: Date,
}

/// Final assessment of a bill of entry: the final items and the differences to the
/// provisional assessment (final - provisional, company currency; positive = short levy).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoeFinalRecord {
    pub bill: String,
    pub items: Vec<BoeItemRecord>,
    pub duty: Decimal,
    pub igst: Decimal,
    pub cess: Decimal,
}

/// Trade facts recorded on a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TradeRecord {
    BillOfEntry(BoeRecord),
    BoeFinal(BoeFinalRecord),
    ShippingBill(SbRecord),
    Incentive(IncentiveEvent),
    Licence(LicenceEvent),
    Eway(EwayRecord),
    EwayCancelled {
        number: String,
        at: crate::tax::Stamp,
    },
    /// Capital-goods grant recognised, released or reversed (TRD-038).
    Grant(grant::GrantRecord),
}

// ---------------------------------------------------------------- posting

pub(crate) fn post(cfg: &Config, st: &State, r: &TradeRequest) -> R<Draft> {
    bounded(r)?;
    match r {
        TradeRequest::BillOfEntry(b) => customs::bill_of_entry(cfg, st, b),
        TradeRequest::BoeFinal(f) => customs::boe_final(cfg, st, f),
        TradeRequest::LicenceDefault(x) => customs::licence_default(cfg, st, x),
        TradeRequest::LicenceRedeem(x) => customs::licence_redeem(cfg, st, x),
        TradeRequest::ShippingBill(x) => export::shipping_bill(cfg, st, x),
        TradeRequest::IncentiveReceipt(x) => export::incentive_receipt(cfg, st, x),
        TradeRequest::IncentiveRecovery(x) => export::incentive_recovery(cfg, st, x),
        TradeRequest::ScripSale(x) => export::scrip_sale(cfg, st, x),
        TradeRequest::EwayBill(x) => export::eway_bill(cfg, st, x),
        TradeRequest::EwayCancel(x) => export::eway_cancel(cfg, st, x),
        TradeRequest::CapitalGrant(x) => grant::capital_grant(cfg, st, x),
    }
}

/// Amounts, rates and percentages beyond the largest line amount are refused before anything
/// is computed or summed, so the sums of a trade request cannot overflow (docs/robustness.md).
fn bounded(r: &TradeRequest) -> R<()> {
    fn items(v: &[BoeItem]) -> Vec<Decimal> {
        let mut out = Vec::new();
        for i in v {
            out.extend([i.fob, i.bcd_pct]);
            out.extend(i.freight.into_iter().chain(i.insurance).chain(i.sws_pct));
            for o in &i.other {
                out.extend(o.pct.into_iter().chain(o.amount));
            }
            if let DutyTarget::Material { quantity, .. } = &i.target {
                out.push(*quantity);
            }
        }
        out
    }
    let amounts: Vec<Decimal> = match r {
        TradeRequest::BillOfEntry(b) => {
            let mut v = items(&b.items);
            v.extend(b.rate.into_iter().chain(b.charges.iter().map(|c| c.amount)));
            v.push(b.scrip);
            v
        }
        TradeRequest::BoeFinal(f) => {
            let mut v = items(&f.items);
            v.extend(f.rate);
            v
        }
        TradeRequest::ShippingBill(s) => {
            let mut v = vec![s.fob, s.igst_refund];
            v.extend(s.rate.into_iter().chain(s.drawback_pct).chain(s.drawback_cap).chain(s.remission_pct).chain(s.remission_cap));
            if let Some(c) = &s.reexport {
                v.push(c.share_pct);
                v.extend(c.drawback_pct);
            }
            v
        }
        TradeRequest::IncentiveReceipt(x) => vec![x.amount],
        TradeRequest::IncentiveRecovery(x) => vec![x.amount],
        TradeRequest::ScripSale(x) => vec![x.face, x.proceeds],
        TradeRequest::EwayBill(x) => vec![x.value],
        TradeRequest::LicenceRedeem(_) | TradeRequest::LicenceDefault(_) | TradeRequest::EwayCancel(_) | TradeRequest::CapitalGrant(_) => vec![],
    };
    if amounts.iter().any(|a| a.abs() > crate::engine::MAX_AMOUNT) {
        return Err(Rejection::Overflow);
    }
    Ok(())
}

/// A document without value that records a trade fact.
pub(crate) fn event_draft(cfg: &Config, doc_type: &str, date: Date, text: String, record: TradeRecord) -> Draft {
    Draft { doc_type: doc_type.to_string(), date, currency: cfg.local_currency.clone(), text, event: true, trade: Some(record), ..Draft::default() }
}

/// Documents that count: neither reversed nor reversals.
pub(crate) fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// A trade document is reversed only while nothing builds on it: a shipping bill with an
/// incentive received or recovered, a warehousing bill cleared ex-bond, a bill of entry whose
/// goods were re-exported with drawback, or any bill under a licence that was redeemed or
/// defaulted (TRD-023, TRD-070).
pub(crate) fn check_reversal(st: &State, orig: &Document) -> R<()> {
    let Some(rec) = orig.trade.as_deref() else { return Ok(()) };
    let reg = report::register(st);
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason });
    let licence_closed = |l: &Option<String>| l.as_ref().is_some_and(|l| reg.licence_events.contains_key(l));
    match rec {
        TradeRecord::ShippingBill(s) => {
            if reg.incentives.iter().any(|(_, _, e)| e.shipping_bill() == Some(s.number.as_str())) {
                return blocked("an incentive of this shipping bill was received or recovered");
            }
            if licence_closed(&s.licence) {
                return blocked("the licence of this shipping bill is closed");
            }
        }
        TradeRecord::BillOfEntry(b) => {
            if b.kind == BoeKind::Warehousing
                && reg.boes.values().any(|(_, x)| matches!(&x.kind, BoeKind::ExBond { warehousing } if *warehousing == b.number))
            {
                return blocked("the warehoused goods were cleared ex-bond");
            }
            if b.items.iter().any(|i| licence_closed(&i.licence)) {
                return blocked("the licence of this bill of entry is closed");
            }
            if reg.finals.contains_key(&b.number) {
                return blocked("the bill of entry was finally assessed");
            }
            if reg.sbs.values().any(|(_, _, s)| s.reexport_of.as_ref().is_some_and(|(n, _)| *n == b.number)) {
                return blocked("goods of this bill were re-exported with drawback");
            }
        }
        _ => {}
    }
    Ok(())
}

impl IncentiveEvent {
    pub fn shipping_bill(&self) -> Option<&str> {
        match self {
            Self::Received { shipping_bill, .. } | Self::Recovered { shipping_bill, .. } => Some(shipping_bill),
            Self::ScripSold { .. } => None,
        }
    }
}

// ---------------------------------------------------------------- audit

/// Re-check every trade record against its document and the registers (TRD-075).
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut boes = BTreeSet::new();
    let mut sbs = BTreeSet::new();
    let mut eways = BTreeSet::new();
    for d in live(st) {
        let Some(rec) = d.trade.as_deref() else { continue };
        let tax: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Tax).map(|l| l.local).sum();
        match rec {
            TradeRecord::BillOfEntry(b) => {
                if !boes.insert(b.number.clone()) {
                    return Err(format!("bill of entry {} recorded twice", b.number));
                }
                if tax != b.igst + b.cess {
                    return Err(format!("{}: tax lines {tax} differ from IGST and cess {}", d.number, b.igst + b.cess));
                }
                let posted: Decimal = b.items.iter().filter(|i| !i.foregone && b.kind != BoeKind::Warehousing).map(BoeItemRecord::total).sum();
                if posted != b.duty + b.igst + b.cess {
                    return Err(format!("{}: item duties {posted} differ from the posted duty", d.number));
                }
                if b.duty + b.igst + b.cess + b.charges + b.interest != b.payable + b.scrip {
                    return Err(format!("{}: payable and scrip do not cover the bill", d.number));
                }
                let debit: Decimal = d.lines.iter().filter(|l| l.local > Decimal::ZERO).map(|l| l.local).sum();
                let rounding: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Rounding).map(|l| l.local.abs()).sum();
                if (debit - (b.payable + b.scrip)).abs() > rounding {
                    return Err(format!("{}: lines {debit} differ from the bill {}", d.number, b.payable + b.scrip));
                }
                for i in &b.items {
                    if let Some(l) = &i.licence {
                        if !cfg.trade.licences.contains_key(l) {
                            return Err(format!("{}: unknown licence {l}", d.number));
                        }
                    }
                }
                if let BoeKind::ExBond { warehousing } = &b.kind {
                    if !boes.contains(warehousing) {
                        return Err(format!("{}: ex-bond of unknown warehousing bill {warehousing}", d.number));
                    }
                }
            }
            TradeRecord::BoeFinal(f) => {
                if !boes.contains(&f.bill) {
                    return Err(format!("{}: final assessment of unknown bill of entry {}", d.number, f.bill));
                }
                if tax != f.igst + f.cess {
                    return Err(format!("{}: tax lines {tax} differ from the IGST and cess differences {}", d.number, f.igst + f.cess));
                }
            }
            TradeRecord::ShippingBill(s) => {
                if !sbs.insert(s.number.clone()) {
                    return Err(format!("shipping bill {} recorded twice", s.number));
                }
                let accrued: Decimal = d.lines.iter().filter(|l| l.local > Decimal::ZERO).map(|l| l.local).sum();
                let expect = if s.accrued { s.drawback + s.remission + s.reexport } else { Decimal::ZERO };
                if accrued != expect {
                    return Err(format!("{}: incentive lines {accrued} differ from the record {expect}", d.number));
                }
                for it in &s.invoices {
                    if !st.documents.contains_key(&it.document) {
                        return Err(format!("{}: invoice {} not found", d.number, it.document));
                    }
                }
            }
            TradeRecord::Incentive(IncentiveEvent::Received { shipping_bill, .. } | IncentiveEvent::Recovered { shipping_bill, .. }) => {
                if !sbs.contains(shipping_bill) {
                    return Err(format!("{}: incentive of unknown shipping bill {shipping_bill}", d.number));
                }
            }
            TradeRecord::Eway(e) => {
                if !eways.insert(e.number.clone()) {
                    return Err(format!("e-way bill {} recorded twice", e.number));
                }
            }
            TradeRecord::EwayCancelled { number, .. } => {
                if !eways.contains(number) {
                    return Err(format!("{}: cancellation of unknown e-way bill {number}", d.number));
                }
            }
            TradeRecord::Grant(g) => {
                if !cfg.trade.licences.contains_key(&g.licence) {
                    return Err(format!("{}: grant of unknown licence {}", d.number, g.licence));
                }
                let debit = d.lines.iter().filter(|l| l.local > Decimal::ZERO).try_fold(Decimal::ZERO, |s, l| s.checked_add(l.local));
                let record = g.recognised.checked_add(g.released).and_then(|x| x.checked_add(g.reversed));
                if debit.is_none() || debit != record {
                    let debit = debit.unwrap_or_default();
                    return Err(format!("{}: grant lines {debit} differ from the record", d.number));
                }
            }
            TradeRecord::Incentive(IncentiveEvent::ScripSold { .. }) | TradeRecord::Licence(_) => {}
        }
    }
    // Incentives never cleared more than was claimed.
    let reg = report::register(st);
    for (sb, (_, _, s)) in &reg.sbs {
        for kind in [IncentiveKind::Drawback, IncentiveKind::Remission, IncentiveKind::IgstRefund, IncentiveKind::ReExport] {
            if report::outstanding(&reg, s, kind) < Decimal::ZERO {
                return Err(format!("shipping bill {sb}: {kind:?} cleared beyond the claim"));
            }
        }
    }
    Ok(())
}
