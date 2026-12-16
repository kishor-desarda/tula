//! Control reports (CTL-083..086): who posted what, who approved what, what waits for a
//! release or a confirmation, and who may do what.

use super::auth::{self, Activity, Scope};
use super::release::{self, ObjectKind, ObjectRef};
use super::ControlsEvent;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostedRow {
    pub number: String,
    pub date: Date,
    pub doc_type: String,
    pub user: Option<String>,
    pub at: Option<String>,
    /// Total debits in company currency (0 for records without value).
    pub amount: Decimal,
    pub text: String,
}

/// Documents posted between two dates, optionally by one user (CTL-083).
pub fn posted_by(st: &State, from: Date, to: Date, user: Option<&str>) -> Vec<PostedRow> {
    st.order
        .iter()
        .filter_map(|n| st.documents.get(n))
        .filter(|d| from <= d.date && d.date <= to)
        .map(|d| {
            let x = d.gl();
            PostedRow {
                number: d.number.clone(),
                date: d.date,
                doc_type: d.doc_type.clone(),
                user: x.and_then(|x| x.entered_by.clone()),
                at: x.and_then(|x| x.entered_at.clone()),
                amount: d.lines.iter().map(|l| l.local).filter(|v| *v > Decimal::ZERO).sum(),
                text: d.text.clone(),
            }
        })
        .filter(|r| user.is_none_or(|u| r.user.as_deref() == Some(u)))
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRow {
    pub document: String,
    pub date: Date,
    pub user: Option<String>,
    pub on_behalf: Option<String>,
    /// Object released (or the partner confirmed).
    pub object: String,
    pub action: String,
}

/// Every release, rejection, revocation, submission and confirmation (CTL-084), including
/// single-level releases of parked entries.
pub fn approvals(st: &State) -> Vec<ApprovalRow> {
    let mut out = Vec::new();
    for d in st.order.iter().filter_map(|n| st.documents.get(n)) {
        let user = d.gl().and_then(|x| x.entered_by.clone());
        let row = |object: String, action: String, on_behalf: Option<String>| ApprovalRow {
            document: d.number.clone(),
            date: d.date,
            user: user.clone(),
            on_behalf,
            object,
            action,
        };
        let name = |o: &ObjectRef| format!("{} {}", o.kind.name(), o.id);
        if let Some(crate::gl::model::GlEvent::ParkRelease { id }) = d.gl().and_then(|x| x.event.as_ref()) {
            out.push(row(format!("ParkedDocument {id}"), "released".into(), None));
        }
        match d.controls.as_deref().and_then(|r| r.event.as_ref()) {
            Some(ControlsEvent::Approved { object, level, group, on_behalf, .. }) => {
                out.push(row(name(object), format!("released level {level} ({group})"), on_behalf.clone()))
            }
            Some(ControlsEvent::Rejected { object, reason, .. }) => out.push(row(name(object), format!("rejected: {reason}"), None)),
            Some(ControlsEvent::Revoked { object, level }) => out.push(row(name(object), format!("revoked level {level}"), None)),
            Some(ControlsEvent::Submitted { object, value, .. }) => out.push(row(name(object), format!("submitted ({value})"), None)),
            Some(ControlsEvent::Confirmed { partner, accept }) => {
                out.push(row(format!("partner {partner}"), if *accept { "changes confirmed".into() } else { "changes rejected".into() }, None))
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRow {
    pub kind: String,
    pub id: String,
    pub value: Decimal,
    /// Groups of the levels needed, in order.
    pub required: Vec<String>,
    pub done: usize,
    pub rejected: bool,
}

fn row(cfg: &Config, st: &State, o: &ObjectRef, out: &mut Vec<PendingRow>) -> R<()> {
    let s = release::status(cfg, st, o)?;
    if !s.required.is_empty() && !s.released() {
        out.push(PendingRow {
            kind: o.kind.name().into(),
            id: o.id.clone(),
            value: s.value,
            required: s.required.clone(),
            done: s.done.len(),
            rejected: s.rejected,
        });
    }
    Ok(())
}

/// What waits for a release or a confirmation (CTL-085).
pub fn pending(cfg: &Config, st: &State) -> R<Vec<PendingRow>> {
    let mut out = Vec::new();
    for (id, p) in st.gl.parked.iter().filter(|(_, p)| p.status == crate::gl::state::ParkStatus::Open) {
        if let Some(rule) = crate::gl::parking::approval_rule(cfg, &p.entry)? {
            if p.released_by.is_none() {
                let value = crate::gl::parking::amount(cfg, &p.entry)?;
                out.push(PendingRow {
                    kind: "ParkedDocument (single level)".into(),
                    id: id.clone(),
                    value,
                    required: vec![rule.approver_group.clone()],
                    done: 0,
                    rejected: false,
                });
            }
        }
        row(cfg, st, &ObjectRef::new(ObjectKind::ParkedDocument, id), &mut out)?;
    }
    for id in st.logistics.parked.keys() {
        row(cfg, st, &ObjectRef::new(ObjectKind::ParkedInvoice, id), &mut out)?;
    }
    for po in st.logistics.orders.keys() {
        row(cfg, st, &ObjectRef::new(ObjectKind::PurchaseOrder, po), &mut out)?;
    }
    for o in st.controls.submissions.keys() {
        row(cfg, st, o, &mut out)?;
    }
    if cfg.controls.as_deref().is_some_and(|p| p.strategies.iter().any(|s| s.object == ObjectKind::InvoicePayment)) {
        for i in st.open.iter().filter(|i| release::vendor_invoice_item(cfg, st, i)) {
            row(cfg, st, &ObjectRef::new(ObjectKind::InvoicePayment, &format!("{}/{}", i.document, i.line)), &mut out)?;
        }
    }
    for (partner, p) in &st.controls.pending {
        out.push(PendingRow {
            kind: "PartnerChange".into(),
            id: format!("{partner}: {}", p.fields.keys().cloned().collect::<Vec<_>>().join(", ")),
            value: Decimal::ZERO,
            required: vec!["second person".into()],
            done: 0,
            rejected: p.rejected,
        });
    }
    Ok(out)
}

/// Users allowed an activity within a scope on a day (CTL-086).
pub fn who_may(cfg: &Config, activity: Activity, scope: &Scope, today: Date) -> Vec<String> {
    let Some(p) = cfg.controls.as_deref() else { return Vec::new() };
    p.users.keys().filter(|u| auth::allowed(cfg, u, activity, scope, today)).cloned().collect()
}
