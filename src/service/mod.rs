//! Customer service and warranty: machine serial numbers with their warranty period,
//! warranty provision at sale (Ind AS 37) and its use, re-measurement, unwinding and release at
//! expiry; service orders (warranty, fixed price, resource-related, maintenance contract,
//! goodwill, internal, repair of customer equipment) collecting spare parts, labour, external
//! services and expenses; resource-related billing through a sales order (sales billing is
//! reused); work in process of open billable orders; settlement of the order costs to the
//! provision or to the right expense; customer warranty claims and vendor recovery claims.
//!
//! Engine design kept: pure post(config, state, request); every fact is a record on the posted
//! document (`Document.service`); the service state is re-derived from the documents by
//! `check::audit`. Inventory: the service spec.

pub mod loaner;
pub mod state;
pub mod supplier;

use crate::engine::{decimals, new_line, round_to, translate, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use state::{OrderState, Pool, ServiceState, Status};

pub(crate) type R<T> = Result<T, Rejection>;

/// Result of the warranty check of a machine at a date.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WarrantyCheck {
    Valid,
    /// The date is before the warranty start (not yet commissioned).
    BeforeStart,
    /// The warranty has ended.
    Expired,
    /// No warranty is recorded for the machine.
    NoWarranty,
    /// The warranty is limited by a counter (running hours) and no reading of that counter is
    /// recorded for the machine up to the date.
    NoReading,
    /// The latest reading of the warranty's counter is above its limit.
    CounterExceeded,
}

/// Why a service request was refused (carried in `Rejection::Service`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceRejection {
    NotConfigured(&'static str),
    Unknown {
        what: &'static str,
        id: String,
    },
    Exists {
        what: &'static str,
        id: String,
    },
    /// The serial number is already registered for another machine.
    DuplicateSerial(String),
    /// Serial numbers given do not match the billed quantity.
    SerialCount {
        item: u32,
        quantity: Decimal,
        serials: usize,
    },
    AlreadyProvided {
        billing: String,
        item: u32,
    },
    NotAnInvoice(String),
    /// The warranty check refused the order or claim.
    Warranty(WarrantyCheck),
    /// The order date is outside the maintenance contract's period.
    NotCovered {
        order: String,
    },
    WrongCustomer {
        expected: String,
    },
    /// The order is not in the status the request needs.
    Status {
        order: String,
        status: Status,
    },
    /// More returned than issued to the order.
    ReturnTooLarge {
        material: String,
        issued: Decimal,
    },
    NothingDue,
    /// Billable costs of a resource-related order are not yet billed.
    UnbilledCosts(String),
    /// The vendor's warranty needs the defective part back before a claim.
    PartNotReturned,
    TooMuch {
        open: Decimal,
    },
    WrongKind(&'static str),
    /// The supplier's warranty of the component does not cover the recovery claim (SRV-004).
    SupplierWarranty(WarrantyCheck),
    /// A plain special-stock return or issue would take loaners that are out under a service
    /// order; they move only under that order (SRV-045).
    LoanerOutForOrder {
        order: String,
        material: String,
        out: Decimal,
    },
}

pub(crate) fn err(e: ServiceRejection) -> Rejection {
    Rejection::Service(e)
}

fn unknown(what: &'static str, id: &str) -> Rejection {
    err(ServiceRejection::Unknown { what, id: id.to_string() })
}

// ---------------------------------------------------------------- configuration

/// Warranty given with a material: provision in percent of the net sale or per unit, and the
/// warranty period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarrantyRule {
    #[serde(default)]
    pub percent: Option<Decimal>,
    #[serde(default)]
    pub per_unit: Option<Decimal>,
    pub months: u32,
    /// The warranty also ends when a counter of the machine (running hours, operating cycles)
    /// passes a limit; checked against the machine's measurement readings. None: by date only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter: Option<CounterLimit>,
}

