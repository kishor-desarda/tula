//! Runs over many documents: accrual reversal run with the planned reasons (GL-074), mass
//! reversal by selection (GL-069), and the test run that shows what a list of requests would
//! post (or why not) without posting anything.

use super::model::*;
use crate::model::*;
use crate::periods::Context;
use crate::state::{Kernel, State};

/// Documents to select for a mass reversal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DocSelection {
    /// Number range (inclusive).
    pub numbers: Option<(String, String)>,
    pub doc_types: Vec<String>,
    pub from: Option<Date>,
    pub to: Option<Date>,
    pub reference: Option<String>,
    pub entered_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MassReversal {
    pub selection: DocSelection,
    pub reason: String,
    /// Reversal date; none = each original's date (or its planned reversal date).
    pub date: Option<Date>,
    /// Special period for the reversals.
    pub period: Option<u32>,
}

fn selected(sel: &DocSelection, d: &Document) -> bool {
    sel.numbers.as_ref().is_none_or(|(a, b)| a.as_str() <= d.number.as_str() && d.number.as_str() <= b.as_str())
        && (sel.doc_types.is_empty() || sel.doc_types.contains(&d.doc_type))
        && sel.from.is_none_or(|f| d.date >= f)
        && sel.to.is_none_or(|t| d.date <= t)
        && sel.reference.as_ref().is_none_or(|r| d.reference.as_ref() == Some(r))
        && sel.entered_by.as_ref().is_none_or(|u| d.gl().and_then(|x| x.entered_by.as_ref()) == Some(u))
}

/// Reversal requests for the selected documents, and the documents left out with the reason
/// (already reversed, a reversal, a record without value).
pub fn mass_reversal_plan(st: &State, m: &MassReversal) -> (Vec<Request>, Vec<String>) {
    let mut out = Vec::new();
    let mut skipped = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if !selected(&m.selection, d) {
            continue;
        }
        if d.gl().is_some_and(|x| x.event.is_some()) || d.lines.is_empty() {
            skipped.push(format!("{n}: record without value"));
            continue;
        }
        if d.reverses.is_some() {
            skipped.push(format!("{n}: is a reversal"));
            continue;
        }
        if st.reversed.contains(n) {
            skipped.push(format!("{n}: already reversed"));
            continue;
        }
        let date = m.date.or(d.reverse_on).unwrap_or(d.date);
        let reversal = Reversal { date, document: n.clone(), reason: m.reason.clone() };
        out.push(match m.period {
            Some(period) => Request::Gl(GlRequest::ReverseInto(ReverseInto { reversal, period })),
            None => Request::Reversal(reversal),
        });
    }
    (out, skipped)
}

/// Reversals due up to a date for documents with a planned reversal date, with each
/// document's planned reason (else `default_reason`) - the accrual reversal run (GL-074).
/// Ledger-group documents are included (issue 206).
pub fn accrual_reversals(st: &State, upto: Date, default_reason: &str) -> Vec<Request> {
    crate::dims::ledgers::due_for_reversal(st, upto)
        .into_iter()
        .map(|(d, on)| {
            let reason = d.gl().and_then(|x| x.reverse_reason.clone()).unwrap_or_else(|| default_reason.to_string());
            Request::Reversal(Reversal { date: on, document: d.number.clone(), reason })
        })
        .collect()
}

/// Result of one request of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunLine {
    pub request: Request,
    pub result: Result<Document, Rejection>,
}

/// Test run: post the requests one after another on a copy of the state; nothing changes.
pub fn test_run(cfg: &Config, st: &State, requests: &[Request], ctx: &Context) -> Vec<RunLine> {
    let mut k = Kernel { config: cfg.clone(), state: st.clone() };
    execute_run(&mut k, requests, ctx)
}

/// Post the requests; a refused one is listed and the run goes on.
pub fn execute_run(k: &mut Kernel, requests: &[Request], ctx: &Context) -> Vec<RunLine> {
    requests.iter().map(|r| RunLine { request: r.clone(), result: k.execute_with(r, ctx) }).collect()
}
