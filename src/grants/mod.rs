//! Grants management (the grants spec): sponsored awards received and grants given.
//!
//! **Grants received** (IAS 20, income approach) follow an award from its terms to close-out:
//!
//! * an award (`GrantsRequest::Award`) names the sponsor (a customer partner), the funded amount
//!   (the ceiling), the period of performance, the sponsor's share of allowable costs (cost
//!   sharing), a budget by cost category with its control (block, warn or off), categories the
//!   sponsor does not allow, an indirect-cost (overhead) rate schedule and the default cost
//!   objects of its costs. Amendments change the amount, the end date, budget lines and the
//!   indirect-cost terms (final rates);
//! * costs are charged to the award (`Charge`): each line posts to its expense account with the
//!   award id as assignment (the grant dimension) and the award's or the line's cost objects
//!   (cost centre, order, project element: an order or project element also runs the existing order and
//!   project availability control). The offset is the source of the cost (payable, bank, or the
//!   same expense account without the award: a cost transfer). Unallowable costs (a category
//!   the award excludes, or a line marked unallowable) stay on the award but are never billed,
//!   burdened or funded; a later audit finding moves allowable cost to unallowable (`Disallow`);
//! * the indirect-cost run (`Burden`) applies the award's rate in force at each cost's date to
//!   the allowable direct costs of the base categories, and posts the difference to what was
//!   burdened before: a changed (final) rate is trued up by the next run;
//! * income recognition (`Recognize`) matches income to the costs it compensates: cumulative
//!   income = the sponsor's share of allowable direct and indirect costs, at most the funded
//!   amount less what went to assets; the difference to the income recognised so far posts.
//!   Income uses up advance funding first (deferred income), the rest is unbilled receivable;
//! * billing and drawdown (`Bill`) invoice the sponsor: the receivable clears the unbilled
//!   income first; any amount beyond it is advance funding held as deferred income;
//! * asset-related grants (`Capitalise`) move received funding to an asset through the asset
//!   module's grant transaction: per depreciation area deducted from the carrying amount or
//!   held as deferred income released with depreciation (the area's grant method);
//! * repayment when a condition fails (`Repay`, IAS 20.32) is set against the unamortised
//!   deferred income first; the rest is an expense. Terminating the award writes off income
//!   recognised but not billed;
//! * close-out (`Close`) needs neither unbilled income nor unspent advances.
//!
//! **Grants given**: an unconditional grant is an expense and a payable to the grantee when
//! committed; a conditional grant is a commitment, expensed as its conditions are met
//! (`Release`); closing it ends the unused commitment.
//!
//! The register is re-derived from `Document.grants`; the audit checks each award's unbilled
//! receivable and deferred income on the ledger (by assignment) against it.
//!
//! Budget control: the award budget check counts the cumulative charged allowable cost,
//! indirect cost and capitalised amounts per category against the budget; with encumbrance
//! accounting it also counts the award's open commitments (encumbrances of the award's fund,
//! open purchase orders and requisitions on its order or project element) and runs on the whole
//! document (`commit`, GM-023); with purchasing it also counts the cost received on the
//! award's orders and project elements but not yet charged to it (GM-026).

pub mod commit;

use crate::engine::{account, decimals, engine_message, round_to, Draft, MAX_AMOUNT};
use crate::model::*;
use crate::payroll::{assign, distribute, line, CostShare};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

fn default_indirect_category() -> String {
    "INDIRECT".to_string()
}

fn invalid(s: impl Into<String>) -> Rejection {
    Rejection::GrantsInvalid(s.into())
}

// ---------------------------------------------------------------- configuration

/// Account roles of a grants profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum GRole {
    /// Receivable from the sponsor (customer reconciliation account).
    Receivable,
    /// Unbilled grant income receivable (asset).
    Unbilled,
    /// Advance funding received or billed ahead of the costs: deferred income (liability).
    Deferred,
    /// Grant income (profit or loss).
    Income,
    /// Indirect costs charged to awards (debit, on the award's cost objects).
    IndirectExpense,
    /// Indirect costs recovered (credit, on the pool cost centre).
    IndirectRecovery,
    /// Unallowable costs (optional: without it unallowable costs stay on their own accounts).
    Unallowable,
    /// Repayment beyond the deferred income (profit or loss).
    RepaymentLoss,
    /// Grants given: expense.
    GivenExpense,
    /// Grants given: payable to the grantee (vendor reconciliation account).
    GivenPayable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub accounts: BTreeMap<GRole, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantsConfig {
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    pub profiles: BTreeMap<String, Profile>,
}

// ---------------------------------------------------------------- requests

/// What an award budget overrun does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetControl {
    /// Refuse the charge (absolute control).
    #[default]
    Block,
    /// Post with a warning.
    Warn,
    /// No check.
    Off,
}

/// An indirect-cost rate in force from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateStep {
    pub from: Date,
    /// Percent of the base.
    pub percent: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Indirect {
    /// Rate schedule (provisional, then final rates); costs dated before the first step carry
    /// no indirect cost.
    pub rates: Vec<RateStep>,
    /// Direct-cost categories in the base; empty: all allowable direct costs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub base: Vec<String>,
    /// Budget category of indirect costs.
    #[serde(default = "default_indirect_category")]
    pub category: String,
    /// Cost centre (overhead pool) credited with the recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool: Option<String>,
}

