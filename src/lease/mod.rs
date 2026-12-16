//! Leases under Ind AS 116 (the lease spec): lessee right-of-use accounting with the
//! short-term and low-value exemptions, remeasurement, modification, termination, impairment
//! and disclosures; lessor operating and finance leases.
//!
//! A contract's life is a list of segments like a loan's: commencement and every
//! remeasurement start one with the liability (present value of the remaining payments at the
//! segment's rate on the monthly grid of `treasury::math`), the right-of-use carrying amount
//! and its depreciation end. Runs post the interest unwind and straight-line depreciation
//! cumulatively (difference method). Exempt leases and lessor operating leases spread the
//! payments straight-line. The register is re-derived from `Document.lease` and audited.
//!
//! Right-of-use depreciation is computed here (straight-line by days) until the asset module
//! is merged; the contract then gets an asset of a lease class (the lease spec decision 2).
//!
//! Also: refundable security deposits at fair value with the difference added to the asset
//! (LSE-035), foreign-currency leases with the liability revalued and the asset kept at the
//! commencement rate (LSE-021), subleases classified and derecognised by reference to the head
//! lease's right-of-use asset (LSE-039), and sale and leaseback (LSE-040).

mod payment_tax;
pub use payment_tax::PaymentTax;

use crate::engine::{account, decimals, div, mul, new_line, round_to, to_group, translate, Draft};
use crate::model::*;
use crate::state::State;
use crate::treasury::math;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LRole {
    /// Right-of-use asset (cost).
    Rou,
    /// Accumulated depreciation (and impairment) of right-of-use assets.
    AccumulatedDepreciation,
    Depreciation,
    Liability,
    /// Current maturities of lease liabilities.
    CurrentLiability,
    Interest,
    ShortTermExpense,
    LowValueExpense,
    VariableExpense,
    /// Straight-line accrual of exempt leases (lessee) / accrued lease income (lessor).
    Accrued,
    /// Gain or loss on derecognition, negative remeasurement beyond the asset.
    GainLoss,
    /// Restoration provision.
    Provision,
    Impairment,
    /// Lessor: net investment in finance leases.
    Receivable,
    FinanceIncome,
    /// Lessor: operating lease income.
    LeaseIncome,
    /// Lessor finance lease: the underlying asset derecognised (carrying amount); sale and
    /// leaseback: the asset sold.
    Underlying,
    /// Refundable security deposits paid (amortised cost).
    Deposit,
    /// Interest income from unwinding security deposits.
    DepositIncome,
    /// Exchange differences on foreign-currency lease liabilities (fallback: gain or loss).
    ExchangeDifference,
    /// Non-deductible tax on lease payments (LSE-041; fallback: variable lease expense).
    NonDeductibleTax,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseConfig {
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    #[serde(default)]
    pub accounts: BTreeMap<LRole, String>,
    /// Per asset class overrides of accounts.
    #[serde(default)]
    pub class_accounts: BTreeMap<String, BTreeMap<LRole, String>>,
    /// Low-value exemption threshold (value of the asset when new, company currency).
    #[serde(default)]
    pub low_value_threshold: Option<Decimal>,
}

impl Default for LeaseConfig {
    fn default() -> Self {
        Self { doc_type: default_doc_type(), accounts: BTreeMap::new(), class_accounts: BTreeMap::new(), low_value_threshold: None }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeaseRole {
    #[default]
    Lessee,
    LessorOperating,
    LessorFinance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Exemption {
    ShortTerm,
    LowValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseContract {
    pub id: String,
    #[serde(default)]
    pub role: LeaseRole,
    /// Lessor (we lease in) or lessee (we lease out).
    pub partner: String,
    /// Reconciliation account of the partner.
    pub partner_account: String,
    /// Asset class (office, warehouse, vehicle ...).
    pub class: String,
    pub currency: String,
    /// Commencement.
    pub start: Date,
    /// Lease term in months (options reasonably certain included).
    pub months: u32,
    /// Payment per period (before escalation).
    pub payment: Decimal,
    pub frequency_months: u32,
    /// Payments at the end of each period (default: in advance).
    #[serde(default)]
    pub in_arrears: bool,
    /// Escalation % applied every `escalation_every_months`.
    #[serde(default)]
    pub escalation_pct: Decimal,
    #[serde(default)]
    pub escalation_every_months: u32,
    /// Explicit payment list (replaces the generated one): date, amount.
    #[serde(default)]
    pub payments: Vec<(Date, Decimal)>,
    /// Discount rate (implicit or incremental borrowing rate), % per year.
    pub rate: Decimal,
    /// Paid before commencement (sits on `offset_account`).
    #[serde(default)]
    pub prepaid: Decimal,
    #[serde(default)]
    pub direct_costs: Decimal,
    /// Incentives received from the lessor.
    #[serde(default)]
    pub incentives: Decimal,
    /// Restoration obligation (present value).
    #[serde(default)]
    pub restoration: Decimal,
    /// Account holding prepaid amounts, direct costs and incentives until commencement.
    #[serde(default)]
    pub offset_account: Option<String>,
    /// Ownership transfers / purchase option certain: depreciate over this useful life.
    #[serde(default)]
    pub useful_life_months: Option<u32>,
    #[serde(default)]
    pub exemption: Option<Exemption>,
    /// Value of the asset when new (low-value test).
    #[serde(default)]
    pub asset_value: Option<Decimal>,
    /// Lessor finance lease: carrying amount of the underlying asset derecognised.
    #[serde(default)]
    pub asset_carrying: Option<Decimal>,
    /// Refundable security deposit paid to the lessor (LSE-035).
    #[serde(default)]
    pub security_deposit: Option<SecurityDeposit>,
    /// Sublease (we are the intermediate lessor): the head lease whose right-of-use asset is
    /// the underlying asset (LSE-039).
    #[serde(default)]
    pub head_lease: Option<String>,
    /// Sale and leaseback: we sold the asset to the lessor and lease it back (LSE-040).
    #[serde(default)]
    pub sale_leaseback: Option<SaleLeaseback>,
    /// Tax on each lease payment (LSE-041): tax code of the rent and withholding from the
    /// lessor (none: payments carry no tax, as before).
    #[serde(default)]
    pub payment_tax: Option<PaymentTax>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityDeposit {
    /// Amount paid and refunded at the end.
    pub amount: Decimal,
    /// Fair value at commencement; default: the amount discounted at the lease's rate.
    #[serde(default)]
    pub fair_value: Option<Decimal>,
    /// Refund date; default: end of the lease term.
    #[serde(default)]
    pub refund: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaleLeaseback {
    /// Price received from the buyer-lessor (on the partner account).
    pub sale_price: Decimal,
    /// Fair value of the asset sold.
    pub fair_value: Decimal,
    /// Carrying amount of the asset sold (taken off the underlying-asset account).
    pub carrying: Decimal,
}

impl LeaseContract {
    pub fn end(&self) -> Date {
        self.start.add_months(self.months, Some(self.start.d))
    }

    /// The payment schedule (date, amount) over the whole term.
    pub fn schedule(&self, dp: u32) -> R<Vec<(Date, Decimal)>> {
        if !self.payments.is_empty() {
            return Ok(self.payments.clone());
        }
        let f = self.frequency_months.max(1);
        let n = self.months / f;
        let mut out = Vec::new();
        for k in 0..n {
            let offset = if self.in_arrears { (k + 1) * f } else { k * f };
            let date = self.start.add_months(offset, Some(self.start.d));
            let steps = (k * f).checked_div(self.escalation_every_months).unwrap_or(0);
            let mut amt = self.payment;
            for _ in 0..steps {
                amt = mul(amt, Decimal::ONE + div(self.escalation_pct, Decimal::ONE_HUNDRED)?)?;
            }
            out.push((date, round_to(amt, dp)));
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeaseRequest {
    /// Commencement (initial recognition, or the register entry of an exempt lease).
    Create(Box<LeaseContract>),
    /// Interest unwind and depreciation (or straight-line expense / income) up to a date.
    Run(LeaseDate),
    /// The next scheduled payment becomes due: lessor's invoice (vendor item) or our bill.
    Pay(LeaseDate),
    /// Variable payment not in the liability.
    Variable(LeaseAmount),
    Remeasure(Remeasure),
    /// Decrease in scope: part derecognised with gain or loss, then remeasured.
    Reduce(Reduce),
    Terminate(Terminate),
    Impair(LeaseAmount),
    /// Current / non-current split of lease liabilities at a key date (reversed next day).
    Reclass(LeaseReclass),
    /// Security deposit refunded by the lessor (LSE-035).
    Refund(LeaseDate),
    /// Foreign-currency lease: liability at the closing rate of the date (LSE-021).
    Revalue(LeaseDate),
}

impl LeaseRequest {
    pub fn transaction(&self) -> &'static str {
        "Lease"
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseDate {
    pub id: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseAmount {
    pub id: String,
    pub date: Date,
    pub amount: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemeasureKind {
    /// Index- or rate-linked payments changed; residual value guarantee changed: same rate.
    Index,
    /// Term or purchase option reassessed: revised rate.
    Term,
    /// Contract modified (term, payments) without an added right of use: revised rate.
    Modification,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remeasure {
    pub id: String,
    pub date: Date,
    pub kind: RemeasureKind,
    /// The remaining payments after the date (all of them).
    pub payments: Vec<(Date, Decimal)>,
    /// New end of the lease term.
    #[serde(default)]
    pub end: Option<Date>,
    /// Revised rate (term reassessment and modifications).
    #[serde(default)]
    pub rate: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reduce {
    pub id: String,
    pub date: Date,
    /// Part of the right of use given up (0 < fraction < 1).
    pub fraction: Decimal,
    pub payments: Vec<(Date, Decimal)>,
    pub rate: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminate {
    pub id: String,
    pub date: Date,
    /// Termination payment owed to the lessor.
    #[serde(default)]
    pub penalty: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseReclass {
    pub date: Date,
    #[serde(default)]
    pub ids: Vec<String>,
}

// ---------------------------------------------------------------- records and state

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseRecord {
    pub id: String,
    pub event: LeaseEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub start: Date,
    pub rate: Decimal,
    /// Liability (receivable) at the start, after payments due at the start.
    pub liability: Decimal,
    /// Right-of-use carrying amount at the start (depreciated to `dep_end`).
    pub rou: Decimal,
    pub dep_end: Date,
    /// Remaining payments of the segment (after its start).
    pub flows: Vec<(Date, Decimal)>,
    /// Straight-line segments (exempt / operating): total to spread from start to `dep_end`.
    #[serde(default)]
    pub straight_line: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeaseEvent {
    Commenced(Box<LeaseContract>),
    Segment(Box<Segment>),
    /// Cumulative interest and depreciation (or straight-line amount) of the current segment.
    Ran {
        to: Date,
        interest: Decimal,
        depreciation: Decimal,
        /// Security deposit unwinding since commencement (cumulative).
        #[serde(default)]
        deposit: Decimal,
    },
    Paid {
        index: usize,
        amount: Decimal,
    },
    Variable {
        amount: Decimal,
    },
    Impaired {
        amount: Decimal,
    },
    Terminated {
        date: Date,
    },
    DepositRefunded {
        date: Date,
    },
    /// Key-date valuation of a foreign-currency lease (orders events for reversals).
    Revalued {
        date: Date,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseItem {
    pub contract: LeaseContract,
    pub segment: Segment,
    pub ran_to: Date,
    pub posted_interest: Decimal,
    pub posted_depreciation: Decimal,
    pub paid: usize,
    pub closed: Option<Date>,
    pub events: Vec<(String, LeaseEvent)>,
    /// Security deposit unwinding posted (cumulative) and whether it was refunded.
    pub posted_deposit: Decimal,
    pub deposit_refunded: bool,
}

impl LeaseItem {
    pub fn next_payment(&self) -> Option<(Date, Decimal)> {
        self.segment.flows.get(self.paid).copied()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LeaseState {
    pub items: BTreeMap<String, LeaseItem>,
    pub balances: BTreeMap<(String, String), (Decimal, Decimal, Decimal)>,
}

fn fold(events: &[(String, LeaseEvent)]) -> Option<LeaseItem> {
    let mut it: Option<LeaseItem> = None;
    for (_, e) in events {
        match e {
            LeaseEvent::Commenced(c) => {
                it = Some(LeaseItem {
                    contract: (**c).clone(),
                    segment: Segment {
                        start: c.start,
                        rate: c.rate,
                        liability: Decimal::ZERO,
                        rou: Decimal::ZERO,
                        dep_end: c.end(),
                        flows: Vec::new(),
                        straight_line: None,
                    },
                    ran_to: c.start,
                    posted_interest: Decimal::ZERO,
                    posted_depreciation: Decimal::ZERO,
                    paid: 0,
                    closed: None,
                    events: Vec::new(),
                    posted_deposit: Decimal::ZERO,
                    deposit_refunded: false,
                })
            }
            LeaseEvent::Segment(s) => {
                if let Some(i) = &mut it {
                    i.segment = (**s).clone();
                    i.ran_to = s.start;
                    i.posted_interest = Decimal::ZERO;
                    i.posted_depreciation = Decimal::ZERO;
                    i.paid = 0;
                }
            }
            LeaseEvent::Ran { to, interest, depreciation, deposit } => {
                if let Some(i) = &mut it {
                    i.ran_to = *to;
                    i.posted_interest = *interest;
                    i.posted_depreciation = *depreciation;
                    i.posted_deposit = *deposit;
                }
            }
            LeaseEvent::DepositRefunded { .. } => {
                if let Some(i) = &mut it {
                    i.deposit_refunded = true;
                }
            }
            LeaseEvent::Paid { index, .. } => {
                if let Some(i) = &mut it {
                    i.paid = index + 1;
                }
            }
            LeaseEvent::Terminated { date } => {
                if let Some(i) = &mut it {
                    i.closed = Some(*date);
                }
            }
            LeaseEvent::Variable { .. } | LeaseEvent::Impaired { .. } | LeaseEvent::Revalued { .. } => {}
        }
    }
    if let Some(i) = &mut it {
        i.events = events.to_vec();
        // A lease ends with its last payment and full depreciation.
        let last = i.segment.flows.last().map_or(i.segment.start, |f| f.0);
        let deposit_open = i.contract.security_deposit.is_some() && !i.deposit_refunded;
        if i.closed.is_none() && !deposit_open && i.paid >= i.segment.flows.len() && i.ran_to >= last.max(i.segment.dep_end) {
            i.closed = Some(i.ran_to);
        }
    }
    it
}

impl LeaseState {
    pub fn apply(&mut self, d: &Document) {
        let created: BTreeSet<&str> = d.lease.iter().filter(|r| matches!(r.event, LeaseEvent::Commenced(_))).map(|r| r.id.as_str()).collect();
        for l in &d.lines {
            let Some(a) = &l.assignment else { continue };
            if self.items.contains_key(a) || created.contains(a.as_str()) {
                let e = self.balances.entry((l.account.clone(), a.clone())).or_default();
                e.0 += l.doc;
                e.1 += l.local;
                e.2 += l.group;
            }
        }
        let mut touched: BTreeSet<String> = BTreeSet::new();
        let mut events: BTreeMap<String, Vec<(String, LeaseEvent)>> = BTreeMap::new();
        if let Some(orig) = &d.reverses {
            for (id, i) in &self.items {
                if i.events.iter().any(|(n, _)| n == orig) {
                    let mut ev = i.events.clone();
                    ev.retain(|(n, _)| n != orig);
                    events.insert(id.clone(), ev);
                    touched.insert(id.clone());
                }
            }
        }
        for r in &d.lease {
            let ev = events.entry(r.id.clone()).or_insert_with(|| self.items.get(&r.id).map(|i| i.events.clone()).unwrap_or_default());
            ev.push((d.number.clone(), r.event.clone()));
            touched.insert(r.id.clone());
        }
        for id in touched {
            match events.get(&id).and_then(|ev| fold(ev)) {
                Some(i) => {
                    self.items.insert(id, i);
                }
                None => {
                    self.items.remove(&id);
                }
            }
        }
    }
}

/// A lease document may be reversed only if it is the latest event of its contracts.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    for r in &orig.lease {
        let Some(i) = st.lease.items.get(&r.id) else { continue };
        if i.events.last().map(|(n, _)| n.as_str()) != Some(orig.number.as_str()) {
            return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a later event of the lease exists; reverse it first" });
        }
    }
    Ok(())
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = LeaseState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.lease {
        return Err("lease register differs from the documents".into());
    }
    for (id, i) in &s.items {
        let c = &i.contract;
        if c.role != LeaseRole::Lessee || c.exemption.is_some() {
            continue;
        }
        // Right-of-use cost - accumulated depreciation = carrying amount by the register.
        // Document-currency amounts (the register's currency); a closed lease leaves nothing in
        // company currency either.
        let both = |role: LRole| acct(cfg, c, role).ok().and_then(|a| s.balances.get(&(a, id.clone())).copied()).unwrap_or_default();
        let bal = |role: LRole| both(role).0;
        let carrying = bal(LRole::Rou) + bal(LRole::AccumulatedDepreciation);
        if i.closed.is_some() {
            let local = both(LRole::Rou).1 + both(LRole::AccumulatedDepreciation).1;
            if !carrying.is_zero() || !local.is_zero() {
                return Err(format!("lease {id} closed with right-of-use {carrying} left"));
            }
            continue;
        }
        let expect = i.segment.rou - i.posted_depreciation;
        // A separate impairment account is outside the carrying amount above; without one the
        // impairment is in accumulated depreciation already.
        let separate = acct(cfg, c, LRole::Impairment).ok() != acct(cfg, c, LRole::AccumulatedDepreciation).ok();
        let impaired = if separate { bal(LRole::Impairment) } else { Decimal::ZERO };
        if carrying + impaired != expect {
            return Err(format!("lease {id}: right-of-use {} on the ledger, {expect} by the register", carrying + impaired));
        }
    }
    Ok(())
}

/// Right-of-use carrying amount of every open lessee lease (not exempt), on the ledger and by
/// the register, in the contract's currency: (contract, ledger, register). The audit requires
/// them equal; the close certificate (`assurance::close`) reports them.
pub fn carrying_amounts(cfg: &Config, st: &State) -> Vec<(String, Decimal, Decimal)> {
    let s = &st.lease;
    let mut out = Vec::new();
    for (id, i) in &s.items {
        let c = &i.contract;
        if c.role != LeaseRole::Lessee || c.exemption.is_some() || i.closed.is_some() {
            continue;
        }
        let bal = |role: LRole| acct(cfg, c, role).ok().and_then(|a| s.balances.get(&(a, id.clone())).copied()).unwrap_or_default().0;
        let separate = acct(cfg, c, LRole::Impairment).ok() != acct(cfg, c, LRole::AccumulatedDepreciation).ok();
        let impaired = if separate { bal(LRole::Impairment) } else { Decimal::ZERO };
        out.push((id.clone(), bal(LRole::Rou) + bal(LRole::AccumulatedDepreciation) + impaired, i.segment.rou - i.posted_depreciation));
    }
    out
}

// ---------------------------------------------------------------- helpers

fn invalid(s: String) -> Rejection {
    Rejection::LeaseInvalid(s)
}

pub(crate) fn acct(cfg: &Config, c: &LeaseContract, role: LRole) -> R<String> {
    let a = cfg.lease.class_accounts.get(&c.class).and_then(|m| m.get(&role)).or_else(|| cfg.lease.accounts.get(&role));
    let a = match (a, role) {
        (Some(a), _) => a.clone(),
        (None, LRole::Impairment) => return acct(cfg, c, LRole::AccumulatedDepreciation),
        (None, LRole::CurrentLiability) => return Err(invalid("no current lease liability account".into())),
        (None, _) => return Err(invalid(format!("no lease account for {role:?}"))),
    };
    account(cfg, &a)?;
    Ok(a)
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

/// A partner line (lessor's invoice or our bill to the lessee).
fn partner_line(cfg: &Config, c: &LeaseContract, doc: Decimal, date: Date, text: &str) -> R<Line> {
    let mut l = line(cfg, &c.partner_account, &c.currency, doc, date, &c.id, text)?;
    l.partner = Some(c.partner.clone());
    l.role = match cfg.accounts.get(&c.partner_account).map(|a| a.kind) {
        Some(AccountKind::Customer) => LineRole::Customer,
        _ => LineRole::Vendor,
    };
    Ok(l)
}

fn balance_with(st: &State, lines: &[Line], account: &str, id: &str) -> Decimal {
    let mut b = st.lease.balances.get(&(account.to_string(), id.to_string())).map_or(Decimal::ZERO, |x| x.0);
    for l in lines.iter().filter(|l| l.account == account && l.assignment.as_deref() == Some(id)) {
        b += l.doc;
    }
    b
}

/// Balance (document, local, group) of an account for a contract including the draft's lines.
fn balance3(st: &State, lines: &[Line], account: &str, id: &str) -> (Decimal, Decimal, Decimal) {
    let (mut a, mut b, mut g) = st.lease.balances.get(&(account.to_string(), id.to_string())).copied().unwrap_or_default();
    for l in lines.iter().filter(|l| l.account == account && l.assignment.as_deref() == Some(id)) {
        a += l.doc;
        b += l.local;
        g += l.group;
    }
    (a, b, g)
}

fn foreign(cfg: &Config, c: &LeaseContract) -> bool {
    c.currency != cfg.local_currency
}

/// A line of a foreign-currency lease at the right-of-use asset's historical rate (the asset is
/// non-monetary, Ind AS 21.23(b)); in company currency the plain line.
fn at_rou_rate(cfg: &Config, st: &State, lines: &[Line], c: &LeaseContract, mut l: Line) -> R<Line> {
    if !foreign(cfg, c) || c.role != LeaseRole::Lessee {
        return Ok(l);
    }
    let (bd, bl, bg) = balance3(st, lines, &acct(cfg, c, LRole::Rou)?, &c.id);
    if bd.is_zero() {
        return Ok(l);
    }
    l.local = round_to(div(mul(bl, l.doc)?, bd)?, decimals(cfg, &cfg.local_currency)?);
    l.group = round_to(div(mul(bg, l.doc)?, bd)?, decimals(cfg, &cfg.group_currency)?);
    Ok(l)
}

/// A line clearing an account's whole balance for the contract (all three currencies).
fn clear_line(cfg: &Config, st: &State, lines: &[Line], account: &str, c: &LeaseContract, date: Date, text: &str) -> R<Option<Line>> {
    let (bd, bl, bg) = balance3(st, lines, account, &c.id);
    if bd.is_zero() && bl.is_zero() && bg.is_zero() {
        return Ok(None);
    }
    let mut l = line(cfg, account, &c.currency, -bd, date, &c.id, text)?;
    // Company currency: the plain line (group currency at the day's rate, like every other
    // line of the document); foreign currency: the book values, the rest via `settle_local`.
    if foreign(cfg, c) {
        (l.local, l.group) = (-bl, -bg);
    }
    Ok(Some(l))
}

/// In a foreign-currency document, the company/group-currency difference left by lines at
/// historical or book values goes to the exchange-difference account.
fn settle_local(cfg: &Config, c: &LeaseContract, date: Date, d: &mut Draft) -> R<()> {
    if !foreign(cfg, c) {
        return Ok(());
    }
    let sl: Decimal = d.lines.iter().map(|l| l.local).sum();
    let sg: Decimal = d.lines.iter().map(|l| l.group).sum();
    if sl.is_zero() && sg.is_zero() {
        return Ok(());
    }
    let acc = acct(cfg, c, LRole::ExchangeDifference).or_else(|_| acct(cfg, c, LRole::GainLoss))?;
    let mut l = line(cfg, &acc, &c.currency, Decimal::ZERO, date, &c.id, "Exchange difference")?;
    (l.local, l.group) = (-sl, -sg);
    d.lines.push(l);
    Ok(())
}

/// Security deposit: (fair value at commencement, refund date, amount).
fn deposit_terms(c: &LeaseContract, dp: u32) -> R<Option<(Decimal, Date, Decimal)>> {
    let Some(sd) = &c.security_deposit else { return Ok(None) };
    let refund = sd.refund.unwrap_or_else(|| c.end());
    let fv = match sd.fair_value {
        Some(v) => round_to(v, dp),
        None => round_to(math::present_value(c.start, c.start, 1, monthly(c.rate)?, &[(refund, sd.amount)])?, dp),
    };
    Ok(Some((fv, refund, sd.amount)))
}

/// Unwinding of the security deposit from commencement to `to` (rounded): the effective rate
/// that grows the fair value to the amount at the refund date.
fn deposit_cum(c: &LeaseContract, to: Date, dp: u32) -> R<Decimal> {
    let Some((fv, refund, amount)) = deposit_terms(c, dp)? else { return Ok(Decimal::ZERO) };
    if to >= refund || fv >= amount {
        return Ok(amount - fv);
    }
    let e = math::solve_rate(c.start, c.start, 1, fv, &[(refund, amount)])?;
    Ok(round_to(math::accrued(c.start, c.start, 1, e, fv, &[], to)?, dp))
}

fn base(cfg: &Config, date: Date, cur: &str, text: String) -> Draft {
    Draft { doc_type: cfg.lease.doc_type.clone(), date, currency: cur.to_string(), text, ..Draft::default() }
}

fn monthly(rate: Decimal) -> R<Decimal> {
    math::per_months(rate, 1)
}

fn item<'a>(st: &'a State, id: &str) -> R<&'a LeaseItem> {
    let i = st.lease.items.get(id).ok_or_else(|| invalid(format!("unknown lease {id}")))?;
    if let Some(c) = i.closed {
        return Err(invalid(format!("lease {id} ended on {c}")));
    }
    Ok(i)
}

/// Sign of the contract's balance-sheet item: liability (lessee) negative, receivable positive.
fn sign(c: &LeaseContract) -> Decimal {
    if c.role == LeaseRole::Lessee {
        -Decimal::ONE
    } else {
        Decimal::ONE
    }
}

// ---------------------------------------------------------------- calculation

/// Cumulative interest and depreciation of a segment up to `to` (rounded), or the
/// straight-line amount.
fn cumulative(c: &LeaseContract, s: &Segment, to: Date, dp: u32) -> R<(Decimal, Decimal)> {
    let days = |a: Date, b: Date| Decimal::from(a.days_until(b).max(0));
    if let Some(total) = s.straight_line {
        let end = s.dep_end;
        let v = if to >= end || s.start >= end { total } else { round_to(div(mul(total, days(s.start, to))?, days(s.start, end))?, dp) };
        return Ok((Decimal::ZERO, v));
    }
    let last = s.flows.last().map_or(s.start, |f| f.0);
    let interest = if to >= last {
        s.flows.iter().map(|f| f.1).sum::<Decimal>() - s.liability
    } else {
        round_to(math::accrued(c.start, s.start, 1, monthly(s.rate)?, s.liability, &s.flows, to)?, dp)
    };
    let dep = if c.role != LeaseRole::Lessee {
        Decimal::ZERO
    } else if to >= s.dep_end || s.start >= s.dep_end {
        s.rou
    } else {
        round_to(div(mul(s.rou, days(s.start, to))?, days(s.start, s.dep_end))?, dp)
    };
    Ok((interest, dep))
}

/// Liability (receivable) per the schedule at `at` (unrounded): present value of the flows after.
fn pv_at(c: &LeaseContract, s: &Segment, at: Date) -> R<Decimal> {
    math::present_value(c.start, at, 1, monthly(s.rate)?, &s.flows)
}

/// Run lines up to `date` (interest unwind, depreciation, straight-line) and the record.
fn run_lines(cfg: &Config, st: &State, i: &LeaseItem, date: Date, d: &mut Draft) -> R<()> {
    let c = &i.contract;
    if date < i.ran_to {
        return Err(invalid(format!("lease {} has run to {}; {date} is earlier", c.id, i.ran_to)));
    }
    if date == i.ran_to {
        return Ok(());
    }
    let dp = decimals(cfg, &c.currency)?;
    let (interest, dep) = cumulative(c, &i.segment, date, dp)?;
    let (di, dd) = (interest - i.posted_interest, dep - i.posted_depreciation);
    let cur = c.currency.clone();
    let text = format!("Lease {} to {date}", c.id);
    let s = sign(c);
    if !di.is_zero() {
        let (bs, pl) = if c.role == LeaseRole::Lessee { (LRole::Liability, LRole::Interest) } else { (LRole::Receivable, LRole::FinanceIncome) };
        d.lines.push(line(cfg, &acct(cfg, c, bs)?, &cur, s * di, date, &c.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, c, pl)?, &cur, -s * di, date, &c.id, &text)?);
    }
    if !dd.is_zero() {
        let (dr, cr) = match (c.role, c.exemption, i.segment.straight_line.is_some()) {
            (LeaseRole::Lessee, Some(Exemption::ShortTerm), _) => (acct(cfg, c, LRole::ShortTermExpense)?, acct(cfg, c, LRole::Accrued)?),
            (LeaseRole::Lessee, Some(Exemption::LowValue), _) => (acct(cfg, c, LRole::LowValueExpense)?, acct(cfg, c, LRole::Accrued)?),
            (LeaseRole::LessorOperating, _, _) => (acct(cfg, c, LRole::Accrued)?, acct(cfg, c, LRole::LeaseIncome)?),
            _ => (acct(cfg, c, LRole::Depreciation)?, acct(cfg, c, LRole::AccumulatedDepreciation)?),
        };
        let a = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &dr, &cur, dd, date, &c.id, &text)?)?;
        let b = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &cr, &cur, -dd, date, &c.id, &text)?)?;
        d.lines.push(a);
        d.lines.push(b);
    }
    let deposit = if i.deposit_refunded { i.posted_deposit } else { deposit_cum(c, date, dp)? };
    let ddep = deposit - i.posted_deposit;
    if !ddep.is_zero() {
        let t = format!("Security deposit {} unwinding to {date}", c.id);
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Deposit)?, &cur, ddep, date, &c.id, &t)?);
        d.lines.push(line(cfg, &acct(cfg, c, LRole::DepositIncome)?, &cur, -ddep, date, &c.id, &t)?);
    }
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Ran { to: date, interest, depreciation: dep, deposit } });
    Ok(())
}

/// Posted interest / depreciation after the run lines of the draft.
fn posted_after(i: &LeaseItem, d: &Draft) -> (Decimal, Decimal) {
    d.lease
        .iter()
        .rev()
        .find_map(|r| if let LeaseEvent::Ran { interest, depreciation, .. } = r.event { Some((interest, depreciation)) } else { None })
        .unwrap_or((i.posted_interest, i.posted_depreciation))
}

// ---------------------------------------------------------------- requests

pub(crate) fn post(cfg: &Config, st: &State, r: &LeaseRequest) -> R<Draft> {
    match r {
        LeaseRequest::Create(c) => create(cfg, st, c),
        LeaseRequest::Run(x) => {
            let i = item(st, &x.id)?;
            if x.date <= i.ran_to {
                return Err(invalid(format!("lease {} has run to {} already", x.id, i.ran_to)));
            }
            let mut d = base(cfg, x.date, &i.contract.currency, format!("Lease {} run", x.id));
            run_lines(cfg, st, i, x.date, &mut d)?;
            Ok(d)
        }
        LeaseRequest::Pay(x) => pay(cfg, st, x),
        LeaseRequest::Variable(x) => {
            let i = item(st, &x.id)?;
            let c = &i.contract;
            if c.role != LeaseRole::Lessee || x.amount <= Decimal::ZERO || x.amount > crate::engine::MAX_AMOUNT {
                return Err(invalid("variable payments are a lessee's positive expense".into()));
            }
            let mut d = base(cfg, x.date, &c.currency, format!("Lease {} variable payment", x.id));
            d.lines.push(line(cfg, &acct(cfg, c, LRole::VariableExpense)?, &c.currency, x.amount, x.date, &c.id, "Variable lease payment")?);
            d.lines.push(partner_line(cfg, c, -x.amount, x.date, "Variable lease payment")?);
            d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Variable { amount: x.amount } });
            Ok(d)
        }
        LeaseRequest::Remeasure(x) => remeasure(cfg, st, x),
        LeaseRequest::Reduce(x) => reduce(cfg, st, x),
        LeaseRequest::Terminate(x) => terminate(cfg, st, x),
        LeaseRequest::Impair(x) => impair(cfg, st, x),
        LeaseRequest::Reclass(x) => reclass(cfg, st, x),
        LeaseRequest::Refund(x) => refund(cfg, st, x),
        LeaseRequest::Revalue(x) => revalue(cfg, st, x),
    }
}

fn create(cfg: &Config, st: &State, c: &LeaseContract) -> R<Draft> {
    if c.id.trim().is_empty() || st.lease.items.contains_key(&c.id) {
        return Err(invalid(format!("lease id {} is empty or taken", c.id)));
    }
    decimals(cfg, &c.currency)?;
    if c.currency != cfg.local_currency && (c.role == LeaseRole::LessorFinance || c.exemption.is_some()) {
        return Err(invalid(
            "a foreign-currency lease is a lessee's right-of-use lease or a lessor's operating lease (the lease spec decision 4)".into(),
        ));
    }
    if (c.security_deposit.is_some() || c.sale_leaseback.is_some()) && (c.role != LeaseRole::Lessee || c.exemption.is_some()) {
        return Err(invalid(format!("lease {}: security deposits and sale and leaseback are for a lessee's right-of-use lease", c.id)));
    }
    let big = |x: Decimal| x.abs() > crate::engine::MAX_AMOUNT;
    if c.security_deposit.as_ref().is_some_and(|sd| big(sd.amount) || sd.fair_value.is_some_and(big))
        || c.sale_leaseback.as_ref().is_some_and(|sl| big(sl.sale_price) || big(sl.fair_value) || big(sl.carrying))
        || [c.payment, c.prepaid, c.direct_costs, c.incentives, c.restoration, c.escalation_pct].into_iter().any(big)
        || c.asset_value.is_some_and(big)
        || c.asset_carrying.is_some_and(big)
        || c.payments.iter().any(|p| big(p.1))
    {
        return Err(invalid(format!("lease {}: amount too large", c.id)));
    }
    limits(c.months, c.frequency_months, c.escalation_every_months, c.payments.len(), c.rate)?;
    limits(c.useful_life_months.unwrap_or(0), 0, 0, 0, Decimal::ZERO)?;
    if c.head_lease.is_some() && c.role == LeaseRole::Lessee {
        return Err(invalid(format!("lease {}: a sublease is let out (lessor)", c.id)));
    }
    if c.months == 0 || c.frequency_months == 0 || c.rate < Decimal::ZERO || !c.start.valid() {
        return Err(invalid(format!("lease {}: term, frequency, rate or start invalid", c.id)));
    }
    account(cfg, &c.partner_account)?;
    let dp = decimals(cfg, &c.currency)?;
    let schedule = c.schedule(dp)?;
    if schedule.iter().any(|(_, a)| big(*a)) {
        return Err(invalid(format!("lease {}: escalated payment too large", c.id)));
    }
    if schedule.is_empty() || schedule.iter().any(|(d, a)| *d < c.start || *a < Decimal::ZERO) {
        return Err(invalid(format!("lease {}: payment schedule invalid", c.id)));
    }
    let end = c.end();
    match c.exemption {
        Some(Exemption::ShortTerm) if c.months > 12 => return Err(invalid(format!("lease {} runs {} months: not short-term", c.id, c.months))),
        Some(Exemption::LowValue) => {
            let limit = cfg.lease.low_value_threshold.ok_or_else(|| invalid("no low-value threshold configured".into()))?;
            if c.asset_value.is_none_or(|v| v > limit) {
                return Err(invalid(format!("lease {}: asset value above the low-value threshold {limit}", c.id)));
            }
        }
        _ => {}
    }
    if c.exemption.is_some() && c.role != LeaseRole::Lessee {
        return Err(invalid("exemptions are for lessees".into()));
    }
    if let Some(h) = &c.head_lease {
        let class = sublease_classification(st, h, c.start, c.months)?;
        if class != c.role {
            return Err(invalid(format!("lease {}: by reference to the right-of-use asset of {h} the sublease is {class:?}", c.id)));
        }
        if st.lease.items.get(h).is_some_and(|x| x.contract.currency != c.currency) {
            return Err(invalid(format!("lease {}: a sublease is in the head lease's currency", c.id)));
        }
    }
    let cur = c.currency.clone();
    let mut d = base(cfg, c.start, &cur, format!("Lease {} commencement", c.id));
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Commenced(Box::new(c.clone())) });
    let straight = c.exemption.is_some() || c.role == LeaseRole::LessorOperating;
    if straight {
        let total = math::sum(schedule.iter().map(|f| f.1))?;
        let seg = Segment {
            start: c.start,
            rate: c.rate,
            liability: Decimal::ZERO,
            rou: Decimal::ZERO,
            dep_end: end,
            flows: schedule,
            straight_line: Some(total),
        };
        d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
        d.event = true;
        return Ok(d);
    }
    let at_start = math::sum(schedule.iter().filter(|f| f.0 == c.start).map(|f| f.1))?;
    let flows: Vec<(Date, Decimal)> = schedule.iter().filter(|f| f.0 > c.start).copied().collect();
    let e = monthly(c.rate)?;
    let pv = round_to(math::present_value(c.start, c.start, 1, e, &flows)?, dp);
    let text = format!("Lease {} commencement", c.id);
    if c.role == LeaseRole::LessorFinance {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Receivable)?, &cur, pv, c.start, &c.id, "Net investment in the lease")?);
        if !at_start.is_zero() {
            d.lines.push(partner_line(cfg, c, at_start, c.start, "Lease payment due at commencement")?);
            let pi = d.lines.len() - 1;
            payment_tax::apply(cfg, st, c, c.start, &mut d, pi)?;
        }
        let carrying = match &c.head_lease {
            // Finance sublease: the head lease's right-of-use asset is derecognised.
            Some(h) => derecognise_head(cfg, st, h, c, &mut d)?,
            None => {
                let carrying = c.asset_carrying.unwrap_or(pv + at_start);
                d.lines.push(line(cfg, &acct(cfg, c, LRole::Underlying)?, &cur, -carrying, c.start, &c.id, "Underlying asset derecognised")?);
                carrying
            }
        };
        let result = pv + at_start - carrying;
        if !result.is_zero() {
            d.lines.push(line(cfg, &acct(cfg, c, LRole::GainLoss)?, &cur, -result, c.start, &c.id, "Selling result on the finance lease")?);
        }
        let seg = Segment { start: c.start, rate: c.rate, liability: pv, rou: Decimal::ZERO, dep_end: end, flows, straight_line: None };
        d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
        return Ok(d);
    }
    // Lessee: right-of-use asset and lease liability.
    let others = math::sub(math::add(c.prepaid, c.direct_costs)?, c.incentives)?;
    let lease_pv = math::add(pv, at_start)?;
    let deposit = deposit_terms(c, dp)?;
    if let Some((fv, refund, amount)) = deposit {
        if amount <= Decimal::ZERO || fv <= Decimal::ZERO || fv > amount || refund <= c.start {
            return Err(invalid(format!("lease {}: security deposit amount, fair value or refund date invalid", c.id)));
        }
    }
    // Part of the deposit that is a prepaid lease payment (amount above its fair value).
    let prepaid_deposit = deposit.map_or(Decimal::ZERO, |(fv, _, amount)| amount - fv);
    // Sale and leaseback: the right of use retained is the share of the carrying amount that
    // the leaseback (at market terms) bears to the fair value (Ind AS 116.100(a)).
    let base_rou = match &c.sale_leaseback {
        None => lease_pv,
        Some(sl) => {
            let at_market = math::sub(lease_pv, math::sub(sl.sale_price, sl.fair_value)?)?;
            if sl.sale_price <= Decimal::ZERO
                || sl.fair_value <= Decimal::ZERO
                || sl.carrying < Decimal::ZERO
                || at_market < Decimal::ZERO
                || at_market > sl.fair_value
            {
                return Err(invalid(format!("lease {}: sale price, fair value, carrying amount or leaseback invalid", c.id)));
            }
            round_to(div(mul(sl.carrying, at_market)?, sl.fair_value)?, dp)
        }
    };
    let rou = math::sum([base_rou, others, c.restoration, prepaid_deposit])?;
    if rou < Decimal::ZERO {
        return Err(invalid(format!("lease {}: right-of-use asset would be negative", c.id)));
    }
    d.lines.push(line(cfg, &acct(cfg, c, LRole::Rou)?, &cur, rou, c.start, &c.id, "Right-of-use asset")?);
    d.lines.push(line(cfg, &acct(cfg, c, LRole::Liability)?, &cur, -pv, c.start, &c.id, "Lease liability")?);
    if !at_start.is_zero() {
        d.lines.push(partner_line(cfg, c, -at_start, c.start, "Lease payment due at commencement")?);
        let pi = d.lines.len() - 1;
        payment_tax::apply(cfg, st, c, c.start, &mut d, pi)?;
    }
    if !others.is_zero() {
        let off = c.offset_account.as_deref().ok_or_else(|| invalid("prepaid amounts, direct costs or incentives need an offset account".into()))?;
        account(cfg, off)?;
        d.lines.push(line(cfg, off, &cur, -others, c.start, &c.id, "Prepaid / direct costs / incentives")?);
    }
    if !c.restoration.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Provision)?, &cur, -c.restoration, c.start, &c.id, "Restoration provision")?);
    }
    if let Some((fv, _, amount)) = deposit {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Deposit)?, &cur, fv, c.start, &c.id, "Security deposit at fair value")?);
        d.lines.push(partner_line(cfg, c, -amount, c.start, "Security deposit paid")?);
    }
    if let Some(sl) = &c.sale_leaseback {
        d.lines.push(partner_line(cfg, c, sl.sale_price, c.start, "Sale price (sale and leaseback)")?);
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Underlying)?, &cur, -sl.carrying, c.start, &c.id, "Asset sold (sale and leaseback)")?);
        let gain = math::sub(math::sub(math::add(sl.sale_price, base_rou)?, lease_pv)?, sl.carrying)?;
        if !gain.is_zero() {
            d.lines.push(line(cfg, &acct(cfg, c, LRole::GainLoss)?, &cur, -gain, c.start, &c.id, "Gain or loss on the rights transferred")?);
        }
    }
    let dep_end = match c.useful_life_months {
        Some(m) => c.start.add_months(m, Some(c.start.d)),
        None => end,
    };
    let seg = Segment { start: c.start, rate: c.rate, liability: pv, rou, dep_end, flows, straight_line: None };
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    let _ = text;
    Ok(d)
}

