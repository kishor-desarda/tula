//! Project interest calculation (PROJ-076, PROJ-077).
//!
//! A management figure for customer projects: the balance of the project's values bears
//! interest from the date each value arose (posting date, or the document date of the source
//! document when the profile says so) to the end of the run. A debit balance (costs ahead of
//! revenues and receipts) bears the debit rate, a credit balance the credit rate. Customer down
//! payments posted with the element can be part of the balance (they finance the contract and
//! reduce the interest). The interest is computed per element or once for the whole project
//! (summarised on the top element), dropped below a threshold, and posted in cost accounting
//! only: debit (or credit) of the element with the profile's interest element, the opposite on
//! the financing cost centre; a ledger posting is made only where the two lie in different
//! profit centres (reconciliation). With compound interest the interest of earlier runs is
//! part of the balance. Runs follow each other per project; only the latest is reversed.

use super::*;
use crate::engine::round_to;

/// Date a value bears interest from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterestDate {
    #[default]
    Posting,
    /// Document (invoice) date of the source document, else its posting date (PROJ-077).
    Document,
    /// Finance view (PROJ-076): a value bears interest from the day it was paid or received: the
    /// clearing date of the supplier or customer items of its document; a value whose items are
    /// still open bears none yet. Values without such items (cash, stock, internal postings)
    /// count from their posting date.
    Payment,
}

/// Interest profile of a project (keyed by its top element).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestProfile {
    /// Secondary cost type (calculated cost) debited on the element.
    pub element: String,
    /// Cost centre credited (financing).
    pub cost_center: String,
    /// Percent a year on a debit balance.
    pub debit_rate: Decimal,
    /// Percent a year on a credit balance.
    #[serde(default)]
    pub credit_rate: Decimal,
    /// Interest of an element below this amount (absolute) is not posted.
    #[serde(default)]
    pub threshold: Decimal,
    /// One computation for the whole project, posted on the top element.
    #[serde(default)]
    pub summarised: bool,
    /// Interest-relevant cost types; empty: every element of the balance.
    #[serde(default)]
    pub relevant: BTreeSet<String>,
    /// Balance-sheet accounts of customer down payments posted with the element: they are part
    /// of the balance (PROJ-077).
    #[serde(default)]
    pub down_payment_accounts: BTreeSet<String>,
    #[serde(default)]
    pub value_date: InterestDate,
    /// Interest of earlier runs is part of the balance.
    #[serde(default)]
    pub compound: bool,
    #[serde(default = "days365")]
    pub year_days: u32,
    /// Minimum runtime: a value that stands fewer days than this up to the end of a run bears
    /// no interest in that run; the first run it has stood long enough in gives it the interest
    /// from its value date, the days of earlier runs included (PROJ-076).
    #[serde(default)]
    pub min_days: u32,
}

fn days365() -> u32 {
    365
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestRun {
    /// Top element of the project.
    pub project: String,
    pub from: Date,
    pub to: Date,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterestDelta {
    pub project: String,
    pub from: Date,
    pub to: Date,
    /// Interest per element.
    pub interest: BTreeMap<String, Decimal>,
}

fn profile<'a>(cfg: &'a Config, project: &str) -> R<&'a InterestProfile> {
    cfg.projects.interest.get(project).ok_or_else(|| err(ProjectsRejection::Unknown { what: "interest profile of project", id: project.to_string() }))
}

/// Interest-bearing values of the project's elements up to a date: (element, value date,
/// amount), a debit positive.
pub fn values(cfg: &Config, st: &State, project: &str, upto: Date) -> R<Vec<(String, Date, Decimal)>> {
    let p = profile(cfg, project)?;
    let sub = controlling::subtree(cfg, project);
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let (rec, sign, src) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), Decimal::ONE, d),
            (None, Some(o)) => match st.documents.get(o) {
                Some(x) => (x.controlling.as_deref(), -Decimal::ONE, x),
                None => (None, Decimal::ONE, d),
            },
            _ => (None, Decimal::ONE, d),
        };
        let Some(rec) = rec else { continue };
        let date = match p.value_date {
            InterestDate::Posting => d.date,
            InterestDate::Document => src.ext.as_ref().and_then(|x| x.document_date).unwrap_or(d.date),
            InterestDate::Payment => match paid_on(cfg, st, src) {
                Paid::Cash => d.date,
                Paid::On(x) => x.max(d.date),
                Paid::Open => continue,
            },
        };
        if date > upto {
            continue;
        }
        for e in &rec.entries {
            let Obj::Wbs(w) = &e.object else { continue };
            if !sub.contains(w) {
                continue;
            }
            let counts = if e.statistical {
                p.down_payment_accounts.contains(&e.element)
            } else if e.element == p.element {
                p.compound
            } else {
                p.relevant.is_empty() || p.relevant.contains(&e.element)
            };
            if counts && !e.local.is_zero() {
                out.push((w.clone(), date, e.local * sign));
            }
        }
    }
    Ok(out)
}

enum Paid {
    /// No supplier or customer item: the value is cash-effective when posted.
    Cash,
    /// All items cleared; the latest clearing date.
    On(Date),
    /// An item is still open.
    Open,
}

/// When the supplier and customer items of a document were paid (finance view, PROJ-076).
/// Down payments and other special-ledger items are cash when posted.
fn paid_on(cfg: &Config, st: &State, d: &Document) -> Paid {
    let mut last: Option<Date> = None;
    let partner_account = |l: &Line| cfg.accounts.get(&l.account).is_some_and(|a| a.kind != crate::model::AccountKind::Gl);
    for l in d.lines.iter().filter(|l| {
        l.special.is_none() && (matches!(l.role, LineRole::Vendor | LineRole::Customer) || (l.role == LineRole::Entered && partner_account(l)))
    }) {
        match st.cleared.get(&ItemRef { document: d.number.clone(), line: l.no }) {
            Some((_, x)) => last = Some(last.map_or(*x, |y| y.max(*x))),
            None => return Paid::Open,
        }
    }
    last.map_or(Paid::Cash, Paid::On)
}

