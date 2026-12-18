//! Dispute cases on customer items (the payables and receivables spec APAR-183 to APAR-187).
//!
//! A dispute case groups one or more open customer items, each with the amount the customer
//! disputes (all of the item or part of it), and a difference reason. Opening a case puts the
//! items on hold for dunning (the dunning block of the settings). The case is resolved by
//!
//! * a write-off of the disputed amount to the reason's account (with the reason's tax
//!   correction, if the tax settings give the reason a tax code); the undisputed rest of the
//!   items stays open as a new item;
//! * a credit memo: lines debited (sales deductions, ...) and credited to the customer against
//!   the items; the rest stays open as a new item;
//! * payment (the customer pays after all) or withdrawal (the claim is not accepted): no
//!   posting, the hold is released.
//!
//! A case whose items are all cleared by some other document (an ordinary payment) closes on
//! its own. The case register and the ageing of disputed amounts are read from the documents:
//! opening and resolution are records on documents, so the module keeps no state of its own and
//! a reversed resolution reopens its case. Off unless configured (`AparSettings.disputes`).

use crate::engine::{decimals, round_to, Draft};
use crate::items::{ItemData, ItemRecord};
use crate::model::*;
use crate::settle::{ClearingEx, ClearingExtra};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, Rejection>;

/// Dispute settings of the company.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisputeSettings {
    /// Dunning block reason put on the items of an open case (released when the case is
    /// closed without a posting); none = the items are not held.
    #[serde(default)]
    pub dunning_block: Option<String>,
}

/// One item of a case and the amount disputed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisputedItem {
    pub item: ItemRef,
    /// Disputed amount in the item's currency (positive); none = the whole item.
    #[serde(default)]
    pub amount: Option<Decimal>,
}

/// Open a dispute case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenCase {
    pub case: String,
    pub date: Date,
    pub items: Vec<DisputedItem>,
    /// Difference reason code: classifies the dispute; its account takes a write-off.
    pub reason: String,
    pub user: String,
    #[serde(default)]
    pub text: String,
}

/// How a case is resolved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    /// Write off the disputed amount (or the amount given) to the reason's account.
    WriteOff {
        doc_type: String,
        #[serde(default)]
        amount: Option<Decimal>,
    },
    /// Credit the customer: the lines are debited (G/L accounts, positive amounts), their
    /// total is credited against the items.
    CreditMemo { doc_type: String, lines: Vec<JournalLine> },
    /// The customer pays the disputed amount after all: the case closes, the hold is released.
    Paid,
    /// The claim is not accepted and withdrawn: the case closes, the hold is released.
    Withdrawn,
}

/// Resolve an open case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveCase {
    pub case: String,
    pub date: Date,
    pub how: Resolution,
    pub user: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisputeRequest {
    Open(OpenCase),
    Resolve(ResolveCase),
}

/// How a case was resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ResolutionKind {
    WriteOff,
    CreditMemo,
    Paid,
    Withdrawn,
}

/// What a document records about a case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DisputeEvent {
    Opened {
        case: String,
        account: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partner: Option<String>,
        currency: String,
        reason: String,
        /// Items and their disputed amounts (item currency, positive).
        items: Vec<(ItemRef, Decimal)>,
        user: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        text: String,
    },
    Resolved {
        case: String,
        kind: ResolutionKind,
        /// Written off or credited (item currency); zero for payment and withdrawal.
        amount: Decimal,
        user: String,
    },
}

/// State of a case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaseStatus {
    Open,
    Resolved(ResolutionKind),
    /// All items cleared by other documents (paid) without a resolution.
    Cleared,
}

/// A case as derived from the documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub id: String,
    pub opened: Date,
    pub opening_document: String,
    pub account: String,
    pub partner: Option<String>,
    pub currency: String,
    pub reason: String,
    pub items: Vec<(ItemRef, Decimal)>,
    /// Total disputed (item currency).
    pub disputed: Decimal,
    pub status: CaseStatus,
    /// Resolution: date, document, amount written off or credited.
    pub resolved: Option<(Date, String, Decimal)>,
}