fn pay(cfg: &Config, st: &State, x: &LeaseDate) -> R<Draft> {
    let i = item(st, &x.id)?;
    let c = &i.contract;
    let (due, amount) = i.next_payment().ok_or_else(|| invalid(format!("lease {} has no payment left", x.id)))?;
    if x.date < due {
        return Err(invalid(format!("lease {}: next payment is due on {due}", x.id)));
    }
    let cur = c.currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Lease {} payment due {due}", x.id));
    run_lines(cfg, st, i, x.date, &mut d)?;
    let text = format!("Lease payment {due}");
    let s = sign(c);
    let bs = match (c.role, i.segment.straight_line.is_some()) {
        (_, true) => LRole::Accrued,
        (LeaseRole::Lessee, false) => LRole::Liability,
        (_, false) => LRole::Receivable,
    };
    // Lessee: Dr liability (or accrual) / Cr lessor. Lessor: Dr customer / Cr receivable.
    let bs_acct = acct(cfg, c, bs)?;
    let mut l = line(cfg, &bs_acct, &cur, -s * amount, x.date, &c.id, &text)?;
    if foreign(cfg, c) {
        // A foreign-currency liability is relieved at its book rate; the difference to the
        // day's rate of the lessor's item is a realised exchange difference.
        let (bd, bl, bg) = balance3(st, &d.lines, &bs_acct, &c.id);
        if !bd.is_zero() {
            l.local = round_to(div(mul(bl, l.doc)?, bd)?, decimals(cfg, &cfg.local_currency)?);
            l.group = round_to(div(mul(bg, l.doc)?, bd)?, decimals(cfg, &cfg.group_currency)?);
        }
    }
    d.lines.push(l);
    d.lines.push(partner_line(cfg, c, s * amount, x.date, &text)?);
    let pi = d.lines.len() - 1;
    payment_tax::apply(cfg, st, c, x.date, &mut d, pi)?;
    settle_local(cfg, c, x.date, &mut d)?;
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Paid { index: i.paid, amount } });
    Ok(d)
}

