//! Payroll posting interface (the payroll spec).
//!
//! The kernel does not calculate payroll: it receives the result of a payroll period (wage
//! types per employee with their cost assignment) and posts it. Each wage type has a kind and
//! symbolic accounts; the company maps the symbolic accounts to its G/L accounts, optionally per
//! employee grouping. One posting run gives one document:
//!
//! * earnings: debit the expense account, distributed over cost centres, orders and WBS
//!   elements by the employee's (or the wage's own) percentages;
//! * deductions (tax withheld, social security, pension, union dues, loan instalments to a
//!   lender): credit the liability, as an open item of the authority or third party when the
//!   account is a vendor account, due a configured number of days after the period end;
//! * employer contributions: debit expense (distributed), credit the liability (payee item);
//! * recoveries of advances and loans: credit the receivable; an open advance item named in
//!   the result is cleared when the recovery covers it exactly;
//! * net pay: earnings less deductions and recoveries, credited to the employee (one open item
//!   per employee on a vendor account, or a G/L payable, optionally summarised), due on the pay
//!   date, and paid by the payment run like any vendor item.
//!
//! A recalculation (retro run) of a period already posted posts only the difference between the
//! new result and what was posted for that period, per employee, wage type, account and cost
//! object, in the run's own (later) posting period. A run is reversed as one unit with the
//! ordinary reversal of its document. The posted amounts per period are kept in a register
//! (`PayrollState`) re-derived from the documents and audited against their lines.
//!
//! Country formulas (tax, social security, gratuity) stay in the payroll system or in a
//! compliance pack: the kernel only receives their results.

use crate::engine::{account, decimals, new_line, round_to, to_group, translate, Draft, MAX_AMOUNT};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn default_doc_type() -> String {
    "JE".to_string()
}

fn invalid(s: impl Into<String>) -> Rejection {
    Rejection::PayrollInvalid(s.into())
}

// ---------------------------------------------------------------- configuration

/// What a wage type does in the posting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum WageKind {
    /// Part of gross pay: debit expense (cost assignment).
    Earning,
    /// Withheld from the employee and owed to an authority or third party: credit liability.
    Deduction,
    /// Recovery of an advance or loan given to the employee: credit the receivable.
    Recovery,
    /// Paid by the employer on top of gross pay: debit expense, credit liability.
    EmployerContribution,
    /// Net pay as calculated by the payroll system: checked against the kernel's own net pay,
    /// not posted separately.
    NetPay,
    /// Information only (totals, bases, days): not posted.
    Statistical,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WageType {
    pub kind: WageKind,
    /// Symbolic account of the debit side (earning, employer contribution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expense: Option<String>,
    /// Symbolic account of the credit side (deduction, employer contribution: liability;
    /// recovery: receivable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liability: Option<String>,
    /// Payee of the liability (authority, fund, union, lender) when the liability account is a
    /// vendor account; a wage line may name another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    /// The payee's item falls due this many days after the period end; none: on the pay date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_days: Option<u32>,
    /// Assignment the wage type's lines carry (e.g. the benefit plan whose provision an earning
    /// uses up); none: no assignment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollConfig {
    #[serde(default = "default_doc_type")]
    pub doc_type: String,
    pub wage_types: BTreeMap<String, WageType>,
    /// Symbolic account to G/L account.
    pub accounts: BTreeMap<String, String>,
    /// Per employee grouping (staff, workers, sales force): symbolic account overrides.
    #[serde(default)]
    pub group_accounts: BTreeMap<String, BTreeMap<String, String>>,
    /// Symbolic account of net pay. A vendor account gives one open item per employee
    /// (partner = the employee's partner); a G/L account a payable per employee (assignment).
    pub net_pay: String,
    /// One net pay line per run on a G/L payable instead of one per employee.
    #[serde(default)]
    pub summarise_net_pay: bool,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PayrollRequest {
    /// Post the result of a payroll period (or its recalculation).
    Post(Box<PayrollResult>),
}

impl PayrollRequest {
    pub fn transaction(&self) -> &'static str {
        "Payroll"
    }
}

