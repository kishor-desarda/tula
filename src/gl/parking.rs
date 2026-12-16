//! Parked documents (GL-039 - GL-043) and held entries (GL-019).
//!
//! A parked document is stored complete or incomplete, has no number and no balance effect;
//! it may be changed (with a change record), completed, released by an approver and posted -
//! the number is drawn only at posting, so abandoned drafts leave no gaps - or deleted (the
//! record stays). Every step is a value-less record in the change series.

use super::model::*;
use super::state::{ParkStatus, ParkedDoc};
use crate::engine::{account, translate_rt, Draft};
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Total debits of an entry in company currency (typed amounts, else translated).
pub fn amount(cfg: &Config, e: &Entry) -> R<Decimal> {
    let j = &e.journal;
    let mut total = Decimal::ZERO;
    for l in &j.lines {
        let local = match l.local {
            Some(x) => x,
            None => {
                let cur = l.currency.as_deref().unwrap_or(&j.currency);
                let rt = crate::engine::rt_for(cfg, &j.doc_type);
                translate_rt(cfg, rt, l.amount, cur, &cfg.local_currency, j.translation_date.unwrap_or(j.date))?
            }
        };
        if local > Decimal::ZERO {
            total += local;
        }
    }
    Ok(total)
}

/// The approval rule an entry falls under: the matching rule with the highest threshold
/// reached (GL-043). None: no release needed.
pub fn approval_rule<'a>(cfg: &'a Config, e: &Entry) -> R<Option<&'a ApprovalRule>> {
    if cfg.gl.approval_rules.is_empty() {
        return Ok(None);
    }
    let total = amount(cfg, e)?;
    Ok(cfg
        .gl
        .approval_rules
        .iter()
        .filter(|r| r.doc_types.is_empty() || r.doc_types.contains(&e.journal.doc_type))
        .filter(|r| total >= r.min_amount)
        .max_by_key(|r| r.min_amount))
}

fn open<'a>(st: &'a State, id: &str) -> R<&'a ParkedDoc> {
    let p = st.gl.parked.get(id).ok_or_else(|| Rejection::UnknownId(id.to_string()))?;
    match &p.status {
        ParkStatus::Open => Ok(p),
        ParkStatus::Posted(n) => Err(Rejection::GlInvalid(format!("parked document {id} was posted as {n}"))),
        ParkStatus::Deleted { .. } => Err(Rejection::GlInvalid(format!("parked document {id} was deleted"))),
    }
}

/// Park a new document, or change a parked one (light checks only: type and accounts).
pub(crate) fn park(cfg: &Config, st: &State, p: &Park, ctx: &Context, change: bool) -> R<Draft> {
    super::user(ctx)?;
    if p.id.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "parked id" });
    }
    let j = &p.entry.journal;
    cfg.series.get(&j.doc_type).ok_or_else(|| Rejection::UnknownDocType(j.doc_type.clone()))?;
    for l in &j.lines {
        account(cfg, &l.account)?;
    }
    if p.entry.template.is_some() {
        return Err(Rejection::GlInvalid("a parked document is not a recurring run".into()));
    }
    if st.documents.contains_key(&p.id) {
        return Err(Rejection::GlInvalid(format!("{} is a document number", p.id)));
    }
    let event = if change {
        let old = open(st, &p.id)?;
        if old.entry == p.entry && old.complete == p.complete {
            return Err(Rejection::NothingToChange);
        }
        GlEvent::ParkChange { id: p.id.clone(), old: old.entry.clone(), new: p.entry.clone(), complete: p.complete }
    } else {
        if st.gl.parked.contains_key(&p.id) {
            return Err(Rejection::GlInvalid(format!("parked id {} already used", p.id)));
        }
        GlEvent::Park { id: p.id.clone(), entry: p.entry.clone(), complete: p.complete }
    };
    let verb = if change { "changed" } else { "parked" };
    Ok(super::event_draft(cfg, p.date, format!("Document {} {verb}", p.id), event))
}

pub(crate) fn complete(cfg: &Config, st: &State, a: &ParkAction, ctx: &Context) -> R<Draft> {
    super::user(ctx)?;
    if open(st, &a.id)?.complete {
        return Err(Rejection::NothingToChange);
    }
    Ok(super::event_draft(cfg, a.date, format!("Parked document {} complete", a.id), GlEvent::ParkComplete { id: a.id.clone() }))
}

