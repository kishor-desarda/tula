//! Subscription billing (the sales spec SAL-070a to SAL-070h), built on the periodic billing
//! plans (SAL-070, SAL-071): a subscription contract with a plan and a price per billing period
//! (monthly, quarterly or annual), billed in advance or in arrears, for a term that renews
//! (automatically through the renewal run, with the price unchanged, raised by a percentage or
//! set anew); usage-based charges per period (metered quantities rated by graduated or volume
//! tiers, with an included allowance) on top of the fixed fee; suspensions.
//!
//! The subscription's timeline (price segments, suspensions, cancellation, terms) gives the fee
//! of every billing period, prorated by days: a period's fee is the sum over its pieces (split
//! at price changes, suspensions and term boundaries) of price x quantity x days of the piece /
//! days of the full period, each piece rounded. A start before the billing anchor is a short
//! first period, prorated the same way. Every event (upgrade, downgrade, cancellation,
//! suspension, resumption) re-computes the fee of each period already billed and posts the
//! difference as a debit (upgrade) or credit (unused part) on the event's document, so what is
//! billed always equals the timeline's fees.
//!
//! Tax: every charge is taxed by its tax code through the sales tax path (`sales::taxes`): the
//! tax module's calculation for its codes (tax lines and tax items), the interim table
//! otherwise. Revenue: without a revenue contract, the fee and the usage are revenue when
//! billed. With `Subscription.contract`, the subscription creates a revenue contract
//! (`revenue`, Ind AS 115 / IFRS 15) with one over-time performance obligation per term
//! (time-based, priced at the term's fees); fees then credit the contract's billing clearing
//! account and the contract run recognises them over the service period (contract asset or
//! liability for the difference). Upgrades, downgrades, suspensions and renewals are posted as
//! prospective contract modifications (the remaining services are distinct), a cancellation as
//! a termination, on the same document as the true-up. The termination keeps as revenue the
//! fees of the days served (the billing proration basis), so no contract balance remains.
//! Usage charges are variable consideration that relates entirely to the period in which the
//! usage occurred, so they are revenue when billed (no deferral) even for a contract
//! subscription.
//!
//! State: `SalesState.subscriptions`, changed only by the records on the documents, so
//! `check::audit` re-derives it. Only the latest billing of a subscription is reversed; events
//! are corrected by a new event.

use super::*;
use crate::engine::{div, new_line};
use crate::revenue::{Contract, Method, ModKind, Modification, Obligation, RevenueRecord, RevenueRequest};
use std::collections::BTreeSet;

fn one() -> Decimal {
    Decimal::ONE
}

/// Upper limit of periods and months walked (100 years of monthly periods, 200 renewals of a
/// year), so loops stay finite.
const MAX_PERIODS: u32 = 2400;
const MAX_MONTHS: u32 = 2400;

/// Why a subscription request was refused (carried in `SalesRejection::Subscription`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubscriptionRejection {
    Exists(String),
    Unknown(String),
    /// The subscription is cancelled: no further change.
    Cancelled(String),
    /// The set-up is not valid (term, anchor, price, quantity, tiers).
    Invalid(&'static str),
    /// The effective date does not fit the subscription (before its start or the last change,
    /// at or after its end).
    BadDate(Date),
    /// A subscription with a revenue contract changes at the latest the day after posting (the
    /// contract modification freezes what is recognised the day before).
    FutureEffective(Date),
    UnknownComponent(String),
    /// The usage of this period is billed already.
    UsageBilled {
        component: String,
        period: u32,
    },
    NotSuspended,
    AlreadySuspended,
    /// A renewal is posted on the last day of the term or later.
    RenewalNotDue(Date),
    NothingDue,
}

fn rej(e: SubscriptionRejection) -> Rejection {
    sales_err(SalesRejection::Subscription(e))
}

// ---------------------------------------------------------------- configuration

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionConfig {
    /// Document type of subscription invoices and debit true-ups.
    #[serde(default)]
    pub doc_type: String,
    /// Document type of credits (cancellation, downgrade, suspension); none: `doc_type`.
    #[serde(default)]
    pub credit_doc_type: Option<String>,
    /// Document type of records without value; none: the sales record document type.
    #[serde(default)]
    pub record_doc_type: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cycle {
    #[default]
    Monthly,
    Quarterly,
    Annual,
}

impl Cycle {
    pub fn months(self) -> u32 {
        match self {
            Cycle::Monthly => 1,
            Cycle::Quarterly => 3,
            Cycle::Annual => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Timing {
    /// The period's fee is billed on its first day.
    #[default]
    Advance,
    /// The period's fee is billed on its last day.
    Arrears,
}

/// Price of the next term at renewal.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenewalPrice {
    /// The price in force at the end of the term.
    #[default]
    Same,
    /// The price in force raised (or lowered) by this percentage.
    Uplift(Decimal),
    /// A new price per period.
    Price(Decimal),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rating {
    /// Each tier's price applies to the units within that tier.
    #[default]
    Graduated,
    /// The tier the whole quantity falls into prices every unit.
    Volume,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier {
    /// Upper bound of the tier (units after the allowance); none: no bound (the last tier).
    #[serde(default)]
    pub up_to: Option<Decimal>,
    /// Price per unit.
    pub price: Decimal,
    /// Flat fee when the tier is reached.
    #[serde(default)]
    pub flat: Decimal,
}

/// A metered charge of the subscription, billed per period in arrears.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageComponent {
    pub id: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub rating: Rating,
    pub tiers: Vec<Tier>,
    /// Units per period included in the fixed fee.
    #[serde(default)]
    pub included: Decimal,
    /// Revenue account; none: the subscription's.
    #[serde(default)]
    pub account: Option<String>,
    /// Tax code; none: the subscription's.
    #[serde(default)]
    pub tax_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub customer: String,
    pub currency: String,
    /// Signing date (posting date of the record).
    pub date: Date,
    /// First day of service.
    pub start: Date,
    #[serde(default)]
    pub cycle: Cycle,
    #[serde(default)]
    pub timing: Timing,
    /// Length of a term in months; the subscription ends after it unless renewed.
    pub term_months: u32,
    /// Listed by the renewal run when the term ends.
    #[serde(default = "yes")]
    pub auto_renew: bool,
    #[serde(default)]
    pub renewal: RenewalPrice,
    #[serde(default)]
    pub plan: String,
    /// Fixed fee per full billing period and unit (document currency).
    pub price: Decimal,
    /// Units (seats, licences).
    #[serde(default = "one")]
    pub quantity: Decimal,
    /// Billing anchor: the first full period starts here (at most one cycle after the start);
    /// the days before it are a short first period. None: periods run from the start.
    #[serde(default)]
    pub anchor: Option<Date>,
    #[serde(default)]
    pub components: Vec<UsageComponent>,
    /// Revenue account of the fixed fee (and of usage without its own account).
    pub revenue_account: String,
    #[serde(default)]
    pub tax_code: Option<String>,
    /// Payment terms of the invoices; none: the customer's.
    #[serde(default)]
    pub terms: Option<String>,
    /// Number of the revenue contract created with the subscription; none: revenue at billing.
    #[serde(default)]
    pub contract: Option<String>,
}

/// Price in force from a date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub from: Date,
    pub plan: String,
    pub price: Decimal,
    pub quantity: Decimal,
}

// ---------------------------------------------------------------- requests

/// Metered usage of a component on a day (summed per billing period).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReading {
    pub subscription: String,
    /// Posting date.
    pub date: Date,
    /// Day the usage occurred (gives the period).
    pub used_on: Date,
    pub component: String,
    /// Units used; negative corrects an earlier reading of the period.
    pub quantity: Decimal,
}

/// Billing run of a subscription: every fee due by the date (advance: periods started;
/// arrears: periods ended) and the usage of every period ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionBilling {
    pub subscription: String,
    pub date: Date,
}

/// Upgrade or downgrade (plan, price, quantity) from a date, or a change of the renewal terms.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionChange {
    pub subscription: String,
    pub date: Date,
    /// First day of the new price; none: the posting date.
    #[serde(default)]
    pub effective: Option<Date>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub price: Option<Decimal>,
    #[serde(default)]
    pub quantity: Option<Decimal>,
    #[serde(default)]
    pub auto_renew: Option<bool>,
    #[serde(default)]
    pub renewal: Option<RenewalPrice>,
}

