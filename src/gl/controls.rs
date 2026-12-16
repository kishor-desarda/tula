//! Controls: authorisation groups on accounts and document types (GL-031), amount limits per
//! user group (GL-185), sort key (GL-037), supplement of generated lines (GL-010), posting-key
//! field status (GL-033), who entered a document and when (GL-013), hash chain (GL-188) and
//! the closing task log (GL-165).

use super::model::*;
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

fn compact(d: Date) -> String {
    format!("{:04}{:02}{:02}", d.y, d.m, d.d)
}

/// Checks and derivations before the company rules run.
pub(crate) fn before_rules(cfg: &Config, d: &mut Draft, ctx: &Context) -> R<()> {
    if let Some(series) = cfg.series.get(&d.doc_type) {
        if let Some(g) = &series.auth_group {
            if !ctx.groups.contains(g) {
                return Err(Rejection::NotAuthorised(format!("document type {} (group {g})", d.doc_type)));
            }
        }
        // Accrual document types: every posting (other than a reversal) plans its reversal
        // (GL-073).
        if series.reverse_date_required && d.reverse_on.is_none() && d.reverses.is_none() && !d.event {
            return Err(Rejection::HeaderFieldRequired { field: "reversal date" });
        }
    }
    for l in &d.lines {
        let acc = crate::engine::account(cfg, &l.account)?;
        if let Some(g) = &acc.auth_group {
            if !ctx.groups.contains(g) {
                return Err(Rejection::NotAuthorised(format!("account {} (group {g})", l.account)));
            }
        }
    }
    // Amount limits of the user's group: per document (total debits) and per customer or
    // vendor item, in company currency.
    if let Some(ug) = &ctx.user_group {
        let t = cfg.user_tolerances.get(ug).ok_or_else(|| Rejection::NoToleranceGroup(format!("user group '{ug}'")))?;
        if let Some(max) = t.max_per_document {
            let total: Decimal = d.lines.iter().map(|l| l.local).filter(|x| *x > Decimal::ZERO).sum();
            if total > max {
                return Err(Rejection::AmountAboveUserLimit { amount: total, max });
            }
        }
        if let Some(max) = t.max_per_item {
            for l in &d.lines {
                let partner = cfg.accounts.get(&l.account).is_some_and(|a| matches!(a.kind, AccountKind::Customer | AccountKind::Vendor));
                if partner && l.local.abs() > max {
                    return Err(Rejection::AmountAboveUserLimit { amount: l.local.abs(), max });
                }
            }
        }
    }
    // Generated lines on accounts that allow it take the cost centre of the entered lines
    // when these have exactly one.
    let ccs: BTreeSet<String> = d.lines.iter().filter(|l| l.role == LineRole::Entered).filter_map(|l| l.cost_center.clone()).collect();
    if ccs.len() == 1 {
        let cc = ccs.into_iter().next();
        for l in &mut d.lines {
            if l.role != LineRole::Entered && l.cost_center.is_none() && cfg.accounts.get(&l.account).is_some_and(|a| a.supplement_generated) {
                l.cost_center = cc.clone();
            }
        }
    }
    // Sort key: an empty assignment is filled from header or line data.
    let ddate = d.ext.document_date.unwrap_or(d.date);
    for l in &mut d.lines {
        if l.assignment.is_some() {
            continue;
        }
        let Some(k) = cfg.accounts.get(&l.account).and_then(|a| a.sort_key) else { continue };
        l.assignment = match k {
            SortKey::PostingDate => Some(compact(d.date)),
            SortKey::DocumentDate => Some(compact(ddate)),
            SortKey::Reference => d.reference.clone(),
            SortKey::HeaderText => Some(d.text.clone()).filter(|t| !t.is_empty()),
            SortKey::CostCenter => l.cost_center.clone(),
            SortKey::Partner => l.partner.clone(),
            SortKey::DocumentNumber => None,
        };
    }
    Ok(())
}

/// After the number is drawn: sort key by document number, entered by/at, hash chain.
pub(crate) fn after_number(cfg: &Config, st: &State, mut ext: DocExt, ctx: &Context, doc: &mut Document) {
    let number = doc.number.clone();
    for l in &mut doc.lines {
        if l.assignment.is_none() && cfg.accounts.get(&l.account).and_then(|a| a.sort_key) == Some(SortKey::DocumentNumber) {
            l.assignment = Some(number.clone());
        }
    }
    if ext.entered_by.is_none() {
        ext.entered_by = ctx.user.clone().filter(|u| !u.is_empty());
    }
    if ext.entered_at.is_none() {
        ext.entered_at = ctx.entered_at.clone().filter(|u| !u.is_empty());
    }
    if cfg.gl.hash_chain {
        ext.prev_hash = Some(st.order.last().and_then(|n| st.documents.get(n)).map(|p| p.hash.clone()).unwrap_or_default());
    }
    doc.ext = if ext.is_empty() { None } else { Some(Box::new(ext)) };
}