/// Liability (receivable) on the ledger, positive.
fn ledger_liability(cfg: &Config, st: &State, d: &Draft, c: &LeaseContract) -> R<Decimal> {
    let role = if c.role == LeaseRole::Lessee { LRole::Liability } else { LRole::Receivable };
    let mut b = balance_with(st, &d.lines, &acct(cfg, c, role)?, &c.id);
    if let Ok(cur) = acct(cfg, c, LRole::CurrentLiability) {
        if c.role == LeaseRole::Lessee && cur != acct(cfg, c, role)? {
            b += balance_with(st, &d.lines, &cur, &c.id);
        }
    }
    Ok(b * sign(c))
}

/// Term, frequency, escalation step, number of payments within `math::MAX_PERIODS`; rate
/// within `math::MAX_RATE_PCT`.
fn limits(months: u32, frequency: u32, escalation: u32, payments: usize, rate: Decimal) -> R<()> {
    let max = math::MAX_PERIODS;
    if months > max || frequency > max || escalation > max || payments > max as usize {
        return Err(invalid(format!("lease term, frequency, escalation step or number of payments above the limit of {max}")));
    }
    if rate < Decimal::ZERO || rate > math::MAX_RATE_PCT {
        return Err(invalid(format!("lease rate must be between 0 and {} % a year", math::MAX_RATE_PCT)));
    }
    Ok(())
}

