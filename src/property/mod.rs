//! Real estate (the property spec): letting of rental units by a lessor, investment
//! property (IAS 40) and non-current assets held for sale (IFRS 5). Off unless
//! `Config.property` is set.
//!
//! * **Letting** (`letting`): a rental contract is a lessor's operating lease of the lease
//!   module (`LeaseContract`, role `LessorOperating`), so straight-line income, escalations,
//!   rent-free periods (zero payments in the payment list), billing with a tax code and the
//!   register are the lease module's. This module adds what a landlord needs on top: the rental
//!   unit, the security deposit received (nominal, or at amortised cost with the difference as
//!   deferred rent), lease incentives spread against income, service-charge advances billed
//!   with the rent, the modification of an operating lease (a new lease from that date, the
//!   accrued rent and the incentive left spread over the new term) and the termination.
//! * **Service charges** (`service`): operating costs collected on a cost pool per property
//!   (assignment = property) are recharged for a period to the tenants by a key (area, units
//!   or a measure), pro rata by days let; the advances are settled, the balance invoiced or
//!   refunded with the tax code, the vacant or non-recharged share stays with the owner.
//! * **Investment property** (`investment`): under the cost model the property is an asset of
//!   the asset register (depreciation by its run); transfers to and from owner-occupied assets,
//!   inventory and the register are single requests here; fair values are recorded for the
//!   disclosure. Under the fair value model (company option) the property is carried here on
//!   one account and remeasured through profit or loss, without depreciation.
//! * **Held for sale** (`held`): an asset of the register classified as held for sale is shown
//!   on its own account (presentation pair), depreciation stops (the asset master's date), and
//!   it is measured at the lower of carrying amount and fair value less costs to sell through
//!   an allowance; sale and end of the classification clear it.
//! * **Disposal groups** (`group`): assets of the register together with goodwill, other assets
//!   and the directly associated liabilities classified as held for sale as one group, measured
//!   at the lower of carrying amount and fair value less costs to sell, the write-down
//!   allocated to goodwill first and then pro rata to the register assets; assets and
//!   liabilities held for sale shown separately; a discontinued operation tags the group's
//!   lines with a reporting attribute (`discontinued`).
//! * **Sales-based rent** (`sales`): tenants report their sales by period; the rent is a
//!   percentage of the sales above breakpoints, in tiers, bounded by a minimum and a maximum;
//!   advances billed with the rent are settled and the balance invoiced with tax.
//!
//! Records are `Document.property`; the register (`State.property`) is re-derived from them and
//! audited. Country rules (for example a standard that allows the cost model only) belong in a
//! compliance pack's posting hook.

mod group;
mod held;
mod investment;
mod letting;
mod sales;
mod service;

pub use group::{discontinued, DiscontinuedResult, DISCONTINUED};
pub use investment::{disclosure, PropertyDisclosure};
pub use sales::{prorated, sales_period, sales_rent};

use crate::engine::{account, decimals, new_line, round_to, to_group, translate, Draft};
use crate::lease::{LRole, LeaseContract};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

/// Account roles of real-estate postings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum PRole {
    /// Security deposits received from tenants (liability).
    DepositReceived,
    /// Interest on deposits received at amortised cost (expense).
    DepositInterest,
    /// Deposit amount above its fair value: rent received in advance, released to lease income.
    DeferredRent,
    /// Lease incentives granted to tenants (asset), spread against lease income.
    Incentive,
    /// Termination fees and deposits retained (fallback: lease income).
    OtherIncome,
    /// Service-charge advances billed to tenants (liability until settled).
    ServiceAdvance,
    /// Service-cost pool: operating costs to recharge (assignment = property).
    ServiceCost,
    /// Owner's share of service costs (vacancy, units let without recharge).
    OwnerServiceCost,
    /// Investment property at fair value (fair value model).
    InvestmentProperty,
    /// Fair value gains and losses on investment property.
    FairValueResult,
    /// Revaluation surplus (equity) on a transfer from owner-occupied property at fair value.
    RevaluationSurplus,
    /// Gain or loss on disposal (fair value model; release of a held-for-sale allowance).
    DisposalResult,
    /// Assets held for sale (presentation).
    HeldForSale,
    /// Offset of the presentation: the assets' own accounts in the register are reduced by it.
    HeldForSaleContra,
    /// Write-down of assets held for sale to fair value less costs to sell.
    HeldForSaleAllowance,
    /// Impairment loss and its reversal on assets held for sale.
    HeldForSaleResult,
    /// Exchange differences of foreign-currency lettings (fallback: the lease module's).
    ExchangeDifference,
    /// Liabilities held for sale (presentation of a disposal group's liabilities).
    LiabilitiesHeldForSale,
    /// Offset of the liabilities' presentation: the liabilities' own accounts are reduced by it.
    LiabilitiesHeldForSaleContra,
    /// Sales-based rent (fallback: lease income).
    SalesRent,
    /// Advances on sales-based rent billed to tenants (liability until settled).
    SalesRentAdvance,
    /// Sales-based rent recognised on reported sales and not yet settled (an asset; fallback:
    /// the lease module's accrued rent).
    SalesRentAccrued,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyConfig {
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    #[serde(default)]
    pub accounts: BTreeMap<PRole, String>,
    /// Properties (buildings, sites): settlement units for service charges and, if
    /// `investment`, investment properties.
    #[serde(default)]
    pub properties: BTreeMap<String, Property>,
    /// Rental units (flats, offices, shops, parking spaces) of the properties.
    #[serde(default)]
    pub units: BTreeMap<String, RentalUnit>,
}

impl Default for PropertyConfig {
    fn default() -> Self {
        Self { doc_type: default_doc_type(), accounts: BTreeMap::new(), properties: BTreeMap::new(), units: BTreeMap::new() }
    }
}

