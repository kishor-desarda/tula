//! General-ledger records derived from the documents (parked documents, templates and their
//! runs, changed fields). Rebuilt by `apply` in posting order; `audit` re-derives it.

use super::model::*;
use crate::model::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParkStatus {
    Open,
    Posted(String),
    Deleted { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParkedDoc {
    pub entry: Entry,
    pub parked_by: String,
    pub last_changed_by: String,
    pub complete: bool,
    pub released_by: Option<String>,
    pub status: ParkStatus,
    /// Records of this parked document (park, changes, release, ...), in order.
    pub events: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateState {
    pub template: Template,
    pub deleted: bool,
    /// Scheduled dates already posted (recurring entries).
    pub runs: BTreeSet<Date>,
    /// Documents posted from the template.
    pub posted: Vec<String>,
    pub events: Vec<String>,
}

/// Changed field: (document, line or none for the header, field).
pub type FieldKey = (String, Option<u32>, ChangeField);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GlState {
    pub parked: BTreeMap<String, ParkedDoc>,
    pub templates: BTreeMap<String, TemplateState>,
    /// Current value of every changed field.
    pub fields: BTreeMap<FieldKey, Option<String>>,
    /// Change records (event documents) per changed document.
    pub field_log: BTreeMap<String, Vec<String>>,
}

impl GlState {
    pub fn apply(&mut self, d: &Document) {
        let Some(x) = d.gl() else { return };
        let user = x.entered_by.clone().unwrap_or_default();
        if let Some(id) = &x.parked {
            if let Some(p) = self.parked.get_mut(id) {
                p.status = ParkStatus::Posted(d.number.clone());
                p.events.push(d.number.clone());
            }
        }
        if let Some(run) = &x.template {
            if let Some(t) = self.templates.get_mut(&run.id) {
                t.runs.insert(run.date);
                t.posted.push(d.number.clone());
            }
        }
        let Some(ev) = &x.event else { return };
        let n = d.number.clone();
        match ev {
            GlEvent::Park { id, entry, complete } => {
                self.parked.insert(
                    id.clone(),
                    ParkedDoc {
                        entry: entry.clone(),
                        parked_by: user.clone(),
                        last_changed_by: user,
                        complete: *complete,
                        released_by: None,
                        status: ParkStatus::Open,
                        events: vec![n],
                    },
                );
            }
            GlEvent::ParkChange { id, new, complete, .. } => {
                if let Some(p) = self.parked.get_mut(id) {
                    p.entry = new.clone();
                    p.complete = *complete;
                    // A change after release needs a new release.
                    p.released_by = None;
                    p.last_changed_by = user;
                    p.events.push(n);
                }
            }
            GlEvent::ParkComplete { id } => {
                if let Some(p) = self.parked.get_mut(id) {
                    p.complete = true;
                    p.events.push(n);
                }
            }
            GlEvent::ParkRelease { id } => {
                if let Some(p) = self.parked.get_mut(id) {
                    p.released_by = Some(user);
                    p.events.push(n);
                }
            }
            GlEvent::ParkDelete { id, reason } => {
                if let Some(p) = self.parked.get_mut(id) {
                    p.status = ParkStatus::Deleted { reason: reason.clone() };
                    p.events.push(n);
                }
            }
            GlEvent::TemplateSave { id, template } => {
                let t = self.templates.entry(id.clone()).or_insert_with(|| TemplateState {
                    template: template.clone(),
                    deleted: false,
                    runs: BTreeSet::new(),
                    posted: Vec::new(),
                    events: Vec::new(),
                });
                t.template = template.clone();
                t.events.push(n);
            }
            GlEvent::TemplateDelete { id } => {
                if let Some(t) = self.templates.get_mut(id) {
                    t.deleted = true;
                    t.events.push(n);
                }
            }
            GlEvent::FieldChanges(recs) => {
                for r in recs {
                    self.fields.insert((r.document.clone(), r.line, r.field.clone()), r.new.clone());
                    let log = self.field_log.entry(r.document.clone()).or_default();
                    if log.last() != Some(&n) {
                        log.push(n.clone());
                    }
                }
            }
            GlEvent::ResetClearing { .. } => {}
        }
    }
}
