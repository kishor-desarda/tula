//! Companies Act 2013 audit trail and edit log (CTL-069..074).
//!
//! With `audit_trail` on, every document carries the acting user, the entry time and a trail
//! mark, and the hash chain must be on. Once the first marked document exists, every later
//! document must be marked too and the configuration must keep the setting: `audit` proves
//! from the documents alone that the trail was never switched off, even if someone replaced
//! the configuration without a change record.

use super::{Controls, ControlsEvent, ControlsRecord, ControlsState, FieldChange};
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;

type R<T> = Result<T, Rejection>;

/// Default retention: section 128(5), eight financial years.
pub const RETENTION_YEARS: u32 = 8;

pub(crate) fn mark(cfg: &Config, p: &Controls, d: &mut Draft, ctx: &Context) -> R<()> {
    if !p.audit_trail {
        return Ok(());
    }
    if ctx.entered_at.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Err(Rejection::HeaderFieldRequired { field: "entry time" });
    }
    if !cfg.gl.hash_chain {
        return Err(Rejection::Controls("the audit trail needs the hash chain (gl.hash_chain)".into()));
    }
    d.controls.get_or_insert_with(ControlsRecord::default).trail = true;
    Ok(())
}

pub(crate) fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut derived = ControlsState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        let r = d.controls.as_deref();
        if r.is_some_and(|r| r.event.is_some()) && !d.lines.is_empty() {
            return Err(format!("controls record {n} carries values"));
        }
        if derived.trail_from.is_some() {
            if !r.is_some_and(|r| r.trail) {
                return Err(format!("document {n} was posted without the audit trail after it had started"));
            }
            let x = d.gl();
            if x.and_then(|x| x.entered_by.as_ref()).is_none() || x.and_then(|x| x.entered_at.as_ref()).is_none() {
                return Err(format!("document {n} has no user or entry time in the audit trail"));
            }
        }
        derived.apply(d);
    }
    if derived != st.controls {
        return Err("controls state differs from the documents".into());
    }
    if let Some(first) = &derived.trail_from {
        if !cfg.controls.as_deref().is_some_and(|p| p.audit_trail) {
            return Err(format!("the audit trail started with document {first} and was switched off in the configuration"));
        }
    }
    Ok(())
}

fn fiscal_year_end(cfg: &Config, d: Date) -> Date {
    let fy = crate::engine::fiscal(cfg, d).map(|x| x.0).unwrap_or(d.y);
    let s = cfg.fiscal_year_start_month;
    if s <= 1 {
        Date::new(fy, 12, 31)
    } else {
        let m = s - 1;
        let y = fy.saturating_add(1);
        Date::new(y, m, Date::days_in_month(y, m))
    }
}

/// The last day a document must still be kept (end of its financial year + retention years).
pub fn keep_until(cfg: &Config, doc: &Document) -> Date {
    let years = cfg.controls.as_deref().and_then(|p| p.retention_years).unwrap_or(RETENTION_YEARS).max(RETENTION_YEARS);
    let end = fiscal_year_end(cfg, doc.date);
    // Saturating: an absurd retention keeps the document for good rather than overflowing
    // (or, without overflow checks, wrapping into the past and allowing a purge).
    let y = end.y.saturating_add(i32::try_from(years).unwrap_or(i32::MAX));
    Date::new(y, end.m, end.d.min(Date::days_in_month(y, end.m)))
}

/// May the archive drop a document today? Never before the retention period ends (CTL-072).
pub fn may_purge(cfg: &Config, st: &State, number: &str, today: Date) -> Result<(), String> {
    let d = st.documents.get(number).ok_or_else(|| format!("document {number} not found"))?;
    let until = keep_until(cfg, d);
    if today <= until {
        return Err(format!("document {number} must be kept until {:04}-{:02}-{:02}", until.y, until.m, until.d));
    }
    Ok(())
}

/// One entry of a document's edit log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditEntry {
    pub document: String,
    pub date: Date,
    pub user: Option<String>,
    pub at: Option<String>,
    pub action: String,
}

fn entry(d: &Document, action: String) -> EditEntry {
    let x = d.gl();
    EditEntry {
        document: d.number.clone(),
        date: d.date,
        user: x.and_then(|x| x.entered_by.clone()),
        at: x.and_then(|x| x.entered_at.clone()),
        action,
    }
}

