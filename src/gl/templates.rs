//! Sample documents, recurring entries and their run, account assignment models and posting
//! with reference (copy of a document) - GL-044 to GL-051.

use super::model::*;
use super::state::TemplateState;
use crate::engine::{check_scale, decimals, div, mul, round_to, Draft};
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

const FAR: Date = Date::new(9999, 12, 31);

/// Scheduled run dates of a recurring entry up to `upto`: every N months on a day (clamped
/// to the month end) or the run calendar, between the first and last date, at most `runs`.
pub fn schedule_dates(s: &Schedule, upto: Date) -> Vec<Date> {
    let mut out = Vec::new();
    if !s.calendar.is_empty() {
        let mut c = s.calendar.clone();
        c.sort();
        c.dedup();
        out = c.into_iter().filter(|d| *d >= s.first && s.last.is_none_or(|l| *d <= l)).collect();
    } else {
        let every = s.every_months.max(1);
        let day = s.day.unwrap_or(s.first.d);
        let cap = s.runs.map_or(usize::MAX, |r| r as usize);
        for k in 0..2400u32 {
            let d = s.first.add_months(k.saturating_mul(every), Some(day));
            if d > upto || s.last.is_some_and(|l| d > l) || out.len() >= cap {
                break;
            }
            if d >= s.first {
                out.push(d);
            }
        }
    }
    if let Some(n) = s.runs {
        out.truncate(n as usize);
    }
    out.retain(|d| *d <= upto);
    out
}

/// True when a recurring entry has posted every scheduled date and none is left.
pub fn finished(st: &State, id: &str) -> bool {
    let Some(t) = st.gl.templates.get(id) else { return false };
    let TemplateKind::Recurring(s) = &t.template.kind else { return false };
    if s.last.is_none() && s.runs.is_none() && s.calendar.is_empty() {
        return false;
    }
    schedule_dates(s, FAR).iter().all(|d| t.runs.contains(d))
}

fn check_schedule(s: &Schedule) -> R<()> {
    for d in std::iter::once(&s.first).chain(s.last.iter()).chain(s.calendar.iter()) {
        if !d.valid() {
            return Err(Rejection::BadDate(*d));
        }
    }
    if s.last.is_some_and(|l| l < s.first) {
        return Err(Rejection::GlInvalid("last run date before the first".into()));
    }
    if s.day.is_some_and(|d| d == 0 || d > 31) || s.runs == Some(0) {
        return Err(Rejection::GlInvalid("run day or number of runs out of range".into()));
    }
    Ok(())
}

/// Save a template (create or change): a stored entry with its own id, never a ledger
/// document (GL-044, GL-045, GL-048).
pub(crate) fn save(cfg: &Config, st: &State, t: &SaveTemplate, ctx: &Context) -> R<Draft> {
    super::user(ctx)?;
    if t.id.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "template id" });
    }
    let e = &t.template.entry;
    cfg.series.get(&e.journal.doc_type).ok_or_else(|| Rejection::UnknownDocType(e.journal.doc_type.clone()))?;
    if e.journal.lines.len() < 2 {
        return Err(Rejection::TooFewLines);
    }
    for l in &e.journal.lines {
        crate::engine::account(cfg, &l.account)?;
    }
    if e.template.is_some() || e.reverse_on.is_some() {
        return Err(Rejection::GlInvalid("a template carries no run or planned reversal".into()));
    }
    if let TemplateKind::Recurring(s) = &t.template.kind {
        check_schedule(s)?;
    }
    if let Some(old) = st.gl.templates.get(&t.id) {
        if old.deleted {
            return Err(Rejection::GlInvalid(format!("template {} is deleted", t.id)));
        }
        if std::mem::discriminant(&old.template.kind) != std::mem::discriminant(&t.template.kind) {
            return Err(Rejection::GlInvalid("a sample cannot become a recurring entry or back".into()));
        }
    }
    Ok(super::event_draft(cfg, t.date, format!("Template {} saved", t.id), GlEvent::TemplateSave { id: t.id.clone(), template: t.template.clone() }))
}