/// Share of an employee's cost on one cost object (percent of 100).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostShare {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    pub percent: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WageAmount {
    pub wage_type: String,
    /// Amount in the run's currency (positive in the wage type's normal direction).
    pub amount: Decimal,
    /// Cost assignment of this wage only (overrides the employee's).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
    /// Payee of this deduction or contribution (overrides the wage type's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee: Option<String>,
    /// Open advance or loan item this recovery settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmployeeResult {
    pub employee: String,
    /// Partner of the employee's net pay item; none: the employee id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    /// Employee grouping for account overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Cost distribution of the employee (percentages adding up to 100); empty: no cost object.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cost: Vec<CostShare>,
    pub wages: Vec<WageAmount>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollResult {
    /// Id of this posting run (unique).
    pub run: String,
    /// Payroll period the result belongs to (e.g. "2026-11"; an off-cycle run uses its own id).
    pub period: String,
    /// Last day of the payroll period (base of the third parties' due dates).
    pub period_end: Date,
    /// Posting date (may lie in a later posting period than the payroll period).
    pub date: Date,
    /// Net pay due date.
    pub pay_date: Date,
    pub currency: String,
    /// Recalculation of a period posted before: the result replaces the employees' earlier
    /// result for the period, and only the difference posts.
    #[serde(default)]
    pub retro: bool,
    pub employees: Vec<EmployeeResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

// ---------------------------------------------------------------- records and state

/// What one posted amount belongs to: employee, wage type (none: net pay), account, payee
/// and cost object.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PayKey {
    pub employee: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wage_type: Option<String>,
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_center: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wbs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<String>,
    /// Advance or loan item a recovery settles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<ItemRef>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayEntry {
    pub key: PayKey,
    /// Document-currency amount posted by this document (debit positive).
    pub amount: Decimal,
}

/// The payroll facts of a posting run's document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PayrollRecord {
    pub run: String,
    pub period: String,
    pub currency: String,
    #[serde(default)]
    pub retro: bool,
    /// Employees of the result (also those whose amounts did not change).
    pub employees: Vec<String>,
    pub entries: Vec<PayEntry>,
}

/// One payroll period in the register.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PeriodItem {
    pub currency: String,
    /// Posting runs of the period in order: (document, run).
    pub runs: Vec<(String, String)>,
    /// Posted amounts per key (document currency), net of reversals.
    pub totals: BTreeMap<PayKey, Decimal>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PayrollState {
    pub periods: BTreeMap<String, PeriodItem>,
    /// Run id to document number (runs not reversed).
    pub runs: BTreeMap<String, String>,
}

impl PayrollState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(orig) = d.reverses.as_ref().and_then(|n| docs.get(n)) {
            if let Some(r) = &orig.payroll {
                self.runs.remove(&r.run);
                if let Some(p) = self.periods.get_mut(&r.period) {
                    p.runs.retain(|(n, _)| *n != orig.number);
                    for e in &r.entries {
                        let t = p.totals.entry(e.key.clone()).or_default();
                        *t -= e.amount;
                        if t.is_zero() {
                            p.totals.remove(&e.key);
                        }
                    }
                    if p.runs.is_empty() {
                        self.periods.remove(&r.period);
                    }
                }
            }
        }
        let Some(r) = &d.payroll else { return };
        self.runs.insert(r.run.clone(), d.number.clone());
        let p = self.periods.entry(r.period.clone()).or_insert_with(|| PeriodItem { currency: r.currency.clone(), ..PeriodItem::default() });
        p.runs.push((d.number.clone(), r.run.clone()));
        for e in &r.entries {
            let t = p.totals.entry(e.key.clone()).or_default();
            *t += e.amount;
            if t.is_zero() {
                p.totals.remove(&e.key);
            }
        }
    }
}

/// A payroll run is reversed as a whole and only while it is the latest run of its period
/// (a later recalculation builds on it).
pub fn check_reversal(st: &State, orig: &Document) -> R<()> {
    let Some(r) = &orig.payroll else { return Ok(()) };
    let latest = st.payroll.periods.get(&r.period).and_then(|p| p.runs.last()).map(|(n, _)| n.as_str());
    if latest != Some(orig.number.as_str()) {
        return Err(Rejection::ReversalBlocked {
            document: orig.number.clone(),
            reason: "a later run of the payroll period exists; reverse it first",
        });
    }
    Ok(())
}