/// Cancellation (`effective` = first day not served), suspension (first day suspended),
/// resumption (first day served again) or renewal (effective ignored: the term's end).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionStep {
    pub subscription: String,
    pub date: Date,
    #[serde(default)]
    pub effective: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubscriptionRequest {
    Create(Box<Subscription>),
    Usage(UsageReading),
    Bill(SubscriptionBilling),
    Change(Box<SubscriptionChange>),
    Cancel(SubscriptionStep),
    Suspend(SubscriptionStep),
    Resume(SubscriptionStep),
    Renew(SubscriptionStep),
}

impl SubscriptionRequest {
    pub fn transaction(&self) -> &'static str {
        match self {
            SubscriptionRequest::Create(_) => "SubscriptionCreate",
            SubscriptionRequest::Usage(_) => "SubscriptionUsage",
            SubscriptionRequest::Bill(_) => "SubscriptionBilling",
            SubscriptionRequest::Change(_) => "SubscriptionChange",
            SubscriptionRequest::Cancel(_) => "SubscriptionCancel",
            SubscriptionRequest::Suspend(_) => "SubscriptionSuspend",
            SubscriptionRequest::Resume(_) => "SubscriptionResume",
            SubscriptionRequest::Renew(_) => "SubscriptionRenew",
        }
    }
}

// ---------------------------------------------------------------- records

