//! Borrowing-cost capitalisation on capital projects (Ind AS 23; PROJ-074, PROJ-075).
//!
//! For a period the run takes the project's expenditure (actual costs on its project elements, not
//! settlement credits, including borrowing costs capitalised before) weighted by the days it
//! was outstanding in the period, leaving out suspended days. Specific borrowings bear their own
//! rate on the days they were outstanding, less income from investing them temporarily; the
//! expenditure not funded by them bears the general capitalisation rate, limited to the
//! period's actual general borrowing cost. The amount is posted as a primary cost on the
//! project (it reaches CWIP and the asset through the project's settlement) and credited to
//! finance cost. Capitalisation stops when the project is technically complete (substantially
//! complete).

use super::*;
use crate::engine::round_to;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpecificLoan {
    pub id: String,
    pub amount: Decimal,
    /// Annual rate in percent.
    pub rate: Decimal,
    pub from: Date,
    #[serde(default)]
    pub to: Option<Date>,
}

/// Borrowing-cost settings of a capital project (keyed by its top element).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorrowingCost {
    /// Primary cost type debited on the project.
    pub element: String,
    /// Finance-cost account credited (not a cost type, or exempt).
    pub credit_account: String,
    /// Element receiving the capitalised interest (default the top element).
    #[serde(default)]
    pub target: Option<String>,
    /// General capitalisation rate, percent a year.
    pub general_rate: Decimal,
    #[serde(default)]
    pub specific: Vec<SpecificLoan>,
    /// Periods of suspended development (both days included).
    #[serde(default)]
    pub suspended: Vec<(Date, Date)>,
    /// Days of the year used for the rate (365).
    #[serde(default = "days365")]
    pub year_days: u32,
}

fn days365() -> u32 {
    365
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BorrowingRun {
    pub project: String,
    pub from: Date,
    pub to: Date,
    /// Income from temporary investment of specific borrowings in the period.
    #[serde(default)]
    pub investment_income: Decimal,
    /// Actual general borrowing cost of the period (upper limit of the general part).
    #[serde(default)]
    pub general_cost_cap: Option<Decimal>,
}

/// Active (not suspended) days from `a` to `b`, both included.
fn active_days(c: &BorrowingCost, a: Date, b: Date) -> i64 {
    if b < a {
        return 0;
    }
    let mut n = a.days_until(b) + 1;
    for (s, e) in &c.suspended {
        let lo = if *s > a { *s } else { a };
        let hi = if *e < b { *e } else { b };
        if hi >= lo {
            n -= lo.days_until(hi) + 1;
        }
    }
    n.max(0)
}

/// Expenditure of the project's elements with document dates (no settlement credits).
pub fn expenditure(cfg: &Config, st: &State, project: &str, upto: Date) -> Vec<(Date, Decimal)> {
    let sub = controlling::subtree(cfg, project);
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date > upto {
            continue;
        }
        // A reversal carries no record of its own: it takes its original's with opposite sign.
        let (rec, sign) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), Decimal::ONE),
            (None, Some(o)) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), -Decimal::ONE),
            _ => (None, Decimal::ONE),
        };
        let Some(rec) = rec else { continue };
        let v: Decimal = rec
            .entries
            .iter()
            .filter(|e| !e.statistical && !e.settled && matches!(&e.object, Obj::Wbs(w) if sub.contains(w)))
            .map(|e| e.local)
            .sum::<Decimal>()
            * sign;
        if !v.is_zero() {
            out.push((d.date, v));
        }
    }
    out
}

pub(crate) fn run(cfg: &Config, st: &State, r: &BorrowingRun) -> R<Draft> {
    let c = cfg
        .projects
        .borrowing
        .get(&r.project)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "borrowing-cost settings of project", id: r.project.clone() }))?;
    element(cfg, &r.project)?;
    if r.to < r.from {
        return Err(err(ProjectsRejection::Invalid("period end before period start")));
    }
    if let Some((_, last)) = st.projects.capitalised.get(&r.project).and_then(|v| v.last()) {
        if r.from <= last.to {
            return Err(err(ProjectsRejection::AlreadyCapitalised { project: r.project.clone(), upto: last.to }));
        }
    }
    let s = st.controlling.status_of(&Obj::Wbs(r.project.clone())).status;
    if matches!(s, Status::TechnicallyComplete | Status::Closed) {
        return Err(err(ProjectsRejection::Invalid("capitalisation has ceased: the project is substantially complete")));
    }
    let year = Decimal::from(c.year_days);
    let weighted_exp: Decimal = expenditure(cfg, st, &r.project, r.to)
        .into_iter()
        .map(|(d, v)| {
            let start = if d > r.from { d } else { r.from };
            v * Decimal::from(active_days(c, start, r.to)) / year
        })
        .sum();
    let mut weighted_loans = Decimal::ZERO;
    let mut specific = Decimal::ZERO;
    for l in &c.specific {
        let start = if l.from > r.from { l.from } else { r.from };
        let end = match l.to {
            Some(t) if t < r.to => t,
            _ => r.to,
        };
        let w = l.amount * Decimal::from(active_days(c, start, end)) / year;
        weighted_loans += w;
        specific += w * l.rate / Decimal::ONE_HUNDRED;
    }
    specific = (specific - r.investment_income).max(Decimal::ZERO);
    let mut general = (weighted_exp - weighted_loans).max(Decimal::ZERO) * c.general_rate / Decimal::ONE_HUNDRED;
    if let Some(cap) = r.general_cost_cap {
        general = general.min(cap);
    }
    let dp = controlling::dl(cfg)?;
    let (specific, general) = (round_to(specific, dp), round_to(general, dp));
    let total = specific + general;
    if total <= Decimal::ZERO {
        return Err(err(ProjectsRejection::Invalid("no borrowing cost to capitalise")));
    }
    let target = c.target.clone().unwrap_or_else(|| r.project.clone());
    element(cfg, &target)?;
    let dt = doc_type(cfg)?;
    let g = controlling::group_of(cfg, &dt, total, r.to)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::BorrowingCost);
    rec.capitalised.push(CapitalisedDelta { project: r.project.clone(), from: r.from, to: r.to, specific, general });
    let mut d = draft(cfg, r.to, format!("Borrowing cost {} {} to {}", r.project, r.from, r.to), rec)?;
    d.lines = vec![
        controlling::ledger_line(&c.element, total, g, Some(controlling::ControllingAssign::wbs(&target))),
        controlling::ledger_line(&c.credit_account, -total, -g, None),
    ];
    Ok(d)
}
