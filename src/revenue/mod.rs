//! Revenue accounting (Ind AS 115) at contract level: a revenue contract bundles performance
//! obligations (machine, erection, commissioning, spares, training, extended warranty, ...),
//! each with a standalone selling price; the transaction price (order prices, discount,
//! variable consideration, significant financing component) is allocated to them; each
//! obligation is satisfied at a point in time (an event) or over time (time elapsed, measured
//! progress, delivered quantity). Billing is independent of recognition: sales billing posts
//! contract revenue to a billing clearing account; the period run clears it and posts revenue
//! per obligation and the contract's net position as contract asset or contract liability.
//! Contract modifications (catch-up, prospective, termination), costs to obtain and fulfil a
//! contract (capitalised, amortised with progress, impaired), and the reports for the
//! disclosures (remaining performance obligations, contract balances, disaggregation).
//!
//! Engine design kept: pure post(config, state, request); every fact is a record on the
//! posted document (`Document.revenue`); the contract state is re-derived from the documents
//! by `check::audit`. Inventory: the revenue spec.

pub mod agent;
pub mod allowance;
pub mod calc;
pub mod deferred;
pub mod fx;
pub mod noncash;
pub mod onerous;
pub mod report;
pub mod repurchase;
pub mod returns;
pub mod separate;
pub mod state;
pub mod upfront;