/// The register re-derived from the documents; each run's entries agree with its lines
/// (posted payroll liabilities and expenses = the payroll result's amounts).
pub fn audit(st: &State) -> Result<(), String> {
    let mut s = PayrollState::default();
    let mut docs: BTreeMap<String, Document> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        s.apply(d, &docs);
        docs.insert(n.clone(), d.clone());
        if let Some(r) = &d.payroll {
            let mut by_entries: BTreeMap<&str, Decimal> = BTreeMap::new();
            for e in &r.entries {
                *by_entries.entry(e.key.account.as_str()).or_default() += e.amount;
            }
            by_entries.retain(|_, v| !v.is_zero());
            let mut by_lines: BTreeMap<&str, Decimal> = BTreeMap::new();
            for l in d.lines.iter().filter(|l| l.role != LineRole::Rounding) {
                *by_lines.entry(l.account.as_str()).or_default() += l.doc;
            }
            by_lines.retain(|_, v| !v.is_zero());
            if by_entries != by_lines {
                return Err(format!("payroll run {} in {n}: lines differ from the payroll result", r.run));
            }
        }
    }
    if s != st.payroll {
        return Err("payroll register differs from the documents".into());
    }
    Ok(())
}

// ---------------------------------------------------------------- reading

/// Posted amounts of a payroll period per employee and wage type (none: net pay), net of
/// reversals: the reconciliation of the ledger with the payroll system's totals.
pub fn period_totals(st: &State, period: &str) -> BTreeMap<(String, Option<String>), Decimal> {
    let mut out: BTreeMap<(String, Option<String>), Decimal> = BTreeMap::new();
    if let Some(p) = st.payroll.periods.get(period) {
        for (k, v) in &p.totals {
            *out.entry((k.employee.clone(), k.wage_type.clone())).or_default() += *v;
        }
    }
    out.retain(|_, v| !v.is_zero());
    out
}

/// The reversal of a posting run (by run id).
pub fn reversal(st: &State, run: &str, date: Date, reason: &str) -> R<Request> {
    let document = st.payroll.runs.get(run).ok_or_else(|| invalid(format!("unknown payroll run {run}")))?;
    Ok(Request::Reversal(Reversal { date, document: document.clone(), reason: reason.to_string() }))
}

// ---------------------------------------------------------------- posting

fn config(cfg: &Config) -> R<&PayrollConfig> {
    cfg.payroll.as_deref().ok_or_else(|| invalid("payroll posting is not configured"))
}

/// G/L account of a symbolic account (grouping override first).
fn resolve(cfg: &Config, pc: &PayrollConfig, group: Option<&str>, symbolic: &str) -> R<String> {
    let a = group
        .and_then(|g| pc.group_accounts.get(g))
        .and_then(|m| m.get(symbolic))
        .or_else(|| pc.accounts.get(symbolic))
        .ok_or_else(|| invalid(format!("no account for symbolic account {symbolic}")))?;
    account(cfg, a)?;
    Ok(a.clone())
}

fn is_partner_account(cfg: &Config, a: &str) -> bool {
    cfg.accounts.get(a).is_some_and(|x| matches!(x.kind, AccountKind::Vendor | AccountKind::Customer))
}

fn known_partner(cfg: &Config, p: &str) -> R<()> {
    if cfg.partners.contains_key(p) {
        Ok(())
    } else {
        Err(invalid(format!("unknown partner {p}")))
    }
}

/// Split an amount over cost shares (rounded; the last share takes the remainder). No shares:
/// one part without cost object.
pub(crate) fn distribute(amount: Decimal, shares: &[CostShare], dp: u32) -> R<Vec<(Option<CostShare>, Decimal)>> {
    if shares.is_empty() {
        return Ok(vec![(None, amount)]);
    }
    if shares.len() > 1000 {
        return Err(invalid("more than 1,000 cost shares"));
    }
    let mut total = Decimal::ZERO;
    for s in shares {
        if s.percent <= Decimal::ZERO || s.percent > Decimal::ONE_HUNDRED {
            return Err(invalid(format!("cost share of {}% is not between 0 and 100", s.percent)));
        }
        total += s.percent;
    }
    if total != Decimal::ONE_HUNDRED {
        return Err(invalid(format!("cost shares add up to {total}%, not 100%")));
    }
    let mut out = Vec::with_capacity(shares.len());
    let mut left = amount;
    let n = shares.len();
    for (i, s) in shares.iter().enumerate() {
        let part = if i + 1 == n {
            left
        } else {
            let p = amount.checked_mul(s.percent).ok_or(Rejection::Overflow)?.checked_div(Decimal::ONE_HUNDRED).ok_or(Rejection::Overflow)?;
            round_to(p, dp)
        };
        left -= part;
        out.push((Some(s.clone()), part));
    }
    Ok(out)
}

