//! Accrual objects (the general-ledger spec GL-195 to GL-199): contracts or other objects whose total
//! amount is spread over the months of their term, straight-line or by a plan of weights. A
//! periodic run posts, per object, the difference between what should be accrued up to the run
//! month and what is accrued: so a change of the total (a new version) is caught up in the next
//! run (true-up), a skipped month is caught up too, and a reversed run is posted again by the
//! next one. Completion reverses the accrued balance at the values booked (e.g. when the actual
//! invoice arrives).
//!
//! Country neutral and off unless configured (`Config.accrual_objects`). The module plans
//! balanced `Request::Journal`s that the caller posts; it keeps no state of its own. Every line
//! carries the object's key `AO:<id>` in the assignment, so the documents are the register and
//! `check::audit` covers them as ordinary journals.

use crate::engine::{decimals, round_to};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Accrual objects of the company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccrualObjects {
    /// Document type of the planned journals.
    pub doc_type: String,
    pub objects: BTreeMap<String, AccrualObject>,
}

/// How the total is spread over the months of the term.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Spread {
    /// Equal share per month of the term.
    #[default]
    StraightLine,
    /// By the weights of the version's plan (months without a weight get nothing).
    Plan,
}

/// One accrual object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccrualObject {
    #[serde(default)]
    pub description: String,
    pub currency: String,
    /// First and last month of the term (any day of the month).
    pub start: Date,
    pub end: Date,
    #[serde(default)]
    pub spread: Spread,
    /// Versions of the total, each valid from its date (the latest valid at the run date
    /// applies).
    pub versions: Vec<AccrualVersion>,
    /// Debited by a positive accrual (e.g. the expense); credited back by a reversal.
    pub debit_account: String,
    /// Credited by a positive accrual (e.g. accrued expenses, or prepaid expenses released).
    pub credit_account: String,
    #[serde(default)]
    pub cost_center: Option<String>,
}

/// Total of an object valid from a date, with the plan weights for `Spread::Plan`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccrualVersion {
    pub from: Date,
    pub total: Decimal,
    #[serde(default)]
    pub plan: Vec<PlanWeight>,
}

/// Weight of a month in a plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanWeight {
    pub year: i32,
    pub month: u32,
    pub weight: Decimal,
}

/// Key of an object on its lines (assignment and reference).
pub fn key(id: &str) -> String {
    format!("AO:{id}")
}

/// Reference of the completion document of an object.
pub fn completion_reference(id: &str) -> String {
    format!("AO:{id}:END")
}

fn invalid(text: &str) -> Rejection {
    Rejection::Accrual(text.to_string())
}

fn settings(cfg: &Config) -> R<&AccrualObjects> {
    cfg.accrual_objects.as_ref().ok_or_else(|| invalid("accrual objects are not configured"))
}

fn object<'a>(cfg: &'a Config, id: &str) -> R<&'a AccrualObject> {
    settings(cfg)?.objects.get(id).ok_or_else(|| invalid("unknown accrual object"))
}

fn month_no(d: Date) -> i64 {
    i64::from(d.y) * 12 + i64::from(d.m)
}

/// Accrued so far: (document currency, company currency, group currency) on the credit
/// account, credit positive, from every document carrying the object's key.
pub fn accrued(cfg: &Config, st: &State, id: &str) -> R<(Decimal, Decimal, Decimal)> {
    let o = object(cfg, id)?;
    let k = key(id);
    let mut out = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in d.lines.iter().filter(|l| l.account == o.credit_account && l.assignment.as_deref() == Some(k.as_str())) {
            if d.line_currency(l) == o.currency {
                out.0 -= l.doc;
            }
            out.1 -= l.local;
            out.2 -= l.group;
        }
    }
    Ok(out)
}