/// One charge of a billing: the fee of a period, or a component's usage of a period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChargeLine {
    pub period: u32,
    #[serde(default)]
    pub component: Option<String>,
    #[serde(default)]
    pub quantity: Option<Decimal>,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BillRecord {
    pub subscription: String,
    /// Fee billed per period (document currency).
    pub fees: Vec<(u32, Decimal)>,
    /// Periods whose usage this billing charged.
    pub usage: Vec<u32>,
    pub charges: Vec<ChargeLine>,
    pub net: Decimal,
    pub tax: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Change {
        from: Date,
        #[serde(default)]
        segment: Option<Segment>,
        #[serde(default)]
        auto_renew: Option<bool>,
        #[serde(default)]
        renewal: Option<RenewalPrice>,
    },
    Cancel(Date),
    Suspend(Date),
    Resume(Date),
    Renew {
        /// Number of terms after the renewal.
        term: u32,
        #[serde(default)]
        segment: Option<Segment>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRecord {
    pub subscription: String,
    pub step: Step,
    /// Change of the billed fee per period (positive: debit to the customer).
    pub trueup: Vec<(u32, Decimal)>,
    pub net: Decimal,
    pub tax: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SubRecord {
    Created(Box<Subscription>),
    Usage { subscription: String, component: String, period: u32, quantity: Decimal },
    Billed(Box<BillRecord>),
    Event(Box<EventRecord>),
}

// ---------------------------------------------------------------- state

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubState {
    pub sub: Subscription,
    pub segments: Vec<Segment>,
    /// Suspended from (inclusive) until (exclusive; none: open).
    pub suspensions: Vec<(Date, Option<Date>)>,
    /// First day not served after a cancellation.
    pub end: Option<Date>,
    /// Number of terms (1 + renewals).
    pub terms: u32,
    /// Fee billed per period, true-ups included.
    pub fee_billed: BTreeMap<u32, Decimal>,
    /// Usage per (component, period).
    pub usage: BTreeMap<(String, u32), Decimal>,
    pub usage_billed: BTreeSet<u32>,
    /// Documents of the subscription that change it or bill it, in posting order.
    pub docs: Vec<String>,
}

/// `d` moved by a signed number of months (day clamped to the month end).
fn shift(d: Date, months: i64) -> Date {
    let total = i64::from(d.y) * 12 + i64::from(d.m) - 1 + months;
    let y = i32::try_from(total.div_euclid(12)).unwrap_or(d.y);
    let m = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
    Date::new(y, m, d.d.min(Date::days_in_month(y, m)))
}

impl SubState {
    pub fn new(sub: Subscription) -> Self {
        let first = Segment { from: sub.start, plan: sub.plan.clone(), price: sub.price, quantity: sub.quantity };
        Self {
            sub,
            segments: vec![first],
            suspensions: Vec::new(),
            end: None,
            terms: 1,
            fee_billed: BTreeMap::new(),
            usage: BTreeMap::new(),
            usage_billed: BTreeSet::new(),
            docs: Vec::new(),
        }
    }

    /// First day of term `j` (0-based).
    pub fn term_start(&self, j: u32) -> Date {
        shift(self.sub.start, i64::from(j) * i64::from(self.sub.term_months))
    }

    /// First day after the current term.
    pub fn term_end(&self) -> Date {
        self.term_start(self.terms)
    }

    /// First day not served: the cancellation or the end of the current term.
    pub fn end_excl(&self) -> Date {
        match self.end {
            Some(e) => e.min(self.term_end()),
            None => self.term_end(),
        }
    }

    /// Billing period `n`: first day, first day after it (before the cut at the end) and the
    /// days of the full period; none when it starts at or after the end.
    pub fn period(&self, n: u32) -> Option<(Date, Date, i64)> {
        if n >= MAX_PERIODS {
            return None;
        }
        let cm = i64::from(self.sub.cycle.months());
        let k = i64::from(n);
        let (from, to, full) = match self.sub.anchor.filter(|a| *a != self.sub.start) {
            Some(a) if n == 0 => (self.sub.start, a, shift(a, -cm).days_until(a)),
            Some(a) => {
                let (f, t) = (shift(a, (k - 1) * cm), shift(a, k * cm));
                (f, t, f.days_until(t))
            }
            None => {
                let (f, t) = (shift(self.sub.start, k * cm), shift(self.sub.start, (k + 1) * cm));
                (f, t, f.days_until(t))
            }
        };
        if from >= self.end_excl() || full <= 0 {
            return None;
        }
        Some((from, to, full))
    }

    /// The period a day falls in.
    pub fn period_of(&self, day: Date) -> Option<u32> {
        (0..MAX_PERIODS).map_while(|n| self.period(n).map(|p| (n, p))).find(|(_, (f, t, _))| *f <= day && day < *t).map(|(n, _)| n)
    }

    pub fn segment_at(&self, day: Date) -> Option<&Segment> {
        self.segments.iter().rev().find(|s| s.from <= day).or(self.segments.first())
    }

    pub fn suspended(&self, day: Date) -> bool {
        self.suspensions.iter().any(|(a, b)| *a <= day && b.is_none_or(|b| day < b))
    }

    pub fn open_suspension(&self) -> Option<Date> {
        self.suspensions.last().filter(|s| s.1.is_none()).map(|s| s.0)
    }

    /// Served pieces of [from, to): cut at price changes, suspensions and term boundaries,
    /// suspended pieces left out.
    fn pieces(&self, from: Date, to: Date) -> Vec<(Date, Date)> {
        let hi = to.min(self.end_excl());
        if from >= hi {
            return Vec::new();
        }
        let mut cuts = vec![from, hi];
        let mut add = |d: Date| {
            if d > from && d < hi {
                cuts.push(d);
            }
        };
        for s in &self.segments {
            add(s.from);
        }
        for (a, b) in &self.suspensions {
            add(*a);
            if let Some(b) = b {
                add(*b);
            }
        }
        for j in 1..self.terms {
            add(self.term_start(j));
        }
        cuts.sort();
        cuts.dedup();
        cuts.windows(2)
            .filter_map(|w| match w {
                [a, b] if !self.suspended(*a) => Some((*a, *b)),
                _ => None,
            })
            .collect()
    }

    /// Fee of period `n` for its days within [lo, hi), rounded per piece.
    pub fn fee_between(&self, n: u32, lo: Date, hi: Date, dd: u32) -> R<Decimal> {
        let Some((from, to, full)) = self.period(n) else { return Ok(Decimal::ZERO) };
        let mut sum = Decimal::ZERO;
        for (a, b) in self.pieces(from.max(lo), to.min(hi)) {
            let Some(sg) = self.segment_at(a) else { continue };
            let per = mul(sg.price, sg.quantity)?;
            let days = a.days_until(b);
            let v = if days == full { per } else { div(mul(per, Decimal::from(days))?, Decimal::from(full))? };
            sum = sum.checked_add(round_to(v, dd)).ok_or(Rejection::Overflow)?;
        }
        Ok(sum)
    }

    /// Fee of period `n` (prorated by days).
    pub fn fee(&self, n: u32, dd: u32) -> R<Decimal> {
        let Some((from, to, _)) = self.period(n) else { return Ok(Decimal::ZERO) };
        self.fee_between(n, from, to, dd)
    }

    /// Fees of term `j` (0-based): the consideration of its performance obligation.
    pub fn term_fees(&self, j: u32, dd: u32) -> R<Decimal> {
        let (lo, hi) = (self.term_start(j), self.term_start(j + 1));
        let mut sum = Decimal::ZERO;
        for n in 0..MAX_PERIODS {
            let Some((from, to, _)) = self.period(n) else { break };
            if to <= lo || from >= hi {
                continue;
            }
            sum = sum.checked_add(self.fee_between(n, lo, hi, dd)?).ok_or(Rejection::Overflow)?;
        }
        Ok(sum)
    }

    /// Apply an event (shared by posting and by the state, so both see the same timeline).
    pub fn apply_step(&mut self, step: &Step) {
        let put = |segments: &mut Vec<Segment>, sg: &Segment| match segments.last_mut() {
            Some(last) if last.from == sg.from => *last = sg.clone(),
            _ => segments.push(sg.clone()),
        };
        match step {
            Step::Change { segment, auto_renew, renewal, .. } => {
                if let Some(sg) = segment {
                    put(&mut self.segments, sg);
                }
                if let Some(a) = auto_renew {
                    self.sub.auto_renew = *a;
                }
                if let Some(r) = renewal {
                    self.sub.renewal = r.clone();
                }
            }
            Step::Cancel(d) => self.end = Some(*d),
            Step::Suspend(d) => self.suspensions.push((*d, None)),
            Step::Resume(d) => {
                if let Some(last) = self.suspensions.last_mut() {
                    last.1 = Some(*d);
                }
            }
            Step::Renew { term, segment } => {
                self.terms = *term;
                if let Some(sg) = segment {
                    put(&mut self.segments, sg);
                }
            }
        }
    }
}

/// Apply a subscription record of document `number` with sign `s` (reversal: -1).
pub(crate) fn apply(map: &mut BTreeMap<String, SubState>, number: &str, rec: &SubRecord, s: Decimal) {
    let pos = s > Decimal::ZERO;
    match rec {
        SubRecord::Created(sub) => {
            if pos {
                let mut x = SubState::new((**sub).clone());
                x.docs.push(number.to_string());
                map.insert(sub.id.clone(), x);
            } else {
                map.remove(&sub.id);
            }
        }
        SubRecord::Usage { subscription, component, period, quantity } => {
            if let Some(x) = map.get_mut(subscription) {
                *x.usage.entry((component.clone(), *period)).or_default() += *quantity * s;
            }
        }
        SubRecord::Billed(b) => {
            let Some(x) = map.get_mut(&b.subscription) else { return };
            for (n, v) in &b.fees {
                if pos {
                    x.fee_billed.insert(*n, *v);
                } else {
                    x.fee_billed.remove(n);
                }
            }
            for n in &b.usage {
                if pos {
                    x.usage_billed.insert(*n);
                } else {
                    x.usage_billed.remove(n);
                }
            }
            if pos {
                x.docs.push(number.to_string());
            } else {
                x.docs.retain(|d| d != number);
            }
        }
        SubRecord::Event(e) => {
            // Events are not reversed (a new event corrects them).
            if !pos {
                return;
            }
            let Some(x) = map.get_mut(&e.subscription) else { return };
            x.apply_step(&e.step);
            for (n, v) in &e.trueup {
                *x.fee_billed.entry(*n).or_default() += *v;
            }
            x.docs.push(number.to_string());
        }
    }
}

// ---------------------------------------------------------------- rating

/// Charge of a component for the quantity of a period: the allowance first, then the tiers.
pub fn rate(c: &UsageComponent, quantity: Decimal, dd: u32) -> R<Decimal> {
    let q = quantity.checked_sub(c.included).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
    if q.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let add = |a: Decimal, b: Decimal| a.checked_add(b).ok_or(Rejection::Overflow);
    let mut sum = Decimal::ZERO;
    match c.rating {
        Rating::Graduated => {
            let mut lower = Decimal::ZERO;
            for t in &c.tiers {
                let upper = t.up_to.map_or(q, |u| u.min(q));
                if upper > lower {
                    sum = add(sum, add(mul(upper - lower, t.price)?, t.flat)?)?;
                }
                match t.up_to {
                    Some(u) if u < q => lower = u,
                    _ => break,
                }
            }
        }
        Rating::Volume => {
            let t = c.tiers.iter().find(|t| t.up_to.is_none_or(|u| q <= u)).ok_or(rej(SubscriptionRejection::Invalid("no tier for the quantity")))?;
            sum = add(mul(q, t.price)?, t.flat)?;
        }
    }
    Ok(round_to(sum, dd))
}

// ---------------------------------------------------------------- reports

/// Subscriptions whose term ends by the date and that renew automatically (renewal run).
pub fn renewals_due(st: &State, date: Date) -> Vec<String> {
    st.sales
        .subscriptions
        .iter()
        .filter(|(_, x)| x.sub.auto_renew && x.end.is_none() && x.term_end().add_days(-1) <= date)
        .map(|(k, _)| k.clone())
        .collect()
}

/// Monthly recurring revenue at a date per active subscription (fixed fee in force per month,
/// document currency); suspended, ended or not yet started subscriptions are left out.
pub fn monthly_recurring(st: &State, date: Date) -> Vec<(String, Decimal)> {
    st.sales
        .subscriptions
        .iter()
        .filter(|(_, x)| x.sub.start <= date && date < x.end_excl() && !x.suspended(date))
        .filter_map(|(k, x)| {
            let sg = x.segment_at(date)?;
            let v = sg.price.checked_mul(sg.quantity)?.checked_div(Decimal::from(x.sub.cycle.months()))?;
            Some((k.clone(), v))
        })
        .collect()
}

// ---------------------------------------------------------------- posting

fn config(cfg: &Config) -> R<&SubscriptionConfig> {
    cfg.sales.subscriptions.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("subscription billing")))
}

fn record_type(cfg: &Config) -> R<String> {
    let c = config(cfg)?;
    match &c.record_doc_type {
        Some(t) if !t.is_empty() => Ok(t.clone()),
        _ if !cfg.sales.record_doc_type.is_empty() => Ok(cfg.sales.record_doc_type.clone()),
        _ => Err(sales_err(SalesRejection::NotConfigured("record document type"))),
    }
}

fn sub_of<'a>(st: &'a State, id: &str) -> R<&'a SubState> {
    st.sales.subscriptions.get(id).ok_or_else(|| rej(SubscriptionRejection::Unknown(id.to_string())))
}