/// A line in the document currency (translated at the posting date).
pub(crate) fn line(cfg: &Config, acct: &str, cur: &str, doc: Decimal, date: Date) -> R<Line> {
    let doc = round_to(doc, decimals(cfg, cur)?);
    let local = translate(cfg, doc, cur, &cfg.local_currency, date)?;
    let group = to_group(cfg, &cfg.rate_type, doc, local, cur, date)?;
    let role = match cfg.accounts.get(acct).map(|a| a.kind) {
        Some(AccountKind::Vendor) => LineRole::Vendor,
        Some(AccountKind::Customer) => LineRole::Customer,
        _ => LineRole::Entered,
    };
    let mut l = new_line(role, acct.to_string());
    (l.doc, l.local, l.group) = (doc, local, group);
    Ok(l)
}

/// Put a cost share on a line.
pub(crate) fn assign(l: &mut Line, share: Option<&CostShare>) {
    let Some(s) = share else { return };
    l.cost_center = s.cost_center.clone().filter(|x| !x.trim().is_empty());
    let co = crate::controlling::ControllingAssign {
        order: s.order.clone().filter(|x| !x.trim().is_empty()),
        wbs: s.wbs.clone().filter(|x| !x.trim().is_empty()),
        ..Default::default()
    };
    if !co.is_empty() {
        l.controlling = Some(co);
    }
}

/// Target amounts of the result per key, and the due date of each payee key.
struct Target {
    amounts: BTreeMap<PayKey, Decimal>,
    texts: BTreeMap<PayKey, String>,
    due: BTreeMap<PayKey, Date>,
}

fn add(t: &mut Target, key: PayKey, amount: Decimal, text: &str, due: Option<Date>) -> R<()> {
    let e = t.amounts.entry(key.clone()).or_default();
    *e = e.checked_add(amount).ok_or(Rejection::Overflow)?;
    t.texts.entry(key.clone()).or_insert_with(|| text.to_string());
    if let Some(d) = due {
        t.due.insert(key, d);
    }
    Ok(())
}

fn share_key(base: &PayKey, share: Option<&CostShare>) -> PayKey {
    let mut k = base.clone();
    if let Some(s) = share {
        k.cost_center = s.cost_center.clone().filter(|x| !x.trim().is_empty());
        k.order = s.order.clone().filter(|x| !x.trim().is_empty());
        k.wbs = s.wbs.clone().filter(|x| !x.trim().is_empty());
    }
    k
}