/// Release (approve) a complete parked document: by a user of the approver group who neither
/// parked nor last changed it (four eyes).
pub(crate) fn release(cfg: &Config, st: &State, a: &ParkAction, ctx: &Context) -> R<Draft> {
    let user = super::user(ctx)?;
    let p = open(st, &a.id)?;
    if !p.complete {
        return Err(Rejection::GlInvalid(format!("parked document {} is not complete", a.id)));
    }
    let rule = approval_rule(cfg, &p.entry)?.ok_or_else(|| Rejection::GlInvalid(format!("parked document {} needs no release", a.id)))?;
    if p.released_by.is_some() {
        return Err(Rejection::NothingToChange);
    }
    if user == p.parked_by || user == p.last_changed_by {
        return Err(Rejection::NotAuthorised(format!("{user} parked or changed {}; another user must release it", a.id)));
    }
    if !ctx.groups.contains(&rule.approver_group) {
        return Err(Rejection::NotAuthorised(format!("release of {} needs group {}", a.id, rule.approver_group)));
    }
    Ok(super::event_draft(cfg, a.date, format!("Parked document {} released", a.id), GlEvent::ParkRelease { id: a.id.clone() }))
}

pub(crate) fn delete(cfg: &Config, st: &State, a: &ParkAction, ctx: &Context) -> R<Draft> {
    super::user(ctx)?;
    open(st, &a.id)?;
    let reason = a.reason.clone().filter(|r| !r.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "reason" })?;
    Ok(super::event_draft(cfg, a.date, format!("Parked document {} deleted", a.id), GlEvent::ParkDelete { id: a.id.clone(), reason }))
}

/// Post a parked document with all checks of a normal entry; the posting date may be
/// updated. It needs release when an approval rule applies.
pub(crate) fn post_parked(cfg: &Config, st: &State, r: &PostParked) -> R<Draft> {
    let p = open(st, &r.id)?;
    let release_required = approval_rule(cfg, &p.entry)?.is_some();
    if release_required && p.released_by.is_none() {
        return Err(Rejection::ReleaseRequired(r.id.clone()));
    }
    let mut e = p.entry.clone();
    if let Some(d) = r.date {
        e.journal.date = d;
    }
    let mut d = super::entry::entry(cfg, st, &e)?;
    d.ext.parked = Some(r.id.clone());
    d.ext.release_required = Some(release_required);
    Ok(d)
}

/// Change history of a parked document: (record number, user, what happened).
pub fn parked_history(st: &State, id: &str) -> Vec<(String, Option<String>, GlEvent)> {
    let Some(p) = st.gl.parked.get(id) else { return Vec::new() };
    p.events
        .iter()
        .filter_map(|n| st.documents.get(n))
        .filter_map(|d| {
            let x = d.gl()?;
            Some((d.number.clone(), x.entered_by.clone(), x.event.clone()?))
        })
        .collect()
}

/// Held entries: an interrupted entry kept under a name chosen by the user, without number,
/// checks or balance; outside the ledger (the shell keeps it), resumed later (GL-019).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldStore {
    pub entries: BTreeMap<String, (String, Entry)>,
}

impl HeldStore {
    /// Hold (or overwrite one's own) entry under a name.
    pub fn hold(&mut self, name: &str, user: &str, entry: Entry) -> Result<(), String> {
        if name.trim().is_empty() || user.trim().is_empty() {
            return Err("a held entry needs a name and a user".into());
        }
        if let Some((owner, _)) = self.entries.get(name) {
            if owner != user {
                return Err(format!("{name} is held by {owner}"));
            }
        }
        self.entries.insert(name.to_string(), (user.to_string(), entry));
        Ok(())
    }

    /// Resume: the entry leaves the store (it is then posted, parked or held again).
    pub fn take(&mut self, name: &str, user: &str) -> Result<Entry, String> {
        match self.entries.get(name) {
            Some((owner, _)) if owner != user => Err(format!("{name} is held by {owner}")),
            Some(_) => self.entries.remove(name).map(|(_, e)| e).ok_or_else(|| format!("{name} not found")),
            None => Err(format!("{name} not found")),
        }
    }

    pub fn list(&self, user: &str) -> Vec<String> {
        self.entries.iter().filter(|(_, (u, _))| u == user).map(|(n, _)| n.clone()).collect()
    }
}