/// A grant received: the award and its terms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Award {
    pub id: String,
    pub profile: String,
    /// Sponsor (customer partner).
    pub sponsor: String,
    pub currency: String,
    /// Award date (the register entry's date).
    pub date: Date,
    /// Funded amount: the most the sponsor pays.
    pub amount: Decimal,
    /// Period of performance: costs are charged only within it.
    pub start: Date,
    pub end: Date,
    /// Percent of allowable costs the sponsor funds (cost sharing); none: 100.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sponsor_share: Option<Decimal>,
    /// Budget per cost category; empty: no budget check.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub budget: BTreeMap<String, Decimal>,
    #[serde(default)]
    pub control: BudgetControl,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indirect: Option<Indirect>,
    /// Cost categories the sponsor does not allow.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unallowable: Vec<String>,
    /// Default cost objects of the award's costs and income.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
    /// Budget category of open commitments per account (encumbrance accounting); an account
    /// not listed is a category of its own.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub commitment_categories: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amendment {
    pub award: String,
    pub date: Date,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<Date>,
    /// Budget lines set (added or replaced).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub budget: BTreeMap<String, Decimal>,
    /// New indirect-cost terms (e.g. the final rates replacing the provisional ones); the next
    /// indirect-cost run trues up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub indirect: Option<Indirect>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeLine {
    /// Cost category (budget line), e.g. STAFF, MATERIALS, TRAVEL.
    pub category: String,
    /// Expense account.
    pub account: String,
    /// Amount (negative: a credit or transfer out).
    pub amount: Decimal,
    /// Marked unallowable by the user (the award's unallowable categories always are).
    #[serde(default)]
    pub unallowable: bool,
    /// Cost objects of the line (default: the award's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Charge {
    pub award: String,
    pub date: Date,
    pub lines: Vec<ChargeLine>,
    /// Source of the cost: payable, bank or clearing account, or the expense account itself
    /// (a cost transfer onto the award).
    pub offset: String,
    /// Partner of the offset when it is a vendor or customer account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
    /// Cost objects of the offset (a cost transfer credits the cost centre it leaves).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offset_cost: Vec<CostShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AwardDate {
    pub award: String,
    pub date: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bill {
    pub award: String,
    pub date: Date,
    /// Amount invoiced; none: the unbilled income. Beyond the unbilled income: advance funding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disallow {
    pub award: String,
    pub date: Date,
    pub category: String,
    /// Expense account the cost sits on.
    pub account: String,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repay {
    pub award: String,
    pub date: Date,
    /// Amount the sponsor reclaims (credited to the sponsor's account).
    pub amount: Decimal,
    /// The condition failed for good: the award ends and unbilled income is written off.
    #[serde(default)]
    pub terminate: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capitalise {
    pub award: String,
    pub asset: String,
    pub date: Date,
    /// Funding applied to the asset (company currency).
    pub amount: Decimal,
    /// Budget category the asset uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// A grant given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GivenAward {
    pub id: String,
    pub profile: String,
    /// Grantee (vendor partner).
    pub grantee: String,
    pub currency: String,
    pub date: Date,
    pub amount: Decimal,
    /// Conditional: a commitment until the conditions are met; else expensed when committed.
    #[serde(default)]
    pub conditional: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub award: String,
    pub date: Date,
    pub amount: Decimal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantsRequest {
    Award(Box<Award>),
    Amend(Box<Amendment>),
    Charge(Box<Charge>),
    /// Indirect-cost run of an award at a date.
    Burden(AwardDate),
    /// Income recognition of an award at a date.
    Recognize(AwardDate),
    Bill(Bill),
    Disallow(Disallow),
    Repay(Repay),
    Capitalise(Capitalise),
    /// Close-out of a received or given award.
    Close(AwardDate),
    Give(Box<GivenAward>),
    Release(Release),
}

impl GrantsRequest {
    pub fn transaction(&self) -> &'static str {
        "Grants"
    }
}

// ---------------------------------------------------------------- records and state

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRecord {
    pub award: String,
    pub event: GrantEvent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostEntry {
    pub category: String,
    pub amount: Decimal,
    pub allowable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrantEvent {
    Awarded(Box<Award>),
    Amended {
        amount: Option<Decimal>,
        end: Option<Date>,
        budget: BTreeMap<String, Decimal>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        indirect: Option<Indirect>,
    },
    Charged {
        date: Date,
        costs: Vec<CostEntry>,
    },
    Burdened {
        amount: Decimal,
    },
    /// Income recognised (negative: reduced).
    Recognized {
        amount: Decimal,
    },
    Billed {
        amount: Decimal,
    },
    Disallowed {
        date: Date,
        category: String,
        amount: Decimal,
    },
    Repaid {
        amount: Decimal,
        from_deferred: Decimal,
        written_off: Decimal,
        terminated: bool,
    },
    Capitalised {
        asset: String,
        amount: Decimal,
        category: Option<String>,
    },
    Closed,
    Given(Box<GivenAward>),
    Released {
        amount: Decimal,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AwardStatus {
    #[default]
    Active,
    Terminated,
    Closed,
}

/// Allowable and unallowable direct cost of a category.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostTotals {
    pub allowable: Decimal,
    pub unallowable: Decimal,
}

/// A received award in the register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwardItem {
    pub award: Award,
    pub status: AwardStatus,
    pub costs: BTreeMap<String, CostTotals>,
    /// Allowable direct cost by date and category (the base of the indirect-cost run).
    pub base: Vec<(Date, String, Decimal)>,
    /// Budget used per category (allowable direct, indirect, capitalised).
    pub used: BTreeMap<String, Decimal>,
    pub indirect: Decimal,
    pub recognized: Decimal,
    pub billed: Decimal,
    pub repaid: Decimal,
    /// Part of the repayments set against deferred income.
    pub repaid_deferred: Decimal,
    pub capitalised: Decimal,
}

impl AwardItem {
    fn new(award: Award) -> Self {
        AwardItem {
            award,
            status: AwardStatus::Active,
            costs: BTreeMap::new(),
            base: Vec::new(),
            used: BTreeMap::new(),
            indirect: Decimal::ZERO,
            recognized: Decimal::ZERO,
            billed: Decimal::ZERO,
            repaid: Decimal::ZERO,
            repaid_deferred: Decimal::ZERO,
            capitalised: Decimal::ZERO,
        }
    }
    /// Income recognised less billed, plus the repayments and asset transfers that used up
    /// deferred income: positive = unbilled receivable, negative = deferred income.
    pub fn position(&self) -> Decimal {
        self.recognized - self.billed + self.repaid_deferred + self.capitalised
    }
    pub fn unbilled(&self) -> Decimal {
        self.position().max(Decimal::ZERO)
    }
    /// Advance funding not yet used (deferred income, positive).
    pub fn deferred(&self) -> Decimal {
        (-self.position()).max(Decimal::ZERO)
    }
    pub fn allowable(&self) -> Decimal {
        self.costs.values().map(|c| c.allowable).sum()
    }
    pub fn unallowable(&self) -> Decimal {
        self.costs.values().map(|c| c.unallowable).sum()
    }
}

/// A grant given in the register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GivenItem {
    pub award: GivenAward,
    /// Expensed so far (unconditional: all of it at commitment).
    pub expensed: Decimal,
    pub closed: bool,
}

impl GivenItem {
    /// Commitment not yet expensed.
    pub fn open(&self) -> Decimal {
        if self.closed {
            Decimal::ZERO
        } else {
            self.award.amount - self.expensed
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantsState {
    /// Events per award: (document, event).
    pub events: BTreeMap<String, Vec<(String, GrantEvent)>>,
    pub awards: BTreeMap<String, AwardItem>,
    pub given: BTreeMap<String, GivenItem>,
}

fn add(m: &mut BTreeMap<String, Decimal>, k: &str, v: Decimal) {
    *m.entry(k.to_string()).or_default() += v;
}

enum Folded {
    None,
    Received(Box<AwardItem>),
    Given(Box<GivenItem>),
}

fn fold(events: &[(String, GrantEvent)]) -> Folded {
    let mut it = Folded::None;
    for (_, e) in events {
        match e {
            GrantEvent::Awarded(a) => it = Folded::Received(Box::new(AwardItem::new((**a).clone()))),
            GrantEvent::Given(g) => it = Folded::Given(Box::new(GivenItem { award: (**g).clone(), expensed: Decimal::ZERO, closed: false })),
            _ => match &mut it {
                Folded::Received(i) => fold_award(i, e),
                Folded::Given(g) => match e {
                    GrantEvent::Released { amount } => g.expensed += *amount,
                    GrantEvent::Closed => g.closed = true,
                    _ => {}
                },
                Folded::None => {}
            },
        }
    }
    it
}

fn fold_award(i: &mut AwardItem, e: &GrantEvent) {
    match e {
        GrantEvent::Amended { amount, end, budget, indirect } => {
            if let Some(x) = indirect {
                i.award.indirect = Some(x.clone());
            }
            if let Some(a) = amount {
                i.award.amount = *a;
            }
            if let Some(d) = end {
                i.award.end = *d;
            }
            for (k, v) in budget {
                i.award.budget.insert(k.clone(), *v);
            }
        }
        GrantEvent::Charged { date, costs } => {
            for c in costs {
                let t = i.costs.entry(c.category.clone()).or_default();
                if c.allowable {
                    t.allowable += c.amount;
                    i.base.push((*date, c.category.clone(), c.amount));
                    add(&mut i.used, &c.category, c.amount);
                } else {
                    t.unallowable += c.amount;
                }
            }
        }
        GrantEvent::Burdened { amount } => {
            i.indirect += *amount;
            if let Some(x) = &i.award.indirect {
                let k = x.category.clone();
                add(&mut i.used, &k, *amount);
            }
        }
        GrantEvent::Recognized { amount } => i.recognized += *amount,
        GrantEvent::Billed { amount } => i.billed += *amount,
        GrantEvent::Disallowed { date, category, amount } => {
            let t = i.costs.entry(category.clone()).or_default();
            t.allowable -= *amount;
            t.unallowable += *amount;
            i.base.push((*date, category.clone(), -*amount));
            add(&mut i.used, category, -*amount);
        }
        GrantEvent::Repaid { amount, from_deferred, written_off, terminated } => {
            i.repaid += *amount;
            i.repaid_deferred += *from_deferred;
            i.recognized -= *written_off;
            if *terminated {
                i.status = AwardStatus::Terminated;
            }
        }
        GrantEvent::Capitalised { amount, category, .. } => {
            i.capitalised += *amount;
            if let Some(c) = category {
                add(&mut i.used, c, *amount);
            }
        }
        GrantEvent::Closed => i.status = AwardStatus::Closed,
        _ => {}
    }
}

impl GrantsState {
    pub fn apply(&mut self, d: &Document) {
        let mut touched: BTreeSet<String> = BTreeSet::new();
        if let Some(orig) = &d.reverses {
            for (id, ev) in &mut self.events {
                if ev.iter().any(|(n, _)| n == orig) {
                    ev.retain(|(n, _)| n != orig);
                    touched.insert(id.clone());
                }
            }
        }
        for r in &d.grants {
            self.events.entry(r.award.clone()).or_default().push((d.number.clone(), r.event.clone()));
            touched.insert(r.award.clone());
        }
        for id in touched {
            let ev = self.events.get(&id).cloned().unwrap_or_default();
            if ev.is_empty() {
                self.events.remove(&id);
            }
            self.awards.remove(&id);
            self.given.remove(&id);
            match fold(&ev) {
                Folded::Received(a) => {
                    self.awards.insert(id, *a);
                }
                Folded::Given(g) => {
                    self.given.insert(id, *g);
                }
                Folded::None => {}
            }
        }
    }
}

/// A grants document may be reversed only while it is the latest event of its awards.
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    for r in &orig.grants {
        let last = st.grants.events.get(&r.award).and_then(|e| e.last()).map(|(n, _)| n.as_str());
        if last != Some(orig.number.as_str()) {
            return Err(Rejection::ReversalBlocked { document: orig.number.clone(), reason: "a later event of the award exists; reverse it first" });
        }
    }
    Ok(())
}

/// Document-currency balance of an account for an assignment.
fn ledger(st: &State, account: &str, id: &str) -> Decimal {
    st.documents.values().flat_map(|d| d.lines.iter()).filter(|l| l.account == account && l.assignment.as_deref() == Some(id)).map(|l| l.doc).sum()
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut s = GrantsState::default();
    for n in &st.order {
        if let Some(d) = st.documents.get(n) {
            s.apply(d);
        }
    }
    if s != st.grants {
        return Err("grants register differs from the documents".into());
    }
    // Unbilled receivable and deferred income per award = the register's position.
    for (id, a) in &s.awards {
        let Some(p) = cfg.grants.as_ref().and_then(|g| g.profiles.get(&a.award.profile)) else { continue };
        let (Some(u), Some(df)) = (p.accounts.get(&GRole::Unbilled), p.accounts.get(&GRole::Deferred)) else { continue };
        let ok = if u == df { ledger(st, u, id) == a.position() } else { ledger(st, u, id) == a.unbilled() && -ledger(st, df, id) == a.deferred() };
        if !ok {
            return Err(format!("award {id}: unbilled {} and deferred {} by the register differ from the ledger", a.unbilled(), a.deferred()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- reporting

/// Status of a received award: budget, costs, cost sharing, income and billing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AwardSummary {
    pub status: AwardStatus,
    pub amount: Decimal,
    pub budget: BTreeMap<String, Decimal>,
    pub used: BTreeMap<String, Decimal>,
    /// Open commitments per category counted by the budget check (`commit::commitments`).
    pub committed: BTreeMap<String, Decimal>,
    /// Actual cost on the award's orders and project elements not yet charged to it, per category,
    /// counted by the budget check (`commit::received`, GM-026).
    pub received: BTreeMap<String, Decimal>,
    pub allowable: Decimal,
    pub unallowable: Decimal,
    pub indirect: Decimal,
    /// The sponsor's share of allowable direct and indirect cost, within the funded amount.
    pub funded: Decimal,
    /// Allowable direct and indirect cost the company bears (cost share and overrun).
    pub cost_share: Decimal,
    pub recognized: Decimal,
    pub billed: Decimal,
    pub unbilled: Decimal,
    pub deferred: Decimal,
    pub repaid: Decimal,
    pub capitalised: Decimal,
}

pub fn summary(cfg: &Config, st: &State, id: &str) -> Option<AwardSummary> {
    let a = st.grants.awards.get(id)?;
    let dp = decimals(cfg, &a.award.currency).ok()?;
    let funded = target(a, dp).ok()?;
    let allowable = a.allowable();
    Some(AwardSummary {
        status: a.status,
        amount: a.award.amount,
        budget: a.award.budget.clone(),
        used: a.used.clone(),
        committed: commit::commitments(cfg, st, id).ok()?,
        received: commit::received(cfg, st, id).ok()?,
        allowable,
        unallowable: a.unallowable(),
        indirect: a.indirect,
        funded,
        cost_share: allowable + a.indirect - funded,
        recognized: a.recognized,
        billed: a.billed,
        unbilled: a.unbilled(),
        deferred: a.deferred(),
        repaid: a.repaid,
        capitalised: a.capitalised,
    })
}

// ---------------------------------------------------------------- helpers

fn mul_pct(x: Decimal, pct: Decimal, dp: u32) -> R<Decimal> {
    let v = x.checked_mul(pct).ok_or(Rejection::Overflow)?.checked_div(Decimal::ONE_HUNDRED).ok_or(Rejection::Overflow)?;
    Ok(round_to(v, dp))
}

/// Cumulative income the costs earn: the sponsor's share of allowable direct and indirect
/// cost, at most the funded amount less the funding applied to assets.
fn target(a: &AwardItem, dp: u32) -> R<Decimal> {
    let base = a.allowable().checked_add(a.indirect).ok_or(Rejection::Overflow)?;
    let share = a.award.sponsor_share.unwrap_or(Decimal::ONE_HUNDRED);
    let funded = mul_pct(base, share, dp)?;
    Ok(funded.min(a.award.amount - a.capitalised).max(Decimal::ZERO))
}

/// Cumulative indirect cost at a date: per rate step, the rate times the base dated in it.
fn indirect_target(a: &AwardItem, x: &Indirect, date: Date, dp: u32) -> R<Decimal> {
    let mut by_rate: BTreeMap<usize, Decimal> = BTreeMap::new();
    for (d, cat, amount) in &a.base {
        if *d > date || !(x.base.is_empty() || x.base.contains(cat)) {
            continue;
        }
        // The last step in force at the cost's date.
        let step = x.rates.iter().enumerate().filter(|(_, r)| r.from <= *d).max_by_key(|(_, r)| r.from).map(|(k, _)| k);
        if let Some(k) = step {
            let e = by_rate.entry(k).or_default();
            *e = e.checked_add(*amount).ok_or(Rejection::Overflow)?;
        }
    }
    let mut total = Decimal::ZERO;
    for (k, base) in by_rate {
        let pct = x.rates.get(k).map(|r| r.percent).unwrap_or_default();
        total = total.checked_add(mul_pct(base, pct, dp)?).ok_or(Rejection::Overflow)?;
    }
    Ok(total)
}

fn config(cfg: &Config) -> R<&GrantsConfig> {
    cfg.grants.as_deref().ok_or_else(|| invalid("grants management is not configured"))
}

fn profile<'a>(gc: &'a GrantsConfig, id: &str) -> R<&'a Profile> {
    gc.profiles.get(id).ok_or_else(|| invalid(format!("unknown grants profile {id}")))
}

fn acct(cfg: &Config, p: &Profile, role: GRole) -> R<String> {
    let a = p.accounts.get(&role).ok_or_else(|| invalid(format!("no grants account for {role:?}")))?;
    account(cfg, a)?;
    Ok(a.clone())
}

/// A received award that is open for the request.
fn award<'a>(cfg: &'a Config, st: &'a State, id: &str, allowed: &[AwardStatus]) -> R<(&'a GrantsConfig, &'a Profile, &'a AwardItem)> {
    let gc = config(cfg)?;
    let a = st.grants.awards.get(id).ok_or_else(|| invalid(format!("unknown award {id}")))?;
    if !allowed.contains(&a.status) {
        return Err(invalid(format!("award {id} is {:?}", a.status)));
    }
    Ok((gc, profile(gc, &a.award.profile)?, a))
}

fn check_amounts(xs: &[Decimal], negative_ok: bool) -> R<()> {
    for x in xs {
        if x.abs() > MAX_AMOUNT || (!negative_ok && *x < Decimal::ZERO) {
            return Err(invalid(format!("amount {x} is negative or too large")));
        }
    }
    Ok(())
}

fn base(gc: &GrantsConfig, currency: &str, date: Date, text: String) -> Draft {
    Draft { doc_type: gc.doc_type.clone(), date, currency: currency.to_string(), text, ..Draft::default() }
}

fn push(cfg: &Config, d: &mut Draft, account: &str, amount: Decimal, id: &str, text: &str, cost_center: Option<&str>) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let mut l = line(cfg, account, &d.currency, amount, d.date)?;
    l.assignment = Some(id.to_string());
    l.text = Some(text.to_string());
    l.cost_center = cost_center.map(str::to_string);
    d.lines.push(l);
    Ok(())
}

/// A partner line on a customer or vendor account (a G/L line otherwise).
fn push_partner(
    cfg: &Config,
    d: &mut Draft,
    account: &str,
    amount: Decimal,
    (id, text): (Option<&str>, &str),
    party: (Option<&str>, Option<Date>),
) -> R<()> {
    let (partner, due) = party;
    if amount.is_zero() {
        return Ok(());
    }
    let mut l = line(cfg, account, &d.currency, amount, d.date)?;
    l.assignment = id.map(str::to_string);
    l.text = Some(text.to_string());
    if matches!(l.role, LineRole::Vendor | LineRole::Customer) {
        let p = partner.ok_or_else(|| invalid(format!("account {account} needs a partner")))?;
        if !cfg.partners.contains_key(p) {
            return Err(invalid(format!("unknown partner {p}")));
        }
        l.partner = Some(p.to_string());
        l.baseline = Some(due.unwrap_or(d.date));
    }
    d.lines.push(l);
    Ok(())
}

/// An amount distributed over cost objects.
fn push_cost(cfg: &Config, d: &mut Draft, account: &str, amount: Decimal, shares: &[CostShare], id: Option<&str>, text: &str) -> R<()> {
    if amount.is_zero() {
        return Ok(());
    }
    let dp = decimals(cfg, &d.currency)?;
    for (s, part) in distribute(round_to(amount, dp), shares, dp)? {
        if part.is_zero() {
            continue;
        }
        let mut l = line(cfg, account, &d.currency, part, d.date)?;
        assign(&mut l, s.as_ref());
        l.assignment = id.map(str::to_string);
        l.text = Some(text.to_string());
        d.lines.push(l);
    }
    Ok(())
}

fn finish(d: &mut Draft, id: &str, event: GrantEvent) {
    if d.lines.is_empty() {
        d.event = true;
    }
    d.grants.push(GrantRecord { award: id.to_string(), event });
}

/// Award budget control: the category's use after `delta` against its budget.
/// With commitments counted the engine checks the whole document instead (`commit::check`).
fn check_budget(cfg: &Config, d: &mut Draft, a: &AwardItem, category: &str, delta: Decimal) -> R<()> {
    if a.award.budget.is_empty() || a.award.control == BudgetControl::Off || delta <= Decimal::ZERO || commit::counted(cfg, &a.award) {
        return Ok(());
    }
    let budget = a.award.budget.get(category).copied().unwrap_or_default();
    let used = a.used.get(category).copied().unwrap_or_default() + delta;
    if used <= budget {
        return Ok(());
    }
    let text = format!("award {}: {category} uses {used}, budget {budget}", a.award.id);
    match a.award.control {
        BudgetControl::Block => Err(invalid(format!("{text}: budget exceeded"))),
        _ => {
            d.messages.push(engine_message("GRT-B", text));
            Ok(())
        }
    }
}

fn validate_award(cfg: &Config, gc: &GrantsConfig, a: &Award) -> R<()> {
    if a.id.trim().is_empty() {
        return Err(invalid("an award needs an id"));
    }
    profile(gc, &a.profile)?;
    decimals(cfg, &a.currency)?;
    match cfg.partners.get(&a.sponsor) {
        Some(p) if p.kind == AccountKind::Customer => {}
        _ => return Err(invalid(format!("sponsor {} is not a customer partner", a.sponsor))),
    }
    check_amounts(&[a.amount], false)?;
    if a.amount.is_zero() || a.start > a.end {
        return Err(invalid(format!("award {}: zero amount or start after end", a.id)));
    }
    if let Some(s) = a.sponsor_share {
        if s <= Decimal::ZERO || s > Decimal::ONE_HUNDRED {
            return Err(invalid(format!("sponsor share {s}% is not between 0 and 100")));
        }
    }
    check_amounts(&a.budget.values().copied().collect::<Vec<_>>(), false)?;
    if let Some(x) = &a.indirect {
        if x.rates.is_empty() || x.rates.iter().any(|r| r.percent < Decimal::ZERO || r.percent > Decimal::ONE_THOUSAND) {
            return Err(invalid("indirect rates must be given, between 0 and 1,000%"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- posting

pub(crate) fn post(cfg: &Config, st: &State, r: &GrantsRequest) -> R<Draft> {
    use AwardStatus::*;
    use GRole::*;
    match r {
        GrantsRequest::Award(a) => {
            let gc = config(cfg)?;
            validate_award(cfg, gc, a)?;
            if st.grants.events.contains_key(&a.id) {
                return Err(invalid(format!("award {} exists", a.id)));
            }
            let mut d = base(gc, &a.currency, a.date, format!("Award {}", a.id));
            finish(&mut d, &a.id, GrantEvent::Awarded(a.clone()));
            Ok(d)
        }
        GrantsRequest::Amend(x) => {
            let (gc, _, a) = award(cfg, st, &x.award, &[Active])?;
            let mut next = a.award.clone();
            if let Some(v) = x.amount {
                next.amount = v;
            }
            if let Some(e) = x.end {
                next.end = e;
            }
            next.budget.extend(x.budget.iter().map(|(k, v)| (k.clone(), *v)));
            if let Some(ind) = &x.indirect {
                next.indirect = Some(ind.clone());
            }
            validate_award(cfg, gc, &next)?;
            if next.amount < a.billed.max(a.recognized + a.capitalised) {
                return Err(invalid(format!("award {}: amount below what was billed or recognised", x.award)));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Award amendment {}", x.award));
            finish(&mut d, &x.award, GrantEvent::Amended { amount: x.amount, end: x.end, budget: x.budget.clone(), indirect: x.indirect.clone() });
            Ok(d)
        }
        GrantsRequest::Charge(x) => charge(cfg, st, x),
        GrantsRequest::Burden(x) => {
            let (gc, p, a) = award(cfg, st, &x.award, &[Active, Terminated])?;
            let ind = a.award.indirect.as_ref().ok_or_else(|| invalid(format!("award {} has no indirect rate", x.award)))?;
            let dp = decimals(cfg, &a.award.currency)?;
            let amount = indirect_target(a, ind, x.date, dp)? - a.indirect;
            if amount.is_zero() {
                return Err(invalid(format!("award {}: no indirect cost to post", x.award)));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Indirect costs {}", x.award));
            check_budget(cfg, &mut d, a, &ind.category, amount)?;
            push_cost(cfg, &mut d, &acct(cfg, p, IndirectExpense)?, amount, &a.award.cost, Some(x.award.as_str()), "Indirect costs")?;
            push(cfg, &mut d, &acct(cfg, p, IndirectRecovery)?, -amount, &x.award, "Indirect costs recovered", ind.pool.as_deref())?;
            finish(&mut d, &x.award, GrantEvent::Burdened { amount });
            Ok(d)
        }
        GrantsRequest::Recognize(x) => {
            // A terminated award earns no further income: its unbilled income was written off.
            let (gc, p, a) = award(cfg, st, &x.award, &[Active])?;
            let dp = decimals(cfg, &a.award.currency)?;
            let delta = target(a, dp)? - a.recognized;
            if delta.is_zero() {
                return Err(invalid(format!("award {}: no income to recognise", x.award)));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Grant income {}", x.award));
            let (unb, def) = (acct(cfg, p, Unbilled)?, acct(cfg, p, Deferred)?);
            if delta > Decimal::ZERO {
                // Advance funding is used up first.
                let from_def = delta.min(a.deferred());
                push(cfg, &mut d, &def, from_def, &x.award, "Advance funding used", None)?;
                push(cfg, &mut d, &unb, delta - from_def, &x.award, "Grant income not billed", None)?;
            } else {
                let x2 = -delta;
                let from_unb = x2.min(a.unbilled());
                push(cfg, &mut d, &unb, -from_unb, &x.award, "Grant income not billed", None)?;
                push(cfg, &mut d, &def, -(x2 - from_unb), &x.award, "Advance funding", None)?;
            }
            push_cost(cfg, &mut d, &acct(cfg, p, Income)?, -delta, &a.award.cost, Some(x.award.as_str()), "Grant income")?;
            finish(&mut d, &x.award, GrantEvent::Recognized { amount: delta });
            Ok(d)
        }
        GrantsRequest::Bill(x) => {
            let (gc, p, a) = award(cfg, st, &x.award, &[Active])?;
            let amount = x.amount.unwrap_or_else(|| a.unbilled());
            check_amounts(&[amount], false)?;
            if amount.is_zero() {
                return Err(invalid(format!("award {}: nothing to bill", x.award)));
            }
            let dp = decimals(cfg, &a.award.currency)?;
            if round_to(amount, dp) != amount {
                return Err(invalid(format!("amount {amount} has more decimals than the currency")));
            }
            if a.billed + amount - a.repaid > a.award.amount {
                return Err(invalid(format!("award {}: billing {amount} exceeds the funded amount {}", x.award, a.award.amount)));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Grant billing {}", x.award));
            push_partner(
                cfg,
                &mut d,
                &acct(cfg, p, Receivable)?,
                amount,
                (Some(x.award.as_str()), "Grant billing"),
                (Some(a.award.sponsor.as_str()), x.due),
            )?;
            let from_unb = amount.min(a.unbilled());
            push(cfg, &mut d, &acct(cfg, p, Unbilled)?, -from_unb, &x.award, "Grant income billed", None)?;
            push(cfg, &mut d, &acct(cfg, p, Deferred)?, -(amount - from_unb), &x.award, "Advance funding", None)?;
            finish(&mut d, &x.award, GrantEvent::Billed { amount });
            Ok(d)
        }
        GrantsRequest::Disallow(x) => {
            let (gc, p, a) = award(cfg, st, &x.award, &[Active, Terminated])?;
            check_amounts(&[x.amount], false)?;
            let have = a.costs.get(&x.category).map(|c| c.allowable).unwrap_or_default();
            if x.amount.is_zero() || x.amount > have {
                return Err(invalid(format!("award {}: {} of {} is not allowable cost of {}", x.award, x.amount, x.category, have)));
            }
            account(cfg, &x.account)?;
            let mut d = base(gc, &a.award.currency, x.date, format!("Unallowable cost {}", x.award));
            if p.accounts.contains_key(&Unallowable) {
                let to = acct(cfg, p, Unallowable)?;
                push_cost(cfg, &mut d, &to, x.amount, &a.award.cost, Some(x.award.as_str()), "Unallowable cost")?;
                push_cost(cfg, &mut d, &x.account, -x.amount, &a.award.cost, Some(x.award.as_str()), "Unallowable cost")?;
            }
            finish(&mut d, &x.award, GrantEvent::Disallowed { date: x.date, category: x.category.clone(), amount: x.amount });
            Ok(d)
        }
        GrantsRequest::Repay(x) => {
            let (gc, p, a) = award(cfg, st, &x.award, &[Active, Terminated])?;
            check_amounts(&[x.amount], false)?;
            if x.amount > a.billed - a.repaid {
                return Err(invalid(format!("award {}: repayment {} exceeds the funding billed {}", x.award, x.amount, a.billed - a.repaid)));
            }
            if x.amount.is_zero() && !x.terminate {
                return Err(invalid("nothing to repay"));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Grant repayment {}", x.award));
            // Terminated: income recognised but never to be billed is written off.
            let written_off = if x.terminate { a.unbilled() } else { Decimal::ZERO };
            if !written_off.is_zero() {
                push_cost(cfg, &mut d, &acct(cfg, p, Income)?, written_off, &a.award.cost, Some(x.award.as_str()), "Grant income written off")?;
                push(cfg, &mut d, &acct(cfg, p, Unbilled)?, -written_off, &x.award, "Grant income not billed", None)?;
            }
            // IAS 20.32: against unamortised deferred income first, the rest to profit or loss.
            let from_deferred = x.amount.min(a.deferred());
            push(cfg, &mut d, &acct(cfg, p, Deferred)?, from_deferred, &x.award, "Advance funding repaid", None)?;
            if x.amount > from_deferred {
                push_cost(
                    cfg,
                    &mut d,
                    &acct(cfg, p, RepaymentLoss)?,
                    x.amount - from_deferred,
                    &a.award.cost,
                    Some(x.award.as_str()),
                    "Grant repaid",
                )?;
            }
            push_partner(
                cfg,
                &mut d,
                &acct(cfg, p, Receivable)?,
                -x.amount,
                (Some(x.award.as_str()), "Grant repayable"),
                (Some(a.award.sponsor.as_str()), x.due),
            )?;
            finish(&mut d, &x.award, GrantEvent::Repaid { amount: x.amount, from_deferred, written_off, terminated: x.terminate });
            Ok(d)
        }
        GrantsRequest::Capitalise(x) => {
            let (_, p, a) = award(cfg, st, &x.award, &[Active])?;
            check_amounts(&[x.amount], false)?;
            if a.award.currency != cfg.local_currency {
                return Err(invalid(format!("award {}: an asset grant needs an award in company currency", x.award)));
            }
            if x.amount.is_zero() || x.amount > a.deferred() {
                return Err(invalid(format!("award {}: {} exceeds the advance funding received {}", x.award, x.amount, a.deferred())));
            }
            if a.recognized + a.capitalised + x.amount > a.award.amount {
                return Err(invalid(format!("award {}: {} exceeds the funded amount", x.award, x.amount)));
            }
            let def = acct(cfg, p, Deferred)?;
            let g = crate::assets::Grant {
                asset: x.asset.clone(),
                date: x.date,
                value_date: None,
                amount: x.amount,
                offset_account: def.clone(),
                repayment: false,
                text: format!("Grant {} to asset {}", x.award, x.asset),
            };
            let mut d = crate::assets::post(cfg, st, &crate::assets::AssetRequest::Grant(g))?;
            if let Some(c) = &x.category {
                check_budget(cfg, &mut d, a, c, x.amount)?;
            }
            for l in d.lines.iter_mut().filter(|l| l.account == def && l.asset.is_none()) {
                l.assignment = Some(x.award.clone());
            }
            finish(&mut d, &x.award, GrantEvent::Capitalised { asset: x.asset.clone(), amount: x.amount, category: x.category.clone() });
            Ok(d)
        }
        GrantsRequest::Close(x) => {
            let gc = config(cfg)?;
            if let Some(g) = st.grants.given.get(&x.award) {
                if g.closed {
                    return Err(invalid(format!("grant {} is closed", x.award)));
                }
                let mut d = base(gc, &g.award.currency, x.date, format!("Grant close-out {}", x.award));
                finish(&mut d, &x.award, GrantEvent::Closed);
                return Ok(d);
            }
            let (gc, _, a) = award(cfg, st, &x.award, &[Active, Terminated])?;
            if !a.position().is_zero() {
                return Err(invalid(format!(
                    "award {}: unbilled income {} and unspent advance {} must be billed or repaid before close-out",
                    x.award,
                    a.unbilled(),
                    a.deferred()
                )));
            }
            let mut d = base(gc, &a.award.currency, x.date, format!("Award close-out {}", x.award));
            finish(&mut d, &x.award, GrantEvent::Closed);
            Ok(d)
        }
        GrantsRequest::Give(g) => {
            let gc = config(cfg)?;
            let p = profile(gc, &g.profile)?;
            if g.id.trim().is_empty() || st.grants.events.contains_key(&g.id) {
                return Err(invalid(format!("grant id {:?} is empty or exists", g.id)));
            }
            decimals(cfg, &g.currency)?;
            check_amounts(&[g.amount], false)?;
            if g.amount.is_zero() {
                return Err(invalid("a grant needs an amount"));
            }
            match cfg.partners.get(&g.grantee) {
                Some(x) if x.kind == AccountKind::Vendor => {}
                _ => return Err(invalid(format!("grantee {} is not a vendor partner", g.grantee))),
            }
            let mut d = base(gc, &g.currency, g.date, format!("Grant given {}", g.id));
            if !g.conditional {
                given_expense(cfg, &mut d, p, g, g.amount, g.due)?;
            }
            finish(&mut d, &g.id, GrantEvent::Given(g.clone()));
            if !g.conditional {
                // Unconditional: expensed in full when committed.
                d.grants.push(GrantRecord { award: g.id.clone(), event: GrantEvent::Released { amount: g.amount } });
            }
            Ok(d)
        }
        GrantsRequest::Release(x) => {
            let gc = config(cfg)?;
            let g = st.grants.given.get(&x.award).ok_or_else(|| invalid(format!("unknown grant given {}", x.award)))?;
            check_amounts(&[x.amount], false)?;
            if x.amount.is_zero() || x.amount > g.open() {
                return Err(invalid(format!("grant {}: {} exceeds the open commitment {}", x.award, x.amount, g.open())));
            }
            let p = profile(gc, &g.award.profile)?;
            let mut d = base(gc, &g.award.currency, x.date, format!("Grant given {}: conditions met", x.award));
            given_expense(cfg, &mut d, p, &g.award, x.amount, x.due)?;
            finish(&mut d, &x.award, GrantEvent::Released { amount: x.amount });
            Ok(d)
        }
    }
}

fn given_expense(cfg: &Config, d: &mut Draft, p: &Profile, g: &GivenAward, amount: Decimal, due: Option<Date>) -> R<()> {
    push_cost(cfg, d, &acct(cfg, p, GRole::GivenExpense)?, amount, &g.cost, Some(g.id.as_str()), "Grant given")?;
    push_partner(cfg, d, &acct(cfg, p, GRole::GivenPayable)?, -amount, (Some(g.id.as_str()), "Grant payable"), (Some(g.grantee.as_str()), due))
}

fn charge(cfg: &Config, st: &State, x: &Charge) -> R<Draft> {
    let (gc, p, a) = award(cfg, st, &x.award, &[AwardStatus::Active])?;
    if x.date < a.award.start || x.date > a.award.end {
        return Err(invalid(format!("award {}: {:?} is outside the period of performance", x.award, x.date)));
    }
    if x.lines.is_empty() || x.lines.len() > 1000 {
        return Err(invalid("a charge needs 1 to 1,000 lines"));
    }
    let dp = decimals(cfg, &a.award.currency)?;
    let mut d = base(gc, &a.award.currency, x.date, format!("Costs charged to award {}", x.award));
    let mut costs: Vec<CostEntry> = Vec::new();
    let mut by_cat: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut total = Decimal::ZERO;
    let unallowable_acct = p.accounts.get(&GRole::Unallowable).cloned();
    for l in &x.lines {
        check_amounts(&[l.amount], true)?;
        let amount = round_to(l.amount, dp);
        if amount.is_zero() || l.category.trim().is_empty() {
            return Err(invalid("a charge line needs a category and an amount"));
        }
        account(cfg, &l.account)?;
        let allowable = !l.unallowable && !a.award.unallowable.contains(&l.category);
        let shares = if l.cost.is_empty() { &a.award.cost } else { &l.cost };
        let to = match (&unallowable_acct, allowable) {
            (Some(u), false) => {
                account(cfg, u)?;
                u.clone()
            }
            _ => l.account.clone(),
        };
        let text = l.text.clone().unwrap_or_else(|| format!("{} charged to {}", l.category, x.award));
        push_cost(cfg, &mut d, &to, amount, shares, Some(x.award.as_str()), &text)?;
        total = total.checked_add(amount).ok_or(Rejection::Overflow)?;
        costs.push(CostEntry { category: l.category.clone(), amount, allowable });
        if allowable {
            let e = by_cat.entry(l.category.clone()).or_default();
            *e = e.checked_add(amount).ok_or(Rejection::Overflow)?;
        } else {
            let have = a.costs.get(&l.category).map(|c| c.unallowable).unwrap_or_default();
            if have + amount < Decimal::ZERO {
                return Err(invalid(format!("award {}: credit exceeds the unallowable cost of {}", x.award, l.category)));
            }
        }
    }
    for (cat, delta) in &by_cat {
        let have = a.costs.get(cat).map(|c| c.allowable).unwrap_or_default();
        if have + *delta < Decimal::ZERO {
            return Err(invalid(format!("award {}: credit exceeds the cost charged to {cat}", x.award)));
        }
        check_budget(cfg, &mut d, a, cat, *delta)?;
    }
    account(cfg, &x.offset)?;
    let offset_text = format!("Costs charged to award {}", x.award);
    if x.offset_cost.is_empty() {
        push_partner(cfg, &mut d, &x.offset, -total, (None, offset_text.as_str()), (x.partner.as_deref(), x.due))?;
    } else {
        push_cost(cfg, &mut d, &x.offset, -total, &x.offset_cost, None, &offset_text)?;
    }
    finish(&mut d, &x.award, GrantEvent::Charged { date: x.date, costs });
    Ok(d)
}