/// Whether a value dated `date` has stood the minimum runtime by `at` (both days counted).
fn mature(p: &InterestProfile, date: Date, at: Date) -> bool {
    date <= at && date.days_until(at) + 1 >= i64::from(p.min_days)
}

/// Interest of a run on an element's values: the values that have stood the minimum runtime by
/// the end of the run over [from, to], plus, for values that had not stood it at the end of the
/// previous run, the interest they missed in the runs before (from their value date to the end
/// of the previous run).
fn run_interest(p: &InterestProfile, vals: &[(Date, Decimal)], from: Date, to: Date, previous: Option<Date>) -> Decimal {
    let now: Vec<(Date, Decimal)> = vals.iter().filter(|(d, _)| mature(p, *d, to)).copied().collect();
    let mut total = interest(p, &now, from, to);
    if let Some(pe) = previous {
        let deferred: Vec<(Date, Decimal)> = now.iter().filter(|(d, _)| *d <= pe && !mature(p, *d, pe)).copied().collect();
        if let Some(first) = deferred.iter().map(|(d, _)| *d).min() {
            let before: Vec<(Date, Decimal)> = vals.iter().filter(|(d, _)| mature(p, *d, pe)).copied().collect();
            let mut with: Vec<(Date, Decimal)> = before.clone();
            with.extend(deferred);
            total += interest(p, &with, first, pe) - interest(p, &before, first, pe);
        }
    }
    total
}

/// Interest on dated values over [from, to] (both days included): each balance bears the
/// debit or credit rate for the days it stood.
pub fn interest(p: &InterestProfile, vals: &[(Date, Decimal)], from: Date, to: Date) -> Decimal {
    let mut opening = Decimal::ZERO;
    let mut changes: BTreeMap<Date, Decimal> = BTreeMap::new();
    for (d, v) in vals {
        if *d <= from {
            opening += *v;
        } else if *d <= to {
            *changes.entry(*d).or_default() += *v;
        }
    }
    let year = Decimal::from(p.year_days.max(1));
    let mut total = Decimal::ZERO;
    let mut bal = opening;
    let mut start = from;
    let mut bear = |bal: Decimal, a: Date, b: Date| {
        let days = Decimal::from(a.days_until(b).max(0));
        let rate = if bal > Decimal::ZERO { p.debit_rate } else { p.credit_rate };
        total += bal * rate * days / Decimal::ONE_HUNDRED / year;
    };
    for (d, v) in changes {
        bear(bal, start, d);
        bal += v;
        start = d;
    }
    // The last day counts.
    bear(bal, start, to.add_days(1));
    total
}

pub(crate) fn run(cfg: &Config, st: &State, r: &InterestRun) -> R<Draft> {
    let p = profile(cfg, &r.project)?;
    element(cfg, &r.project)?;
    if r.to < r.from {
        return Err(err(ProjectsRejection::Invalid("period end before period start")));
    }
    let previous = st.projects.interest_runs.get(&r.project).and_then(|v| v.last()).map(|(_, (_, last))| *last);
    if previous.is_some_and(|last| r.from <= last) {
        return Err(err(ProjectsRejection::Invalid("project interest already calculated for this period")));
    }
    controlling::check_cost_center(cfg, &p.cost_center)?;
    let vals = values(cfg, st, &r.project, r.to)?;
    let mut by_el: BTreeMap<String, Vec<(Date, Decimal)>> = BTreeMap::new();
    for (w, d, v) in vals {
        let key = if p.summarised { r.project.clone() } else { w };
        by_el.entry(key).or_default().push((d, v));
    }
    let dp = controlling::dl(cfg)?;
    let dt = doc_type(cfg)?;
    let mut rec = controlling::ControllingRecord::new(ControllingKind::Overhead);
    let mut lines = Vec::new();
    let mut delta = InterestDelta { project: r.project.clone(), from: r.from, to: r.to, interest: BTreeMap::new() };
    let sender = Obj::cc(&p.cost_center);
    for (w, v) in by_el {
        let i = round_to(run_interest(p, &v, r.from, r.to, previous.filter(|_| p.min_days > 0)), dp);
        if i.is_zero() || i.abs() < p.threshold {
            continue;
        }
        let g = controlling::group_of(cfg, &dt, i, r.to)?;
        let o = Obj::Wbs(w.clone());
        let mut dr = controlling::ControllingEntry::new(o.clone(), &p.element, i, g);
        dr.partner = Some(sender.clone());
        let mut cr = controlling::ControllingEntry::new(sender.clone(), &p.element, -i, -g);
        cr.partner = Some(o.clone());
        rec.entries.push(dr);
        rec.entries.push(cr);
        lines.extend(controlling::alloc::crossing(cfg, st, r.to, ControllingKind::Overhead, &sender, &o, &p.element, (i, g))?);
        delta.interest.insert(w, i);
    }
    if delta.interest.is_empty() {
        return Err(err(ProjectsRejection::Invalid("no project interest to post")));
    }
    let mut d = controlling::draft(cfg, r.to, format!("Project interest {} {} to {}", r.project, r.from, r.to), rec)?;
    d.lines = lines;
    let mut prec = ProjectsRecord::new(ProjectsKind::Interest);
    prec.interest.push(delta);
    d.projects = Some(prec);
    Ok(d)
}