impl Case {
    pub fn is_open(&self) -> bool {
        self.status == CaseStatus::Open
    }
}

fn invalid(text: &str) -> Rejection {
    Rejection::Dispute(text.to_string())
}

fn settings(cfg: &Config) -> R<&DisputeSettings> {
    cfg.apar.disputes.as_ref().ok_or_else(|| invalid("dispute cases are not configured"))
}

/// Every case of the company, from the records of documents that are not reversed.
pub fn cases(st: &State) -> BTreeMap<String, Case> {
    let mut out: BTreeMap<String, Case> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if st.reversed.contains(&d.number) || d.reverses.is_some() {
            continue;
        }
        for r in &d.records {
            let ItemRecord::Dispute(e) = r else { continue };
            match e.as_ref() {
                DisputeEvent::Opened { case, account, partner, currency, reason, items, .. } => {
                    out.entry(case.clone()).or_insert_with(|| Case {
                        id: case.clone(),
                        opened: d.date,
                        opening_document: d.number.clone(),
                        account: account.clone(),
                        partner: partner.clone(),
                        currency: currency.clone(),
                        reason: reason.clone(),
                        items: items.clone(),
                        disputed: items.iter().map(|(_, a)| *a).sum(),
                        status: CaseStatus::Open,
                        resolved: None,
                    });
                }
                DisputeEvent::Resolved { case, kind, amount, .. } => {
                    if let Some(c) = out.get_mut(case) {
                        c.status = CaseStatus::Resolved(*kind);
                        c.resolved = Some((d.date, d.number.clone(), *amount));
                    }
                }
            }
        }
    }
    for c in out.values_mut() {
        if c.status == CaseStatus::Open && c.items.iter().all(|(it, _)| !st.open.contains(it)) {
            c.status = CaseStatus::Cleared;
        }
    }
    out
}

fn hold(s: &DisputeSettings, items: &[ItemRef], release: bool, user: &str) -> Vec<ItemRecord> {
    let Some(block) = &s.dunning_block else { return Vec::new() };
    let value = if release { String::new() } else { block.clone() };
    items
        .iter()
        .map(|it| ItemRecord::Data {
            item: it.clone(),
            data: ItemData { dunning_block: Some(value.clone()), ..Default::default() },
            user: user.to_string(),
        })
        .collect()
}

pub(crate) fn post(cfg: &Config, st: &State, r: &DisputeRequest) -> R<Draft> {
    match r {
        DisputeRequest::Open(x) => open(cfg, st, x),
        DisputeRequest::Resolve(x) => resolve(cfg, st, x),
    }
}

