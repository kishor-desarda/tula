//! Independent checks of the general-ledger records: parked documents post once, after
//! release where required; recurring runs only on scheduled dates, once; every field change
//! starts from the value before it; the hash chain is unbroken.

use super::model::*;
use super::state::GlState;
use crate::model::*;
use crate::state::State;
use std::collections::{BTreeMap, BTreeSet};

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    let mut derived = GlState::default();
    // Parked: id -> (entry, open, released after last change).
    let mut parked: BTreeMap<String, (Entry, bool, bool)> = BTreeMap::new();
    // Templates: id -> (template, deleted, posted dates).
    let mut templates: BTreeMap<String, (Template, bool, BTreeSet<Date>)> = BTreeMap::new();
    let mut fields: BTreeMap<(String, Option<u32>, ChangeField), Option<String>> = BTreeMap::new();
    let mut chained = false;
    let mut prev: Option<&Document> = None;
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        derived.apply(d);
        let x = d.gl();
        // Hash chain (GL-188): once started, every document names the one before it.
        match x.and_then(|x| x.prev_hash.as_ref()) {
            Some(h) => {
                let want = prev.map(|p| p.hash.clone()).unwrap_or_default();
                if *h != want {
                    return Err(format!("document {n}: hash chain broken (previous document missing or changed)"));
                }
                chained = true;
            }
            None if chained => return Err(format!("document {n}: hash chain interrupted")),
            None => {}
        }
        prev = Some(d);
        let Some(x) = x else { continue };
        if x.event.is_some() && !d.lines.is_empty() {
            return Err(format!("record {n} carries values"));
        }
        if let Some(id) = &x.parked {
            let (entry, open, released) = parked.get_mut(id).ok_or_else(|| format!("document {n} posts unknown parked document {id}"))?;
            if !*open {
                return Err(format!("document {n}: parked document {id} posted twice or after deletion"));
            }
            // Judged by the rules in force when it was posted (recorded on the document); a
            // rule added later does not make an earlier posting wrong (issue 207).
            let required = match x.release_required {
                Some(r) => r,
                None => super::parking::approval_rule(cfg, entry).ok().flatten().is_some(),
            };
            if required && !*released {
                return Err(format!("document {n}: parked document {id} posted without release"));
            }
            *open = false;
        }
        if let Some(run) = &x.template {
            let (t, deleted, done) = templates.get_mut(&run.id).ok_or_else(|| format!("document {n} runs unknown template {}", run.id))?;
            let TemplateKind::Recurring(s) = &t.kind else {
                return Err(format!("document {n}: template {} is not a recurring entry", run.id));
            };
            if *deleted || d.date != run.date || !super::templates::schedule_dates(s, run.date).contains(&run.date) || !done.insert(run.date) {
                return Err(format!("document {n}: recurring run {} on {} not scheduled or repeated", run.id, run.date));
            }
        }
        match &x.event {
            Some(GlEvent::Park { id, entry, .. }) => {
                if parked.insert(id.clone(), (entry.clone(), true, false)).is_some() {
                    return Err(format!("record {n}: parked id {id} used twice"));
                }
            }
            Some(GlEvent::ParkChange { id, old, new, .. }) => {
                let p = parked.get_mut(id).ok_or_else(|| format!("record {n}: unknown parked document {id}"))?;
                if p.0 != *old || !p.1 {
                    return Err(format!("record {n}: change of parked document {id} does not start from its last version"));
                }
                (p.0, p.2) = (new.clone(), false);
            }
            Some(GlEvent::ParkRelease { id }) => {
                let p = parked.get_mut(id).ok_or_else(|| format!("record {n}: unknown parked document {id}"))?;
                p.2 = true;
            }
            Some(GlEvent::ParkDelete { id, .. }) => {
                let p = parked.get_mut(id).ok_or_else(|| format!("record {n}: unknown parked document {id}"))?;
                p.1 = false;
            }
            Some(GlEvent::TemplateSave { id, template }) => {
                let e = templates.entry(id.clone()).or_insert_with(|| (template.clone(), false, BTreeSet::new()));
                e.0 = template.clone();
            }
            Some(GlEvent::TemplateDelete { id }) => {
                templates.get_mut(id).ok_or_else(|| format!("record {n}: unknown template {id}"))?.1 = true;
            }
            Some(GlEvent::FieldChanges(recs)) => {
                for r in recs {
                    let orig = st.documents.get(&r.document).ok_or_else(|| format!("record {n} changes unknown document {}", r.document))?;
                    let key = (r.document.clone(), r.line, r.field.clone());
                    let before = match fields.get(&key) {
                        Some(v) => v.clone(),
                        None => super::changes::original(orig, r.line, &r.field),
                    };
                    if before != r.old {
                        return Err(format!("record {n}: change of {} {:?} does not start from the value before it", r.document, r.field));
                    }
                    fields.insert(key, r.new.clone());
                }
            }
            Some(GlEvent::ParkComplete { .. }) | Some(GlEvent::ResetClearing { .. }) | None => {}
        }
    }
    if derived != st.gl {
        return Err("general-ledger records (parked, templates, field changes) differ from the documents".into());
    }
    if fields != st.gl.fields {
        return Err("changed fields differ from the change records".into());
    }
    Ok(())
}