/// Posting-key field status entries that apply to a line (side, category, account kind).
pub fn key_status<'a>(cfg: &'a Config, l: &'a Line, kind: AccountKind) -> impl Iterator<Item = &'a KeyFieldStatus> + 'a {
    let side = if l.local > Decimal::ZERO || (l.local.is_zero() && l.doc > Decimal::ZERO) { Side::Debit } else { Side::Credit };
    cfg.gl
        .key_field_status
        .iter()
        .filter(move |k| k.side.is_none_or(|s| s == side) && k.category.is_none_or(|c| Some(c) == l.category) && k.kind.is_none_or(|x| x == kind))
}

/// Hash of the last document: the caller keeps it outside the database; a restore that lost
/// the last document gives another head (GL-188).
pub fn chain_head(st: &State) -> Option<String> {
    st.order.last().and_then(|n| st.documents.get(n)).map(|d| d.hash.clone())
}

// ---------------------------------------------------------------- closing task log

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosingTask {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    /// A task it depends on is not done.
    Waiting,
    Ready,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task: String,
    pub user: String,
    pub at: String,
    pub ok: bool,
    pub result: String,
    #[serde(default)]
    pub documents: Vec<String>,
}

/// Closing task list of a period with dependencies, and the log of who ran which step,
/// when, with what result and documents (GL-165). Kept by the shell; pure data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosingLog {
    pub fiscal_year: i32,
    pub period: u32,
    pub tasks: Vec<ClosingTask>,
    #[serde(default)]
    pub records: Vec<TaskRecord>,
}

impl ClosingLog {
    pub fn new(fiscal_year: i32, period: u32, tasks: Vec<ClosingTask>) -> Result<Self, String> {
        let ids: BTreeSet<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
        if ids.len() != tasks.len() {
            return Err("task ids must be unique".into());
        }
        for t in &tasks {
            if let Some(d) = t.depends_on.iter().find(|d| !ids.contains(d.as_str())) {
                return Err(format!("task {} depends on unknown task {d}", t.id));
            }
        }
        // No cycles: every task can be ordered after its dependencies.
        let mut done: BTreeSet<&str> = BTreeSet::new();
        while done.len() < tasks.len() {
            let before = done.len();
            for t in &tasks {
                if !done.contains(t.id.as_str()) && t.depends_on.iter().all(|d| done.contains(d.as_str())) {
                    done.insert(t.id.as_str());
                }
            }
            if done.len() == before {
                return Err("task dependencies form a cycle".into());
            }
        }
        Ok(Self { fiscal_year, period, tasks, records: Vec::new() })
    }

    pub fn status(&self, task: &str) -> TaskStatus {
        match self.records.iter().rev().find(|r| r.task == task) {
            Some(r) if r.ok => TaskStatus::Done,
            Some(_) => TaskStatus::Failed,
            None => {
                let deps = self.tasks.iter().find(|t| t.id == task).map_or(&[][..], |t| t.depends_on.as_slice());
                if deps.iter().all(|d| self.status(d) == TaskStatus::Done) {
                    TaskStatus::Ready
                } else {
                    TaskStatus::Waiting
                }
            }
        }
    }

    pub fn overview(&self) -> BTreeMap<String, TaskStatus> {
        self.tasks.iter().map(|t| (t.id.clone(), self.status(&t.id))).collect()
    }

    /// Record a run of a step; refused before its dependencies are done or after it is done.
    pub fn record(&mut self, r: TaskRecord) -> Result<(), String> {
        let t = self.tasks.iter().find(|t| t.id == r.task).ok_or_else(|| format!("unknown task {}", r.task))?;
        if let Some(d) = t.depends_on.iter().find(|d| self.status(d) != TaskStatus::Done) {
            return Err(format!("task {} waits for {d}", r.task));
        }
        if self.status(&r.task) == TaskStatus::Done {
            return Err(format!("task {} is done", r.task));
        }
        if r.user.trim().is_empty() {
            return Err("a step needs the user who ran it".into());
        }
        self.records.push(r);
        Ok(())
    }

    /// Every document a step names exists in the ledger.
    pub fn verify(&self, st: &State) -> Result<(), String> {
        for r in &self.records {
            if let Some(n) = r.documents.iter().find(|n| !st.documents.contains_key(*n)) {
                return Err(format!("task {} names document {n}, which does not exist", r.task));
            }
        }
        Ok(())
    }
}