/// Measurement model of investment property after recognition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Model {
    /// Cost less depreciation and impairment, by the asset register (reference behaviour).
    #[default]
    Cost,
    /// Fair value, changes in profit or loss, no depreciation.
    FairValue,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Property {
    #[serde(default)]
    pub description: String,
    /// Held to earn rentals or for capital appreciation (investment property).
    #[serde(default)]
    pub investment: bool,
    #[serde(default)]
    pub model: Model,
    /// Cost model: the asset of the asset register that carries the property.
    #[serde(default)]
    pub asset: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RentalUnit {
    pub property: String,
    #[serde(default)]
    pub description: String,
    /// Area (any unit of measure; the key for service charges by area).
    #[serde(default)]
    pub area: Decimal,
    /// Other apportionment measures (persons, meter shares ...).
    #[serde(default)]
    pub measures: BTreeMap<String, Decimal>,
}

// ---------------------------------------------------------------- requests

/// A rental contract: the lessor's operating lease plus the landlord's terms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Letting {
    /// Role `LessorOperating`; its id is the letting's id.
    pub lease: LeaseContract,
    pub unit: String,
    #[serde(default)]
    pub deposit: Option<DepositReceived>,
    #[serde(default)]
    pub incentive: Option<Incentive>,
    #[serde(default)]
    pub service_charge: Option<ServiceCharge>,
    /// Rent as a share of the sales the tenant reports.
    #[serde(default)]
    pub sales_rent: Option<SalesRent>,
}

/// Sales-based rent: a percentage of the tenant's reported sales above breakpoints, in tiers,
/// per settlement period.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesRent {
    /// Ascending breakpoints: each tier's rate applies to the sales above its breakpoint up to
    /// the next breakpoint.
    pub tiers: Vec<SalesTier>,
    /// Minimum sales-based rent of a settlement period.
    #[serde(default)]
    pub minimum: Option<Decimal>,
    /// Maximum sales-based rent of a settlement period.
    #[serde(default)]
    pub maximum: Option<Decimal>,
    /// Advance billed with each rent (taxed with the letting's tax code), settled at the
    /// settlement.
    #[serde(default)]
    pub advance: Decimal,
    /// The agreement's settlement period, for which the breakpoints, minimum and maximum are
    /// given (none: the calendar year).
    #[serde(default)]
    pub period: Option<SalesPeriod>,
    /// Several settlements within one settlement period: cumulative (default) or each on its own.
    #[serde(default)]
    pub settlement: SalesSettlementMode,
    /// Breakpoints, minimum and maximum of a period the letting covers only in part.
    #[serde(default)]
    pub proration: SalesProration,
    #[serde(default)]
    pub proration_basis: ProrationBasis,
    /// When the rent is income: at the settlement (default) or on the reported sales.
    #[serde(default)]
    pub recognition: SalesRecognition,
}

/// Settlement periods of sales-based rent: `months` long (1, 2, 3, 4, 6 or 12), the first
/// starting on the first of `first_month` (default January).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesPeriod {
    pub months: u32,
    #[serde(default)]
    pub first_month: Option<u32>,
}

/// Settlements within one settlement period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesSettlementMode {
    /// Each settlement works out the rent on the sales from the start of the period to its end
    /// with the period's terms and charges it less the rent of the earlier settlements of the
    /// period; the minimum applies at the settlement that closes the period.
    #[default]
    Cumulative,
    /// Each settlement on its own: the terms apply to the sales of the settlement as given.
    PerSettlement,
}

/// Proration of breakpoints, tier minimums, minimum and maximum when the letting starts or ends
/// within a settlement period.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesProration {
    #[default]
    Always,
    Never,
    /// Only when the letting starts within the period.
    AtStart,
    /// Only when the letting ends within the period.
    AtEnd,
}

/// Share of a period the letting covers: full calendar months (default) or days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProrationBasis {
    #[default]
    Months,
    Days,
}

/// When sales-based rent is income.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SalesRecognition {
    /// As the sales occur: each report accrues the rent the sales reported so far earn.
    OnReport,
    /// At the settlement.
    #[default]
    AtSettlement,
}

/// One register asset taken out of a disposal group that stays held for sale (IFRS 5.29).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRemoval {
    /// The disposal group.
    pub id: String,
    pub asset: String,
    pub date: Date,
    /// Recoverable amount of the asset at the date: below its carrying amount adjusted for the
    /// depreciation it would have had, the difference is an impairment of the register.
    #[serde(default)]
    pub recoverable: Option<Decimal>,
    /// Fair value of the remaining group.
    pub fair_value: Decimal,
    #[serde(default)]
    pub costs_to_sell: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesTier {
    /// Sales of the settlement period above which the rate applies.
    pub breakpoint: Decimal,
    /// Rate in % of the sales in the tier.
    pub rate: Decimal,
    /// Minimum rent of the tier once the sales reach its breakpoint.
    #[serde(default)]
    pub minimum: Option<Decimal>,
}

/// Sales reported by the tenant for a period (both days included).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesReport {
    /// The letting.
    pub id: String,
    pub from: Date,
    pub to: Date,
    pub sales: Decimal,
}

/// Settlement of sales-based rent for a period (both days included): the reports in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SalesSettlement {
    /// The letting.
    pub id: String,
    pub from: Date,
    pub to: Date,
    /// Posting date.
    pub date: Date,
}

/// What a member of a disposal group is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberKind {
    /// An asset of the asset register (non-current asset within the measurement scope).
    Asset,
    /// Goodwill allocated to the group: written down first, never written up.
    Goodwill,
    /// An asset outside the measurement scope (inventories, receivables, financial assets,
    /// deferred tax): measured under its own rules before the classification, carried at that.
    Other,
    /// A liability directly associated with the assets of the group.
    Liability,
}

