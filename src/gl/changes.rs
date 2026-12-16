//! Change of descriptive fields of posted documents (GL-079 - GL-082): header text and
//! reference, line text and assignment, by change rules (field x account kind; frozen when
//! the item is cleared or the period closed). Values never change in the document itself:
//! each change is a record (who, when, old, new) and reports read the current value.

use super::model::*;
use crate::engine::Draft;
use crate::model::*;
use crate::periods::{self, Context};
use crate::state::State;
use std::collections::BTreeSet;

type R<T> = Result<T, Rejection>;

/// The value a field had when the document was posted.
pub fn original(d: &Document, line: Option<u32>, field: &ChangeField) -> Option<String> {
    let l = line.and_then(|n| d.lines.iter().find(|l| l.no == n));
    match field {
        ChangeField::HeaderText => Some(d.text.clone()).filter(|t| !t.is_empty()),
        ChangeField::Reference => d.reference.clone(),
        ChangeField::LineText => l.and_then(|l| l.text.clone()),
        ChangeField::Assignment => l.and_then(|l| l.assignment.clone()),
    }
}

/// Current value of a field (after changes).
pub fn current(st: &State, d: &Document, line: Option<u32>, field: &ChangeField) -> Option<String> {
    match st.gl.fields.get(&(d.number.clone(), line, field.clone())) {
        Some(v) => v.clone(),
        None => original(d, line, field),
    }
}

/// A line with its current text and assignment.
pub fn effective_line(st: &State, document: &str, line: u32) -> Option<Line> {
    let d = st.documents.get(document)?;
    let mut l = d.lines.iter().find(|l| l.no == line)?.clone();
    l.text = current(st, d, Some(line), &ChangeField::LineText);
    l.assignment = current(st, d, Some(line), &ChangeField::Assignment);
    Some(l)
}

/// Change history of a document: (record, user, entered at, change).
pub fn history(st: &State, document: &str) -> Vec<(String, Option<String>, Option<String>, FieldChangeRecord)> {
    let mut out = Vec::new();
    for n in st.gl.field_log.get(document).map_or(&[][..], Vec::as_slice) {
        let Some(d) = st.documents.get(n) else { continue };
        let Some(x) = d.gl() else { continue };
        if let Some(GlEvent::FieldChanges(recs)) = &x.event {
            for r in recs.iter().filter(|r| r.document == document) {
                out.push((n.clone(), x.entered_by.clone(), x.entered_at.clone(), r.clone()));
            }
        }
    }
    out
}

fn not(field: &ChangeField, reason: &str) -> Rejection {
    Rejection::NotChangeable { field: format!("{field:?}"), reason: reason.to_string() }
}

pub(crate) fn change_fields(cfg: &Config, st: &State, c: &FieldChanges, ctx: &Context) -> R<Draft> {
    super::user(ctx)?;
    if c.changes.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    let mut seen = BTreeSet::new();
    let mut recs = Vec::with_capacity(c.changes.len());
    for ch in &c.changes {
        let d = st.documents.get(&ch.document).ok_or_else(|| Rejection::DocumentNotFound(ch.document.clone()))?;
        if d.doc_type == DOC_CHANGE || d.gl().is_some_and(|x| x.event.is_some()) {
            return Err(not(&ch.field, "a record without value is not changed"));
        }
        let header = matches!(ch.field, ChangeField::HeaderText | ChangeField::Reference);
        if header != ch.line.is_none() {
            return Err(Rejection::GlInvalid(format!("{:?} is a {} field", ch.field, if header { "header" } else { "line" })));
        }
        let line = match ch.line {
            Some(n) => Some(d.lines.iter().find(|l| l.no == n).ok_or_else(|| Rejection::GlInvalid(format!("{} has no line {n}", d.number)))?),
            None => None,
        };
        let kind = match line {
            Some(l) => Some(cfg.accounts.get(&l.account).ok_or_else(|| Rejection::UnknownAccount(l.account.clone()))?.kind),
            None => None,
        };
        let rule = cfg
            .gl
            .change_rules
            .iter()
            .find(|r| r.field == ch.field && (r.kind.is_none() || r.kind == kind))
            .ok_or_else(|| not(&ch.field, "not changeable"))?;
        if let Some(l) = line {
            let it = ItemRef { document: d.number.clone(), line: l.no };
            if rule.not_if_cleared && st.cleared.contains_key(&it) {
                return Err(not(&ch.field, "item cleared"));
            }
        }
        if rule.not_if_period_closed {
            let lines: Vec<Line> = line.into_iter().cloned().collect();
            if periods::check(cfg, ctx, d.fiscal_year, d.period, &lines, false).is_err() {
                return Err(not(&ch.field, "period closed"));
            }
        }
        if !seen.insert((ch.document.clone(), ch.line, ch.field.clone())) {
            return Err(Rejection::GlInvalid(format!("{} {:?} changed twice in one request", ch.document, ch.field)));
        }
        let old = current(st, d, ch.line, &ch.field);
        let new = ch.value.clone().filter(|v| !v.trim().is_empty());
        if old == new {
            return Err(Rejection::NothingToChange);
        }
        recs.push(FieldChangeRecord { document: ch.document.clone(), line: ch.line, field: ch.field.clone(), old, new });
    }
    let text = match recs.as_slice() {
        [one] => format!("Change of {}", one.document),
        many => format!("Mass change of {} fields", many.len()),
    };
    Ok(super::event_draft(cfg, c.date, text, GlEvent::FieldChanges(recs)))
}