fn target(cfg: &Config, st: &State, pc: &PayrollConfig, r: &PayrollResult, dp: u32) -> R<Target> {
    let mut t = Target { amounts: BTreeMap::new(), texts: BTreeMap::new(), due: BTreeMap::new() };
    let net_account = resolve(cfg, pc, None, &pc.net_pay)?;
    let mut seen = BTreeSet::new();
    for e in &r.employees {
        if e.employee.trim().is_empty() || !seen.insert(e.employee.as_str()) {
            return Err(invalid(format!("employee {} is empty or listed twice", e.employee)));
        }
        let group = e.group.as_deref();
        let mut net = Decimal::ZERO;
        let mut reported_net: Option<Decimal> = None;
        for w in &e.wages {
            if w.amount.abs() > MAX_AMOUNT {
                return Err(invalid(format!("{} {}: amount too large", e.employee, w.wage_type)));
            }
            let wt = pc.wage_types.get(&w.wage_type).ok_or_else(|| invalid(format!("unknown wage type {}", w.wage_type)))?;
            let text = wt.text.clone().unwrap_or_else(|| w.wage_type.clone());
            let amount = round_to(w.amount, dp);
            let base =
                PayKey { employee: e.employee.clone(), wage_type: Some(w.wage_type.clone()), assignment: wt.assignment.clone(), ..PayKey::default() };
            let shares = if w.cost.is_empty() { &e.cost } else { &w.cost };
            let sym = |s: &Option<String>, side: &str| s.clone().ok_or_else(|| invalid(format!("wage type {} has no {side} account", w.wage_type)));
            // The liability side: payee item on a vendor account, else a G/L line.
            let credit_key = |acct: String| -> R<(PayKey, Option<Date>)> {
                let mut k = PayKey { account: acct, ..base.clone() };
                if is_partner_account(cfg, &k.account) {
                    let p =
                        w.payee.clone().or_else(|| wt.payee.clone()).ok_or_else(|| invalid(format!("wage type {} needs a payee", w.wage_type)))?;
                    known_partner(cfg, &p)?;
                    k.partner = Some(p);
                    let due = match wt.due_days {
                        Some(n) => r.period_end.add_days(i64::from(n)),
                        None => r.pay_date,
                    };
                    return Ok((k, Some(due)));
                }
                Ok((k, None))
            };
            match wt.kind {
                WageKind::Statistical => {}
                WageKind::NetPay => {
                    reported_net = Some(reported_net.unwrap_or_default().checked_add(amount).ok_or(Rejection::Overflow)?);
                }
                WageKind::Earning => {
                    let acct = resolve(cfg, pc, group, &sym(&wt.expense, "expense")?)?;
                    for (s, part) in distribute(amount, shares, dp)? {
                        add(&mut t, share_key(&PayKey { account: acct.clone(), ..base.clone() }, s.as_ref()), part, &text, None)?;
                    }
                    net = net.checked_add(amount).ok_or(Rejection::Overflow)?;
                }
                WageKind::Deduction => {
                    let (k, due) = credit_key(resolve(cfg, pc, group, &sym(&wt.liability, "liability")?)?)?;
                    add(&mut t, k, -amount, &text, due)?;
                    net = net.checked_sub(amount).ok_or(Rejection::Overflow)?;
                }
                WageKind::EmployerContribution => {
                    let acct = resolve(cfg, pc, group, &sym(&wt.expense, "expense")?)?;
                    for (s, part) in distribute(amount, shares, dp)? {
                        add(&mut t, share_key(&PayKey { account: acct.clone(), ..base.clone() }, s.as_ref()), part, &text, None)?;
                    }
                    let (k, due) = credit_key(resolve(cfg, pc, group, &sym(&wt.liability, "liability")?)?)?;
                    add(&mut t, k, -amount, &text, due)?;
                }
                WageKind::Recovery => {
                    let k = match &w.item {
                        // The advance or loan item: its own account and partner.
                        Some(it) => {
                            let (doc, l) = crate::terms::item_line(st, it)?;
                            if doc.line_currency(l) != r.currency {
                                return Err(invalid(format!("item {}/{} is not in {}", it.document, it.line, r.currency)));
                            }
                            PayKey { account: l.account.clone(), partner: l.partner.clone(), item: Some(it.clone()), ..base.clone() }
                        }
                        None => credit_key(resolve(cfg, pc, group, &sym(&wt.liability, "receivable")?)?)?.0,
                    };
                    add(&mut t, k, -amount, &text, None)?;
                    net = net.checked_sub(amount).ok_or(Rejection::Overflow)?;
                }
            }
        }
        if let Some(n) = reported_net {
            if n != net {
                return Err(invalid(format!("net pay of {} is {n} in the result but {net} by its wage types", e.employee)));
            }
        }
        let mut k = PayKey { employee: e.employee.clone(), account: net_account.clone(), ..PayKey::default() };
        let mut due = None;
        if is_partner_account(cfg, &net_account) {
            let p = e.partner.clone().unwrap_or_else(|| e.employee.clone());
            known_partner(cfg, &p)?;
            k.partner = Some(p);
            due = Some(r.pay_date);
        } else if !pc.summarise_net_pay {
            k.assignment = Some(e.employee.clone());
        }
        add(&mut t, k, -net, "Net pay", due)?;
    }
    Ok(t)
}