/// Counter that limits a warranty: unit of the measurement readings and the limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CounterLimit {
    pub unit: String,
    pub limit: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CostType {
    Material,
    Labour,
    External,
    Expense,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceConfig {
    /// Document type of service postings (labour, external costs, provision, settlement, WIP,
    /// claims).
    #[serde(default)]
    pub doc_type: String,
    /// Document type of records without value (orders, completion, warranty start).
    #[serde(default)]
    pub record_doc_type: String,
    /// Goods movement types: spare part issued to a service order, returned from it.
    #[serde(default)]
    pub spare_movement: String,
    #[serde(default)]
    pub spare_return_movement: String,
    #[serde(default)]
    pub labour_cost: String,
    #[serde(default)]
    pub labour_absorption: String,
    /// Activity -> rate per hour.
    #[serde(default)]
    pub activity_rates: BTreeMap<String, Decimal>,
    #[serde(default)]
    pub external_cost: String,
    /// Credit side of the settlement of order costs.
    #[serde(default)]
    pub settle_credit: String,
    /// Settlement receivers.
    #[serde(default)]
    pub cost_of_service: String,
    #[serde(default)]
    pub goodwill: String,
    #[serde(default)]
    pub amc_cost: String,
    #[serde(default)]
    pub internal: String,
    /// Warranty provision (liability), its expense, its release and the unwinding cost.
    #[serde(default)]
    pub provision: String,
    #[serde(default)]
    pub provision_expense: String,
    #[serde(default)]
    pub provision_release: Option<String>,
    #[serde(default)]
    pub finance_cost: String,
    /// Material -> warranty given.
    #[serde(default)]
    pub warranty: BTreeMap<String, WarrantyRule>,
    /// Work in process of open billable orders and its P&L change account.
    #[serde(default)]
    pub wip: Option<String>,
    #[serde(default)]
    pub wip_change: Option<String>,
    /// Vendor recovery claims: income (or cost reduction) account; part return required.
    #[serde(default)]
    pub recovery: String,
    #[serde(default)]
    pub claim_needs_part: bool,
    /// Resource-related billing: material billed per cost type, markup percent, item type
    /// and pricing element of the billing request.
    #[serde(default)]
    pub rr_materials: BTreeMap<CostType, String>,
    #[serde(default)]
    pub rr_markup: BTreeMap<CostType, Decimal>,
    #[serde(default)]
    pub rr_item_category: String,
    #[serde(default)]
    pub rr_condition: String,
    /// A recovery claim naming a machine needs a supplier warranty of that supplier for the
    /// machine (SRV-004); without this, claims without a recorded supplier warranty pass.
    #[serde(default)]
    pub supplier_warranty_required: bool,
    /// Goods movement type (a receipt) for a defective unit or part taken back into stock from
    /// a service order at a value that is credited to the order (SRV-046, SRV-047).
    #[serde(default)]
    pub received_movement: String,
    /// Machine or component -> its superior machine (the component is built into it).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub superior: BTreeMap<String, String>,
    /// A machine or component without a warranty of its own is covered by the warranty of its
    /// superior machine (the nearest up the hierarchy that has one). Off: no warranty.
    #[serde(default)]
    pub inherit_superior: bool,
}

// ---------------------------------------------------------------- requests

/// Warranty provision for an invoice: per billed item whose material gives a warranty; the
/// machines' serial numbers (one per unit) each get their own warranty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provide {
    pub billing: String,
    pub date: Date,
    /// Billing item -> serial numbers.
    #[serde(default)]
    pub serials: BTreeMap<u32, Vec<String>>,
    /// Warranty start (default the billing date).
    #[serde(default)]
    pub start: Option<Date>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderKind {
    /// Free of charge under warranty: costs settled to the warranty provision.
    Warranty,
    /// Billed at a fixed price by its sales order.
    FixedPrice,
    /// Billed from its costs (resource-related billing).
    ResourceRelated,
    /// Under an annual maintenance contract (its sales order): costs to the contract's cost.
    Amc,
    /// Out of warranty, free as goodwill.
    Goodwill,
    Internal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceOrder {
    pub id: String,
    pub date: Date,
    pub customer: String,
    pub kind: OrderKind,
    /// Machine (serial number or warranty pool) serviced.
    #[serde(default)]
    pub machine: Option<String>,
    /// Sales order of the fixed price or of the maintenance contract.
    #[serde(default)]
    pub sales_order: Option<String>,
    /// Customer equipment received for repair (serial number; not our stock, no value).
    #[serde(default)]
    pub equipment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CostEntry {
    /// Spare part issued from stock to the order.
    Spare {
        material: String,
        plant: String,
        quantity: Decimal,
    },
    /// Unused spare part back to stock at the order's issue value.
    SpareReturn {
        material: String,
        plant: String,
        quantity: Decimal,
    },
    Labour {
        activity: String,
        hours: Decimal,
    },
    /// Subcontractor invoice to the order.
    External {
        vendor: String,
        amount: Decimal,
        reference: String,
    },
    /// Travel and other expenses (debit to the order, credit e.g. employee or cash).
    Expense {
        amount: Decimal,
        credit: String,
    },
    /// Defective unit taken back in an exchange, or a defective part returned by the
    /// customer: received into stock at `value` (company currency), credited to the order
    /// (SRV-046, SRV-047). From stock it is repaired, scrapped or sent to the supplier with
    /// ordinary goods movements.
    Received {
        material: String,
        plant: String,
        quantity: Decimal,
        value: Decimal,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCost {
    pub order: String,
    pub date: Date,
    pub entry: CostEntry,
    /// Billed to the customer (default: billable orders yes, others no).
    #[serde(default)]
    pub billable: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdjustReason {
    /// Change in estimate: to warranty expense.
    Estimate,
    /// Unwinding of the discount: finance cost.
    Unwinding,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceRequest {
    Provide(Box<Provide>),
    /// Warranty starts later (commissioning): new start date of a machine's warranty.
    Start {
        machine: String,
        date: Date,
    },
    Order(Box<ServiceOrder>),
    Cost(Box<OrderCost>),
    Complete {
        order: String,
        date: Date,
    },
    Settle {
        order: String,
        date: Date,
    },
    /// Billing request (a sales order) from the billable, unbilled costs.
    BillingRequest {
        order: String,
        date: Date,
    },
    Wip {
        date: Date,
    },
    Adjust {
        machine: String,
        date: Date,
        amount: Decimal,
        reason: AdjustReason,
    },
    Expiry {
        date: Date,
    },
    /// Customer claim (customer repaired, we reimburse): accepted amount credited.
    Claim {
        id: String,
        machine: String,
        date: Date,
        claimed: Decimal,
        accepted: Decimal,
    },
    /// Recovery claim to the component vendor.
    VendorClaim {
        id: String,
        vendor: String,
        date: Date,
        amount: Decimal,
        machine: Option<String>,
        part_returned: bool,
    },
    /// The vendor's answer: accepted amount; the rest is written back.
    VendorAnswer {
        id: String,
        date: Date,
        accepted: Decimal,
    },
    /// Warranty received from a component's supplier for a machine (SRV-004).
    SupplierWarranty(Box<supplier::SupplierWarranty>),
    /// Measurement reading of a machine's counter (running hours) for a counter-limited
    /// warranty.
    Reading {
        machine: String,
        date: Date,
        unit: String,
        value: Decimal,
    },
    /// Loaner lent, returned or written off under a service order (SRV-045).
    Loaner(Box<loaner::Loaner>),
}

impl ServiceRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            ServiceRequest::Provide(_) => "WarrantyProvision",
            ServiceRequest::Start { .. } => "WarrantyStart",
            ServiceRequest::Order(_) => "ServiceOrder",
            ServiceRequest::Cost(_) => "ServiceCost",
            ServiceRequest::Complete { .. } => "ServiceComplete",
            ServiceRequest::Settle { .. } => "ServiceSettlement",
            ServiceRequest::BillingRequest { .. } => "ServiceBillingRequest",
            ServiceRequest::Wip { .. } => "ServiceWip",
            ServiceRequest::Adjust { .. } => "WarrantyAdjustment",
            ServiceRequest::Expiry { .. } => "WarrantyExpiry",
            ServiceRequest::Claim { .. } => "WarrantyClaim",
            ServiceRequest::VendorClaim { .. } => "VendorRecoveryClaim",
            ServiceRequest::VendorAnswer { .. } => "VendorClaimAnswer",
            ServiceRequest::SupplierWarranty(_) => "SupplierWarranty",
            ServiceRequest::Reading { .. } => "MeasurementReading",
            ServiceRequest::Loaner(_) => "ServiceLoaner",
        }
    }
}

// ---------------------------------------------------------------- records

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolRecord {
    pub id: String,
    #[serde(default)]
    pub serial: Option<String>,
    pub billing: String,
    pub item: u32,
    pub material: String,
    pub customer: String,
    pub start: Date,
    /// End of the warranty: the last day covered when `last_day` is set; on records made
    /// before, start + months (the first day not covered).
    pub end: Date,
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last_day: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counter: Option<CounterLimit>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostRecord {
    pub order: String,
    pub kind: CostType,
    /// Company currency; negative for a return.
    pub amount: Decimal,
    pub billable: bool,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub quantity: Option<Decimal>,
    /// Plant of a spare part issued or returned (#107); none on records made before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plant: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettleRecord {
    pub order: String,
    pub total: Decimal,
    /// Part taken from the warranty provision, and of which machine.
    pub provision: Decimal,
    #[serde(default)]
    pub machine: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServiceRecord {
    Provision(Vec<PoolRecord>),
    Start {
        machine: String,
        start: Date,
        end: Date,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        last_day: bool,
    },
    Order(Box<ServiceOrder>),
    Cost(CostRecord),
    Complete {
        order: String,
    },
    Settle(SettleRecord),
    BillingRequest {
        order: String,
        costs: Vec<String>,
    },
    Wip(Vec<(String, Decimal)>),
    Adjust {
        machine: String,
        amount: Decimal,
    },
    Expiry(Vec<(String, Decimal)>),
    Claim {
        id: String,
        machine: String,
        accepted: Decimal,
        provision: Decimal,
    },
    VendorClaim {
        id: String,
        vendor: String,
        amount: Decimal,
    },
    VendorAnswer {
        id: String,
        accepted: Decimal,
    },
    SupplierWarranty(Box<supplier::SupplierRecord>),
    Reading {
        machine: String,
        date: Date,
        unit: String,
        value: Decimal,
    },
    Loaner(loaner::LoanerRecord),
}

// ---------------------------------------------------------------- helpers

struct Out {
    lines: Vec<Line>,
}

impl Out {
    fn push(&mut self, cfg: &Config, date: Date, account: &str, local: Decimal, assignment: &str, text: &str) -> R<()> {
        if local.is_zero() {
            return Ok(());
        }
        let mut x = new_line(LineRole::Entered, account.to_string());
        let g = translate(cfg, local, &cfg.local_currency, &cfg.group_currency, date)?;
        (x.doc, x.local, x.group) = (local, local, g);
        x.assignment = Some(assignment.to_string());
        x.text = Some(text.to_string());
        self.lines.push(x);
        Ok(())
    }
    fn partner(&mut self, cfg: &Config, date: Date, partner: (&str, AccountKind), local: Decimal, (assignment, text): (&str, &str)) -> R<()> {
        let (partner, kind) = partner;
        let p = cfg.partners.get(partner).filter(|p| p.kind == kind).ok_or_else(|| Rejection::PartnerRequired(partner.to_string()))?;
        let acc = p.account.clone().ok_or_else(|| Rejection::PartnerRequired(partner.to_string()))?;
        let mut x = new_line(if kind == AccountKind::Vendor { LineRole::Vendor } else { LineRole::Customer }, acc);
        let g = translate(cfg, local, &cfg.local_currency, &cfg.group_currency, date)?;
        (x.doc, x.local, x.group) = (local, local, g);
        x.partner = Some(partner.to_string());
        x.assignment = Some(assignment.to_string());
        x.text = Some(text.to_string());
        self.lines.push(x);
        Ok(())
    }
    /// Make the group currency balance (translation of each line rounds on its own).
    fn balance_group(&mut self) {
        let g: Decimal = self.lines.iter().map(|l| l.group).sum();
        if let Some(l) = self.lines.iter_mut().max_by_key(|l| l.local.abs()) {
            l.group -= g;
        }
    }
}

fn need(v: &str, what: &'static str) -> R<String> {
    if v.is_empty() {
        return Err(err(ServiceRejection::NotConfigured(what)));
    }
    Ok(v.to_string())
}

fn draft(cfg: &Config, date: Date, text: String, reference: &str, mut out: Out, rec: ServiceRecord) -> R<Draft> {
    let s = &cfg.service;
    out.balance_group();
    let doc_type = if out.lines.is_empty() { need(&s.record_doc_type, "record document type")? } else { need(&s.doc_type, "document type")? };
    Ok(Draft {
        doc_type,
        date,
        currency: cfg.local_currency.clone(),
        text,
        reference: Some(reference.to_string()),
        lines: out.lines,
        service: Some(rec),
        ..Draft::default()
    })
}

fn add_months(d: Date, months: u32) -> Date {
    crate::revenue::calc::add_months(d, months)
}

/// Last day covered by a period of `months` from `start` (the day before start + months): a
/// 12-month warranty from 15 Jul covers up to 14 Jul of the next year. Warranty, supplier
/// warranty and maintenance contract periods all end on it, inclusive.
pub fn last_day(start: Date, months: u32) -> Date {
    add_months(start, months).add_days(-1)
}

/// Deepest superior chain followed for an inherited warranty (a cycle stops there).
const MAX_SUPERIOR_LEVELS: usize = 32;

/// Warranty pool covering a machine: its own, else (when the company inherits warranties) the
/// nearest superior machine's.
pub fn covering_pool<'a>(cfg: &Config, st: &'a State, machine: &str) -> Option<(&'a str, &'a Pool)> {
    if let Some(x) = pool_of(st, machine) {
        return Some(x);
    }
    if !cfg.service.inherit_superior {
        return None;
    }
    let mut m = machine;
    for _ in 0..MAX_SUPERIOR_LEVELS {
        m = cfg.service.superior.get(m)?.as_str();
        if let Some(x) = pool_of(st, m) {
            return Some(x);
        }
    }
    None
}

/// Warranty pool of a machine (serial number or pool id).
pub fn pool_of<'a>(st: &'a State, machine: &str) -> Option<(&'a str, &'a Pool)> {
    let id = st.service.serials.get(machine).map(String::as_str).unwrap_or(machine);
    st.service.pools.get_key_value(id).map(|(k, v)| (k.as_str(), v))
}

/// Warranty check of a pool at a date: by its period (the end day is covered), then by its
/// counter limit against the latest reading up to the date.
fn check_pool(st: &State, id: &str, p: &Pool, date: Date) -> WarrantyCheck {
    if date < p.start {
        return WarrantyCheck::BeforeStart;
    }
    if date > p.end {
        return WarrantyCheck::Expired;
    }
    let Some(c) = &p.counter else { return WarrantyCheck::Valid };
    let latest = st.service.readings.get(id).and_then(|r| r.iter().filter(|x| x.0 <= date && x.1 == c.unit).max_by_key(|x| x.0)).map(|x| x.2);
    match latest {
        None => WarrantyCheck::NoReading,
        Some(v) if v > c.limit => WarrantyCheck::CounterExceeded,
        Some(_) => WarrantyCheck::Valid,
    }
}

/// Warranty check of a machine at a date (its own warranty).
pub fn check(st: &State, machine: &str, date: Date) -> WarrantyCheck {
    match pool_of(st, machine) {
        None => WarrantyCheck::NoWarranty,
        Some((id, p)) => check_pool(st, id, p, date),
    }
}

/// Warranty check of a machine at a date with the company's settings (a superior machine's
/// warranty when inherited).
pub fn check_with(cfg: &Config, st: &State, machine: &str, date: Date) -> WarrantyCheck {
    match covering_pool(cfg, st, machine) {
        None => WarrantyCheck::NoWarranty,
        Some((id, p)) => check_pool(st, id, p, date),
    }
}

fn valid_pool<'a>(cfg: &Config, st: &'a State, machine: &str, date: Date) -> R<(&'a str, &'a Pool)> {
    match check_with(cfg, st, machine, date) {
        WarrantyCheck::Valid => covering_pool(cfg, st, machine).ok_or_else(|| unknown("machine", machine)),
        c => Err(err(ServiceRejection::Warranty(c))),
    }
}

fn order_of<'a>(st: &'a State, id: &str) -> R<&'a OrderState> {
    st.service.orders.get(id).ok_or_else(|| unknown("service order", id))
}

// ---------------------------------------------------------------- dispatcher

pub(crate) fn post(cfg: &Config, st: &State, r: &ServiceRequest) -> R<Draft> {
    let s = &cfg.service;
    let dl = decimals(cfg, &cfg.local_currency)?;
    match r {
        ServiceRequest::Provide(p) => provide(cfg, st, p, dl),
        ServiceRequest::Start { machine, date } => {
            let (id, p) = pool_of(st, machine).ok_or_else(|| unknown("machine", machine))?;
            let months = cfg.service.warranty.get(&p.material).map(|w| w.months).ok_or_else(|| unknown("warranty rule", &p.material))?;
            if !p.used.is_zero() || !p.released.is_zero() {
                return Err(err(ServiceRejection::WrongKind("warranty already in use")));
            }
            let rec = ServiceRecord::Start { machine: id.to_string(), start: *date, end: last_day(*date, months), last_day: true };
            draft(cfg, *date, format!("Warranty start {id}"), id, Out { lines: vec![] }, rec)
        }
        ServiceRequest::Order(o) => order(cfg, st, o),
        ServiceRequest::Cost(c) => cost(cfg, st, c, dl),
        ServiceRequest::Complete { order, date } => {
            let os = order_of(st, order)?;
            if os.status != Status::Open {
                return Err(err(ServiceRejection::Status { order: order.clone(), status: os.status }));
            }
            draft(
                cfg,
                *date,
                format!("Service order {order} completed"),
                order,
                Out { lines: vec![] },
                ServiceRecord::Complete { order: order.clone() },
            )
        }
        ServiceRequest::Settle { order, date } => settle(cfg, st, order, *date),
        ServiceRequest::BillingRequest { order, date } => billing_request(cfg, st, order, *date, dl),
        ServiceRequest::Wip { date } => wip(cfg, st, *date),
        ServiceRequest::Adjust { machine, date, amount, reason } => {
            let (id, p) = pool_of(st, machine).ok_or_else(|| unknown("machine", machine))?;
            let debit = match reason {
                AdjustReason::Estimate => need(&s.provision_expense, "warranty expense account")?,
                AdjustReason::Unwinding if *amount > Decimal::ZERO => need(&s.finance_cost, "finance cost account")?,
                AdjustReason::Unwinding => return Err(Rejection::NotPositive("unwinding")),
            };
            if amount.is_zero() {
                return Err(Rejection::NotPositive("amount"));
            }
            // A reduction takes at most what is left for the machine: a provision does not go
            // below zero (#109).
            let left = p.remaining().max(Decimal::ZERO);
            if *amount < Decimal::ZERO && -*amount > left {
                return Err(err(ServiceRejection::TooMuch { open: left }));
            }
            let prov = need(&s.provision, "warranty provision account")?;
            let mut out = Out { lines: vec![] };
            out.push(cfg, *date, &debit, *amount, id, "warranty provision adjusted")?;
            out.push(cfg, *date, &prov, -*amount, id, "warranty provision adjusted")?;
            draft(cfg, *date, format!("Warranty provision {id}"), id, out, ServiceRecord::Adjust { machine: id.to_string(), amount: *amount })
        }
        ServiceRequest::Expiry { date } => {
            let prov = need(&s.provision, "warranty provision account")?;
            let rel = s.provision_release.clone().unwrap_or(need(&s.provision_expense, "warranty expense account")?);
            let mut out = Out { lines: vec![] };
            let mut list = Vec::new();
            for (id, p) in &st.service.pools {
                let rem = p.remaining();
                if p.end < *date && !rem.is_zero() {
                    out.push(cfg, *date, &prov, rem, id, "warranty expired")?;
                    out.push(cfg, *date, &rel, -rem, id, "warranty expired")?;
                    list.push((id.clone(), rem));
                }
            }
            if list.is_empty() {
                return Err(err(ServiceRejection::NothingDue));
            }
            draft(cfg, *date, format!("Warranty expiry {date}"), "expiry", out, ServiceRecord::Expiry(list))
        }
        ServiceRequest::Claim { id, machine, date, claimed, accepted } => {
            if st.service.claims.contains_key(id) {
                return Err(err(ServiceRejection::Exists { what: "claim", id: id.clone() }));
            }
            if *claimed <= Decimal::ZERO || *accepted < Decimal::ZERO {
                return Err(Rejection::NotPositive("claim"));
            }
            if accepted > claimed {
                return Err(err(ServiceRejection::TooMuch { open: *claimed }));
            }
            let (pid, p) = valid_pool(cfg, st, machine, *date)?;
            let part = (*accepted).min(p.remaining().max(Decimal::ZERO));
            let mut out = Out { lines: vec![] };
            out.push(cfg, *date, &need(&s.provision, "warranty provision account")?, part, pid, "warranty claim")?;
            out.push(cfg, *date, &need(&s.provision_expense, "warranty expense account")?, *accepted - part, pid, "warranty claim above provision")?;
            if !accepted.is_zero() {
                out.partner(cfg, *date, (&p.customer, AccountKind::Customer), -*accepted, (id, "warranty claim"))?;
            }
            let rec = ServiceRecord::Claim { id: id.clone(), machine: pid.to_string(), accepted: *accepted, provision: part };
            draft(cfg, *date, format!("Warranty claim {id}"), id, out, rec)
        }
        ServiceRequest::VendorClaim { id, vendor, date, amount, machine, part_returned } => {
            if st.service.vendor_claims.contains_key(id) {
                return Err(err(ServiceRejection::Exists { what: "vendor claim", id: id.clone() }));
            }
            if *amount <= Decimal::ZERO {
                return Err(Rejection::NotPositive("amount"));
            }
            if s.claim_needs_part && !part_returned {
                return Err(err(ServiceRejection::PartNotReturned));
            }
            if let Some(m) = machine {
                pool_of(st, m).ok_or_else(|| unknown("machine", m))?;
                supplier::claim_allowed(cfg, st, m, vendor, *date)?;
            }
            let mut out = Out { lines: vec![] };
            out.partner(cfg, *date, (vendor, AccountKind::Vendor), *amount, (id, "warranty recovery claim"))?;
            out.push(cfg, *date, &need(&s.recovery, "recovery account")?, -*amount, id, "warranty recovery claim")?;
            draft(
                cfg,
                *date,
                format!("Vendor claim {id}"),
                id,
                out,
                ServiceRecord::VendorClaim { id: id.clone(), vendor: vendor.clone(), amount: *amount },
            )
        }
        ServiceRequest::SupplierWarranty(w) => supplier::post(cfg, st, w),
        ServiceRequest::Reading { machine, date, unit, value } => {
            let (id, _) = covering_pool(cfg, st, machine).ok_or_else(|| unknown("machine", machine))?;
            if *value < Decimal::ZERO {
                return Err(Rejection::NotPositive("reading"));
            }
            if unit.trim().is_empty() {
                return Err(err(ServiceRejection::Unknown { what: "counter", id: unit.clone() }));
            }
            let rec = ServiceRecord::Reading { machine: id.to_string(), date: *date, unit: unit.clone(), value: *value };
            draft(cfg, *date, format!("Reading {id} {value} {unit}"), id, Out { lines: vec![] }, rec)
        }
        ServiceRequest::Loaner(l) => loaner::post(cfg, st, l),
        ServiceRequest::VendorAnswer { id, date, accepted } => {
            let vc = st.service.vendor_claims.get(id).ok_or_else(|| unknown("vendor claim", id))?;
            if vc.answered.is_some() {
                return Err(Rejection::NothingToChange);
            }
            if *accepted < Decimal::ZERO || *accepted > vc.amount {
                return Err(err(ServiceRejection::TooMuch { open: vc.amount }));
            }
            let mut out = Out { lines: vec![] };
            let off = vc.amount - *accepted;
            if !off.is_zero() {
                out.push(cfg, *date, &need(&s.recovery, "recovery account")?, off, id, "vendor claim not accepted")?;
                out.partner(cfg, *date, (&vc.vendor, AccountKind::Vendor), -off, (id, "vendor claim not accepted"))?;
            }
            draft(cfg, *date, format!("Vendor answer {id}"), id, out, ServiceRecord::VendorAnswer { id: id.clone(), accepted: *accepted })
        }
    }
}

fn provide(cfg: &Config, st: &State, p: &Provide, dl: u32) -> R<Draft> {
    let s = &cfg.service;
    let (doc, b) = crate::sales::billing_record(st, &p.billing)?;
    if b.category != crate::sales::Category::Invoice || doc.reverses.is_some() || st.reversed.contains(&doc.number) {
        return Err(err(ServiceRejection::NotAnInvoice(p.billing.clone())));
    }
    let prov = need(&s.provision, "warranty provision account")?;
    let exp = need(&s.provision_expense, "warranty expense account")?;
    let start = p.start.unwrap_or(b.date);
    let mut pools = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for it in &b.items {
        let Some(rule) = s.warranty.get(&it.material) else { continue };
        if st.service.provided.contains(&(p.billing.clone(), it.item)) {
            return Err(err(ServiceRejection::AlreadyProvided { billing: p.billing.clone(), item: it.item }));
        }
        let amount = round_to(
            rule.percent.map(|x| it.net_local * x / Decimal::ONE_HUNDRED).unwrap_or_default()
                + rule.per_unit.map(|x| x * it.quantity).unwrap_or_default(),
            dl,
        );
        if amount <= Decimal::ZERO {
            continue;
        }
        let end = last_day(start, rule.months);
        let serials = p.serials.get(&it.item).cloned().unwrap_or_default();
        let mk = |id: String, serial: Option<String>, amount: Decimal| PoolRecord {
            id,
            serial,
            billing: p.billing.clone(),
            item: it.item,
            material: it.material.clone(),
            customer: b.sold_to.clone(),
            start,
            end,
            amount,
            last_day: true,
            counter: rule.counter.clone(),
        };
        if serials.is_empty() {
            pools.push(mk(format!("{}/{}", p.billing, it.item), None, amount));
            continue;
        }
        if Decimal::from(serials.len()) != it.quantity {
            return Err(err(ServiceRejection::SerialCount { item: it.item, quantity: it.quantity, serials: serials.len() }));
        }
        let parts = crate::sales::spread(amount, &vec![Decimal::ONE; serials.len()], dl)?;
        for (n, sn) in serials.iter().enumerate() {
            if st.service.serials.contains_key(sn) || st.service.pools.contains_key(sn) || !seen.insert(sn.clone()) {
                return Err(err(ServiceRejection::DuplicateSerial(sn.clone())));
            }
            pools.push(mk(sn.clone(), Some(sn.clone()), parts.get(n).copied().unwrap_or_default()));
        }
    }
    if pools.is_empty() {
        return Err(Rejection::NothingToPost);
    }
    let mut out = Out { lines: vec![] };
    for x in &pools {
        out.push(cfg, p.date, &exp, x.amount, &x.id, "warranty provision")?;
        out.push(cfg, p.date, &prov, -x.amount, &x.id, "warranty provision")?;
    }
    draft(cfg, p.date, format!("Warranty provision for {}", p.billing), &p.billing, out, ServiceRecord::Provision(pools))
}

fn order(cfg: &Config, st: &State, o: &ServiceOrder) -> R<Draft> {
    if st.service.orders.contains_key(&o.id) {
        return Err(err(ServiceRejection::Exists { what: "service order", id: o.id.clone() }));
    }
    if !cfg.partners.get(&o.customer).is_some_and(|p| p.kind == AccountKind::Customer) {
        return Err(Rejection::PartnerRequired(o.customer.clone()));
    }
    match o.kind {
        OrderKind::Warranty => {
            let m = o.machine.as_deref().ok_or(err(ServiceRejection::WrongKind("a warranty order needs the machine")))?;
            let (_, p) = valid_pool(cfg, st, m, o.date)?;
            if p.customer != o.customer {
                return Err(err(ServiceRejection::WrongCustomer { expected: p.customer.clone() }));
            }
        }
        OrderKind::Amc => {
            let so = o.sales_order.as_deref().ok_or(err(ServiceRejection::WrongKind("a maintenance order needs its contract")))?;
            let rec = crate::sales::order_record(st, so)?;
            if rec.order.sold_to != o.customer {
                return Err(err(ServiceRejection::WrongCustomer { expected: rec.order.sold_to.clone() }));
            }
            let covered =
                rec.order.items.iter().filter_map(|i| i.service).any(|(start, months)| o.date >= start && o.date <= last_day(start, months));
            if !covered {
                return Err(err(ServiceRejection::NotCovered { order: so.to_string() }));
            }
        }
        OrderKind::FixedPrice => {
            let so = o.sales_order.as_deref().ok_or(err(ServiceRejection::WrongKind("a fixed-price order needs its sales order")))?;
            crate::sales::order_record(st, so)?;
        }
        OrderKind::ResourceRelated | OrderKind::Goodwill | OrderKind::Internal => {}
    }
    draft(cfg, o.date, format!("Service order {} {:?}", o.id, o.kind), &o.id, Out { lines: vec![] }, ServiceRecord::Order(Box::new(o.clone())))
}

fn billable_default(k: OrderKind) -> bool {
    matches!(k, OrderKind::ResourceRelated)
}

fn cost(cfg: &Config, st: &State, c: &OrderCost, dl: u32) -> R<Draft> {
    let s = &cfg.service;
    let os = order_of(st, &c.order)?;
    if os.status != Status::Open {
        return Err(err(ServiceRejection::Status { order: c.order.clone(), status: os.status }));
    }
    let billable = c.billable.unwrap_or(billable_default(os.order.kind));
    let mut rec =
        CostRecord { order: c.order.clone(), kind: CostType::Expense, amount: Decimal::ZERO, billable, material: None, quantity: None, plant: None };
    let text = format!("Service order {}", c.order);
    match &c.entry {
        CostEntry::Spare { material, plant, quantity } | CostEntry::SpareReturn { material, plant, quantity } => {
            let ret = matches!(c.entry, CostEntry::SpareReturn { .. });
            let mut value = None;
            if ret {
                // Returned to the plant it was issued from, at that plant's issue value (#107).
                let (q, v) = os.issued(material, plant);
                if *quantity > q || q <= Decimal::ZERO {
                    return Err(err(ServiceRejection::ReturnTooLarge { material: material.clone(), issued: q }));
                }
                let x = v.checked_mul(*quantity).and_then(|x| x.checked_div(q)).ok_or(Rejection::Overflow)?;
                value = Some(round_to(x, dl));
            }
            let gm = GoodsMovement {
                movement_type: need(if ret { &s.spare_return_movement } else { &s.spare_movement }, "spare movement type")?,
                date: c.date,
                material: material.clone(),
                plant: plant.clone(),
                quantity: *quantity,
                value,
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            };
            let mut d = crate::materials::movement(cfg, st, &gm)?;
            let mut amount = Decimal::ZERO;
            for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
                amount += l.local;
                l.assignment = Some(c.order.clone());
            }
            rec.kind = CostType::Material;
            rec.amount = amount;
            rec.material = Some(material.clone());
            rec.quantity = Some(if ret { -*quantity } else { *quantity });
            rec.plant = Some(plant.clone());
            d.service = Some(ServiceRecord::Cost(rec));
            d.reference = Some(c.order.clone());
            Ok(d)
        }
        CostEntry::Labour { activity, hours } => {
            let rate = s.activity_rates.get(activity).ok_or_else(|| unknown("activity", activity))?;
            if *hours <= Decimal::ZERO {
                return Err(Rejection::NotPositive("hours"));
            }
            rec.kind = CostType::Labour;
            rec.amount = round_to(crate::engine::mul(*rate, *hours)?, dl);
            let mut out = Out { lines: vec![] };
            out.push(cfg, c.date, &need(&s.labour_cost, "labour cost account")?, rec.amount, &c.order, &format!("{activity} {hours} h"))?;
            out.push(
                cfg,
                c.date,
                &need(&s.labour_absorption, "labour absorption account")?,
                -rec.amount,
                &c.order,
                &format!("{activity} {hours} h"),
            )?;
            draft(cfg, c.date, text, &c.order, out, ServiceRecord::Cost(rec))
        }
        CostEntry::External { vendor, amount, reference } => {
            if *amount <= Decimal::ZERO {
                return Err(Rejection::NotPositive("amount"));
            }
            rec.kind = CostType::External;
            rec.amount = round_to(*amount, dl);
            let mut out = Out { lines: vec![] };
            out.push(cfg, c.date, &need(&s.external_cost, "external cost account")?, rec.amount, &c.order, reference)?;
            out.partner(cfg, c.date, (vendor, AccountKind::Vendor), -rec.amount, (reference, &text))?;
            draft(cfg, c.date, text.clone(), &c.order, out, ServiceRecord::Cost(rec))
        }
        CostEntry::Received { material, plant, quantity, value } => {
            if *value <= Decimal::ZERO {
                return Err(Rejection::NotPositive("value"));
            }
            let gm = GoodsMovement {
                movement_type: need(&s.received_movement, "movement type for received units")?,
                date: c.date,
                material: material.clone(),
                plant: plant.clone(),
                quantity: *quantity,
                value: Some(round_to(*value, dl)),
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            };
            let mut d = crate::materials::movement(cfg, st, &gm)?;
            let mut amount = Decimal::ZERO;
            for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
                amount += l.local;
                l.assignment = Some(c.order.clone());
            }
            rec.kind = CostType::Material;
            rec.amount = amount;
            // A credit is never billed; it is not an issue of the material either.
            rec.billable = false;
            d.service = Some(ServiceRecord::Cost(rec));
            d.reference = Some(c.order.clone());
            Ok(d)
        }
        CostEntry::Expense { amount, credit } => {
            if *amount <= Decimal::ZERO {
                return Err(Rejection::NotPositive("amount"));
            }
            rec.amount = round_to(*amount, dl);
            let debit = need(&s.external_cost, "external cost account")?;
            let mut out = Out { lines: vec![] };
            out.push(cfg, c.date, &debit, rec.amount, &c.order, "expense")?;
            out.push(cfg, c.date, credit, -rec.amount, &c.order, "expense")?;
            draft(cfg, c.date, text.clone(), &c.order, out, ServiceRecord::Cost(rec))
        }
    }
}

