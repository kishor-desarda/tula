//! Period end of a project and the cash and completion reports (PROJ-123, PROJ-127, PROJ-130).
//!
//! - The period-end sequence runs, for one project and date, overhead on every element with a
//!   overhead sheet, the project interest run (when the project has an interest profile),
//!   project result valuation on every element with a project-result-valuation key and then the project
//!   settlement; each step is the ordinary run (a delta, reversible on its own); a step with
//!   nothing to do is skipped.
//! - Project cash: payments clearing items of documents that carry an element of the project
//!   (customer receipts, vendor payments) and customer down payments on the project, by period.
//! - Completion schedule (Schedule III): capital work in progress of projects overdue against
//!   their planned finish or over their overall budget, by the time still expected to complete.

use super::*;
use crate::controlling::ControllingRejection;
use crate::engine::fiscal;
use crate::state::Kernel;

/// Requests of the period-end sequence of a project in their order.
pub fn period_end_requests(cfg: &Config, top: &str, from: Date, date: Date) -> Vec<Request> {
    let sub = controlling::subtree(cfg, top);
    let mut out = Vec::new();
    for w in &sub {
        if cfg.controlling.projects.get(w).is_some_and(|m| m.costing_sheet.is_some()) {
            out.push(Request::Controlling(controlling::ControllingRequest::Overhead(controlling::OverheadRun { object: Obj::Wbs(w.clone()), date })));
        }
    }
    if cfg.projects.interest.contains_key(top) {
        out.push(Request::Projects(ProjectsRequest::Interest(InterestRun { project: top.to_string(), from, to: date })));
    }
    for w in &sub {
        if cfg.controlling.projects.get(w).is_some_and(|m| m.results_analysis.is_some()) {
            out.push(Request::Controlling(controlling::ControllingRequest::ResultsAnalysis(controlling::RaRun { wbs: w.clone(), date })));
        }
    }
    out.push(Request::Projects(ProjectsRequest::Settle(ProjectSettlement { project: top.to_string(), date, full: false })));
    out
}

fn nothing_to_do(e: &Rejection) -> bool {
    matches!(
        e,
        Rejection::Controlling(ControllingRejection::NothingToPost | ControllingRejection::NothingToSettle(_))
            | Rejection::Projects(ProjectsRejection::Invalid("nothing to settle in the project"))
    )
}

/// Run the period-end sequence of a project on a kernel: the documents posted, in order. A
/// refusal other than "nothing to do" stops the sequence (the steps before it stay posted).
pub fn period_end(k: &mut Kernel, top: &str, from: Date, date: Date) -> Result<Vec<Document>, Rejection> {
    let mut out = Vec::new();
    for r in period_end_requests(&k.config, top, from, date) {
        match k.execute(&r) {
            Ok(d) => out.push(d),
            Err(e) if nothing_to_do(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- project cash

/// Cash of a project in one period (PROJ-127).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CashRow {
    pub fiscal_year: i32,
    pub period: u32,
    pub incoming: Decimal,
    pub outgoing: Decimal,
}

fn carries(d: &Document, sub: &BTreeSet<String>) -> bool {
    d.lines.iter().any(|l| l.controlling.as_ref().and_then(|c| c.wbs.as_ref()).is_some_and(|w| sub.contains(w)))
}

/// Incoming and outgoing payments of a project by period: an item of a document that carries an
/// element of the project, cleared by a payment (not by a billing document), counts with its
/// amount at the clearing date; a customer down payment on the project counts at its date.
pub fn project_cash(cfg: &Config, st: &State, top: &str) -> Vec<CashRow> {
    let sub = controlling::subtree(cfg, top);
    let mut rows: BTreeMap<(i32, u32), CashRow> = BTreeMap::new();
    let mut add = |date: Date, v: Decimal| {
        let Ok((fy, p)) = fiscal(cfg, date) else { return };
        let r = rows.entry((fy, p)).or_insert(CashRow { fiscal_year: fy, period: p, ..CashRow::default() });
        if v > Decimal::ZERO {
            r.incoming += v;
        } else {
            r.outgoing -= v;
        }
    };
    for (item, (by, date)) in &st.cleared {
        let Some(d) = st.documents.get(&item.document) else { continue };
        if !carries(d, &sub) || st.documents.get(by).is_none_or(|c| c.sales.is_some()) || by == &item.document {
            continue;
        }
        let Some(l) = d.lines.iter().find(|l| l.no == item.line) else { continue };
        if l.special.is_some() || l.partner.is_none() {
            continue;
        }
        add(*date, l.local);
    }
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if !matches!(d.sales.as_deref(), Some(crate::sales::SalesRecord::DownPayment(_))) {
            continue;
        }
        let reversed = st.documents.values().any(|x| x.reverses.as_deref() == Some(n.as_str()));
        if reversed {
            continue;
        }
        // The advance line: a special ledger item, or the sales down-payment account (PROJ-103).
        let advance = |l: &&Line| l.special.is_some() || cfg.sales.down_payment_accounts.values().any(|a| a == &l.account);
        for l in d.lines.iter().filter(advance).filter(|l| l.controlling.as_ref().and_then(|c| c.wbs.as_ref()).is_some_and(|w| sub.contains(w))) {
            add(d.date, -l.local);
        }
    }
    rows.into_values().collect()
}

// ---------------------------------------------------------------- completion schedule

/// One project of the completion schedule (PROJ-130).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompletionRow {
    pub project: String,
    pub overdue: bool,
    pub over_budget: bool,
    /// Capital work in progress of the project at the date.
    pub cwip: Decimal,
    /// To be completed in: less than 1 year, 1-2 years, 2-3 years, more than 3 years.
    pub buckets: [Decimal; 4],
}

/// Completion schedule at a date: projects not yet technically complete that are overdue
/// (planned finish before the date) or over budget (actual cost above the overall budget),
/// with their capital work in progress placed by the expected finish (none: less than a year).
pub fn completion_schedule(cfg: &Config, st: &State, at: Date) -> Vec<CompletionRow> {
    let mut out = Vec::new();
    for (top, p) in &cfg.projects.projects {
        let s = st.controlling.status_of(&Obj::Wbs(top.clone())).status;
        if matches!(s, Status::TechnicallyComplete | Status::Closed) {
            continue;
        }
        let cwip: Decimal = report::ageing(cfg, st, top, at).buckets.iter().copied().sum();
        if cwip <= Decimal::ZERO {
            continue;
        }
        let overdue = p.data.planned_finish.is_some_and(|f| f < at);
        let budget = st.projects.budget_of(top, None);
        let actual = report::hierarchy(cfg, st, top, None).into_iter().find(|r| &r.element == top).map_or(Decimal::ZERO, |r| r.total_actual);
        let over_budget = budget > Decimal::ZERO && actual > budget;
        if !overdue && !over_budget {
            continue;
        }
        let days = p.data.expected_finish.map_or(0, |f| at.days_until(f));
        let i = match days {
            d if d < 365 => 0,
            d if d < 730 => 1,
            d if d < 1095 => 2,
            _ => 3,
        };
        let mut row = CompletionRow { project: top.clone(), overdue, over_budget, cwip, ..CompletionRow::default() };
        if let Some(b) = row.buckets.get_mut(i) {
            *b = cwip;
        }
        out.push(row);
    }
    out
}