/// The object was completed (a completion document that is not reversed).
pub fn completed(st: &State, id: &str) -> bool {
    let r = completion_reference(id);
    st.documents.values().any(|d| d.reference.as_deref() == Some(r.as_str()) && d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// What should be accrued up to the end of the month of `date` (document currency): the valid
/// version's total times the share of the months (or plan weights) up to that month; the whole
/// total from the last month of the term on.
pub fn target(cfg: &Config, id: &str, date: Date) -> R<Decimal> {
    let o = object(cfg, id)?;
    let dp = decimals(cfg, &o.currency)?;
    if !o.start.valid() || !o.end.valid() || month_no(o.end) < month_no(o.start) {
        return Err(invalid("the term ends before it starts"));
    }
    let v = o.versions.iter().filter(|v| v.from <= date).max_by_key(|v| v.from).ok_or_else(|| invalid("no total valid at the date"))?;
    if round_to(v.total, dp) != v.total {
        return Err(Rejection::TooManyDecimals { currency: o.currency.clone(), amount: v.total });
    }
    let (first, last, now) = (month_no(o.start), month_no(o.end), month_no(date));
    if now < first {
        return Ok(Decimal::ZERO);
    }
    if now >= last {
        return Ok(v.total);
    }
    let (done, all) = match o.spread {
        Spread::StraightLine => (Decimal::from(now - first + 1), Decimal::from(last - first + 1)),
        Spread::Plan => {
            if v.plan.iter().any(|p| p.weight < Decimal::ZERO) {
                return Err(invalid("plan weights cannot be negative"));
            }
            let inside = |p: &&PlanWeight| (first..=last).contains(&(i64::from(p.year) * 12 + i64::from(p.month)));
            let all: Decimal = v.plan.iter().filter(inside).map(|p| p.weight).sum();
            let done: Decimal = v.plan.iter().filter(inside).filter(|p| i64::from(p.year) * 12 + i64::from(p.month) <= now).map(|p| p.weight).sum();
            (done, all)
        }
    };
    if all <= Decimal::ZERO {
        return Err(invalid("the plan has no weight in the term"));
    }
    let share = v.total.checked_mul(done).and_then(|x| x.checked_div(all)).ok_or_else(|| invalid("amount out of range"))?;
    Ok(round_to(share, dp))
}

fn journal(cfg: &Config, o: &AccrualObject, date: Date, text: String, reference: String, lines: Vec<JournalLine>) -> R<Request> {
    Ok(Request::Journal(Journal {
        doc_type: settings(cfg)?.doc_type.clone(),
        date,
        currency: o.currency.clone(),
        text,
        lines,
        import: false,
        reference: Some(reference),
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }))
}

/// The periodic run of one object for the month of `date`, posted on `date` (GL-195..197):
/// Dr debit account / Cr credit account by the difference between the target and what is
/// accrued; a negative difference posts the other way. None when nothing is to be posted.
pub fn run(cfg: &Config, st: &State, id: &str, date: Date) -> R<Option<Request>> {
    let o = object(cfg, id)?;
    if completed(st, id) {
        return Err(invalid("the accrual object is completed"));
    }
    let delta = target(cfg, id, date)? - accrued(cfg, st, id)?.0;
    if delta.is_zero() {
        return Ok(None);
    }
    let k = key(id);
    let line = |account: &str, amount: Decimal, cc: Option<String>| JournalLine {
        account: account.to_string(),
        amount,
        cost_center: cc,
        assignment: Some(k.clone()),
        ..Default::default()
    };
    let lines = vec![line(&o.debit_account, delta, o.cost_center.clone()), line(&o.credit_account, -delta, None)];
    let text = format!("Accrual object {id} {:04}-{:02}", date.y, date.m);
    journal(cfg, o, date, text, k.clone(), lines).map(Some)
}

/// The periodic run of every object not completed, in id order (objects with nothing to post
/// are left out).
pub fn run_all(cfg: &Config, st: &State, date: Date) -> R<Vec<(String, Request)>> {
    let mut out = Vec::new();
    for id in settings(cfg)?.objects.keys() {
        if completed(st, id) {
            continue;
        }
        if let Some(r) = run(cfg, st, id, date)? {
            out.push((id.clone(), r));
        }
    }
    Ok(out)
}

/// Completion of an object (GL-198): the accrued balance is reversed, Dr credit account / Cr
/// debit account, at the values booked in every currency (no exchange difference left on the
/// credit account); no further run is planned for it.
pub fn complete(cfg: &Config, st: &State, id: &str, date: Date) -> R<Request> {
    let o = object(cfg, id)?;
    if completed(st, id) {
        return Err(invalid("the accrual object is completed"));
    }
    let (doc, local, group) = accrued(cfg, st, id)?;
    if doc.is_zero() && local.is_zero() && group.is_zero() {
        return Err(Rejection::NothingToPost);
    }
    let k = key(id);
    // The group amounts (and in another currency the company amounts) are typed at the values
    // booked, so the credit account keeps no exchange remainder in any currency.
    let foreign = o.currency != cfg.local_currency;
    let line = |account: &str, sign: Decimal, cc: Option<String>| JournalLine {
        account: account.to_string(),
        amount: doc * sign,
        local: foreign.then_some(local * sign),
        group: Some(group * sign),
        cost_center: cc,
        assignment: Some(k.clone()),
        ..Default::default()
    };
    let lines = vec![line(&o.credit_account, Decimal::ONE, None), line(&o.debit_account, Decimal::NEGATIVE_ONE, o.cost_center.clone())];
    let j = journal(cfg, o, date, format!("Accrual object {id} completed"), completion_reference(id), lines)?;
    match j {
        Request::Journal(j) => Ok(Request::Gl(crate::gl::model::GlRequest::Entry(crate::gl::model::Entry::new(j)))),
        other => Ok(other),
    }
}

/// One object in the register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterRow {
    pub id: String,
    pub currency: String,
    /// Total of the version valid at the date.
    pub total: Decimal,
    /// What should be accrued up to the date's month.
    pub target: Decimal,
    /// Accrued (document currency) and in company currency.
    pub accrued: Decimal,
    pub accrued_local: Decimal,
    /// Still to accrue over the rest of the term (total - accrued).
    pub remaining: Decimal,
    pub completed: bool,
}

/// Register of the objects at a date (GL-199).
pub fn register(cfg: &Config, st: &State, date: Date) -> R<Vec<RegisterRow>> {
    let mut out = Vec::new();
    for (id, o) in &settings(cfg)?.objects {
        let total = o.versions.iter().filter(|v| v.from <= date).max_by_key(|v| v.from).map_or(Decimal::ZERO, |v| v.total);
        let target = if total.is_zero() && o.versions.iter().all(|v| v.from > date) { Decimal::ZERO } else { target(cfg, id, date)? };
        let (doc, local, _) = accrued(cfg, st, id)?;
        out.push(RegisterRow {
            id: id.clone(),
            currency: o.currency.clone(),
            total,
            target,
            accrued: doc,
            accrued_local: local,
            remaining: total - doc,
            completed: completed(st, id),
        });
    }
    Ok(out)
}

/// The register against an account (GL-199): company-currency balance of the account (credit
/// positive), the part carried by accrual objects, and the rest posted without an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reconciliation {
    pub account: String,
    pub balance: Decimal,
    pub objects: Decimal,
    pub other: Decimal,
}

pub fn reconcile(cfg: &Config, st: &State, account: &str) -> R<Reconciliation> {
    let s = settings(cfg)?;
    let mut objects = Decimal::ZERO;
    for (id, o) in &s.objects {
        if o.credit_account == account {
            objects += accrued(cfg, st, id)?.1;
        }
    }
    let balance = -st.balance(account).local;
    Ok(Reconciliation { account: account.to_string(), balance, objects, other: balance - objects })
}