/// Final settlement of a completed order: billable costs to cost of services sold, the rest
/// by the order kind (warranty provision up to what is left for the machine, the excess to
/// warranty expense; maintenance contract cost; goodwill; internal).
fn settle(cfg: &Config, st: &State, order: &str, date: Date) -> R<Draft> {
    let s = &cfg.service;
    let os = order_of(st, order)?;
    if os.status != Status::Complete {
        return Err(err(ServiceRejection::Status { order: order.to_string(), status: os.status }));
    }
    if os.order.kind == OrderKind::ResourceRelated && os.costs.iter().any(|(n, c)| c.billable && !os.billed.contains(n)) {
        return Err(err(ServiceRejection::UnbilledCosts(order.to_string())));
    }
    let billable: Decimal = os.costs.values().filter(|c| c.billable).map(|c| c.amount).sum();
    let other: Decimal = os.costs.values().filter(|c| !c.billable).map(|c| c.amount).sum();
    let total = billable + other;
    let mut out = Out { lines: vec![] };
    let mut rec = SettleRecord { order: order.to_string(), total, provision: Decimal::ZERO, machine: None };
    out.push(cfg, date, &need(&s.cost_of_service, "cost of services account")?, billable, order, "settlement")?;
    match os.order.kind {
        OrderKind::Warranty => {
            let m = os.order.machine.clone().unwrap_or_default();
            let (pid, p) = covering_pool(cfg, st, &m).ok_or_else(|| unknown("machine", &m))?;
            let part = other.min(p.remaining().max(Decimal::ZERO)).max(Decimal::ZERO);
            out.push(cfg, date, &need(&s.provision, "warranty provision account")?, part, order, "warranty provision used")?;
            out.push(cfg, date, &need(&s.provision_expense, "warranty expense account")?, other - part, order, "warranty cost above provision")?;
            rec.provision = part;
            rec.machine = Some(pid.to_string());
        }
        OrderKind::Amc => out.push(cfg, date, &need(&s.amc_cost, "maintenance contract cost account")?, other, order, "settlement")?,
        OrderKind::Goodwill => out.push(cfg, date, &need(&s.goodwill, "goodwill account")?, other, order, "settlement")?,
        OrderKind::Internal => out.push(cfg, date, &need(&s.internal, "internal service account")?, other, order, "settlement")?,
        OrderKind::FixedPrice | OrderKind::ResourceRelated => {
            out.push(cfg, date, &need(&s.cost_of_service, "cost of services account")?, other, order, "settlement")?
        }
    }
    out.push(cfg, date, &need(&s.settle_credit, "settlement account")?, -total, order, "settlement")?;
    draft(cfg, date, format!("Settlement of service order {order}"), order, out, ServiceRecord::Settle(rec))
}