pub(crate) fn delete(cfg: &Config, st: &State, a: &ParkAction, ctx: &Context) -> R<Draft> {
    super::user(ctx)?;
    let t = st.gl.templates.get(&a.id).ok_or_else(|| Rejection::UnknownId(a.id.clone()))?;
    if t.deleted {
        return Err(Rejection::GlInvalid(format!("template {} is deleted", a.id)));
    }
    Ok(super::event_draft(cfg, a.date, format!("Template {} deleted", a.id), GlEvent::TemplateDelete { id: a.id.clone() }))
}

/// A recurring run must post a scheduled, not yet posted date of a live recurring entry, on
/// that date (replay-safe: nothing doubled, GL-046).
pub(crate) fn check_run(st: &State, run: &TemplateRun, j: &Journal) -> R<()> {
    let t = st.gl.templates.get(&run.id).ok_or_else(|| Rejection::UnknownId(run.id.clone()))?;
    if t.deleted {
        return Err(Rejection::GlInvalid(format!("template {} is deleted", run.id)));
    }
    let TemplateKind::Recurring(s) = &t.template.kind else {
        return Err(Rejection::GlInvalid(format!("{} is a sample document; it never posts", run.id)));
    };
    if j.date != run.date || !schedule_dates(s, run.date).contains(&run.date) {
        return Err(Rejection::GlInvalid(format!("{} is not a scheduled date of {}", j.date, run.id)));
    }
    if t.runs.contains(&run.date) {
        return Err(Rejection::GlInvalid(format!("recurring entry {} already posted for {}", run.id, run.date)));
    }
    Ok(())
}

fn run_entry(id: &str, t: &TemplateState, s: &Schedule, date: Date) -> Request {
    let mut e = t.template.entry.clone();
    e.journal.date = date;
    e.journal.translation_date = None;
    e.journal.number = None;
    e.document_date = None;
    if !s.keep_local {
        // Translate at the run date (GL-047); typed company amounts only with `keep_local`.
        e.journal.rate = None;
        for l in &mut e.journal.lines {
            if !l.amount.is_zero() {
                l.local = None;
                l.group = None;
            }
        }
    }
    e.template = Some(TemplateRun { id: id.to_string(), date });
    Request::Gl(GlRequest::Entry(e))
}

/// The recurring run for a date: for every live recurring template its earliest due,
/// unposted scheduled date, dated on that date (GL-046). One date per template per run, as
/// the reference does: repeated runs catch up on the dates still due.
pub fn recurring_plan(st: &State, run_date: Date) -> Vec<Request> {
    let mut seen = std::collections::BTreeSet::new();
    due(st, run_date)
        .into_iter()
        .filter(|(id, _)| seen.insert(id.clone()))
        .filter_map(|(id, d)| {
            let t = st.gl.templates.get(&id)?;
            let TemplateKind::Recurring(s) = &t.template.kind else { return None };
            Some(run_entry(&id, t, s, d))
        })
        .collect()
}

/// Due, not yet posted recurring entries up to a date (GL-048 list of due entries).
pub fn due(st: &State, upto: Date) -> Vec<(String, Date)> {
    let mut out = Vec::new();
    for (id, t) in &st.gl.templates {
        if t.deleted {
            continue;
        }
        if let TemplateKind::Recurring(s) = &t.template.kind {
            for d in schedule_dates(s, upto) {
                if !t.runs.contains(&d) {
                    out.push((id.clone(), d));
                }
            }
        }
    }
    out.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
    out
}

/// Next scheduled date after the last posted run; None when finished (GL-046).
pub fn next_due(st: &State, id: &str) -> Option<Date> {
    let t = st.gl.templates.get(id)?;
    let TemplateKind::Recurring(s) = &t.template.kind else { return None };
    if t.deleted {
        return None;
    }
    let last = t.runs.iter().next_back().copied();
    schedule_dates(s, FAR).into_iter().find(|d| !t.runs.contains(d) && last.is_none_or(|l| *d > l))
}

/// A new entry from a sample document (or any template) for a date (GL-044).
pub fn from_template(st: &State, id: &str, date: Date) -> R<Entry> {
    let t = st.gl.templates.get(id).ok_or_else(|| Rejection::UnknownId(id.to_string()))?;
    if t.deleted {
        return Err(Rejection::GlInvalid(format!("template {id} is deleted")));
    }
    let mut e = t.template.entry.clone();
    e.journal.date = date;
    Ok(e)
}