/// Everything that happened to a document, in order: parking steps, creation, field and item
/// changes, releases, clearing, clearing reset and reversal (CTL-071).
pub fn edit_log(st: &State, number: &str) -> Vec<EditEntry> {
    let Some(doc) = st.documents.get(number) else { return Vec::new() };
    let mut out = Vec::new();
    if let Some(id) = doc.gl().and_then(|x| x.parked.clone()) {
        for (n, _, e) in crate::gl::parking::parked_history(st, &id) {
            if let Some(d) = st.documents.get(&n) {
                out.push(entry(d, format!("parked document {id}: {}", event_name(&e))));
            }
        }
        if let Some(v) = st.controls.approvals.get(&super::ObjectRef::new(super::ObjectKind::ParkedDocument, &id)) {
            for a in v {
                if let Some(d) = st.documents.get(&a.document) {
                    out.push(entry(d, format!("parked document {id}: released level {}", a.level)));
                }
            }
        }
    }
    out.push(entry(doc, format!("created: {}", doc.text)));
    let pos = st.order.iter().position(|n| n == number).unwrap_or(st.order.len());
    for n in st.order.iter().skip(pos + 1) {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.as_deref() == Some(number) {
            out.push(entry(d, "reversed".into()));
        }
        for i in d.clears.iter().filter(|i| i.document == number && d.number != number) {
            out.push(entry(d, format!("line {} cleared", i.line)));
        }
        for i in d.reopens.iter().filter(|i| i.document == number) {
            out.push(entry(d, format!("line {} clearing reset", i.line)));
        }
        for c in d.changes.iter().filter(|c| c.item.document == number) {
            out.push(entry(d, format!("line {} item data changed (payment block {:?})", c.item.line, c.payment_block)));
        }
        if let Some(crate::gl::model::GlEvent::FieldChanges(v)) = d.gl().and_then(|x| x.event.as_ref()) {
            for c in v.iter().filter(|c| c.document == number) {
                let line = c.line.map(|l| format!(" line {l}")).unwrap_or_default();
                out.push(entry(d, format!("{:?}{line} changed from {:?} to {:?}", c.field, c.old, c.new)));
            }
        }
        if let Some(ev) = d.controls.as_deref().and_then(|r| r.event.as_ref()) {
            let prefix = format!("{number}/");
            let about = |o: &super::ObjectRef| o.kind == super::ObjectKind::InvoicePayment && o.id.starts_with(&prefix);
            match ev {
                ControlsEvent::Approved { object, level, .. } if about(object) => {
                    out.push(entry(d, format!("payment release of {} level {level}", object.id)))
                }
                ControlsEvent::Rejected { object, reason, .. } if about(object) => {
                    out.push(entry(d, format!("payment release of {} rejected: {reason}", object.id)))
                }
                ControlsEvent::Revoked { object, level } if about(object) => {
                    out.push(entry(d, format!("payment release of {} level {level} revoked", object.id)))
                }
                _ => {}
            }
        }
    }
    out
}

fn event_name(e: &crate::gl::model::GlEvent) -> &'static str {
    use crate::gl::model::GlEvent as E;
    match e {
        E::Park { .. } => "parked",
        E::ParkChange { .. } => "changed",
        E::ParkComplete { .. } => "completed",
        E::ParkRelease { .. } => "released",
        E::ParkDelete { .. } => "deleted",
        _ => "recorded",
    }
}

/// One field change of master data or configuration, with who and when (CTL-074).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeEntry {
    pub document: String,
    pub date: Date,
    pub user: Option<String>,
    pub at: Option<String>,
    pub change: FieldChange,
}

/// Master-data and configuration changes between two dates, optionally of one user or area.
pub fn changes(st: &State, from: Date, to: Date, user: Option<&str>, area: Option<&str>) -> Vec<ChangeEntry> {
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date < from || d.date > to {
            continue;
        }
        let Some(ControlsEvent::Changed { changes, .. }) = d.controls.as_deref().and_then(|r| r.event.as_ref()) else { continue };
        let x = d.gl();
        let by = x.and_then(|x| x.entered_by.clone());
        if user.is_some_and(|u| by.as_deref() != Some(u)) {
            continue;
        }
        for c in changes.iter().filter(|c| area.is_none_or(|a| c.area == a)) {
            out.push(ChangeEntry {
                document: d.number.clone(),
                date: d.date,
                user: by.clone(),
                at: x.and_then(|x| x.entered_at.clone()),
                change: c.clone(),
            });
        }
    }
    out
}