pub(crate) fn post(cfg: &Config, st: &State, r: &SubscriptionRequest) -> R<Draft> {
    config(cfg)?;
    match r {
        SubscriptionRequest::Create(s) => create(cfg, st, s),
        SubscriptionRequest::Usage(u) => usage(cfg, st, u),
        SubscriptionRequest::Bill(b) => bill(cfg, st, b),
        SubscriptionRequest::Change(c) => change(cfg, st, c),
        SubscriptionRequest::Cancel(x) => cancel(cfg, st, x),
        SubscriptionRequest::Suspend(x) => suspend(cfg, st, x),
        SubscriptionRequest::Resume(x) => resume(cfg, st, x),
        SubscriptionRequest::Renew(x) => renew(cfg, st, x),
    }
}

fn amount_ok(x: Decimal) -> bool {
    x.abs() <= crate::engine::MAX_AMOUNT
}

fn renewal_ok(r: &RenewalPrice) -> bool {
    match r {
        RenewalPrice::Same => true,
        RenewalPrice::Uplift(p) => amount_ok(*p) && *p > -Decimal::ONE_HUNDRED,
        RenewalPrice::Price(p) => amount_ok(*p) && *p >= Decimal::ZERO,
    }
}

fn validate(cfg: &Config, s: &Subscription) -> R<()> {
    let bad = |w| Err(rej(SubscriptionRejection::Invalid(w)));
    if s.id.trim().is_empty() {
        return bad("subscription number");
    }
    if s.term_months == 0 || s.term_months > MAX_MONTHS {
        return bad("term in months");
    }
    if s.price < Decimal::ZERO || !amount_ok(s.price) {
        return bad("price");
    }
    if s.quantity <= Decimal::ZERO || !amount_ok(s.quantity) {
        return bad("quantity");
    }
    if !renewal_ok(&s.renewal) {
        return bad("renewal price");
    }
    if !s.start.valid() || !s.date.valid() {
        return bad("date");
    }
    if let Some(a) = s.anchor {
        if !a.valid() || a <= s.start || a > shift(s.start, i64::from(s.cycle.months())) {
            return bad("billing anchor (after the start, within one cycle)");
        }
    }
    decimals(cfg, &s.currency)?;
    let mut ids = BTreeSet::new();
    for c in &s.components {
        if !ids.insert(c.id.as_str()) {
            return bad("component listed twice");
        }
        if c.tiers.is_empty() || c.included < Decimal::ZERO || !amount_ok(c.included) {
            return bad("usage tiers");
        }
        let mut last = Decimal::ZERO;
        for (i, t) in c.tiers.iter().enumerate() {
            if t.price < Decimal::ZERO || t.flat < Decimal::ZERO || !amount_ok(t.price) || !amount_ok(t.flat) {
                return bad("usage tiers");
            }
            match t.up_to {
                Some(u) if u > last && amount_ok(u) && i + 1 < c.tiers.len() => last = u,
                None if i + 1 == c.tiers.len() => {}
                _ => return bad("usage tiers (ascending bounds, the last without a bound)"),
            }
        }
        if let Some(a) = &c.account {
            if !cfg.accounts.contains_key(a) {
                return Err(Rejection::UnknownAccount(a.clone()));
            }
        }
    }
    if !cfg.accounts.contains_key(&s.revenue_account) {
        return Err(Rejection::UnknownAccount(s.revenue_account.clone()));
    }
    match cfg.partners.get(&s.customer) {
        Some(p) if p.kind == AccountKind::Customer && p.account.is_some() => Ok(()),
        _ => Err(Rejection::PartnerRequired(s.customer.clone())),
    }
}