/// The posting of a payroll result: its target amounts less what the period has posted for
/// its employees.
pub(crate) fn post(cfg: &Config, st: &State, req: &PayrollRequest) -> R<Draft> {
    let PayrollRequest::Post(r) = req;
    let pc = config(cfg)?;
    let dp = decimals(cfg, &r.currency)?;
    if r.run.trim().is_empty() || st.payroll.runs.contains_key(&r.run) {
        return Err(invalid(format!("payroll run {} is empty or posted already", r.run)));
    }
    if r.period.trim().is_empty() || !r.period_end.valid() || !r.pay_date.valid() {
        return Err(invalid("payroll period, period end or pay date missing"));
    }
    if r.employees.is_empty() {
        return Err(invalid(format!("payroll run {} has no employees", r.run)));
    }
    let posted = st.payroll.periods.get(&r.period);
    if let Some(p) = posted {
        if p.currency != r.currency {
            return Err(invalid(format!("payroll period {} is posted in {}", r.period, p.currency)));
        }
    }
    let employees: BTreeSet<&str> = r.employees.iter().map(|e| e.employee.as_str()).collect();
    let before: BTreeMap<&PayKey, Decimal> =
        posted.map(|p| p.totals.iter().filter(|(k, _)| employees.contains(k.employee.as_str())).map(|(k, v)| (k, *v)).collect()).unwrap_or_default();
    if !r.retro && !before.is_empty() {
        return Err(invalid(format!("payroll period {} is posted for these employees already: post a recalculation (retro)", r.period)));
    }
    let t = target(cfg, st, pc, r, dp)?;
    // The difference per key: new result less what was posted.
    let mut delta: BTreeMap<PayKey, Decimal> = t.amounts.clone();
    for (k, v) in &before {
        let e = delta.entry((*k).clone()).or_default();
        *e = e.checked_sub(*v).ok_or(Rejection::Overflow)?;
    }
    delta.retain(|_, v| !v.is_zero());

    let text = r.text.clone().unwrap_or_else(|| {
        if r.retro {
            format!("Payroll {} recalculation (run {})", r.period, r.run)
        } else {
            format!("Payroll {} (run {})", r.period, r.run)
        }
    });
    let mut d =
        Draft { doc_type: pc.doc_type.clone(), date: r.date, currency: r.currency.clone(), text, reference: Some(r.run.clone()), ..Draft::default() };

    // Lines: summarised over employees per wage type, account, payee and cost object.
    let mut lines: BTreeMap<PayKey, (Decimal, String)> = BTreeMap::new();
    let mut dues: BTreeMap<PayKey, Date> = BTreeMap::new();
    for (k, v) in &delta {
        let lk = PayKey { employee: String::new(), ..k.clone() };
        if let Some(due) = t.due.get(k) {
            dues.insert(lk.clone(), *due);
        }
        let text = t.texts.get(k).cloned().unwrap_or_else(|| k.wage_type.clone().unwrap_or_else(|| "Net pay".to_string()));
        let e = lines.entry(lk).or_insert((Decimal::ZERO, text));
        e.0 = e.0.checked_add(*v).ok_or(Rejection::Overflow)?;
    }
    for (k, (amount, text)) in &lines {
        if amount.is_zero() {
            continue;
        }
        let mut l = line(cfg, &k.account, &r.currency, *amount, r.date)?;
        let share = CostShare { cost_center: k.cost_center.clone(), order: k.order.clone(), wbs: k.wbs.clone(), percent: Decimal::ONE_HUNDRED };
        assign(&mut l, Some(&share));
        l.partner = k.partner.clone();
        l.assignment = k.assignment.clone();
        l.text = Some(text.clone());
        if k.partner.is_some() {
            // Due date of the payee's or employee's item: the baseline, due at once unless the
            // partner's terms say otherwise.
            l.baseline = Some(dues.get(k).copied().unwrap_or(r.pay_date));
        }
        if let Some(it) = &k.item {
            l.invoice_ref = Some(it.clone());
            // A recovery covering the open advance exactly clears it.
            let (_, orig) = crate::terms::item_line(st, it)?;
            if st.open.contains(it) && orig.doc == -*amount && !d.clears.contains(it) {
                d.clears.push(it.clone());
                d.clears_own.push(d.lines.len());
                d.clearing_date = Some(r.date);
            }
        }
        d.lines.push(l);
    }
    if d.lines.is_empty() {
        // A recalculation without differences is recorded, without value.
        d.event = true;
    }
    d.payroll = Some(Box::new(PayrollRecord {
        run: r.run.clone(),
        period: r.period.clone(),
        currency: r.currency.clone(),
        retro: r.retro,
        employees: employees.iter().map(|e| e.to_string()).collect(),
        entries: delta.into_iter().map(|(key, amount)| PayEntry { key, amount }).collect(),
    }));
    Ok(d)
}