use crate::engine::{decimals, new_line, round_to, translate, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use state::{ContractState, ContractsState};

pub(crate) type R<T> = Result<T, Rejection>;

fn yes() -> bool {
    true
}

fn twelve() -> u32 {
    12
}

/// Why a revenue-accounting request was refused (carried in `Rejection::Revenue`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevenueRejection {
    NotConfigured(&'static str),
    UnknownContract(String),
    ContractExists(String),
    UnknownObligation {
        contract: String,
        obligation: String,
    },
    DuplicateObligation(String),
    /// A sales order belongs to another contract already.
    OrderInOtherContract {
        order: String,
        contract: String,
    },
    UnknownOrderItem {
        order: String,
        item: u32,
    },
    /// The fulfilment does not fit the obligation's method (e.g. a percentage for a
    /// point-in-time obligation, or another event name).
    WrongMethod {
        obligation: String,
    },
    /// Progress outside 0..=100 % or an estimate of zero.
    BadProgress,
    /// The transaction price cannot be allocated (negative remainder, zero selling prices).
    Allocation(&'static str),
    Terminated(String),
    NothingDue,
    /// Cost of obtaining a contract that is amortised within the practical-expedient period
    /// is expensed when incurred, not capitalised.
    ExpenseUnderExpedient,
    /// A cost capitalisation that has been amortised or impaired is not reversed.
    CostInUse,
    /// One billing document holds items of more than one contract.
    MixedBilling(String),
    /// Not available for (or not consistent with) a contract in the customer's currency
    /// (REV-018).
    ContractCurrency(&'static str),
    /// A modification as a separate contract whose added goods are not priced at their
    /// stand-alone selling prices (REV-032).
    NotAtSellingPrice {
        price: Decimal,
        ssp: Decimal,
    },
    /// A separate-contract modification without what it needs (REV-032).
    SeparateContract(&'static str),
    /// The obligation has no right of return (REV-050).
    NoReturnRight(String),
    /// A return after the end of the obligation's return period (REV-050).
    ReturnPeriodOver(String),
    /// The obligation has no repurchase agreement (REV-051).
    NoRepurchase(String),
    /// A repurchase step that does not fit the agreement (REV-051).
    Repurchase(&'static str),
}

pub(crate) fn err(e: RevenueRejection) -> Rejection {
    Rejection::Revenue(e)
}

// ---------------------------------------------------------------- configuration

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractConfig {
    /// Document type of revenue postings (run, cost capitalisation, impairment).
    #[serde(default)]
    pub doc_type: String,
    /// Document type of records without value (contract, modification, fulfilment).
    #[serde(default)]
    pub record_doc_type: String,
    /// Account the billings of contract orders credit instead of revenue (sales account rules
    /// point the contract's account keys here).
    #[serde(default)]
    pub billing_clearing: String,
    #[serde(default)]
    pub contract_asset: String,
    #[serde(default)]
    pub contract_liability: String,
    /// Significant financing component: interest expense (advances) and income (deferred pay).
    #[serde(default)]
    pub financing_expense: Option<String>,
    #[serde(default)]
    pub financing_income: Option<String>,
    /// Capitalised costs: asset account per kind, amortisation and impairment expense.
    #[serde(default)]
    pub obtain_asset: Option<String>,
    #[serde(default)]
    pub fulfil_asset: Option<String>,
    #[serde(default)]
    pub amortisation: Option<String>,
    #[serde(default)]
    pub impairment: Option<String>,
    /// Practical expedients (Ind AS 115.63 and 115.94): months up to which no financing
    /// component is accounted and costs of obtaining a contract are expensed.
    #[serde(default = "twelve")]
    pub expedient_months: u32,
    /// Deferred cost of sales: goods of contract items delivered before their revenue
    /// (REV-025).
    #[serde(default)]
    pub deferred_cost: Option<String>,
    /// Onerous contract provision and its expense (REV-039, SRV-034).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onerous_provision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub onerous_expense: Option<String>,
    /// Allowance for expected credit loss on contract assets and its expense (REV-031).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_allowance: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_expense: Option<String>,
    /// Right of return (REV-050): refund liability and asset for the right to recover goods.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_liability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_asset: Option<String>,
    /// Repurchase agreements (REV-051): liability for the consideration, goods under the
    /// agreement, lease income (interest of a financing goes to `financing_expense`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repurchase_liability: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repurchase_asset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_income: Option<String>,
}

// ---------------------------------------------------------------- requests

/// How an obligation is satisfied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    /// At a point in time, when the named event is recorded (dispatch, delivery, acceptance,
    /// commissioning, bill-and-hold acceptance, option exercised or expired).
    PointInTime { event: String },
    /// Over time, evenly per month from `start` for `months` (AMC, extended warranty).
    Time { start: Date, months: u32 },
    /// Over time by measured progress (output: survey or milestones in percent; input: cost
    /// incurred to estimated total cost).
    Progress,
    /// Over time / per unit by the quantity delivered of the linked sales order items.
    Delivered,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Obligation {
    pub id: String,
    #[serde(default)]
    pub description: String,
    /// Standalone selling price (company currency).
    pub ssp: Decimal,
    pub method: Method,
    /// Revenue account of the obligation (disaggregation by account).
    pub revenue_account: String,
    /// Sales order items that bill this obligation and give its contractual price.
    #[serde(default)]
    pub items: Vec<(String, u32)>,
    /// Contractual price when no sales item gives it (free training, material right: zero).
    #[serde(default)]
    pub price: Option<Decimal>,
    /// Expected date of satisfaction (time bands of the remaining obligations).
    #[serde(default)]
    pub expected_end: Option<Date>,
    /// The company only arranges this item (agent, Ind AS 115.B36): revenue is the
    /// commission; the supplier's cost goes to the agent clearing account (REV-007).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<agent::AgentItem>,
    /// Cost of sales account to which the run releases the deferred cost of the goods of this
    /// obligation's items (REV-025); none: no deferral.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_account: Option<String>,
    /// The customer may return the goods (REV-050); none: no right of return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub returns: Option<returns::ReturnRight>,
    /// Repurchase agreement on the goods (REV-051); none: no agreement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repurchase: Option<repurchase::Repurchase>,
    /// Share of the customer's rights expected to stay unexercised, percent (breakage,
    /// REV-053); progress and delivered-quantity obligations only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakage: Option<Decimal>,
}

/// Variable consideration: an estimate (expected value or most likely amount, already
/// constrained by the user) of a bonus (positive) or penalty / liquidated damages (negative).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    pub id: String,
    pub amount: Decimal,
    /// Allocated entirely to this obligation (Ind AS 115.85); none = by selling prices.
    #[serde(default)]
    pub obligation: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FinancingKind {
    /// Customer pays long before the transfer: interest expense, revenue grows by it.
    AdvanceReceived,
    /// Customer pays long after the transfer: interest income, revenue reduced by it.
    DeferredPayment,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Financing {
    pub kind: FinancingKind,
    /// Advance received (at `start`), or the amount due at the end of the term.
    pub principal: Decimal,
    /// Annual rate in percent, compounded monthly.
    pub rate: Decimal,
    pub start: Date,
    pub months: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contract {
    pub id: String,
    pub customer: String,
    pub date: Date,
    /// Sales orders whose billings belong to this contract (several orders negotiated as a
    /// package are combined into one contract).
    #[serde(default)]
    pub orders: Vec<String>,
    pub obligations: Vec<Obligation>,
    /// Fixed transaction price; default the sum of the obligations' prices.
    #[serde(default)]
    pub price: Option<Decimal>,
    /// The discount (sum of selling prices above the price) belongs only to these obligations
    /// (Ind AS 115.82); empty = all.
    #[serde(default)]
    pub discount_to: Vec<String>,
    #[serde(default)]
    pub variable: Vec<Variable>,
    #[serde(default)]
    pub financing: Option<Financing>,
    /// Collection is probable (Ind AS 115.9(e)); false: no revenue, billings wait as liability.
    #[serde(default = "yes")]
    pub collectable: bool,
    /// Contract currency (the customer's) when it is not the company currency: selling prices,
    /// prices and variable consideration are in it (REV-018, `revenue::fx`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    /// Contract this one was split from by a separate-contract modification (REV-032).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Non-refundable upfront fees: part of the transaction price, not obligations (REV-052).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fees: Vec<upfront::UpfrontFee>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModKind {
    /// Part of the existing contract: cumulative catch-up (Ind AS 115.21(b)).
    CatchUp,
    /// Remaining goods distinct: the old contract ends, the unrecognised consideration plus
    /// the change is allocated to what remains (Ind AS 115.21(a)).
    Prospective,
    /// Contract terminated: revenue stays as recognised; no further revenue.
    Terminate,
    /// Distinct goods added at their stand-alone selling prices: a separate contract
    /// (`new_contract`); the original is not changed (REV-032).
    Separate,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Modification {
    pub contract: String,
    pub date: Date,
    pub kind: ModKind,
    #[serde(default)]
    pub price: Option<Decimal>,
    #[serde(default)]
    pub add: Vec<Obligation>,
    /// Changed selling price / price / items of existing obligations (replace by id).
    #[serde(default)]
    pub change: Vec<Obligation>,
    #[serde(default)]
    pub orders: Vec<String>,
    /// New or changed estimates (replace by id).
    #[serde(default)]
    pub variable: Vec<Variable>,
    #[serde(default)]
    pub collectable: Option<bool>,
    #[serde(default)]
    pub discount_to: Option<Vec<String>>,
    /// Number of the new contract of a separate-contract modification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_contract: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Progress {
    /// The point-in-time event happened.
    Event(String),
    /// Output method: percent complete (cumulative).
    Percent(Decimal),
    /// Input method: cost incurred to date and estimated total cost (cumulative).
    Cost { actual: Decimal, estimate: Decimal },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fulfilment {
    pub contract: String,
    pub obligation: String,
    pub date: Date,
    pub progress: Progress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CostKind {
    /// Incremental cost of obtaining the contract (sales commission).
    Obtain,
    /// Cost to fulfil not covered by another standard (set-up, mobilisation).
    Fulfil,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractCost {
    pub contract: String,
    pub date: Date,
    pub kind: CostKind,
    pub amount: Decimal,
    /// Account credited (the expense or clearing account the cost was first booked to).
    pub account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostImpairment {
    pub contract: String,
    pub date: Date,
    /// Costs still to be incurred to provide the remaining goods and services.
    pub remaining_cost: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevenueRun {
    /// Recognise up to this date (posting date).
    pub date: Date,
    /// One contract only; none = every contract.
    #[serde(default)]
    pub contract: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevenueRequest {
    Create(Box<Contract>),
    Modify(Box<Modification>),
    Fulfil(Fulfilment),
    Cost(ContractCost),
    Impairment(CostImpairment),
    Run(RevenueRun),
    /// Non-cash consideration received (REV-017).
    NonCash(noncash::NonCash),
    /// Onerous contract assessment (REV-039, SRV-034).
    Onerous(onerous::Onerous),
    /// Expected credit loss on contract assets (REV-031).
    Allowance(allowance::Allowance),
    /// Returns expected at a reporting date (REV-050).
    Returns(returns::ReturnEstimate),
    /// Goods returned and refunded within the return period (REV-050).
    Returned(returns::GoodsReturned),
    /// A step of a repurchase agreement (REV-051).
    Repurchase(repurchase::RepurchaseStep),
}

impl RevenueRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            RevenueRequest::Create(_) => "RevenueContract",
            RevenueRequest::Modify(_) => "ContractModification",
            RevenueRequest::Fulfil(_) => "Fulfilment",
            RevenueRequest::Cost(_) => "ContractCost",
            RevenueRequest::Impairment(_) => "ContractCostImpairment",
            RevenueRequest::Run(_) => "ContractRevenueRun",
            RevenueRequest::NonCash(_) => "NonCashConsideration",
            RevenueRequest::Onerous(_) => "OnerousContract",
            RevenueRequest::Allowance(_) => "ContractAssetAllowance",
            RevenueRequest::Returns(_) => "ExpectedReturns",
            RevenueRequest::Returned(_) => "GoodsReturned",
            RevenueRequest::Repurchase(_) => "RepurchaseAgreement",
        }
    }
}

// ---------------------------------------------------------------- records

/// What one run (or impairment) posted for one contract, company currency, signed as deltas.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEntry {
    pub contract: String,
    /// Billings taken over from the clearing account (company, group).
    pub billed: (Decimal, Decimal),
    /// Revenue per obligation.
    pub revenue: Vec<(String, Decimal)>,
    pub financing_expense: Decimal,
    pub financing_income: Decimal,
    pub asset: Decimal,
    pub liability: Decimal,
    pub amortised: Vec<(CostKind, Decimal)>,
    pub impaired: Vec<(CostKind, Decimal)>,
    /// Supplier cost of agent items passed to the agent clearing account, by obligation (part
    /// of `revenue`, which holds the consideration earned).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent: Vec<(String, Decimal)>,
    /// Deferred cost of goods released to cost of sales, by obligation (company, group
    /// currency) (REV-025).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost_released: Vec<(String, Decimal, Decimal)>,
    /// Change of the onerous contract provision (company currency).
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub onerous: Decimal,
    /// Change of the allowance on the contract asset (company currency).
    #[serde(default, skip_serializing_if = "Decimal::is_zero")]
    pub allowance: Decimal,
    /// Contract in the customer's currency: what the run did in that currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx: Option<Box<fx::FxRun>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModRecord {
    pub modification: Modification,
    /// Obligation -> (revenue recognised at the modification, progress at the modification),
    /// set for prospective modifications and terminations.
    #[serde(default)]
    pub bases: Vec<(String, Decimal, Decimal)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RevenueRecord {
    Contract(Box<Contract>),
    Modification(Box<ModRecord>),
    /// Fulfilment with the progress it gives (fraction 0..=1).
    Fulfilment {
        fulfilment: Fulfilment,
        fraction: Decimal,
    },
    Cost {
        contract: String,
        kind: CostKind,
        amount: Decimal,
    },
    Run(Vec<RunEntry>),
    /// Non-cash consideration received: a billing of the contract on the clearing account.
    NonCash {
        contract: String,
        amount: Decimal,
    },
    /// Right of return: assessment or settlement of a return (REV-050).
    Returns(Box<returns::ReturnEntry>),
    /// Repurchase agreement step (REV-051).
    Repurchase(Box<repurchase::RepurchaseEntry>),
}

// ---------------------------------------------------------------- dispatcher

pub(crate) fn post(cfg: &Config, st: &State, r: &RevenueRequest) -> R<Draft> {
    match r {
        RevenueRequest::Create(c) => create(cfg, st, c),
        RevenueRequest::Modify(m) => calc::modify(cfg, st, m),
        RevenueRequest::Fulfil(f) => fulfil(cfg, st, f),
        RevenueRequest::Cost(c) => cost(cfg, st, c),
        RevenueRequest::Impairment(i) => calc::impairment(cfg, st, i),
        RevenueRequest::Run(r) => calc::run(cfg, st, r),
        RevenueRequest::NonCash(n) => noncash::post(cfg, st, n),
        RevenueRequest::Onerous(o) => onerous::post(cfg, st, o),
        RevenueRequest::Allowance(a) => allowance::post(cfg, st, a),
        RevenueRequest::Returns(e) => returns::assess(cfg, st, e),
        RevenueRequest::Returned(g) => returns::settle(cfg, st, g),
        RevenueRequest::Repurchase(p) => repurchase::post(cfg, st, p),
    }
}

fn record_draft(cfg: &Config, date: Date, text: String, reference: &str, rec: RevenueRecord) -> R<Draft> {
    let c = &cfg.contracts;
    if c.record_doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("record document type")));
    }
    Ok(Draft {
        doc_type: c.record_doc_type.clone(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        reference: Some(reference.to_string()),
        revenue: Some(rec),
        ..Draft::default()
    })
}

pub(crate) fn contract_of<'a>(st: &'a State, id: &str) -> R<&'a ContractState> {
    st.contracts.contracts.get(id).ok_or_else(|| err(RevenueRejection::UnknownContract(id.to_string())))
}

/// Checks shared by creation and modification: unique obligations, known items, orders not
/// in another contract, price of every obligation known.
pub(crate) fn validate(st: &State, id: &str, c: &Contract) -> R<()> {
    // Amounts beyond the kernel's line limit would overflow the allocation sums.
    let big = |x: Decimal| x.abs() > crate::engine::MAX_AMOUNT;
    if c.price.is_some_and(big)
        || c.variable.iter().any(|v| big(v.amount))
        || c.obligations.iter().any(|o| big(o.ssp) || o.price.is_some_and(big))
        || c.financing.as_ref().is_some_and(|f| big(f.principal) || big(f.rate))
    {
        return Err(Rejection::Overflow);
    }
    let mut seen = std::collections::BTreeSet::new();
    for o in &c.obligations {
        if !seen.insert(o.id.as_str()) {
            return Err(err(RevenueRejection::DuplicateObligation(o.id.clone())));
        }
        if o.ssp < Decimal::ZERO || o.price.is_some_and(|p| p < Decimal::ZERO) {
            return Err(Rejection::NotPositive("standalone selling price"));
        }
        if let Method::Time { months: 0, .. } = o.method {
            return Err(Rejection::NotPositive("months"));
        }
        agent::validate(o)?;
        for (ord, item) in &o.items {
            let it = st.sales.orders.get(ord).and_then(|x| x.items.get(item));
            if it.is_none() {
                return Err(err(RevenueRejection::UnknownOrderItem { order: ord.clone(), item: *item }));
            }
        }
    }
    for x in c.discount_to.iter().chain(c.variable.iter().filter_map(|v| v.obligation.as_ref())) {
        if !seen.contains(x.as_str()) {
            return Err(err(RevenueRejection::UnknownObligation { contract: id.to_string(), obligation: x.clone() }));
        }
    }
    for ord in &c.orders {
        if let Some(other) = st.contracts.order_contract(ord).filter(|o| *o != id) {
            return Err(err(RevenueRejection::OrderInOtherContract { order: ord.clone(), contract: other.to_string() }));
        }
    }
    upfront::validate(st, c)?;
    if let Some(f) = &c.financing {
        if f.principal <= Decimal::ZERO || f.rate < Decimal::ZERO || f.months == 0 {
            return Err(Rejection::NotPositive("financing"));
        }
        // Bounded so the monthly schedule stays finite and within the decimal range (#102).
        if f.months > calc::FINANCING_MAX_MONTHS || f.rate > Decimal::ONE_HUNDRED {
            return Err(Rejection::Overflow);
        }
    }
    Ok(())
}

fn create(cfg: &Config, st: &State, c: &Contract) -> R<Draft> {
    if st.contracts.contracts.contains_key(&c.id) {
        return Err(err(RevenueRejection::ContractExists(c.id.clone())));
    }
    if c.obligations.is_empty() {
        return Err(Rejection::NotPositive("obligations"));
    }
    if !cfg.partners.get(&c.customer).is_some_and(|p| p.kind == AccountKind::Customer) {
        return Err(Rejection::PartnerRequired(c.customer.clone()));
    }
    validate(st, &c.id, c)?;
    let mut c = c.clone();
    // Orders of the items (and of the upfront fees) belong to the contract.
    let fee_items: Vec<(String, u32)> = c.fees.iter().flat_map(|f| f.items.clone()).collect();
    for (ord, _) in c.obligations.iter().flat_map(|o| o.items.clone()).chain(fee_items) {
        if !c.orders.contains(&ord) {
            c.orders.push(ord);
        }
    }
    if !c.fees.is_empty() {
        fx::refuse(cfg, &c, "upfront fees")?;
    }
    validate(st, &c.id, &c)?;
    fx::validate(cfg, st, &c)?;
    // The allocation must work now (refuse a contract that cannot be allocated).
    let cs = ContractState::new(c.clone());
    calc::allocate(cfg, st, &cs)?;
    let (date, id) = (c.date, c.id.clone());
    record_draft(cfg, date, format!("Revenue contract {id}"), &id, RevenueRecord::Contract(Box::new(c)))
}

fn fulfil(cfg: &Config, st: &State, f: &Fulfilment) -> R<Draft> {
    let cs = contract_of(st, &f.contract)?;
    if cs.terminated {
        return Err(err(RevenueRejection::Terminated(f.contract.clone())));
    }
    let o = cs.obligation(&f.obligation)?;
    let wrong = || err(RevenueRejection::WrongMethod { obligation: f.obligation.clone() });
    let fraction = match (&o.method, &f.progress) {
        (Method::PointInTime { event }, Progress::Event(e)) if e == event => {
            if cs.events.contains_key(&f.obligation) {
                return Err(Rejection::NothingToChange);
            }
            Decimal::ONE
        }
        (Method::Progress, Progress::Percent(p)) => {
            if *p < Decimal::ZERO || *p > Decimal::ONE_HUNDRED {
                return Err(err(RevenueRejection::BadProgress));
            }
            *p / Decimal::ONE_HUNDRED
        }
        (Method::Progress, Progress::Cost { actual, estimate }) => {
            if *estimate <= Decimal::ZERO || *actual < Decimal::ZERO {
                return Err(err(RevenueRejection::BadProgress));
            }
            // At most 1, so the quotient cannot overflow (#102).
            (*actual).min(*estimate).checked_div(*estimate).ok_or(Rejection::Overflow)?
        }
        _ => return Err(wrong()),
    };
    record_draft(
        cfg,
        f.date,
        format!("Fulfilment {}/{}", f.contract, f.obligation),
        &f.contract,
        RevenueRecord::Fulfilment { fulfilment: f.clone(), fraction },
    )
}

fn cost(cfg: &Config, st: &State, c: &ContractCost) -> R<Draft> {
    let cs = contract_of(st, &c.contract)?;
    if c.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    fx::refuse(cfg, &cs.contract, "contract costs")?;
    let k = &cfg.contracts;
    let asset = match c.kind {
        CostKind::Obtain => k.obtain_asset.clone(),
        CostKind::Fulfil => k.fulfil_asset.clone(),
    }
    .ok_or(err(RevenueRejection::NotConfigured("contract cost asset account")))?;
    if c.kind == CostKind::Obtain {
        // Practical expedient: amortisation period of a year or less -> expense; compared by
        // date, a period of exactly the expedient length included (#104).
        let end = cs.expected_end();
        if end.is_some_and(|e| e <= calc::add_months(c.date, k.expedient_months)) {
            return Err(err(RevenueRejection::ExpenseUnderExpedient));
        }
    }
    if cs.terminated {
        return Err(err(RevenueRejection::Terminated(c.contract.clone())));
    }
    // Lines and record carry the same amount, rounded to the company currency (#103).
    let amount = round_to(c.amount, decimals(cfg, &cfg.local_currency)?);
    if amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let g = translate(cfg, amount, &cfg.local_currency, &cfg.group_currency, c.date)?;
    let mut dr = new_line(LineRole::Entered, asset);
    (dr.doc, dr.local, dr.group) = (amount, amount, g);
    dr.assignment = Some(c.contract.clone());
    let mut cr = new_line(LineRole::Entered, c.account.clone());
    (cr.doc, cr.local, cr.group) = (-amount, -amount, -g);
    cr.assignment = Some(c.contract.clone());
    if k.doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("document type")));
    }
    Ok(Draft {
        doc_type: k.doc_type.clone(),
        date: c.date,
        currency: cfg.local_currency.clone(),
        text: format!("Contract cost {:?} {}", c.kind, c.contract),
        reference: Some(c.contract.clone()),
        lines: vec![dr, cr],
        revenue: Some(RevenueRecord::Cost { contract: c.contract.clone(), kind: c.kind, amount }),
        ..Draft::default()
    })
}

/// Records without value are not reversed (a later record corrects them); a run and an
/// impairment are reversed exactly; a cost capitalisation only while nothing of it has been
/// amortised or impaired.
pub(crate) fn reversal_allowed(st: &State, d: &Document) -> R<()> {
    let Some(rec) = d.revenue.as_deref() else { return Ok(()) };
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    match rec {
        RevenueRecord::Contract(_) | RevenueRecord::Modification(_) => blocked("a contract record is changed by a modification"),
        RevenueRecord::Fulfilment { .. } => blocked("progress is corrected by a new fulfilment"),
        // Like a cancelled invoice, a reversed receipt is taken back by the next run.
        RevenueRecord::Run(entries) => fx::reversal_allowed(st, d, entries),
        RevenueRecord::NonCash { .. } | RevenueRecord::Returns(_) | RevenueRecord::Repurchase(_) => Ok(()),
        RevenueRecord::Cost { contract, kind, .. } => {
            let used =
                st.contracts.contracts.get(contract).and_then(|c| c.costs.get(kind)).is_some_and(|p| !p.amortised.is_zero() || !p.impaired.is_zero());
            if used {
                return Err(err(RevenueRejection::CostInUse));
            }
            Ok(())
        }
    }
}

/// Re-derive the contract state from the documents; contract asset, contract liability and
/// capitalised cost accounts must equal the contracts' values.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = ContractsState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        s.apply(d, &st.documents);
    }
    if s != st.contracts {
        return Err("contract state differs from the documents".into());
    }
    if s.contracts.is_empty() {
        return Ok(());
    }
    let k = &cfg.contracts;
    let (mut asset, mut liab) = (Decimal::ZERO, Decimal::ZERO);
    let (mut onerous, mut allowance) = (Decimal::ZERO, Decimal::ZERO);
    let (mut refund, mut recover) = (Decimal::ZERO, Decimal::ZERO);
    let (mut rp_liab, mut rp_asset) = (Decimal::ZERO, Decimal::ZERO);
    let mut costs: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in s.contracts.values() {
        for r in c.repurchase.values() {
            rp_liab += r.liability;
            rp_asset += r.asset;
        }
        for r in c.returns.values() {
            refund += r.liability;
            recover += r.asset;
        }
        asset += c.asset;
        liab += c.liability;
        onerous += c.onerous;
        allowance += c.allowance;
        for (kind, p) in &c.costs {
            let acc = match kind {
                CostKind::Obtain => k.obtain_asset.clone(),
                CostKind::Fulfil => k.fulfil_asset.clone(),
            };
            if let Some(a) = acc {
                *costs.entry(a).or_default() += p.capitalised - p.amortised - p.impaired;
            }
        }
    }
    if st.balance(&k.contract_asset).local != asset {
        return Err(format!("contract assets {} but contracts {asset}", st.balance(&k.contract_asset).local));
    }
    if st.balance(&k.contract_liability).local != -liab {
        return Err(format!("contract liabilities {} but contracts {}", st.balance(&k.contract_liability).local, -liab));
    }
    for (a, v) in [(&k.onerous_provision, onerous), (&k.asset_allowance, allowance)] {
        if let Some(a) = a {
            if st.balance(a).local != -v {
                return Err(format!("contract provisions on {a}: ledger {} but contracts {}", st.balance(a).local, -v));
            }
        }
    }
    // Right of return (REV-050): refund liability (credit) and return asset (debit).
    for (a, v) in [(&k.refund_liability, -refund), (&k.return_asset, recover), (&k.repurchase_liability, -rp_liab), (&k.repurchase_asset, rp_asset)] {
        match a {
            Some(a) if st.balance(a).local != v => {
                return Err(format!("right of return on {a}: ledger {} but contracts {v}", st.balance(a).local));
            }
            None if !v.is_zero() => return Err("right of return positions without accounts".into()),
            _ => {}
        }
    }
    for (a, v) in costs {
        if st.balance(&a).local != v {
            return Err(format!("capitalised contract costs on {a}: ledger {} but contracts {v}", st.balance(&a).local));
        }
    }
    // Every contract's net position = recognised revenue - billed - financing expense +
    // financing income = asset - liability.
    for (id, c) in &s.contracts {
        // Realised exchange differences of contracts in the customer's currency (REV-018).
        let p = c.revenue_total() - c.billed.0 - c.financing_expense + c.financing_income + c.fx.gain;
        fx::audit(cfg, id, c)?;
        if p != c.asset - c.liability {
            return Err(format!("contract {id}: position {p} but asset {} and liability {}", c.asset, c.liability));
        }
    }
    Ok(())
}