fn open(cfg: &Config, st: &State, r: &OpenCase) -> R<Draft> {
    let s = settings(cfg)?;
    if let Some(b) = &s.dunning_block {
        if !cfg.apar.dunning_block_reasons.contains_key(b) {
            return Err(Rejection::UnknownReason(b.clone()));
        }
    }
    if r.case.trim().is_empty() {
        return Err(invalid("a case needs an id"));
    }
    if r.user.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "user" });
    }
    if !cfg.difference_reasons.contains_key(&r.reason) {
        return Err(Rejection::UnknownReason(r.reason.clone()));
    }
    let all = cases(st);
    if all.contains_key(&r.case) {
        return Err(invalid("the case id is taken"));
    }
    let in_open_case: BTreeSet<&ItemRef> = all.values().filter(|c| c.is_open()).flat_map(|c| c.items.iter().map(|(it, _)| it)).collect();
    if r.items.is_empty() {
        return Err(Rejection::NothingToClear);
    }
    let mut head: Option<(String, Option<String>, String)> = None;
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    for x in &r.items {
        if !seen.insert(x.item.clone()) {
            return Err(Rejection::ItemMismatch { item: x.item.clone(), reason: "listed twice" });
        }
        let (d, l) = crate::special::open_item(st, &x.item)?;
        if cfg.accounts.get(&l.account).map(|a| a.kind) != Some(AccountKind::Customer) || l.special.is_some() || l.noted.is_some() {
            return Err(Rejection::ItemMismatch { item: x.item.clone(), reason: "not a customer receivable" });
        }
        if l.doc <= Decimal::ZERO {
            return Err(Rejection::ItemMismatch { item: x.item.clone(), reason: "not a receivable (credit item)" });
        }
        if in_open_case.contains(&x.item) {
            return Err(Rejection::ItemMismatch { item: x.item.clone(), reason: "already in an open dispute case" });
        }
        let key = (l.account.clone(), l.partner.clone(), d.line_currency(l).to_string());
        if head.get_or_insert_with(|| key.clone()) != &key {
            return Err(Rejection::ItemMismatch { item: x.item.clone(), reason: "other account, customer or currency" });
        }
        let amount = x.amount.unwrap_or(l.doc);
        if amount <= Decimal::ZERO || amount > l.doc {
            return Err(invalid("the disputed amount must be positive and at most the item"));
        }
        if round_to(amount, decimals(cfg, &key.2)?) != amount {
            return Err(Rejection::TooManyDecimals { currency: key.2.clone(), amount });
        }
        items.push((x.item.clone(), amount));
    }
    let Some((account, partner, currency)) = head else { return Err(Rejection::NothingToClear) };
    let refs: Vec<ItemRef> = items.iter().map(|(it, _)| it.clone()).collect();
    let mut records = hold(s, &refs, false, &r.user);
    records.push(ItemRecord::Dispute(Box::new(DisputeEvent::Opened {
        case: r.case.clone(),
        account,
        partner,
        currency: currency.clone(),
        reason: r.reason.clone(),
        items,
        user: r.user.clone(),
        text: r.text.clone(),
    })));
    Ok(Draft {
        doc_type: DOC_CHANGE.to_string(),
        date: r.date,
        currency,
        text: if r.text.is_empty() { format!("Dispute case {} opened", r.case) } else { r.text.clone() },
        reference: Some(r.case.clone()),
        records,
        ..Draft::default()
    })
}