/// Performance obligations of a contract subscription: one per term, over time from the term's
/// start for its months, priced (and sold) at the term's fees.
fn obligations(cfg: &Config, x: &SubState) -> R<Vec<Obligation>> {
    let dd = decimals(cfg, &x.sub.currency)?;
    let mut out = Vec::new();
    for j in 0..x.terms {
        let fees = x.term_fees(j, dd)?;
        out.push(Obligation {
            id: format!("{}-T{}", x.sub.id, j + 1),
            description: format!("Subscription {} term {}", x.sub.id, j + 1),
            ssp: fees,
            method: Method::Time { start: x.term_start(j), months: x.sub.term_months },
            revenue_account: x.sub.revenue_account.clone(),
            items: Vec::new(),
            price: Some(fees),
            expected_end: None,
            agent: None,
            cost_account: None,
            returns: None,
            repurchase: None,
            breakage: None,
        });
    }
    Ok(out)
}

fn create(cfg: &Config, st: &State, s: &Subscription) -> R<Draft> {
    if st.sales.subscriptions.contains_key(&s.id) {
        return Err(rej(SubscriptionRejection::Exists(s.id.clone())));
    }
    validate(cfg, s)?;
    let x = SubState::new(s.clone());
    let revenue = match &s.contract {
        Some(cid) => {
            if cfg.contracts.billing_clearing.is_empty() {
                return Err(sales_err(SalesRejection::NotConfigured("billing clearing account of revenue contracts")));
            }
            let c = Contract {
                id: cid.clone(),
                customer: s.customer.clone(),
                date: s.date,
                orders: Vec::new(),
                obligations: obligations(cfg, &x)?,
                price: None,
                discount_to: Vec::new(),
                variable: Vec::new(),
                financing: None,
                collectable: true,
                currency: (s.currency != cfg.local_currency).then(|| s.currency.clone()),
                origin: None,
                fees: Vec::new(),
            };
            crate::revenue::post(cfg, st, &RevenueRequest::Create(Box::new(c)))?.revenue
        }
        None => None,
    };
    Ok(Draft {
        doc_type: record_type(cfg)?,
        date: s.date,
        currency: s.currency.clone(),
        text: format!("Subscription {} for {}", s.id, s.customer),
        reference: Some(s.id.clone()),
        sales: Some(SalesRecord::Subscription(Box::new(SubRecord::Created(Box::new(s.clone()))))),
        revenue,
        ..Draft::default()
    })
}

fn usage(cfg: &Config, st: &State, u: &UsageReading) -> R<Draft> {
    let x = sub_of(st, &u.subscription)?;
    if !x.sub.components.iter().any(|c| c.id == u.component) {
        return Err(rej(SubscriptionRejection::UnknownComponent(u.component.clone())));
    }
    if u.quantity.is_zero() || !amount_ok(u.quantity) {
        return Err(Rejection::NotPositive("quantity"));
    }
    if u.used_on < x.sub.start || u.used_on >= x.end_excl() || x.suspended(u.used_on) {
        return Err(rej(SubscriptionRejection::BadDate(u.used_on)));
    }
    let n = x.period_of(u.used_on).ok_or(rej(SubscriptionRejection::BadDate(u.used_on)))?;
    if x.usage_billed.contains(&n) {
        return Err(rej(SubscriptionRejection::UsageBilled { component: u.component.clone(), period: n }));
    }
    let have = x.usage.get(&(u.component.clone(), n)).copied().unwrap_or_default();
    if have.checked_add(u.quantity).ok_or(Rejection::Overflow)? < Decimal::ZERO {
        return Err(Rejection::NotPositive("usage of the period"));
    }
    Ok(Draft {
        doc_type: record_type(cfg)?,
        date: u.date,
        currency: x.sub.currency.clone(),
        text: format!("Usage {} {} of {}", u.quantity, u.component, u.subscription),
        reference: Some(u.subscription.clone()),
        sales: Some(SalesRecord::Subscription(Box::new(SubRecord::Usage {
            subscription: u.subscription.clone(),
            component: u.component.clone(),
            period: n,
            quantity: u.quantity,
        }))),
        ..Draft::default()
    })
}