/// Resource-related billing: one sales order item per cost type with the unbilled billable
/// costs plus the markup; the sales order is posted here (sales is reused) and billed by
/// sales billing.
fn billing_request(cfg: &Config, st: &State, order: &str, date: Date, dl: u32) -> R<Draft> {
    let s = &cfg.service;
    let os = order_of(st, order)?;
    if os.status == Status::Settled {
        return Err(err(ServiceRejection::Status { order: order.to_string(), status: os.status }));
    }
    let mut by_type: BTreeMap<CostType, Decimal> = BTreeMap::new();
    let mut docs = Vec::new();
    for (n, c) in &os.costs {
        if c.billable && !os.billed.contains(n) {
            *by_type.entry(c.kind).or_default() += c.amount;
            docs.push(n.clone());
        }
    }
    by_type.retain(|_, v| !v.is_zero());
    if by_type.is_empty() {
        return Err(err(ServiceRejection::NothingDue));
    }
    let mut items = Vec::new();
    for (n, (k, v)) in by_type.iter().enumerate() {
        let material = s.rr_materials.get(k).ok_or(err(ServiceRejection::NotConfigured("material for resource-related billing")))?;
        let markup = s.rr_markup.get(k).copied().unwrap_or_default();
        let price = round_to(*v * (Decimal::ONE + markup / Decimal::ONE_HUNDRED), dl);
        items.push(crate::sales::OrderItem {
            item: u32::try_from(n + 1).map_err(|_| Rejection::Overflow)? * 10,
            material: material.clone(),
            quantity: Decimal::ONE,
            category: need(&s.rr_item_category, "item type for resource-related billing")?,
            manual: vec![crate::sales::ManualCondition {
                condition: need(&s.rr_condition, "pricing element for resource-related billing")?,
                rate: price,
            }],
            ..crate::sales::OrderItem::default()
        });
    }
    let so = crate::sales::SalesOrder {
        date,
        sold_to: os.order.customer.clone(),
        currency: cfg.local_currency.clone(),
        customer_reference: Some(order.to_string()),
        items,
        ..crate::sales::SalesOrder::default()
    };
    let mut d = crate::sales::billing::order(cfg, st, &so)?;
    d.service = Some(ServiceRecord::BillingRequest { order: order.to_string(), costs: docs });
    Ok(d)
}