fn check_flows(c: &LeaseContract, date: Date, flows: &[(Date, Decimal)]) -> R<()> {
    if flows.iter().any(|(_, a)| a.abs() > crate::engine::MAX_AMOUNT) {
        return Err(invalid(format!("lease {}: amount too large", c.id)));
    }
    limits(0, 0, 0, flows.len(), Decimal::ZERO)?;
    if flows.iter().any(|(d, a)| *d <= date || *a < Decimal::ZERO) || flows.windows(2).any(|w| matches!(w, [a, b] if a.0 > b.0)) {
        return Err(invalid(format!("lease {}: remaining payments must be after {date}, in order and not negative", c.id)));
    }
    Ok(())
}

/// Common start of a remeasuring event: lessee with an asset, all due payments made, run to date.
fn begin<'a>(cfg: &Config, st: &'a State, id: &str, date: Date, what: &str) -> R<(&'a LeaseItem, Draft)> {
    let i = item(st, id)?;
    let c = &i.contract;
    if c.role != LeaseRole::Lessee || i.segment.straight_line.is_some() {
        return Err(invalid(format!("lease {id}: {what} applies to a lessee's right-of-use lease")));
    }
    if i.next_payment().is_some_and(|(due, _)| due <= date) {
        return Err(invalid(format!("lease {id}: a payment due on or before {date} is not posted yet")));
    }
    let mut d = base(cfg, date, &c.currency, format!("Lease {id} {what}"));
    run_lines(cfg, st, i, date, &mut d)?;
    Ok((i, d))
}