/// Lines of a subscription document: charges (positive = billed) with their tax.
struct Out<'a> {
    fx: Fx<'a>,
    lines: Vec<Line>,
    taxes: super::taxes::TaxAcc,
    net: Decimal,
    dd: u32,
}

impl Out<'_> {
    #[allow(clippy::too_many_arguments)]
    fn charge(
        &mut self,
        cfg: &Config,
        account: &str,
        assignment: Option<&str>,
        amount: Decimal,
        code: Option<&str>,
        date: Date,
        text: String,
    ) -> R<()> {
        if amount.is_zero() {
            return Ok(());
        }
        let mut l = new_line(LineRole::Sales, account.to_string());
        self.fx.fill(&mut l, -amount)?;
        l.assignment = assignment.map(str::to_string);
        l.text = Some(text);
        if let Some(c) = code {
            let parts = super::taxes::parts(cfg, c, amount.abs(), self.dd, date)?;
            self.taxes.add(&parts, if amount < Decimal::ZERO { Decimal::NEGATIVE_ONE } else { Decimal::ONE });
        }
        self.lines.push(l);
        self.net = self.net.checked_add(amount).ok_or(Rejection::Overflow)?;
        Ok(())
    }
}

/// Fee account of the subscription: the contract's billing clearing (assigned to the
/// contract) or the revenue account.
fn fee_account<'a>(cfg: &'a Config, x: &'a SubState) -> (&'a str, Option<&'a str>) {
    match &x.sub.contract {
        Some(c) => (cfg.contracts.billing_clearing.as_str(), Some(c.as_str())),
        None => (x.sub.revenue_account.as_str(), None),
    }
}

/// The document: customer line for the total, tax lines and items; a record without lines
/// when nothing is charged.
#[allow(clippy::too_many_arguments)]
fn finish(
    cfg: &Config,
    x: &SubState,
    mut out: Out<'_>,
    date: Date,
    text: String,
    kind: Option<crate::tax::GstDocKind>,
    rec: SubRecord,
    revenue: Option<RevenueRecord>,
) -> R<(Draft, Decimal)> {
    let (tax_lines, tax_items) = out.taxes.emit(cfg, &out.fx, date, kind)?;
    let tax = out.taxes.total();
    out.lines.extend(tax_lines);
    let others = out.lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let credit = out.net.checked_add(tax).ok_or(Rejection::Overflow)? < Decimal::ZERO;
    let c = config(cfg)?;
    let doc_type = if out.lines.is_empty() {
        record_type(cfg)?
    } else if credit {
        c.credit_doc_type.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| c.doc_type.clone())
    } else {
        c.doc_type.clone()
    };
    if doc_type.is_empty() {
        return Err(sales_err(SalesRejection::NotConfigured("subscription document type")));
    }
    let mut lines = out.lines;
    if !lines.is_empty() {
        let partner = cfg.partners.get(&x.sub.customer).ok_or_else(|| Rejection::PartnerRequired(x.sub.customer.clone()))?;
        let recon = partner.account.clone().ok_or_else(|| Rejection::PartnerRequired(x.sub.customer.clone()))?;
        let mut l = new_line(LineRole::Customer, recon);
        l.partner = Some(x.sub.customer.clone());
        (l.doc, l.local, l.group) = (-others.0, -others.1, -others.2);
        l.terms = x.sub.terms.clone();
        l.assignment = Some(x.sub.id.clone());
        l.text = Some(format!("subscription {}", x.sub.id));
        lines.push(l);
    }
    let tax_data = if tax_items.is_empty() { None } else { Some(super::taxes::tax_data(cfg, date, &x.sub.customer, None, kind)) };
    Ok((
        Draft {
            doc_type,
            date,
            currency: x.sub.currency.clone(),
            text,
            reference: Some(x.sub.id.clone()),
            lines,
            tax_items,
            tax_data,
            sales: Some(SalesRecord::Subscription(Box::new(rec))),
            revenue,
            ..Draft::default()
        },
        tax,
    ))
}

fn out_for<'a>(cfg: &'a Config, x: &'a SubState, date: Date) -> R<Out<'a>> {
    let c = config(cfg)?;
    Ok(Out {
        fx: Fx::new(cfg, &c.doc_type, &x.sub.currency, date, None)?,
        lines: Vec::new(),
        taxes: super::taxes::TaxAcc::default(),
        net: Decimal::ZERO,
        dd: decimals(cfg, &x.sub.currency)?,
    })
}

fn bill(cfg: &Config, st: &State, b: &SubscriptionBilling) -> R<Draft> {
    let x = sub_of(st, &b.subscription)?;
    let mut out = out_for(cfg, x, b.date)?;
    let dd = out.dd;
    let (fee_acc, assign) = fee_account(cfg, x);
    let (mut fees, mut used, mut charges) = (Vec::new(), Vec::new(), Vec::new());
    let e = x.end_excl();
    for n in 0..MAX_PERIODS {
        let Some((from, to, _)) = x.period(n) else { break };
        if from > b.date {
            break;
        }
        let last = to.min(e).add_days(-1);
        let due = match x.sub.timing {
            Timing::Advance => true,
            Timing::Arrears => b.date >= last,
        };
        if due && !x.fee_billed.contains_key(&n) {
            let v = x.fee(n, dd)?;
            let text = format!("{} {} {from} to {last}", x.sub.id, x.segment_at(from).map(|s| s.plan.as_str()).unwrap_or_default());
            out.charge(cfg, fee_acc, assign, v, x.sub.tax_code.as_deref(), b.date, text)?;
            fees.push((n, v));
            charges.push(ChargeLine { period: n, component: None, quantity: None, amount: v });
        }
        if !x.sub.components.is_empty() && b.date >= last && !x.usage_billed.contains(&n) {
            used.push(n);
            for c in &x.sub.components {
                let q = x.usage.get(&(c.id.clone(), n)).copied().unwrap_or_default();
                let v = rate(c, q, dd)?;
                let acc = c.account.as_deref().unwrap_or(&x.sub.revenue_account);
                let code = c.tax_code.as_deref().or(x.sub.tax_code.as_deref());
                out.charge(cfg, acc, None, v, code, b.date, format!("{} usage {} {q} {from} to {last}", x.sub.id, c.id))?;
                charges.push(ChargeLine { period: n, component: Some(c.id.clone()), quantity: Some(q), amount: v });
            }
        }
    }
    if fees.is_empty() && used.is_empty() {
        return Err(rej(SubscriptionRejection::NothingDue));
    }
    let net = out.net;
    let mut rec = BillRecord { subscription: x.sub.id.clone(), fees, usage: used, charges, net, tax: Decimal::ZERO };
    let probe = SubRecord::Billed(Box::new(rec.clone()));
    let text = format!("Subscription billing {} to {}", x.sub.id, b.date);
    let (mut d, tax) = finish(cfg, x, out, b.date, text, None, probe, None)?;
    rec.tax = tax;
    d.sales = Some(SalesRecord::Subscription(Box::new(SubRecord::Billed(Box::new(rec)))));
    Ok(d)
}