/// Billed share (0..=1) of a sales order by value: per item the larger of the billed quantity
/// and the billed plan fraction, weighted by the item's value.
fn billed_share(st: &State, so: &str) -> Decimal {
    let Some(o) = st.sales.orders.get(so) else { return Decimal::ZERO };
    let (mut done, mut all) = (Decimal::ZERO, Decimal::ZERO);
    for i in o.items.values() {
        let q = if i.ordered > Decimal::ZERO { i.billed.checked_div(i.ordered).unwrap_or(Decimal::ONE) } else { Decimal::ZERO };
        let f = q.max(i.fraction).clamp(Decimal::ZERO, Decimal::ONE);
        let w = if i.gross_local > Decimal::ZERO { i.gross_local } else { Decimal::ONE };
        done += w * f;
        all += w;
    }
    if all.is_zero() {
        return Decimal::ZERO;
    }
    done.checked_div(all).unwrap_or(Decimal::ZERO).clamp(Decimal::ZERO, Decimal::ONE)
}

/// Cost documents of a resource-related order whose billing request is invoiced: the sales
/// order of the request is fully billed (#106).
fn invoiced_costs(st: &State, os: &OrderState) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for req in &os.billing_requests {
        if billed_share(st, req) < Decimal::ONE {
            continue;
        }
        if let Some(ServiceRecord::BillingRequest { costs, .. }) = st.documents.get(req).and_then(|d| d.service.as_deref()) {
            out.extend(costs.iter().cloned());
        }
    }
    out
}