fn rou_carrying(cfg: &Config, st: &State, d: &Draft, c: &LeaseContract) -> R<(Decimal, Decimal)> {
    let cost = balance_with(st, &d.lines, &acct(cfg, c, LRole::Rou)?, &c.id);
    let mut acc = balance_with(st, &d.lines, &acct(cfg, c, LRole::AccumulatedDepreciation)?, &c.id);
    let imp = acct(cfg, c, LRole::Impairment)?;
    if imp != acct(cfg, c, LRole::AccumulatedDepreciation)? {
        acc += balance_with(st, &d.lines, &imp, &c.id);
    }
    Ok((cost, acc))
}

/// Remeasure the liability to the new payments at `rate`; the difference adjusts the asset
/// (beyond its carrying amount: P&L). Returns the new segment.
#[allow(clippy::too_many_arguments)]
fn remeasure_into(
    cfg: &Config,
    st: &State,
    c: &LeaseContract,
    date: Date,
    flows: Vec<(Date, Decimal)>,
    rate: Decimal,
    dep_end: Date,
    d: &mut Draft,
) -> R<Segment> {
    let dp = decimals(cfg, &c.currency)?;
    let book = ledger_liability(cfg, st, d, c)?;
    let pv = round_to(math::present_value(c.start, date, 1, monthly(rate)?, &flows)?, dp);
    let delta = pv - book;
    let (cost, acc) = rou_carrying(cfg, st, d, c)?;
    let carrying = cost + acc;
    let cur = c.currency.clone();
    let mut to_asset = delta;
    if delta < Decimal::ZERO && -delta > carrying {
        to_asset = -carrying;
        let rest = delta - to_asset;
        d.lines.push(line(cfg, &acct(cfg, c, LRole::GainLoss)?, &cur, rest, date, &c.id, "Remeasurement beyond the right-of-use asset")?);
    }
    if !to_asset.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Rou)?, &cur, to_asset, date, &c.id, "Remeasurement of the lease liability")?);
    }
    if !delta.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Liability)?, &cur, -delta, date, &c.id, "Remeasurement of the lease liability")?);
    }
    Ok(Segment { start: date, rate, liability: pv, rou: carrying + to_asset, dep_end, flows, straight_line: None })
}