/// Post an event: the timeline after it, the true-up of every billed period, the contract
/// modification of a contract subscription.
fn event(cfg: &Config, st: &State, x: &SubState, date: Date, step: Step, mod_at: Option<(Date, ModKind)>) -> R<Draft> {
    let mut after = x.clone();
    after.apply_step(&step);
    let mut out = out_for(cfg, x, date)?;
    let dd = out.dd;
    let (fee_acc, assign) = fee_account(cfg, x);
    let mut trueup = Vec::new();
    for (n, billed) in &x.fee_billed {
        let v = after.fee(*n, dd)?;
        let delta = v.checked_sub(*billed).ok_or(Rejection::Overflow)?;
        if !delta.is_zero() {
            let text = match x.period(*n) {
                Some((f, _, _)) => format!("{} true-up of the period from {f}", x.sub.id),
                None => format!("{} true-up", x.sub.id),
            };
            out.charge(cfg, fee_acc, assign, delta, x.sub.tax_code.as_deref(), date, text)?;
            trueup.push((*n, delta));
        }
    }
    let revenue = match (&x.sub.contract, mod_at) {
        (Some(cid), Some((at, kind))) => contract_change(cfg, st, cid, &after, at, kind)?,
        _ => None,
    };
    let kind = match out.net.cmp(&Decimal::ZERO) {
        std::cmp::Ordering::Less => Some(crate::tax::GstDocKind::CreditNote),
        std::cmp::Ordering::Greater => Some(crate::tax::GstDocKind::DebitNote),
        std::cmp::Ordering::Equal => None,
    };
    let net = out.net;
    let mut rec = EventRecord { subscription: x.sub.id.clone(), step, trueup, net, tax: Decimal::ZERO };
    let probe = SubRecord::Event(Box::new(rec.clone()));
    let text = format!("Subscription {} {}", x.sub.id, step_name(&rec.step));
    let (mut d, tax) = finish(cfg, x, out, date, text, kind, probe, revenue)?;
    rec.tax = tax;
    d.sales = Some(SalesRecord::Subscription(Box::new(SubRecord::Event(Box::new(rec)))));
    Ok(d)
}

fn step_name(s: &Step) -> &'static str {
    match s {
        Step::Change { .. } => "change",
        Step::Cancel(_) => "cancellation",
        Step::Suspend(_) => "suspension",
        Step::Resume(_) => "resumption",
        Step::Renew { .. } => "renewal",
    }
}

/// Contract modification for the timeline after an event: obligations whose fees changed
/// (and new terms) prospectively, or the termination.
fn contract_change(cfg: &Config, st: &State, cid: &str, after: &SubState, at: Date, kind: ModKind) -> R<Option<RevenueRecord>> {
    let cs = crate::revenue::contract_of(st, cid)?;
    let (mut add, mut change) = (Vec::new(), Vec::new());
    if kind != ModKind::Terminate {
        for o in obligations(cfg, after)? {
            match cs.contract.obligations.iter().find(|x| x.id == o.id) {
                Some(x) if x.price == o.price && x.ssp == o.ssp => {}
                Some(x) => change.push(Obligation { price: o.price, ssp: o.ssp, ..x.clone() }),
                None => add.push(o),
            }
        }
        if add.is_empty() && change.is_empty() {
            return Ok(None);
        }
    }
    let m = Modification {
        contract: cid.to_string(),
        date: at,
        kind,
        price: None,
        add,
        change,
        orders: Vec::new(),
        variable: Vec::new(),
        collectable: None,
        discount_to: None,
        new_contract: None,
    };
    let mut rec = crate::revenue::post(cfg, st, &RevenueRequest::Modify(Box::new(m)))?.revenue;
    if kind == ModKind::Terminate {
        if let Some(RevenueRecord::Modification(mr)) = rec.as_mut() {
            earned_at_termination(cfg, after, &mut mr.bases)?;
        }
    }
    Ok(rec)
}

/// Revenue a terminated contract subscription keeps per obligation: the fees of the days served
/// (the term's fees after the cancellation), not the time elapsed by months and days of the
/// month. Every service up to the cancellation is transferred and the customer owes exactly
/// these fees (Ind AS 115 / IFRS 15: revenue = consideration for the services transferred), so
/// the terminated contract ends without contract asset or liability once its billings are
/// taken over; quarterly and annual cycles, which prorate by days of the billing period, leave
/// no residual (monthly cycles gave the same amount already).
fn earned_at_termination(cfg: &Config, after: &SubState, bases: &mut [(String, Decimal, Decimal)]) -> R<()> {
    let earned = obligations(cfg, after)?;
    for (o, b, _) in bases.iter_mut() {
        if let Some(p) = earned.iter().find(|x| x.id == *o).and_then(|x| x.price) {
            *b = p;
        }
    }
    Ok(())
}