/// Work in process of open billable orders: resource-related costs until the billing request
/// for them is invoiced (not when the request is made); fixed-price costs less the billed share
/// of the sales order value (#106).
fn wip(cfg: &Config, st: &State, date: Date) -> R<Draft> {
    let s = &cfg.service;
    let (Some(w), Some(wc)) = (&s.wip, &s.wip_change) else { return Err(err(ServiceRejection::NotConfigured("work in process accounts"))) };
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut out = Out { lines: vec![] };
    let mut list = Vec::new();
    for (id, os) in &st.service.orders {
        let target = if os.status == Status::Settled {
            Decimal::ZERO
        } else {
            match os.order.kind {
                OrderKind::ResourceRelated => {
                    let done = invoiced_costs(st, os);
                    os.costs.iter().filter(|(n, c)| c.billable && !done.contains(*n)).map(|(_, c)| c.amount).sum()
                }
                OrderKind::FixedPrice => {
                    let share = os.order.sales_order.as_deref().map(|so| billed_share(st, so)).unwrap_or_default();
                    let total: Decimal = os.costs.values().map(|c| c.amount).sum();
                    let open = total.checked_mul(Decimal::ONE - share).ok_or(Rejection::Overflow)?;
                    round_to(open, dl)
                }
                _ => Decimal::ZERO,
            }
        };
        let delta = target - os.wip;
        if !delta.is_zero() {
            out.push(cfg, date, w, delta, id, "service work in process")?;
            out.push(cfg, date, wc, -delta, id, "service work in process")?;
            list.push((id.clone(), delta));
        }
    }
    if list.is_empty() {
        return Err(err(ServiceRejection::NothingDue));
    }
    draft(cfg, date, format!("Service work in process {date}"), "wip", out, ServiceRecord::Wip(list))
}