fn dep_end_for(c: &LeaseContract, end: Date) -> Date {
    match c.useful_life_months {
        Some(m) => c.start.add_months(m, Some(c.start.d)),
        None => end,
    }
}

fn remeasure(cfg: &Config, st: &State, x: &Remeasure) -> R<Draft> {
    let (i, mut d) = begin(cfg, st, &x.id, x.date, "remeasurement")?;
    let c = &i.contract;
    check_flows(c, x.date, &x.payments)?;
    let rate = match (x.kind, x.rate) {
        (RemeasureKind::Index, None) => i.segment.rate,
        (RemeasureKind::Index, Some(_)) => return Err(invalid("an index change keeps the discount rate".into())),
        (_, Some(r)) if r >= Decimal::ZERO => r,
        _ => return Err(invalid("a term reassessment or modification needs the revised rate".into())),
    };
    limits(0, 0, 0, 0, rate)?;
    let end = x.end.unwrap_or(c.end());
    let dep_end = if x.end.is_some() { dep_end_for(c, end).max(end.min(dep_end_for(c, end))) } else { i.segment.dep_end };
    let seg = remeasure_into(cfg, st, c, x.date, x.payments.clone(), rate, dep_end, &mut d)?;
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    Ok(d)
}

fn reduce(cfg: &Config, st: &State, x: &Reduce) -> R<Draft> {
    let (i, mut d) = begin(cfg, st, &x.id, x.date, "scope decrease")?;
    let c = &i.contract;
    if x.fraction <= Decimal::ZERO || x.fraction >= Decimal::ONE || x.rate < Decimal::ZERO {
        return Err(invalid("fraction must be between 0 and 1 and the rate not negative".into()));
    }
    limits(0, 0, 0, 0, x.rate)?;
    check_flows(c, x.date, &x.payments)?;
    let dp = decimals(cfg, &c.currency)?;
    let cur = c.currency.clone();
    let book = ledger_liability(cfg, st, &d, c)?;
    let (cost, acc) = rou_carrying(cfg, st, &d, c)?;
    let (fl, fc, fa) = (round_to(mul(book, x.fraction)?, dp), round_to(mul(cost, x.fraction)?, dp), round_to(mul(acc, x.fraction)?, dp));
    let text = "Part of the right of use given up";
    d.lines.push(line(cfg, &acct(cfg, c, LRole::Liability)?, &cur, fl, x.date, &c.id, text)?);
    let r = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &acct(cfg, c, LRole::Rou)?, &cur, -fc, x.date, &c.id, text)?)?;
    let a = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &acct(cfg, c, LRole::AccumulatedDepreciation)?, &cur, -fa, x.date, &c.id, text)?)?;
    d.lines.push(r);
    if !fa.is_zero() {
        d.lines.push(a);
    }
    let result = fc + fa - fl;
    if !result.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::GainLoss)?, &cur, result, x.date, &c.id, "Gain or loss on partial termination")?);
    }
    let seg = remeasure_into(cfg, st, c, x.date, x.payments.clone(), x.rate, i.segment.dep_end, &mut d)?;
    settle_local(cfg, c, x.date, &mut d)?;
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    Ok(d)
}