/// Checks of an effective date: not cancelled, within [lower, end), and for a contract
/// subscription at the latest the day after posting. Returns the modification date.
fn effective_ok(x: &SubState, date: Date, eff: Date, lower: Date, upper_incl: bool) -> R<Date> {
    if x.end.is_some() {
        return Err(rej(SubscriptionRejection::Cancelled(x.sub.id.clone())));
    }
    let e = x.end_excl();
    if !eff.valid() || eff < lower || eff > e || (eff == e && !upper_incl) {
        return Err(rej(SubscriptionRejection::BadDate(eff)));
    }
    let at = eff.add_days(-1);
    if x.sub.contract.is_some() && at > date {
        return Err(rej(SubscriptionRejection::FutureEffective(eff)));
    }
    Ok(at)
}

fn change(cfg: &Config, st: &State, c: &SubscriptionChange) -> R<Draft> {
    let x = sub_of(st, &c.subscription)?;
    let eff = c.effective.unwrap_or(c.date);
    let last = x.segments.last().map_or(x.sub.start, |s| s.from);
    let at = effective_ok(x, c.date, eff, last.max(x.sub.start), false)?;
    let priced = c.plan.is_some() || c.price.is_some() || c.quantity.is_some();
    if !priced && c.auto_renew.is_none() && c.renewal.is_none() {
        return Err(Rejection::NothingToChange);
    }
    let segment = if priced {
        let cur = x.segment_at(eff).ok_or(rej(SubscriptionRejection::Invalid("no price in force")))?;
        let sg = Segment {
            from: eff,
            plan: c.plan.clone().unwrap_or_else(|| cur.plan.clone()),
            price: c.price.unwrap_or(cur.price),
            quantity: c.quantity.unwrap_or(cur.quantity),
        };
        if sg.price < Decimal::ZERO || !amount_ok(sg.price) {
            return Err(rej(SubscriptionRejection::Invalid("price")));
        }
        if sg.quantity <= Decimal::ZERO || !amount_ok(sg.quantity) {
            return Err(rej(SubscriptionRejection::Invalid("quantity")));
        }
        Some(sg)
    } else {
        None
    };
    if c.renewal.as_ref().is_some_and(|r| !renewal_ok(r)) {
        return Err(rej(SubscriptionRejection::Invalid("renewal price")));
    }
    let step = Step::Change { from: eff, segment, auto_renew: c.auto_renew, renewal: c.renewal.clone() };
    event(cfg, st, x, c.date, step, priced.then_some((at, ModKind::Prospective)))
}

fn cancel(cfg: &Config, st: &State, r: &SubscriptionStep) -> R<Draft> {
    let x = sub_of(st, &r.subscription)?;
    let eff = r.effective.unwrap_or(r.date);
    let at = effective_ok(x, r.date, eff, x.sub.start, true)?;
    event(cfg, st, x, r.date, Step::Cancel(eff), Some((at, ModKind::Terminate)))
}

fn suspend(cfg: &Config, st: &State, r: &SubscriptionStep) -> R<Draft> {
    let x = sub_of(st, &r.subscription)?;
    if x.open_suspension().is_some() {
        return Err(rej(SubscriptionRejection::AlreadySuspended));
    }
    let eff = r.effective.unwrap_or(r.date);
    let lower = x.suspensions.last().and_then(|s| s.1).unwrap_or(x.sub.start).max(x.sub.start);
    let at = effective_ok(x, r.date, eff, lower, false)?;
    event(cfg, st, x, r.date, Step::Suspend(eff), Some((at, ModKind::Prospective)))
}

fn resume(cfg: &Config, st: &State, r: &SubscriptionStep) -> R<Draft> {
    let x = sub_of(st, &r.subscription)?;
    let from = x.open_suspension().ok_or(rej(SubscriptionRejection::NotSuspended))?;
    let eff = r.effective.unwrap_or(r.date);
    let at = effective_ok(x, r.date, eff, from.add_days(1), true)?;
    event(cfg, st, x, r.date, Step::Resume(eff), Some((at, ModKind::Prospective)))
}

fn renew(cfg: &Config, st: &State, r: &SubscriptionStep) -> R<Draft> {
    let x = sub_of(st, &r.subscription)?;
    if x.end.is_some() {
        return Err(rej(SubscriptionRejection::Cancelled(x.sub.id.clone())));
    }
    let end = x.term_end();
    let at = end.add_days(-1);
    if r.date < at {
        return Err(rej(SubscriptionRejection::RenewalNotDue(at)));
    }
    let term = x.terms.checked_add(1).ok_or(Rejection::Overflow)?;
    if u64::from(term) * u64::from(x.sub.term_months) > u64::from(MAX_MONTHS) {
        return Err(rej(SubscriptionRejection::Invalid("too many renewals")));
    }
    let dd = decimals(cfg, &x.sub.currency)?;
    let cur = x.segment_at(at).ok_or(rej(SubscriptionRejection::Invalid("no price in force")))?;
    let price = match &x.sub.renewal {
        RenewalPrice::Same => cur.price,
        RenewalPrice::Uplift(p) => round_to(mul(cur.price, Decimal::ONE + *p / Decimal::ONE_HUNDRED)?, dd),
        RenewalPrice::Price(p) => *p,
    };
    let segment = (price != cur.price).then(|| Segment { from: end, plan: cur.plan.clone(), price, quantity: cur.quantity });
    event(cfg, st, x, r.date, Step::Renew { term, segment }, Some((at, ModKind::Prospective)))
}

/// Only the latest billing of a subscription is reversed (its periods are billed again);
/// creation, usage and events are corrected by a new record.
pub(crate) fn reversal_allowed(st: &State, d: &Document, rec: &SubRecord) -> R<()> {
    let blocked = |reason: &'static str| Err(Rejection::ReversalBlocked { document: d.number.clone(), reason });
    match rec {
        SubRecord::Created(_) => blocked("a subscription is ended by a cancellation"),
        SubRecord::Usage { .. } => blocked("usage is corrected by a negative reading"),
        SubRecord::Event(_) => blocked("a subscription event is corrected by a new event"),
        SubRecord::Billed(b) => {
            let latest = st.sales.subscriptions.get(&b.subscription).and_then(|x| x.docs.last()).is_some_and(|n| *n == d.number);
            if !latest || d.lines.is_empty() {
                return blocked("only the latest billing of a subscription is reversed");
            }
            Ok(())
        }
    }
}