/// Which service documents may be reversed: records without value no; a warranty provision only
/// while nothing of it is used; costs only while the order is open and the cost not billed; an
/// invoice (cancellation or reversal) only while it has no warranty provision.
pub(crate) fn reversal_allowed(st: &State, d: &Document) -> R<()> {
    // An invoice with a warranty provision is cancelled only after the provision is reversed,
    // so no warranty stays valid for a machine that was not sold (#134).
    if matches!(d.sales.as_deref(), Some(crate::sales::SalesRecord::Billing(_))) && st.service.pools.values().any(|p| p.billing == d.number) {
        return Err(Rejection::ReversalBlocked { document: d.number.clone(), reason: "reverse the warranty provision of this invoice first" });
    }
    let Some(rec) = d.service.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    match rec {
        ServiceRecord::Order(_) | ServiceRecord::Complete { .. } | ServiceRecord::Start { .. } | ServiceRecord::SupplierWarranty(_) => {
            blocked("a service record is not reversed")
        }
        ServiceRecord::BillingRequest { .. } => blocked("a billing request is a sales order"),
        ServiceRecord::Provision(pools) => {
            for p in pools {
                let used = st.service.pools.get(&p.id).is_some_and(|x| !x.used.is_zero() || !x.released.is_zero() || !x.adjusted.is_zero());
                let referenced =
                    st.service.orders.values().any(|o| o.order.machine.as_deref().is_some_and(|m| m == p.id || p.serial.as_deref() == Some(m)));
                let referenced = referenced || st.service.supplier.keys().any(|(m, _, _)| *m == p.id);
                if used || referenced {
                    return blocked("the warranty is already in use");
                }
            }
            Ok(())
        }
        ServiceRecord::Cost(c) => {
            let os = st.service.orders.get(&c.order);
            if os.is_none_or(|o| o.status != Status::Open || o.billed.contains(&d.number)) {
                return blocked("the order is completed or the cost is billed");
            }
            Ok(())
        }
        ServiceRecord::VendorClaim { id, .. } => {
            if st.service.vendor_claims.get(id).is_some_and(|v| v.answered.is_some()) {
                return blocked("the vendor has answered the claim");
            }
            Ok(())
        }
        ServiceRecord::Loaner(l) => {
            if !loaner::reversal_allowed(st, l) {
                return blocked("the loaner is no longer out for the order");
            }
            Ok(())
        }
        ServiceRecord::Settle(_)
        | ServiceRecord::Wip(_)
        | ServiceRecord::Adjust { .. }
        | ServiceRecord::Expiry(_)
        | ServiceRecord::Claim { .. }
        | ServiceRecord::VendorAnswer { .. }
        | ServiceRecord::Reading { .. } => Ok(()),
    }
}