fn terminate(cfg: &Config, st: &State, x: &Terminate) -> R<Draft> {
    let (i, mut d) = begin(cfg, st, &x.id, x.date, "termination")?;
    let c = &i.contract;
    if x.penalty < Decimal::ZERO || x.penalty > crate::engine::MAX_AMOUNT {
        return Err(invalid("penalty must not be negative or too large".into()));
    }
    let cur = c.currency.clone();
    let book = ledger_liability(cfg, st, &d, c)?;
    let (cost, acc) = rou_carrying(cfg, st, &d, c)?;
    let text = "Lease terminated";
    // Every balance of the contract is cleared at its book value (foreign-currency leases:
    // the difference to today's rate is an exchange difference).
    let mut accounts = vec![acct(cfg, c, LRole::Liability)?];
    if let Ok(cl) = acct(cfg, c, LRole::CurrentLiability) {
        accounts.push(cl);
    }
    accounts.extend([acct(cfg, c, LRole::Rou)?, acct(cfg, c, LRole::AccumulatedDepreciation)?, acct(cfg, c, LRole::Impairment)?]);
    let mut seen = BTreeSet::new();
    for a in accounts {
        if seen.insert(a.clone()) {
            if let Some(l) = clear_line(cfg, st, &d.lines, &a, c, x.date, text)? {
                d.lines.push(l);
            }
        }
    }
    if !x.penalty.is_zero() {
        d.lines.push(partner_line(cfg, c, -x.penalty, x.date, "Termination payment")?);
    }
    let result = cost + acc + x.penalty - book;
    if !result.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::GainLoss)?, &cur, result, x.date, &c.id, "Gain or loss on termination")?);
    }
    if c.security_deposit.is_some() && !i.deposit_refunded {
        refund_lines(cfg, st, c, x.date, &mut d)?;
    }
    settle_local(cfg, c, x.date, &mut d)?;
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Terminated { date: x.date } });
    Ok(d)
}

fn impair(cfg: &Config, st: &State, x: &LeaseAmount) -> R<Draft> {
    let (i, mut d) = begin(cfg, st, &x.id, x.date, "impairment")?;
    let c = &i.contract;
    let (cost, acc) = rou_carrying(cfg, st, &d, c)?;
    if x.amount <= Decimal::ZERO || x.amount > cost + acc {
        return Err(invalid(format!("lease {}: impairment must be positive and at most the carrying amount {}", c.id, cost + acc)));
    }
    let cur = c.currency.clone();
    let t = "Impairment of the right-of-use asset";
    let a = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &acct(cfg, c, LRole::Depreciation)?, &cur, x.amount, x.date, &c.id, t)?)?;
    let b = at_rou_rate(cfg, st, &d.lines, c, line(cfg, &acct(cfg, c, LRole::Impairment)?, &cur, -x.amount, x.date, &c.id, t)?)?;
    d.lines.push(a);
    d.lines.push(b);
    let (pi, pd) = posted_after(i, &d);
    let _ = (pi, pd);
    let book = ledger_liability(cfg, st, &d, c)?;
    let flows: Vec<(Date, Decimal)> = i.segment.flows.iter().skip(i.paid).copied().collect();
    let seg = Segment {
        start: x.date,
        rate: i.segment.rate,
        liability: book,
        rou: cost + acc - x.amount,
        dep_end: i.segment.dep_end,
        flows,
        straight_line: None,
    };
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Impaired { amount: x.amount } });
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    Ok(d)
}

fn reclass(cfg: &Config, st: &State, x: &LeaseReclass) -> R<Draft> {
    let ids: Vec<String> = if x.ids.is_empty() {
        st.lease
            .items
            .iter()
            .filter(|(_, i)| {
                i.closed.is_none()
                    && i.contract.role == LeaseRole::Lessee
                    && i.segment.straight_line.is_none()
                    && i.contract.currency == cfg.local_currency
            })
            .map(|(id, _)| id.clone())
            .collect()
    } else {
        x.ids.clone()
    };
    // One document per currency: the leases of a split share their currency.
    let cur = match ids.first().and_then(|id| st.lease.items.get(id)) {
        Some(i) => i.contract.currency.clone(),
        None => cfg.local_currency.clone(),
    };
    if ids.iter().any(|id| st.lease.items.get(id).is_some_and(|i| i.contract.currency != cur)) {
        return Err(invalid("leases of one split must share a currency".into()));
    }
    let dp = decimals(cfg, &cur)?;
    let mut d = base(cfg, x.date, &cur, format!("Current lease liabilities at {}", x.date));
    let after = x.date.add_months(12, None);
    for id in &ids {
        let i = item(st, id)?;
        let c = &i.contract;
        if i.ran_to != x.date {
            return Err(invalid(format!("lease {id} must be run to {} first", x.date)));
        }
        let now = ledger_liability(cfg, st, &d, c)?;
        let later = round_to(pv_at(c, &i.segment, after)?, dp);
        let current = now - later;
        if current <= Decimal::ZERO {
            continue;
        }
        let text = format!("Lease {id} due within 12 months");
        d.lines.push(line(cfg, &acct(cfg, c, LRole::Liability)?, &cur, current, x.date, &c.id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, c, LRole::CurrentLiability)?, &cur, -current, x.date, &c.id, &text)?);
    }
    if d.lines.is_empty() {
        return Err(invalid("no lease liability falls due within twelve months".into()));
    }
    d.reverse_on = Some(x.date.add_days(1));
    Ok(d)
}

/// Classification of a sublease by reference to the head lease's right-of-use asset (LSE-039,
/// Ind AS 116.B58): operating when the head lease is short-term or low-value exempt (or not a
/// right-of-use lease); else finance when the sublease runs for the major part (at least
/// 75 %, a policy threshold: Ind AS 116 sets no number) of the head lease's remaining
/// right-of-use term, operating otherwise.
pub fn sublease_classification(st: &State, head: &str, start: Date, months: u32) -> R<LeaseRole> {
    let h = item(st, head)?;
    if h.contract.role != LeaseRole::Lessee {
        return Err(invalid(format!("{head} is not a lease we hold as lessee")));
    }
    if h.contract.exemption.is_some() || h.segment.straight_line.is_some() {
        return Ok(LeaseRole::LessorOperating);
    }
    let remaining = start.days_until(h.segment.dep_end);
    if remaining <= 0 || start < h.contract.start {
        return Err(invalid(format!("the right-of-use term of {head} does not cover {start}")));
    }
    let sub = start.days_until(start.add_months(months, Some(start.d)));
    if sub.saturating_mul(4) >= remaining.saturating_mul(3) {
        Ok(LeaseRole::LessorFinance)
    } else {
        Ok(LeaseRole::LessorOperating)
    }
}

/// Finance sublease: the head lease is run to the sublease's start, its right-of-use asset is
/// derecognised and it continues with the liability only. Returns the carrying amount.
fn derecognise_head(cfg: &Config, st: &State, head: &str, sub: &LeaseContract, d: &mut Draft) -> R<Decimal> {
    let h = item(st, head)?;
    let hc = &h.contract;
    let date = sub.start;
    if h.next_payment().is_some_and(|(due, _)| due <= date) {
        return Err(invalid(format!("lease {head}: a payment due on or before {date} is not posted yet")));
    }
    run_lines(cfg, st, h, date, d)?;
    let (cost, acc) = rou_carrying(cfg, st, d, hc)?;
    let text = "Part of the right of use given up";
    let mut seen = BTreeSet::new();
    for a in [acct(cfg, hc, LRole::Rou)?, acct(cfg, hc, LRole::AccumulatedDepreciation)?, acct(cfg, hc, LRole::Impairment)?] {
        if seen.insert(a.clone()) {
            if let Some(l) = clear_line(cfg, st, &d.lines, &a, hc, date, text)? {
                d.lines.push(l);
            }
        }
    }
    let flows: Vec<(Date, Decimal)> = h.segment.flows.iter().skip(h.paid).copied().collect();
    let seg = Segment {
        start: date,
        rate: h.segment.rate,
        liability: ledger_liability(cfg, st, d, hc)?,
        rou: Decimal::ZERO,
        dep_end: date,
        flows,
        straight_line: None,
    };
    d.lease.push(LeaseRecord { id: hc.id.clone(), event: LeaseEvent::Segment(Box::new(seg)) });
    Ok(cost + acc)
}

/// Security deposit due back from the lessor: the lessor's account is debited with the amount,
/// the deposit leaves at its book value, the unwinding not yet posted is interest income.
fn refund_lines(cfg: &Config, st: &State, c: &LeaseContract, date: Date, d: &mut Draft) -> R<()> {
    let Some((_, _, amount)) = deposit_terms(c, decimals(cfg, &c.currency)?)? else {
        return Err(invalid(format!("lease {} has no security deposit", c.id)));
    };
    let dep = acct(cfg, c, LRole::Deposit)?;
    let book = balance3(st, &d.lines, &dep, &c.id).0;
    d.lines.push(partner_line(cfg, c, amount, date, "Security deposit refundable")?);
    if let Some(l) = clear_line(cfg, st, &d.lines, &dep, c, date, "Security deposit refunded")? {
        d.lines.push(l);
    }
    let rest = amount - book;
    if !rest.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, c, LRole::DepositIncome)?, &c.currency, -rest, date, &c.id, "Security deposit unwinding")?);
    }
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::DepositRefunded { date } });
    Ok(())
}

fn refund(cfg: &Config, st: &State, x: &LeaseDate) -> R<Draft> {
    let i = item(st, &x.id)?;
    let c = &i.contract;
    if c.security_deposit.is_none() || i.deposit_refunded {
        return Err(invalid(format!("lease {} has no security deposit to refund", x.id)));
    }
    let mut d = base(cfg, x.date, &c.currency, format!("Lease {} security deposit refund", x.id));
    run_lines(cfg, st, i, x.date, &mut d)?;
    refund_lines(cfg, st, c, x.date, &mut d)?;
    settle_local(cfg, c, x.date, &mut d)?;
    Ok(d)
}