fn resolve(cfg: &Config, st: &State, r: &ResolveCase) -> R<Draft> {
    let s = settings(cfg)?;
    if r.user.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "user" });
    }
    let all = cases(st);
    let c = all.get(&r.case).ok_or_else(|| invalid("unknown dispute case"))?;
    if !c.is_open() {
        return Err(invalid("the case is not open"));
    }
    if r.date < c.opened {
        return Err(invalid("a case is resolved on or after the day it was opened"));
    }
    let open_items: Vec<ItemRef> = c.items.iter().map(|(it, _)| it.clone()).filter(|it| st.open.contains(it)).collect();
    let text = if r.text.is_empty() { format!("Dispute case {} resolved", r.case) } else { r.text.clone() };
    let event = |kind: ResolutionKind, amount: Decimal| {
        ItemRecord::Dispute(Box::new(DisputeEvent::Resolved { case: r.case.clone(), kind, amount, user: r.user.clone() }))
    };
    let clearing = |doc_type: &str, extra: ClearingExtra| -> R<Draft> {
        if open_items.is_empty() {
            return Err(Rejection::NothingToClear);
        }
        let cl = Clearing {
            date: r.date,
            doc_type: doc_type.to_string(),
            currency: c.currency.clone(),
            account: c.account.clone(),
            partner: c.partner.clone(),
            items: open_items.clone(),
            bank: None,
            mode: ClearingMode::Residual,
            user_group: None,
            reason: None,
            text: text.clone(),
            reference: Some(r.case.clone()),
            assignment: None,
            discount_override: Vec::new(),
            payment_run: false,
        };
        crate::items::clearing_ex_approved(cfg, st, &ClearingEx { clearing: cl, extra })
    };
    let open_total: Decimal = open_items.iter().filter_map(|it| crate::terms::item_line(st, it).ok()).map(|(_, l)| l.doc).sum();
    let check_amount = |amount: Decimal| -> R<()> {
        if amount <= Decimal::ZERO || amount > open_total {
            return Err(invalid("the amount must be positive and at most the open items"));
        }
        Ok(())
    };
    match &r.how {
        Resolution::WriteOff { doc_type, amount } => {
            let reason = cfg.difference_reasons.get(&c.reason).ok_or_else(|| Rejection::UnknownReason(c.reason.clone()))?;
            if reason.account.is_none() {
                return Err(invalid("the case's reason has no write-off account"));
            }
            let amount = amount.unwrap_or(c.disputed);
            check_amount(amount)?;
            let mut d = clearing(doc_type, ClearingExtra { differences: vec![(c.reason.clone(), amount)], ..Default::default() })?;
            d.records.push(event(ResolutionKind::WriteOff, amount));
            Ok(d)
        }
        Resolution::CreditMemo { doc_type, lines } => {
            if lines.is_empty() {
                return Err(invalid("a credit memo needs lines"));
            }
            for j in lines {
                if cfg.accounts.get(&j.account).map(|a| a.kind) != Some(AccountKind::Gl) {
                    return Err(Rejection::WrongAccountKind { account: j.account.clone(), expected: AccountKind::Gl });
                }
            }
            let amount: Decimal = lines.iter().map(|j| j.amount).sum();
            check_amount(amount)?;
            let mut d = clearing(doc_type, ClearingExtra { extra_lines: lines.clone(), ..Default::default() })?;
            d.records.push(event(ResolutionKind::CreditMemo, amount));
            Ok(d)
        }
        Resolution::Paid | Resolution::Withdrawn => {
            let kind = if matches!(r.how, Resolution::Paid) { ResolutionKind::Paid } else { ResolutionKind::Withdrawn };
            let mut records = hold(s, &open_items, true, &r.user);
            records.push(event(kind, Decimal::ZERO));
            Ok(Draft {
                doc_type: DOC_CHANGE.to_string(),
                date: r.date,
                currency: c.currency.clone(),
                text,
                reference: Some(r.case.clone()),
                records,
                ..Draft::default()
            })
        }
    }
}

/// Disputed amounts of the cases open at `key_date`, by age since the case was opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgeingRow {
    /// Upper limit of the bucket in days (included); none = older than the last limit.
    pub up_to_days: Option<i64>,
    pub cases: Vec<String>,
    /// Disputed amount in company currency (each item's share of its company-currency value).
    pub disputed_local: Decimal,
}

/// Ageing of the disputed amounts (APAR-187): cases opened on or before `key_date` and still
/// open, bucketed by the days since opening (`limits` ascending, e.g. 30, 60, 90).
pub fn ageing(cfg: &Config, st: &State, key_date: Date, limits: &[i64]) -> R<Vec<AgeingRow>> {
    if limits.windows(2).any(|w| matches!(w, [a, b] if a >= b)) {
        return Err(invalid("ageing limits must ascend"));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut rows: Vec<AgeingRow> = limits
        .iter()
        .map(|l| Some(*l))
        .chain([None])
        .map(|up_to_days| AgeingRow { up_to_days, cases: Vec::new(), disputed_local: Decimal::ZERO })
        .collect();
    for c in cases(st).values().filter(|c| c.is_open() && c.opened <= key_date) {
        let age = c.opened.days_until(key_date);
        let mut local = Decimal::ZERO;
        for (it, amount) in &c.items {
            let (_, l) = crate::terms::item_line(st, it)?;
            if l.doc.is_zero() {
                continue;
            }
            let share = amount.checked_mul(l.local).and_then(|x| x.checked_div(l.doc)).ok_or_else(|| invalid("amount out of range"))?;
            local += round_to(share, dl);
        }
        let pos = limits.iter().position(|l| age <= *l).unwrap_or(limits.len());
        if let Some(row) = rows.get_mut(pos) {
            row.cases.push(c.id.clone());
            row.disputed_local += local;
        }
    }
    Ok(rows)
}