/// Re-derive the service state; the warranty provision and work-in-process accounts must equal
/// it.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = ServiceState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        s.apply(d, &st.documents);
    }
    if s != st.service {
        return Err("service state differs from the documents".into());
    }
    let c = &cfg.service;
    if !c.provision.is_empty() && !s.pools.is_empty() {
        let rem: Decimal = s.pools.values().map(Pool::remaining).sum();
        if st.balance(&c.provision).local != -rem {
            return Err(format!("warranty provision {} but machines {}", st.balance(&c.provision).local, -rem));
        }
    }
    if let Some(w) = &c.wip {
        let total: Decimal = s.orders.values().map(|o| o.wip).sum();
        if st.balance(w).local != total {
            return Err(format!("service work in process {} but orders {total}", st.balance(w).local));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- reports

/// Warranty provision per machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProvisionRow {
    pub machine: String,
    pub provided: Decimal,
    pub adjusted: Decimal,
    pub used: Decimal,
    pub released: Decimal,
    pub remaining: Decimal,
}

pub fn provision_report(st: &State) -> Vec<ProvisionRow> {
    st.service
        .pools
        .iter()
        .map(|(id, p)| ProvisionRow {
            machine: id.clone(),
            provided: p.provided,
            adjusted: p.adjusted,
            used: p.used,
            released: p.released,
            remaining: p.remaining(),
        })
        .collect()
}

/// Maintenance contract: revenue recognised by sales (per order) against the settled cost of
/// its service orders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmcRow {
    pub sales_order: String,
    pub revenue: Decimal,
    pub cost: Decimal,
}

pub fn amc_report(st: &State) -> Vec<AmcRow> {
    let mut m: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for os in st.service.orders.values().filter(|o| o.order.kind == OrderKind::Amc) {
        if let Some(so) = &os.order.sales_order {
            m.entry(so.clone()).or_default().1 += os.costs.values().map(|c| c.amount).sum::<Decimal>();
        }
    }
    for r in crate::sales::revrec::report(st) {
        if let Some(x) = m.get_mut(&r.order) {
            x.0 += r.recognised;
        }
    }
    m.into_iter().map(|(k, (r, c))| AmcRow { sales_order: k, revenue: r, cost: c }).collect()
}