/// Split a total by an account assignment model's ratios; the last line takes the rounding
/// (GL-049). Positive total = debit lines; the caller adds the other side.
pub fn expand_model(cfg: &Config, model: &str, total: Decimal, currency: &str) -> R<Vec<JournalLine>> {
    let m = cfg.gl.assignment_models.get(model).ok_or_else(|| Rejection::UnknownId(model.to_string()))?;
    let sum: Decimal = m.lines.iter().map(|l| l.ratio).sum();
    if m.lines.is_empty() || sum <= Decimal::ZERO || m.lines.iter().any(|l| l.ratio < Decimal::ZERO) {
        return Err(Rejection::GlInvalid(format!("model {model} has no positive ratios")));
    }
    let dp = decimals(cfg, currency)?;
    check_scale(cfg, currency, total)?;
    let mut out = Vec::with_capacity(m.lines.len());
    let mut used = Decimal::ZERO;
    for (i, l) in m.lines.iter().enumerate() {
        let amount = if i + 1 == m.lines.len() { total - used } else { round_to(div(mul(total, l.ratio)?, sum)?, dp) };
        used += amount;
        out.push(JournalLine {
            account: l.account.clone(),
            partner: l.partner.clone(),
            amount,
            cost_center: l.cost_center.clone(),
            text: l.text.clone(),
            ..Default::default()
        });
    }
    Ok(out)
}

/// Options for posting with reference (GL-050).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOptions {
    pub date: Date,
    pub reverse_sign: bool,
    pub without_amounts: bool,
    /// Only G/L account lines.
    pub gl_only: bool,
    pub keep_texts: bool,
    /// Copy the company-currency amounts too.
    pub keep_local: bool,
}

/// A new entry copied from a posted document. Only entered lines are copied (the engine
/// derives generated lines again). Parked documents and records are no references; an accrual
/// copies into an accrual (the new entry needs its own reversal date, GL-051).
pub fn copy_document(cfg: &Config, st: &State, number: &str, o: &CopyOptions) -> R<Entry> {
    let Some(d) = st.documents.get(number) else {
        if st.gl.parked.contains_key(number) {
            return Err(Rejection::GlInvalid(format!("{number} is a parked document; it cannot be a reference")));
        }
        return Err(Rejection::DocumentNotFound(number.to_string()));
    };
    if d.gl().is_some_and(|x| x.event.is_some()) || d.doc_type == DOC_CHANGE {
        return Err(Rejection::GlInvalid(format!("{number} is a record without value")));
    }
    let sign = if o.reverse_sign { -Decimal::ONE } else { Decimal::ONE };
    let lines: Vec<JournalLine> = d
        .lines
        .iter()
        .filter(|l| l.role == LineRole::Entered)
        .filter(|l| !o.gl_only || cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Gl))
        .map(|l| JournalLine {
            account: l.account.clone(),
            partner: l.partner.clone(),
            amount: if o.without_amounts { Decimal::ZERO } else { l.doc * sign },
            cost_center: l.cost_center.clone(),
            assignment: l.assignment.clone(),
            text: if o.keep_texts { l.text.clone() } else { None },
            local: (o.keep_local && !o.without_amounts).then_some(l.local * sign),
            currency: l.currency.clone(),
            category: l.category,
            profit_center: l.profit_center.clone(),
            segment: l.segment.clone(),
            functional_area: l.functional_area.clone(),
            ..Default::default()
        })
        .collect();
    Ok(Entry {
        journal: Journal {
            doc_type: d.doc_type.clone(),
            date: o.date,
            currency: d.currency.clone(),
            text: if o.keep_texts { d.text.clone() } else { String::new() },
            lines,
            import: false,
            reference: if o.keep_texts { d.reference.clone() } else { None },
            special_period: None,
            translation_date: None,
            rate: None,
            number: None,
        },
        document_date: None,
        reverse_on: None,
        reverse_reason: d.gl().and_then(|x| x.reverse_reason.clone()),
        template: None,
    })
}