/// Foreign-currency lease at a key date (LSE-021): the monetary balances (liability, current
/// liability, security deposit) at the closing rate; the right-of-use asset stays at the
/// commencement rate. Not reversed.
fn revalue(cfg: &Config, st: &State, x: &LeaseDate) -> R<Draft> {
    let i = item(st, &x.id)?;
    let c = &i.contract;
    if !foreign(cfg, c) {
        return Err(invalid(format!("lease {} is in company currency", x.id)));
    }
    if i.events.iter().any(|(_, e)| matches!(e, LeaseEvent::Revalued { date } if *date >= x.date)) {
        return Err(invalid(format!("lease {} is valued on or after {} already", x.id, x.date)));
    }
    let mut accounts = vec![acct(cfg, c, LRole::Liability)?];
    if let Ok(cl) = acct(cfg, c, LRole::CurrentLiability) {
        accounts.push(cl);
    }
    if c.security_deposit.is_some() {
        accounts.push(acct(cfg, c, LRole::Deposit)?);
    }
    accounts.sort();
    accounts.dedup();
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut d = base(cfg, x.date, &c.currency, format!("Lease {} at the closing rate of {}", x.id, x.date));
    for a in &accounts {
        let (bd, bl, bg) = balance3(st, &d.lines, a, &c.id);
        let tl = round_to(translate(cfg, bd, &c.currency, &cfg.local_currency, x.date)?, dl);
        let tg = round_to(to_group(cfg, &cfg.rate_type, bd, tl, &c.currency, x.date)?, dg);
        if tl == bl && tg == bg {
            continue;
        }
        let mut l = line(cfg, a, &c.currency, Decimal::ZERO, x.date, &c.id, "Valuation at the closing rate")?;
        (l.local, l.group) = (tl - bl, tg - bg);
        d.lines.push(l);
    }
    settle_local(cfg, c, x.date, &mut d)?;
    if d.lines.is_empty() {
        d.event = true;
    }
    d.lease.push(LeaseRecord { id: c.id.clone(), event: LeaseEvent::Revalued { date: x.date } });
    Ok(d)
}

/// Run requests for every open contract not yet run to `date` (LSE-020).
pub fn due_runs(st: &State, date: Date) -> Vec<Request> {
    st.lease
        .items
        .iter()
        .filter(|(_, i)| i.closed.is_none() && i.ran_to < date && i.contract.start <= date)
        .map(|(id, _)| Request::Lease(Box::new(LeaseRequest::Run(LeaseDate { id: id.clone(), date }))))
        .collect()
}

/// Liability and right-of-use schedule of a contract's current segment by month end: (date,
/// liability, cumulative interest, cumulative depreciation) (LSE-018).
pub fn schedule(cfg: &Config, st: &State, id: &str) -> R<Vec<(Date, Decimal, Decimal, Decimal)>> {
    let i = st.lease.items.get(id).ok_or_else(|| invalid(format!("unknown lease {id}")))?;
    let c = &i.contract;
    let s = &i.segment;
    let dp = decimals(cfg, &c.currency)?;
    let last = s.flows.last().map_or(s.dep_end, |f| f.0).max(s.dep_end);
    let mut out = Vec::new();
    let mut k = 1;
    loop {
        let date = math::point(s.start, k, 1);
        let date = if date > last { last } else { date };
        let (interest, dep) = cumulative(c, s, date, dp)?;
        let paid = math::sum(s.flows.iter().filter(|f| f.0 <= date).map(|f| f.1))?;
        out.push((date, s.liability + interest - paid, interest, dep));
        if date >= last {
            break;
        }
        k += 1;
    }
    Ok(out)
}

/// Lessee disclosures (LSE-033, LSE-034).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disclosure {
    /// Undiscounted payments after the key date: within 1 year, 1-5 years, over 5 years.
    pub maturity: [Decimal; 3],
    pub rou_additions: Decimal,
    pub rou_remeasurement: Decimal,
    pub rou_derecognised: Decimal,
    pub depreciation: Decimal,
    pub impairment: Decimal,
    pub interest: Decimal,
    pub short_term_expense: Decimal,
    pub low_value_expense: Decimal,
    pub variable_expense: Decimal,
    /// Payments that fell due in the period (lessee, all leases).
    pub cash_outflow: Decimal,
    pub liability_closing: Decimal,
    pub rou_closing: Decimal,
}

pub fn disclosure(cfg: &Config, st: &State, from: Date, to: Date) -> R<Disclosure> {
    let mut x = Disclosure::default();
    let y1 = to.add_months(12, None);
    let y5 = to.add_months(60, None);
    for (id, i) in &st.lease.items {
        let c = &i.contract;
        if c.role != LeaseRole::Lessee {
            continue;
        }
        if i.closed.is_none() {
            for (d, a) in i.segment.flows.iter().skip(i.paid) {
                let k = if *d <= y1 {
                    0
                } else if *d <= y5 {
                    1
                } else {
                    2
                };
                if let Some(m) = x.maturity.get_mut(k) {
                    *m += *a;
                }
            }
        }
        let a = |role: LRole| acct(cfg, c, role).ok();
        let (rou, accd, dep, int, liab) =
            (a(LRole::Rou), a(LRole::AccumulatedDepreciation), a(LRole::Depreciation), a(LRole::Interest), a(LRole::Liability));
        let (st_e, lv_e, var_e, imp) = (a(LRole::ShortTermExpense), a(LRole::LowValueExpense), a(LRole::VariableExpense), a(LRole::Impairment));
        for (doc, e) in &i.events {
            let Some(d) = st.documents.get(doc) else { continue };
            if d.date > to {
                continue;
            }
            let sum = |acc: &Option<String>| -> Decimal {
                d.lines.iter().filter(|l| Some(&l.account) == acc.as_ref() && l.assignment.as_deref() == Some(id.as_str())).map(|l| l.local).sum()
            };
            if d.date >= from {
                match e {
                    LeaseEvent::Commenced(_) => {
                        x.rou_additions += sum(&rou);
                        // A payment due at commencement is part of the cash outflow too.
                        x.cash_outflow -= d
                            .lines
                            .iter()
                            .filter(|l| {
                                l.account == c.partner_account
                                    && l.assignment.as_deref() == Some(id.as_str())
                                    && l.text.as_deref() == Some("Lease payment due at commencement")
                            })
                            .map(|l| l.local)
                            .sum::<Decimal>();
                    }
                    LeaseEvent::Segment(_) if d.date > c.start => {
                        if d.lease.iter().any(|r| matches!(r.event, LeaseEvent::Terminated { .. })) {
                            continue;
                        }
                    }
                    LeaseEvent::Ran { .. } => {
                        x.depreciation += sum(&dep);
                        x.interest += sum(&int);
                        x.short_term_expense += sum(&st_e);
                        x.low_value_expense += sum(&lv_e);
                    }
                    LeaseEvent::Paid { amount, .. } => x.cash_outflow += *amount,
                    LeaseEvent::Variable { amount } => {
                        x.variable_expense += *amount;
                        x.cash_outflow += *amount;
                    }
                    LeaseEvent::Impaired { amount } => x.impairment += *amount,
                    LeaseEvent::Terminated { .. } => x.rou_derecognised -= sum(&rou),
                    _ => {}
                }
                // Remeasurements and partial derecognition: right-of-use changes in documents
                // that start a later segment without commencement or termination.
                let later_segment = d.lease.iter().any(|r| r.id == *id && matches!(&r.event, LeaseEvent::Segment(s) if s.start > c.start));
                let first = d.lease.iter().find(|r| r.id == *id).is_some_and(|r| r.event == *e);
                if later_segment && first && !d.lease.iter().any(|r| matches!(r.event, LeaseEvent::Impaired { .. })) {
                    let changed: Decimal = sum(&rou);
                    let derecognised: Decimal = d
                        .lines
                        .iter()
                        .filter(|l| {
                            Some(&l.account) == rou.as_ref()
                                && l.assignment.as_deref() == Some(id.as_str())
                                && l.text.as_deref() == Some("Part of the right of use given up")
                        })
                        .map(|l| l.local)
                        .sum();
                    x.rou_derecognised -= derecognised;
                    x.rou_remeasurement += changed - derecognised;
                }
            }
            let _ = (&accd, &imp, &var_e);
        }
        let bal = |acc: &Option<String>| acc.as_ref().and_then(|a| st.lease.balances.get(&(a.clone(), id.clone()))).map_or(Decimal::ZERO, |b| b.1);
        x.liability_closing -=
            bal(&liab) + a(LRole::CurrentLiability).filter(|cl| Some(cl) != liab.as_ref()).map_or(Decimal::ZERO, |cl| bal(&Some(cl)));
        x.rou_closing += bal(&rou) + bal(&accd) + if imp != accd { bal(&imp) } else { Decimal::ZERO };
    }
    Ok(x)
}