/// An item of a disposal group carried on a general-ledger account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupAccountItem {
    /// Id of the member within the group.
    pub id: String,
    /// `Goodwill`, `Other` or `Liability`.
    pub kind: MemberKind,
    pub account: String,
    /// Carrying amount at the classification (positive for assets and liabilities).
    pub amount: Decimal,
}

/// A disposal group classified as held for sale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisposalGroup {
    pub id: String,
    pub date: Date,
    /// Assets of the asset register (their held-for-sale date must be the classification date).
    pub assets: Vec<String>,
    /// Goodwill, other assets and liabilities of the group.
    #[serde(default)]
    pub items: Vec<GroupAccountItem>,
    /// Fair value of the group as a whole (its net assets).
    pub fair_value: Decimal,
    #[serde(default)]
    pub costs_to_sell: Decimal,
    /// The group is a discontinued operation: its id is put on every line of the group's
    /// documents as the reporting attribute `DISCONTINUED`.
    #[serde(default)]
    pub discontinued: Option<String>,
}

/// Fair value less costs to sell of a disposal group measured again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMeasure {
    pub id: String,
    pub date: Date,
    pub fair_value: Decimal,
    #[serde(default)]
    pub costs_to_sell: Decimal,
}

/// Sale of a disposal group: the register retires its assets (all of them, whole); the other
/// items are derecognised against the result on disposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellGroup {
    pub id: String,
    pub retirement: crate::assets::Retirement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositReceived {
    pub amount: Decimal,
    /// Market rate for similar deposits, % a year: the deposit is measured at amortised cost
    /// (fair value = amount discounted to the refund date; the difference is deferred rent).
    /// None: carried at the amount.
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// Refund date; default: end of the lease term.
    #[serde(default)]
    pub refund: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Incentive {
    pub amount: Decimal,
    /// Account credited (bank, vendor for a fit-out paid for the tenant ...); default: the
    /// tenant's account (a credit to the tenant).
    #[serde(default)]
    pub offset_account: Option<String>,
    /// Partner of a customer or vendor offset account (default: the tenant).
    #[serde(default)]
    pub partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceCharge {
    /// Advance billed with each rent payment.
    #[serde(default)]
    pub advance: Decimal,
    /// Output tax code of advances and settlements.
    #[serde(default)]
    pub tax_code: Option<String>,
}

/// Apportionment key of service costs.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Key {
    #[default]
    Area,
    /// Equal shares per unit.
    Units,
    /// A measure of `RentalUnit.measures`.
    Measure(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyDate {
    pub id: String,
    pub date: Date,
}

/// Modification of an operating lease that is not a separate lease: a new lease from `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modify {
    pub id: String,
    pub date: Date,
    /// All payments after the date.
    pub payments: Vec<(Date, Decimal)>,
    /// New end of the lease term.
    pub end: Date,
}

/// Variable rent not in the lease payments (a share of the tenant's sales, usage): income when
/// it arises, billed with the letting's tax code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VariableRent {
    pub id: String,
    pub date: Date,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndLetting {
    pub id: String,
    pub date: Date,
    /// Termination fee charged to the tenant.
    #[serde(default)]
    pub penalty: Decimal,
    /// Part of the deposit retained (damages, arrears).
    #[serde(default)]
    pub retained: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DepositRefund {
    pub id: String,
    pub date: Date,
    #[serde(default)]
    pub retained: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceSettlement {
    pub property: String,
    /// Settlement period (both days included): costs and advances posted in it.
    pub from: Date,
    pub to: Date,
    /// Posting date.
    pub date: Date,
    #[serde(default)]
    pub key: Key,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FairValue {
    pub property: String,
    pub date: Date,
    pub fair_value: Decimal,
    /// Fair value hierarchy level (1, 2, 3) for the disclosure.
    #[serde(default)]
    pub level: Option<u8>,
}

/// Account (and partner) on the other side of a purchase or sale.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartnerOffset {
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Acquire {
    pub property: String,
    pub date: Date,
    /// Cost (purchase price and directly attributable costs).
    pub amount: Decimal,
    pub offset: PartnerOffset,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferKind {
    /// Owner-occupied asset of the register becomes investment property.
    FromOwnerOccupied {
        asset: String,
        #[serde(default)]
        fair_value: Option<Decimal>,
    },
    /// Investment property becomes owner-occupied (the receiving asset of the register).
    ToOwnerOccupied {
        asset: String,
        #[serde(default)]
        fair_value: Option<Decimal>,
    },
    /// Property held as inventory is let to others.
    FromInventory {
        account: String,
        carrying: Decimal,
        #[serde(default)]
        fair_value: Option<Decimal>,
    },
    /// Development with a view to sale starts: the property becomes inventory.
    ToInventory {
        account: String,
        #[serde(default)]
        fair_value: Option<Decimal>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub property: String,
    pub date: Date,
    pub kind: TransferKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dispose {
    pub property: String,
    pub date: Date,
    pub proceeds: Decimal,
    pub offset: PartnerOffset,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldForSale {
    /// Asset of the asset register.
    pub asset: String,
    pub date: Date,
    pub fair_value: Decimal,
    #[serde(default)]
    pub costs_to_sell: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SellHeld {
    /// The sale of the whole asset by the asset register.
    pub retirement: crate::assets::Retirement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unhold {
    pub asset: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PropertyRequest {
    /// Let a rental unit (commencement of the rental contract).
    Let(Box<Letting>),
    /// Straight-line income, incentive and deposit unwinding up to a date.
    Run(PropertyDate),
    /// The next rent becomes due: invoice to the tenant (with tax) and the service-charge advance.
    Bill(PropertyDate),
    Variable(VariableRent),
    Modify(Modify),
    Terminate(EndLetting),
    RefundDeposit(DepositRefund),
    /// Service-charge settlement of a property for a period.
    Settle(ServiceSettlement),
    /// Fair value of an investment property: disclosure input (cost model) or remeasurement
    /// (fair value model).
    FairValue(FairValue),
    /// Recognition at cost of an investment property under the fair value model.
    Acquire(Acquire),
    Transfer(Transfer),
    /// Sale of an investment property under the fair value model.
    Dispose(Dispose),
    /// Classification of an asset as held for sale.
    HoldForSale(HoldForSale),
    /// Fair value less costs to sell of an asset held for sale measured again.
    RemeasureHeld(HoldForSale),
    SellHeld(Box<SellHeld>),
    /// The asset no longer meets the held-for-sale criteria.
    Unhold(Unhold),
    /// Sales reported by a tenant with sales-based rent.
    ReportSales(SalesReport),
    /// Sales-based rent of a period settled: advances cleared, balance invoiced with tax.
    SettleSalesRent(SalesSettlement),
    /// Classification of a disposal group as held for sale.
    HoldGroup(Box<DisposalGroup>),
    /// Fair value less costs to sell of a disposal group measured again.
    RemeasureGroup(GroupMeasure),
    SellGroup(Box<SellGroup>),
    /// The disposal group no longer meets the held-for-sale criteria.
    UnholdGroup(PropertyDate),
    /// One asset of the register taken out of a disposal group; the rest stays held for sale.
    RemoveFromGroup(Box<GroupRemoval>),
}

impl PropertyRequest {
    pub fn transaction(&self) -> &'static str {
        "Property"
    }
}

// ---------------------------------------------------------------- records and state

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyRecord {
    pub id: String,
    pub event: PropertyEvent,
}

/// The landlord's terms of a letting as recorded at commencement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LettingTerms {
    pub unit: String,
    pub partner: String,
    pub partner_account: String,
    pub currency: String,
    pub start: Date,
    pub end: Date,
    #[serde(default)]
    pub deposit: Option<DepositReceived>,
    /// Deposit at initial recognition (fair value, or the amount).
    #[serde(default)]
    pub deposit_initial: Decimal,
    #[serde(default)]
    pub deposit_refund: Option<Date>,
    #[serde(default)]
    pub incentive: Decimal,
    #[serde(default)]
    pub service_charge: Option<ServiceCharge>,
    #[serde(default)]
    pub sales_rent: Option<SalesRent>,
}

/// A member of a disposal group as recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMember {
    pub id: String,
    pub kind: MemberKind,
    /// Account of a general-ledger item (none for register assets).
    #[serde(default)]
    pub account: Option<String>,
    /// Carrying amount at the classification (positive).
    pub carrying: Decimal,
    /// Write-down allocated (negative: a write-up of impairment recognised before).
    #[serde(default)]
    pub allowance: Decimal,
}

/// A disposal group as classified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupTerms {
    pub date: Date,
    pub members: Vec<GroupMember>,
    /// Write-down beyond what the members can take (not recognised).
    #[serde(default)]
    pub unallocated: Decimal,
    #[serde(default)]
    pub discontinued: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PropertyEvent {
    Let(Box<LettingTerms>),
    /// Cumulative amounts posted: incentive (of the current incentive segment), deposit
    /// interest and deferred rent released (since commencement).
    Ran {
        to: Date,
        incentive: Decimal,
        interest: Decimal,
        deferred: Decimal,
    },
    /// New lease from `date` to `end`; `incentive` left to spread over it.
    Modified {
        date: Date,
        end: Date,
        incentive: Decimal,
    },
    Terminated {
        date: Date,
    },
    DepositRefunded {
        date: Date,
    },
    /// Service charges of a property settled for a period.
    Settled {
        from: Date,
        to: Date,
    },
    FairValue {
        date: Date,
        value: Decimal,
        #[serde(default)]
        level: Option<u8>,
    },
    /// Fair value model: recognised at this carrying amount.
    Recognised {
        date: Date,
        amount: Decimal,
    },
    Derecognised {
        date: Date,
    },
    /// Cost model: transferred into or out of investment property.
    Transferred {
        date: Date,
        kind: String,
    },
    Held {
        date: Date,
        carrying: Decimal,
        allowance: Decimal,
    },
    HeldRemeasured {
        date: Date,
        allowance: Decimal,
    },
    HeldEnded {
        date: Date,
        sold: bool,
    },
    /// Sales reported by the tenant of a letting.
    SalesReported {
        from: Date,
        to: Date,
        sales: Decimal,
        /// Rent accrued on the report (recognition on reported sales).
        #[serde(default)]
        accrued: Decimal,
    },
    /// Sales-based rent of a letting settled for a period.
    SalesSettled {
        from: Date,
        to: Date,
        sales: Decimal,
        rent: Decimal,
    },
    GroupHeld(Box<GroupTerms>),
    /// New write-down per member (id, allowance) and the part not recognised.
    GroupRemeasured {
        date: Date,
        allowances: Vec<(String, Decimal)>,
        #[serde(default)]
        unallocated: Decimal,
    },
    GroupEnded {
        date: Date,
        sold: bool,
    },
    /// An asset taken out of the group; the write-downs of the members left.
    GroupMemberRemoved {
        date: Date,
        member: String,
        allowances: Vec<(String, Decimal)>,
        #[serde(default)]
        unallocated: Decimal,
    },
}

/// Name space of an event's id: letting, property or asset.
fn ns(e: &PropertyEvent) -> u8 {
    use PropertyEvent::*;
    match e {
        Let(_) | Ran { .. } | Modified { .. } | Terminated { .. } | DepositRefunded { .. } => 0,
        Settled { .. } | FairValue { .. } | Recognised { .. } | Derecognised { .. } | Transferred { .. } => 1,
        Held { .. } | HeldRemeasured { .. } | HeldEnded { .. } => 2,
        SalesReported { .. } | SalesSettled { .. } => 3,
        GroupHeld(_) | GroupRemeasured { .. } | GroupEnded { .. } | GroupMemberRemoved { .. } => 4,
    }
}

const LETTING: u8 = 0;
const PROPERTY: u8 = 1;
const HELD: u8 = 2;
const SALES: u8 = 3;
const GROUP: u8 = 4;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyState {
    /// Events per (name space, id), with the document that carried them.
    pub events: BTreeMap<(u8, String), Vec<(String, PropertyEvent)>>,
    /// Balances (document, company, group currency) per account and id (line assignment).
    pub balances: BTreeMap<(String, String), (Decimal, Decimal, Decimal)>,
}

impl PropertyState {
    fn known(&self, id: &str) -> bool {
        (0..=GROUP).any(|n| self.events.contains_key(&(n, id.to_string())))
    }

    pub fn apply(&mut self, d: &Document) {
        let created: BTreeSet<&str> = d.property.iter().map(|r| r.id.as_str()).collect();
        for l in &d.lines {
            let Some(a) = &l.assignment else { continue };
            if self.known(a) || created.contains(a.as_str()) {
                let e = self.balances.entry((l.account.clone(), a.clone())).or_default();
                e.0 += l.doc;
                e.1 += l.local;
                e.2 += l.group;
            }
        }
        if let Some(orig) = &d.reverses {
            for ev in self.events.values_mut() {
                ev.retain(|(n, _)| n != orig);
            }
            self.events.retain(|_, ev| !ev.is_empty());
        }
        for r in &d.property {
            self.events.entry((ns(&r.event), r.id.clone())).or_default().push((d.number.clone(), r.event.clone()));
        }
    }

    fn of(&self, space: u8, id: &str) -> &[(String, PropertyEvent)] {
        self.events.get(&(space, id.to_string())).map_or(&[], |v| v.as_slice())
    }
}

/// A letting as folded from its events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LettingItem {
    pub terms: LettingTerms,
    /// End of the current lease term.
    pub end: Date,
    pub ran_to: Date,
    pub incentive_from: Date,
    pub incentive_amount: Decimal,
    pub posted_incentive: Decimal,
    pub posted_interest: Decimal,
    pub posted_deferred: Decimal,
    pub terminated: Option<Date>,
    pub deposit_refunded: bool,
}

fn fold_letting(events: &[(String, PropertyEvent)]) -> Option<LettingItem> {
    let mut it: Option<LettingItem> = None;
    for (_, e) in events {
        match e {
            PropertyEvent::Let(t) => {
                it = Some(LettingItem {
                    terms: (**t).clone(),
                    end: t.end,
                    ran_to: t.start,
                    incentive_from: t.start,
                    incentive_amount: t.incentive,
                    posted_incentive: Decimal::ZERO,
                    posted_interest: Decimal::ZERO,
                    posted_deferred: Decimal::ZERO,
                    terminated: None,
                    deposit_refunded: t.deposit.is_none(),
                })
            }
            PropertyEvent::Ran { to, incentive, interest, deferred } => {
                if let Some(i) = &mut it {
                    i.ran_to = *to;
                    i.posted_incentive = *incentive;
                    i.posted_interest = *interest;
                    i.posted_deferred = *deferred;
                }
            }
            PropertyEvent::Modified { date, end, incentive } => {
                if let Some(i) = &mut it {
                    i.end = *end;
                    i.incentive_from = *date;
                    i.incentive_amount = *incentive;
                    i.posted_incentive = Decimal::ZERO;
                }
            }
            PropertyEvent::Terminated { date } => {
                if let Some(i) = &mut it {
                    i.terminated = Some(*date);
                }
            }
            PropertyEvent::DepositRefunded { .. } => {
                if let Some(i) = &mut it {
                    i.deposit_refunded = true;
                }
            }
            _ => {}
        }
    }
    it
}

/// The letting `id` (none if unknown).
pub fn letting(st: &State, id: &str) -> Option<LettingItem> {
    fold_letting(st.property.of(LETTING, id))
}

/// All lettings, by id.
pub fn lettings(st: &State) -> Vec<(String, LettingItem)> {
    st.property.events.iter().filter(|((n, _), _)| *n == LETTING).filter_map(|((_, id), ev)| fold_letting(ev).map(|i| (id.clone(), i))).collect()
}

/// A property's register: fair values, recognition (fair value model), settlements.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropertyItem {
    pub recognised: Option<Date>,
    pub derecognised: Option<Date>,
    /// Fair value model: carrying amount by the register.
    pub carrying: Decimal,
    pub fair_values: Vec<(Date, Decimal, Option<u8>)>,
    pub settled_to: Option<Date>,
    pub transfers: Vec<(Date, String)>,
}

impl PropertyItem {
    /// Recognised under the fair value model and not derecognised since.
    pub fn carried(&self) -> bool {
        self.recognised.is_some() && self.derecognised.is_none()
    }
}

pub fn property_item(st: &State, id: &str) -> PropertyItem {
    let mut p = PropertyItem::default();
    for (_, e) in st.property.of(PROPERTY, id) {
        match e {
            PropertyEvent::Recognised { date, amount } => {
                p.recognised = Some(*date);
                p.derecognised = None;
                p.carrying = *amount;
            }
            PropertyEvent::FairValue { date, value, level } => {
                p.fair_values.push((*date, *value, *level));
                if p.carried() {
                    p.carrying = *value;
                }
            }
            PropertyEvent::Derecognised { date } => {
                p.derecognised = Some(*date);
                p.carrying = Decimal::ZERO;
            }
            PropertyEvent::Settled { to, .. } => {
                p.settled_to = Some(p.settled_to.map_or(*to, |x| x.max(*to)));
            }
            PropertyEvent::Transferred { date, kind } => p.transfers.push((*date, kind.clone())),
            _ => {}
        }
    }
    p
}

/// An asset classified as held for sale.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeldItem {
    pub date: Date,
    pub carrying: Decimal,
    pub allowance: Decimal,
    pub ended: Option<Date>,
}

pub fn held_item(st: &State, asset: &str) -> Option<HeldItem> {
    let mut h: Option<HeldItem> = None;
    for (_, e) in st.property.of(HELD, asset) {
        match e {
            PropertyEvent::Held { date, carrying, allowance } => {
                h = Some(HeldItem { date: *date, carrying: *carrying, allowance: *allowance, ended: None });
            }
            PropertyEvent::HeldRemeasured { allowance, .. } => {
                if let Some(x) = &mut h {
                    x.allowance = *allowance;
                }
            }
            PropertyEvent::HeldEnded { date, .. } => {
                if let Some(x) = &mut h {
                    x.ended = Some(*date);
                }
            }
            _ => {}
        }
    }
    h
}

/// Sales reports and settlements of a letting with sales-based rent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SalesItem {
    /// (from, to, sales) per report.
    pub reports: Vec<(Date, Date, Decimal)>,
    /// Rent accrued per report (same order as `reports`).
    pub accrued: Vec<Decimal>,
    /// Document of each report (same order as `reports`).
    pub report_docs: Vec<String>,
    /// (from, to, sales, rent) per settlement.
    pub settled: Vec<(Date, Date, Decimal, Decimal)>,
}

pub fn sales_item(st: &State, letting: &str) -> SalesItem {
    let mut s = SalesItem::default();
    for (doc, e) in st.property.of(SALES, letting) {
        match e {
            PropertyEvent::SalesReported { from, to, sales, accrued } => {
                s.reports.push((*from, *to, *sales));
                s.accrued.push(*accrued);
                s.report_docs.push(doc.clone());
            }
            PropertyEvent::SalesSettled { from, to, sales, rent } => s.settled.push((*from, *to, *sales, *rent)),
            _ => {}
        }
    }
    s
}

/// A disposal group classified as held for sale, with its current write-downs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldGroup {
    pub terms: GroupTerms,
    pub ended: Option<Date>,
    pub sold: bool,
}

pub fn held_group(st: &State, id: &str) -> Option<HeldGroup> {
    let mut g: Option<HeldGroup> = None;
    for (_, e) in st.property.of(GROUP, id) {
        match e {
            PropertyEvent::GroupHeld(t) => g = Some(HeldGroup { terms: (**t).clone(), ended: None, sold: false }),
            PropertyEvent::GroupRemeasured { allowances, unallocated, .. } => {
                if let Some(x) = &mut g {
                    for m in &mut x.terms.members {
                        if let Some((_, a)) = allowances.iter().find(|(id, _)| *id == m.id) {
                            m.allowance = *a;
                        }
                    }
                    x.terms.unallocated = *unallocated;
                }
            }
            PropertyEvent::GroupEnded { date, sold } => {
                if let Some(x) = &mut g {
                    x.ended = Some(*date);
                    x.sold = *sold;
                }
            }
            PropertyEvent::GroupMemberRemoved { member, allowances, unallocated, .. } => {
                if let Some(x) = &mut g {
                    x.terms.members.retain(|m| m.id != *member);
                    for m in &mut x.terms.members {
                        if let Some((_, a)) = allowances.iter().find(|(id, _)| *id == m.id) {
                            m.allowance = *a;
                        }
                    }
                    x.terms.unallocated = *unallocated;
                }
            }
            _ => {}
        }
    }
    g
}

/// The active disposal group an asset of the register belongs to.
pub fn group_of_asset(st: &State, asset: &str) -> Option<String> {
    st.property.events.keys().filter(|(n, _)| *n == GROUP).map(|(_, id)| id).find_map(|id| {
        let g = held_group(st, id)?;
        if g.ended.is_none() && g.terms.members.iter().any(|m| m.kind == MemberKind::Asset && m.id == asset) {
            Some(id.clone())
        } else {
            None
        }
    })
}

/// A real-estate document may be reversed only if it carries the latest event of each of its
/// lettings, properties and assets held for sale.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    for r in &orig.property {
        let ev = st.property.of(ns(&r.event), &r.id);
        if ev.last().map(|(n, _)| n.as_str()) != Some(orig.number.as_str()) {
            return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a later real-estate event exists; reverse it first" });
        }
    }
    Ok(())
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = PropertyState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.property {
        return Err("real-estate register differs from the documents".into());
    }
    if cfg.property.is_none() {
        return Ok(());
    }
    let bal = |role: PRole, id: &str| -> Decimal {
        acct(cfg, role).ok().and_then(|a| s.balances.get(&(a, id.to_string())).map(|x| x.0)).unwrap_or_default()
    };
    // Fair value model: the ledger carries the register's amount.
    for (n, id) in st.property.events.keys() {
        if *n == PROPERTY {
            let p = property_item(st, id);
            if p.recognised.is_some() && bal(PRole::InvestmentProperty, id) != p.carrying {
                return Err(format!(
                    "investment property {id}: {} on the ledger, {} by the register",
                    bal(PRole::InvestmentProperty, id),
                    p.carrying
                ));
            }
        }
        if *n == GROUP {
            if let Some(g) = held_group(st, id) {
                let open = g.ended.is_none();
                let (mut shown, mut liab, mut allowance) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
                for m in g.terms.members.iter().filter(|_| open) {
                    if m.kind == MemberKind::Liability {
                        liab += m.carrying;
                    } else {
                        shown += m.carrying;
                    }
                    allowance += m.allowance;
                }
                if bal(PRole::HeldForSale, id) != shown
                    || bal(PRole::LiabilitiesHeldForSale, id) != -liab
                    || bal(PRole::HeldForSaleAllowance, id) != -allowance
                {
                    return Err(format!("disposal group {id}: presentation or allowance differs from the register"));
                }
            }
        }
        if *n == SALES {
            sales::audit(cfg, st, id, &bal)?;
        }
        if *n == HELD {
            if let Some(h) = held_item(st, id) {
                let (shown, allowance) = if h.ended.is_some() { (Decimal::ZERO, Decimal::ZERO) } else { (h.carrying, h.allowance) };
                if bal(PRole::HeldForSale, id) != shown || bal(PRole::HeldForSaleAllowance, id) != -allowance {
                    return Err(format!("asset held for sale {id}: presentation or allowance differs from the register"));
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- helpers

fn invalid(s: impl Into<String>) -> Rejection {
    Rejection::PropertyInvalid(s.into())
}

fn pcfg(cfg: &Config) -> R<&PropertyConfig> {
    cfg.property.as_ref().ok_or_else(|| invalid("real-estate accounting is not configured"))
}

fn acct(cfg: &Config, role: PRole) -> R<String> {
    let a = pcfg(cfg)?.accounts.get(&role).ok_or_else(|| invalid(format!("no real-estate account for {role:?}")))?;
    account(cfg, a)?;
    Ok(a.clone())
}

/// The lease module's account of a letting (lease income, accrued rent).
fn lease_acct(cfg: &Config, c: &LeaseContract, role: LRole) -> R<String> {
    crate::lease::acct(cfg, c, role)
}

fn big(x: Decimal) -> bool {
    x.abs() > crate::engine::MAX_AMOUNT
}

fn line(cfg: &Config, account: &str, cur: &str, doc: Decimal, date: Date, id: &str, text: &str) -> R<Line> {
    let doc = round_to(doc, decimals(cfg, cur)?);
    let local = translate(cfg, doc, cur, &cfg.local_currency, date)?;
    let group = to_group(cfg, &cfg.rate_type, doc, local, cur, date)?;
    let mut l = new_line(LineRole::Entered, account.to_string());
    (l.doc, l.local, l.group) = (doc, local, group);
    l.assignment = Some(id.to_string());
    l.text = Some(text.to_string());
    Ok(l)
}

/// A line on a customer, vendor or general-ledger account (partner set for customers and
/// vendors).
#[allow(clippy::too_many_arguments)]
fn partner_line(cfg: &Config, acc: &str, partner: Option<&str>, cur: &str, doc: Decimal, date: Date, id: &str, text: &str) -> R<Line> {
    let mut l = line(cfg, acc, cur, doc, date, id, text)?;
    match account(cfg, acc)?.kind {
        AccountKind::Customer => {
            l.role = LineRole::Customer;
            l.partner = Some(partner.ok_or_else(|| Rejection::PartnerRequired(acc.to_string()))?.to_string());
        }
        AccountKind::Vendor => {
            l.role = LineRole::Vendor;
            l.partner = Some(partner.ok_or_else(|| Rejection::PartnerRequired(acc.to_string()))?.to_string());
        }
        AccountKind::Gl => {}
    }
    Ok(l)
}

/// Balance of an account for an id including the draft's lines.
fn balance3(st: &State, lines: &[Line], account: &str, id: &str) -> (Decimal, Decimal, Decimal) {
    let (mut a, mut b, mut g) = st.property.balances.get(&(account.to_string(), id.to_string())).copied().unwrap_or_default();
    for l in lines.iter().filter(|l| l.account == account && l.assignment.as_deref() == Some(id)) {
        a += l.doc;
        b += l.local;
        g += l.group;
    }
    (a, b, g)
}

fn base(cfg: &Config, date: Date, cur: &str, text: String) -> R<Draft> {
    decimals(cfg, cur)?;
    Ok(Draft { doc_type: pcfg(cfg)?.doc_type.clone(), date, currency: cur.to_string(), text, ..Draft::default() })
}

/// Add the lines and records of another module's draft.
fn merge(d: &mut Draft, x: Draft) {
    d.lines.extend(x.lines);
    d.lease.extend(x.lease);
    d.tax_items.extend(x.tax_items);
    d.wht_items.extend(x.wht_items);
    d.property.extend(x.property);
}

/// Clear an account's balance for `id` (at its book values in every currency) against
/// `other` (at the day's rate).
#[allow(clippy::too_many_arguments)]
fn clear_against(cfg: &Config, st: &State, d: &mut Draft, account: &str, other: &str, cur: &str, date: Date, id: &str, text: &str) -> R<()> {
    let (bd, bl, bg) = balance3(st, &d.lines, account, id);
    if bd.is_zero() && bl.is_zero() && bg.is_zero() {
        return Ok(());
    }
    let mut l = line(cfg, account, cur, -bd, date, id, text)?;
    (l.local, l.group) = (-bl, -bg);
    d.lines.push(l);
    d.lines.push(line(cfg, other, cur, bd, date, id, text)?);
    Ok(())
}

/// The company and group currency difference left by lines at book values goes to the
/// exchange-difference account (in a company-currency document only the group currency can
/// differ; without an exchange-difference account that is left to the document's rounding).
fn settle_fx(cfg: &Config, cur: &str, date: Date, id: &str, d: &mut Draft) -> R<()> {
    let sl: Decimal = d.lines.iter().map(|l| l.local).sum();
    let sg: Decimal = d.lines.iter().map(|l| l.group).sum();
    if sl.is_zero() && sg.is_zero() {
        return Ok(());
    }
    let acc = match acct(cfg, PRole::ExchangeDifference) {
        Ok(a) => a,
        Err(e) => match lease_fx_account(cfg) {
            Some(a) => a,
            None if cur == cfg.local_currency => return Ok(()),
            None => return Err(e),
        },
    };
    let mut l = line(cfg, &acc, cur, Decimal::ZERO, date, id, "Exchange difference")?;
    (l.local, l.group) = (-sl, -sg);
    d.lines.push(l);
    Ok(())
}

/// The lease module's exchange-difference account, if configured.
fn lease_fx_account(cfg: &Config) -> Option<String> {
    cfg.lease.accounts.get(&LRole::ExchangeDifference).filter(|a| cfg.accounts.contains_key(*a)).cloned()
}

/// Output tax of `code` on the revenue side of the partner line `d.lines[pi]` (the base is the
/// partner amount); the partner line becomes the gross amount.
fn output_tax(cfg: &Config, code: &str, cur: &str, date: Date, d: &mut Draft, pi: usize) -> R<()> {
    use crate::tax::{TaxContext, TaxKind};
    let tc = crate::tax::tax_code(cfg, code)?;
    if tc.kind != TaxKind::Output {
        return Err(invalid(format!("tax code {code} is not an output tax code")));
    }
    crate::tax::check_tax_period(cfg, date)?;
    let Some(partner) = d.lines.get(pi).cloned() else { return Ok(()) };
    let mut b = new_line(LineRole::Entered, String::new());
    (b.doc, b.local, b.group) = (-partner.doc, -partner.local, -partner.group);
    b.tax_code = Some(code.to_string());
    let before = (b.doc, b.local, b.group);
    let ctx = TaxContext {
        currency: cur,
        rt: &cfg.rate_type,
        translation_date: date,
        tax_date: date,
        rate_date: date,
        tax_factor: None,
        business_place: cfg.tax.default_business_place.clone(),
        doc_kind: None,
        down_payment: false,
        discount_pct: None,
    };
    let mut work = vec![b];
    let res = crate::tax::apply_to_lines(cfg, &ctx, &mut work, &[], &[], &[])?;
    if work.first().is_some_and(|w| (w.doc, w.local, w.group) != before) {
        return Err(invalid(format!("tax code {code}: tax distributed onto the base is not supported for rent")));
    }
    let (mut td, mut tl, mut tg) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for l in &res.lines {
        td += l.doc;
        tl += l.local;
        tg += l.group;
    }
    d.lines.extend(res.lines);
    if let Some(p) = d.lines.get_mut(pi) {
        p.doc -= td;
        p.local -= tl;
        p.group -= tg;
    }
    d.tax_items.extend(res.items);
    Ok(())
}

/// Straight-line share of `total` from `from` to `end` reached at `to` (rounded; all of it
/// at or after the end).
fn straight(total: Decimal, from: Date, end: Date, to: Date, dp: u32) -> R<Decimal> {
    if to >= end || from >= end {
        return Ok(total);
    }
    if to <= from {
        return Ok(Decimal::ZERO);
    }
    let days = |a: Date, b: Date| Decimal::from(a.days_until(b).max(0));
    Ok(round_to(crate::engine::div(crate::engine::mul(total, days(from, to))?, days(from, end))?, dp))
}

// ---------------------------------------------------------------- requests

pub(crate) fn post(cfg: &Config, st: &State, r: &PropertyRequest) -> R<Draft> {
    pcfg(cfg)?;
    match r {
        PropertyRequest::Let(x) => letting::let_unit(cfg, st, x),
        PropertyRequest::Run(x) => letting::run(cfg, st, x),
        PropertyRequest::Bill(x) => letting::bill(cfg, st, x),
        PropertyRequest::Variable(x) => letting::variable(cfg, st, x),
        PropertyRequest::Modify(x) => letting::modify(cfg, st, x),
        PropertyRequest::Terminate(x) => letting::terminate(cfg, st, x),
        PropertyRequest::RefundDeposit(x) => letting::refund(cfg, st, x),
        PropertyRequest::Settle(x) => service::settle(cfg, st, x),
        PropertyRequest::FairValue(x) => investment::fair_value(cfg, st, x),
        PropertyRequest::Acquire(x) => investment::acquire(cfg, st, x),
        PropertyRequest::Transfer(x) => investment::transfer(cfg, st, x),
        PropertyRequest::Dispose(x) => investment::dispose(cfg, st, x),
        PropertyRequest::HoldForSale(x) => held::hold(cfg, st, x),
        PropertyRequest::RemeasureHeld(x) => held::remeasure(cfg, st, x),
        PropertyRequest::SellHeld(x) => held::sell(cfg, st, x),
        PropertyRequest::Unhold(x) => held::unhold(cfg, st, x),
        PropertyRequest::ReportSales(x) => sales::report(cfg, st, x),
        PropertyRequest::SettleSalesRent(x) => sales::settle(cfg, st, x),
        PropertyRequest::HoldGroup(x) => group::hold(cfg, st, x),
        PropertyRequest::RemeasureGroup(x) => group::remeasure(cfg, st, x),
        PropertyRequest::SellGroup(x) => group::sell(cfg, st, x),
        PropertyRequest::UnholdGroup(x) => group::unhold(cfg, st, x),
        PropertyRequest::RemoveFromGroup(x) => group::remove(cfg, st, x),
    }
}
