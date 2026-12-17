//! Release strategies (CTL-023..042): parked entries and invoices, purchase orders,
//! requisitions, payment proposals and invoice payment release.
//!
//! A strategy lists levels with the amount from which each applies; an object of value `v`
//! needs every level whose amount is reached, in order, each by a user of the level's group
//! (or a substitute acting for one). Nobody who created or changed the object, and nobody who
//! released an earlier level, releases another level (four eyes). A release covers what was
//! approved: for parked documents, invoices and submitted objects the exact content
//! (fingerprint); for orders the changeability setting decides.

use super::auth::{self, Activity};
use super::{event_draft, fingerprint, policy, Approval, Controls, ControlsEvent, ControlsRecord, Step, Submit};
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ObjectKind {
    /// Parked journal entry (id = parked id).
    ParkedDocument,
    /// Parked supplier invoice against orders (id = parking document number).
    ParkedInvoice,
    PurchaseOrder,
    /// Purchase requisition (outside the ledger; submitted).
    Requisition,
    /// Payment proposal (outside the ledger; submitted with its payments).
    PaymentProposal,
    /// Payment release of a posted vendor invoice item (id = "document/line").
    InvoicePayment,
}

impl ObjectKind {
    pub fn name(self) -> &'static str {
        match self {
            ObjectKind::ParkedDocument => "ParkedDocument",
            ObjectKind::ParkedInvoice => "ParkedInvoice",
            ObjectKind::PurchaseOrder => "PurchaseOrder",
            ObjectKind::Requisition => "Requisition",
            ObjectKind::PaymentProposal => "PaymentProposal",
            ObjectKind::InvoicePayment => "InvoicePayment",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ObjectRef {
    pub kind: ObjectKind,
    pub id: String,
}

impl ObjectRef {
    pub fn new(kind: ObjectKind, id: &str) -> Self {
        Self { kind, id: id.to_string() }
    }
}

/// One payment of a submitted proposal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposalPayment {
    pub account: String,
    #[serde(default)]
    pub partner: Option<String>,
    pub items: Vec<ItemRef>,
    pub amount: Decimal,
}

/// The payments of a payment-run proposal, as they are submitted for release.
pub fn proposal_payments(p: &crate::payments::Proposal) -> Vec<ProposalPayment> {
    p.payments
        .iter()
        .map(|x| ProposalPayment {
            account: x.account.clone(),
            partner: x.partner.clone(),
            items: x.items.iter().map(|i| i.0.clone()).collect(),
            amount: x.amount,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseLevel {
    /// The level is needed from this value on (company currency).
    pub from: Decimal,
    pub group: String,
}

/// What a change of a purchase order does to its release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Changeability {
    /// No change once the release has started.
    Fixed,
    /// Changeable; the release stays.
    Keep,
    /// Changeable; a new release when the levels needed change.
    #[default]
    NewOnStrategy,
    /// Changeable; a new release when the levels change or the value rises beyond the tolerance.
    NewOnValue,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseStrategy {
    pub object: ObjectKind,
    /// Parked documents: only these document types (empty = all).
    #[serde(default)]
    pub doc_types: Vec<String>,
    /// Orders: only orders with a line in one of these plants (empty = all).
    #[serde(default)]
    pub plants: Vec<String>,
    pub levels: Vec<ReleaseLevel>,
    #[serde(default)]
    pub changeability: Changeability,
    /// Value increase (%) tolerated without a new release (`NewOnValue`).
    #[serde(default)]
    pub value_tolerance_pct: Option<Decimal>,
}

/// What the release looks at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub value: Decimal,
    pub fingerprint: String,
    /// Users who created or changed the object.
    pub creators: Vec<String>,
    pub doc_type: Option<String>,
    pub plants: Vec<String>,
}

fn invalid(m: String) -> Rejection {
    Rejection::Controls(m)
}

fn item_id(id: &str) -> Option<ItemRef> {
    let (d, l) = id.rsplit_once('/')?;
    Some(ItemRef { document: d.to_string(), line: l.parse().ok()? })
}

fn entered_by(st: &State, number: &str) -> Option<String> {
    st.documents.get(number).and_then(|d| d.gl()).and_then(|x| x.entered_by.clone())
}

pub fn facts(cfg: &Config, st: &State, o: &ObjectRef) -> R<Facts> {
    let id = &o.id;
    match o.kind {
        ObjectKind::ParkedDocument => {
            let p = st.gl.parked.get(id).ok_or_else(|| Rejection::UnknownId(id.clone()))?;
            if p.status != crate::gl::state::ParkStatus::Open {
                return Err(invalid(format!("parked document {id} is not open")));
            }
            Ok(Facts {
                value: crate::gl::parking::amount(cfg, &p.entry)?,
                fingerprint: fingerprint(&p.entry),
                creators: vec![p.parked_by.clone(), p.last_changed_by.clone()],
                doc_type: Some(p.entry.journal.doc_type.clone()),
                plants: Vec::new(),
            })
        }
        ObjectKind::ParkedInvoice => {
            let p = st.logistics.parked.get(id).ok_or_else(|| Rejection::ParkedNotFound(id.clone()))?;
            let inv = &p.invoice;
            let v = inv.gross.unwrap_or_else(|| inv.lines.iter().map(|l| l.amount).sum());
            let local = crate::engine::translate(cfg, v, &inv.currency, &cfg.local_currency, inv.date)?;
            Ok(Facts { value: local.abs(), fingerprint: fingerprint(inv), creators: entered_by(st, id).into_iter().collect(), ..Default::default() })
        }
        ObjectKind::PurchaseOrder => {
            let po = st.logistics.orders.get(id).ok_or_else(|| Rejection::UnknownId(id.clone()))?;
            // Match the receipt valuation even when the order and price units differ.
            let dp = crate::engine::decimals(cfg, &po.currency)?;
            let mut v = Decimal::ZERO;
            for line in &po.lines {
                let quantity = crate::logistics::ordered_base(cfg, line)?;
                let amount = crate::logistics::line_value(cfg, line, quantity, dp)?;
                v = v.checked_add(amount).ok_or(Rejection::Overflow)?;
            }
            let local = match po.fixed_rate {
                Some(r) => crate::engine::mul(v, r)?,
                None => crate::engine::translate(cfg, v, &po.currency, &cfg.local_currency, po.date)?,
            };
            let dp = crate::engine::decimals(cfg, &cfg.local_currency)?;
            Ok(Facts {
                value: crate::engine::round_to(local, dp),
                fingerprint: String::new(),
                creators: order_users(st, o),
                doc_type: None,
                plants: po.lines.iter().map(|l| l.plant.clone()).collect(),
            })
        }
        ObjectKind::Requisition | ObjectKind::PaymentProposal => {
            let s = st.controls.submissions.get(o).ok_or_else(|| invalid(format!("{} {id} was not submitted", o.kind.name())))?;
            Ok(Facts { value: s.value, fingerprint: s.fingerprint.clone(), creators: vec![s.user.clone()], ..Default::default() })
        }
        ObjectKind::InvoicePayment => {
            let r = item_id(id).ok_or_else(|| Rejection::UnknownId(id.clone()))?;
            let d = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
            let l = d.lines.iter().find(|l| l.no == r.line).ok_or_else(|| Rejection::UnknownId(id.clone()))?;
            Ok(Facts {
                value: l.local.abs(),
                fingerprint: id.clone(),
                creators: entered_by(st, &r.document).into_iter().collect(),
                ..Default::default()
            })
        }
    }
}

/// Users who created or changed a purchase order: the recorded creator and the user of every
/// document that carried the order (its creation and each change), also before a policy.
fn order_users(st: &State, o: &ObjectRef) -> Vec<String> {
    let mut out: Vec<String> = st.controls.created.get(o).and_then(|c| c.1.clone()).into_iter().collect();
    for d in st.documents.values() {
        if d.logistics.as_ref().and_then(|r| r.order.as_ref()).is_some_and(|x| x.po == o.id) {
            if let Some(u) = d.gl().and_then(|x| x.entered_by.clone()) {
                if !out.contains(&u) {
                    out.push(u);
                }
            }
        }
    }
    out
}

pub fn strategy<'a>(p: &'a Controls, kind: ObjectKind, f: &Facts) -> Option<&'a ReleaseStrategy> {
    p.strategies.iter().find(|s| {
        s.object == kind
            && (s.doc_types.is_empty() || f.doc_type.as_ref().is_some_and(|t| s.doc_types.contains(t)))
            && (s.plants.is_empty() || f.plants.iter().any(|pl| s.plants.contains(pl)))
    })
}

/// Levels a value needs, in order.
pub fn required(s: &ReleaseStrategy, value: Decimal) -> Vec<&ReleaseLevel> {
    s.levels.iter().filter(|l| value >= l.from).collect()
}

fn approval_holds(s: &ReleaseStrategy, kind: ObjectKind, f: &Facts, value: Decimal, fp: &str) -> bool {
    if kind != ObjectKind::PurchaseOrder {
        return fp == f.fingerprint;
    }
    let same_levels = required(s, value).len() == required(s, f.value).len();
    match s.changeability {
        Changeability::Fixed | Changeability::Keep => true,
        Changeability::NewOnStrategy => same_levels,
        Changeability::NewOnValue => {
            let tol = s.value_tolerance_pct.unwrap_or_default();
            same_levels && f.value <= value + value * tol / Decimal::ONE_HUNDRED
        }
    }
}

/// Release state of an object.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseStatus {
    /// Groups of the levels needed, in order (empty = no release needed).
    pub required: Vec<String>,
    /// Valid releases, in level order.
    pub done: Vec<Approval>,
    pub rejected: bool,
    pub value: Decimal,
}

impl ReleaseStatus {
    pub fn released(&self) -> bool {
        self.done.len() >= self.required.len() && !self.rejected
    }
    pub fn next_group(&self) -> Option<&str> {
        self.required.get(self.done.len()).map(String::as_str)
    }
}

pub fn status(cfg: &Config, st: &State, o: &ObjectRef) -> R<ReleaseStatus> {
    let Some(p) = policy(cfg) else { return Ok(ReleaseStatus::default()) };
    let f = facts(cfg, st, o)?;
    let Some(s) = strategy(p, o.kind, &f) else { return Ok(ReleaseStatus { value: f.value, ..Default::default() }) };
    // Orders whose strategy is kept on change ("fixed", "keep") stay with the levels of the
    // value they were first released at.
    let first = st.controls.approvals.get(o).and_then(|v| v.first());
    let basis = match (o.kind, s.changeability, first) {
        (ObjectKind::PurchaseOrder, Changeability::Fixed | Changeability::Keep, Some(a)) => a.value,
        _ => f.value,
    };
    let required: Vec<String> = required(s, basis).iter().map(|l| l.group.clone()).collect();
    let mut done = Vec::new();
    for (i, a) in st.controls.approvals.get(o).map_or(&[][..], Vec::as_slice).iter().enumerate() {
        if usize::try_from(a.level).ok() != Some(i + 1) || !approval_holds(s, o.kind, &f, a.value, &a.fingerprint) {
            break;
        }
        done.push(a.clone());
    }
    let rejected = st.controls.rejections.get(o).is_some_and(|r| approval_holds(s, o.kind, &f, r.value, &r.fingerprint) && r.value == f.value);
    Ok(ReleaseStatus { required, done, rejected, value: f.value })
}

/// True when the object needs no release or is fully released.
pub fn is_released(cfg: &Config, st: &State, o: &ObjectRef) -> R<bool> {
    Ok(status(cfg, st, o)?.released())
}

/// Who acts for a level: the user (in the group) or the principal of a valid delegation.
fn acting(p: &Controls, ctx: &Context, name: &str, group: &str, kind: ObjectKind) -> R<Option<String>> {
    if ctx.groups.contains(group) {
        return Ok(None);
    }
    let today = ctx.today.ok_or(Rejection::HeaderFieldRequired { field: "today" })?;
    for d in p.delegations.iter().filter(|d| d.to == name && d.valid_from <= today && today <= d.valid_to) {
        let Some(u) = p.users.get(&d.from) else { continue };
        if u.locked {
            continue;
        }
        let in_group = auth::groups(p, u, today).contains(group);
        let may = auth::grants(p, u, today, Activity::Release).iter().any(|g| auth::object_allows(&g.objects, kind.name()));
        if in_group && may {
            return Ok(Some(d.from.clone()));
        }
    }
    Err(Rejection::NotAuthorised(format!("{name} is not in release group {group}")))
}

struct Prepared {
    name: String,
    on_behalf: Option<String>,
    facts: Facts,
    level: u32,
    group: String,
}

/// Common checks of approve and reject: authority, the next level, four eyes.
fn prepare(cfg: &Config, st: &State, step: &Step, ctx: &Context) -> R<Prepared> {
    let p = policy(cfg).ok_or_else(|| invalid("no control policy".into()))?;
    let o = &step.object;
    let name = auth::active_user(p, ctx)?.0.to_string();
    let f = facts(cfg, st, o)?;
    let s = status(cfg, st, o)?;
    if s.required.is_empty() {
        return Err(invalid(format!("{} {} needs no release", o.kind.name(), o.id)));
    }
    if s.rejected {
        return Err(invalid(format!("{} {} was rejected; it must be changed first", o.kind.name(), o.id)));
    }
    let group = s.next_group().ok_or(Rejection::NothingToChange)?.to_string();
    if o.kind == ObjectKind::ParkedDocument && st.gl.parked.get(&o.id).is_some_and(|d| !d.complete) {
        return Err(invalid(format!("parked document {} is not complete", o.id)));
    }
    let on_behalf = acting(p, ctx, &name, &group, o.kind)?;
    if on_behalf.is_none() {
        // Acting in one's own name needs one's own release authority (a substitute uses the
        // principal's, checked in `acting`).
        auth::require(cfg, p, ctx, Activity::Release, o.kind.name())?;
    }
    for who in std::iter::once(&name).chain(on_behalf.iter()) {
        if f.creators.contains(who) {
            return Err(Rejection::NotAuthorised(format!("{who} created or changed {}; another user must release it", o.id)));
        }
        if s.done.iter().any(|a| a.user == *who || a.on_behalf.as_ref() == Some(who)) {
            return Err(Rejection::NotAuthorised(format!("{who} already released a level of {}", o.id)));
        }
    }
    let level = u32::try_from(s.done.len() + 1).map_err(|_| Rejection::Overflow)?;
    Ok(Prepared { name, on_behalf, facts: f, level, group })
}

pub(crate) fn approve(cfg: &Config, st: &State, step: &Step, ctx: &Context) -> R<Draft> {
    let x = prepare(cfg, st, step, ctx)?;
    let o = &step.object;
    let by = x.on_behalf.as_ref().map(|p| format!(" for {p}")).unwrap_or_default();
    let text = format!("{} {} released, level {} ({}) by {}{by}", o.kind.name(), o.id, x.level, x.group, x.name);
    let ev = ControlsEvent::Approved {
        object: o.clone(),
        level: x.level,
        group: x.group,
        value: x.facts.value,
        fingerprint: x.facts.fingerprint,
        on_behalf: x.on_behalf,
    };
    Ok(event_draft(cfg, step.date, text, ev))
}

pub(crate) fn reject(cfg: &Config, st: &State, step: &Step, ctx: &Context) -> R<Draft> {
    let reason = step.note.clone().filter(|r| !r.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "reason" })?;
    let x = prepare(cfg, st, step, ctx)?;
    let o = &step.object;
    let text = format!("{} {} rejected by {}: {reason}", o.kind.name(), o.id, x.name);
    Ok(event_draft(
        cfg,
        step.date,
        text,
        ControlsEvent::Rejected { object: o.clone(), value: x.facts.value, fingerprint: x.facts.fingerprint, reason },
    ))
}

pub(crate) fn revoke(cfg: &Config, st: &State, step: &Step, ctx: &Context) -> R<Draft> {
    let p = policy(cfg).ok_or_else(|| invalid("no control policy".into()))?;
    let o = &step.object;
    let name = auth::active_user(p, ctx)?.0.to_string();
    let s = status(cfg, st, o)?;
    let last = s.done.last().ok_or(Rejection::NothingToChange)?;
    if last.user != name {
        return Err(Rejection::NotAuthorised(format!("only {} can revoke level {} of {}", last.user, last.level, o.id)));
    }
    // The approver revokes with the authority the release was given with: a substitute
    // through a delegation still valid today, anyone else with a release grant of his own.
    let principal = if last.on_behalf.is_some() { acting(p, ctx, &name, &last.group, o.kind)? } else { None };
    if principal.is_none() {
        auth::require(cfg, p, ctx, Activity::Release, o.kind.name())?;
    }
    // Follow-on steps make a release final.
    match o.kind {
        ObjectKind::PurchaseOrder => {
            // Any receipt or invoice ever posted against a line (a line status exists from
            // the first movement on, even when returns bring the quantity back to zero).
            let prefix = format!("{}/", o.id);
            let used = st.logistics.lines.keys().any(|k| k.starts_with(&prefix))
                || st.open_receipts.keys().any(|k| k.starts_with(&prefix))
                || st.logistics.receipts.values().any(|r| r.key.starts_with(&prefix));
            if used {
                return Err(invalid(format!("goods were received or invoiced against {}", o.id)));
            }
        }
        ObjectKind::InvoicePayment => {
            if !item_id(&o.id).is_some_and(|r| st.open.contains(&r)) {
                return Err(invalid(format!("item {} is no longer open", o.id)));
            }
        }
        ObjectKind::PaymentProposal => {
            let paid = st.controls.submissions.get(o).is_some_and(|s| s.payments.iter().flat_map(|x| x.items.iter()).any(|i| !st.open.contains(i)));
            if paid {
                return Err(invalid(format!("payment proposal {} was paid", o.id)));
            }
        }
        _ => {}
    }
    let text = format!("{} {} release level {} revoked by {name}", o.kind.name(), o.id, last.level);
    Ok(event_draft(cfg, step.date, text, ControlsEvent::Revoked { object: o.clone(), level: last.level }))
}

/// A payment run groups items by currency. Derive that currency from the posted
/// items and translate each payment at submission, before adding the amounts.
fn proposal_value(cfg: &Config, st: &State, s: &Submit) -> R<Decimal> {
    let mut total = Decimal::ZERO;
    for payment in &s.payments {
        let Some((first, rest)) = payment.items.split_first() else {
            return Err(invalid(format!("payment proposal {} contains a payment without items", s.object.id)));
        };
        let (doc, line) = crate::terms::item_line(st, first)?;
        let currency = doc.line_currency(line);
        for item in rest {
            let (other, line) = crate::terms::item_line(st, item)?;
            if other.line_currency(line) != currency {
                return Err(Rejection::ItemMismatch { item: item.clone(), reason: "other currency" });
            }
        }
        crate::engine::check_scale(cfg, currency, payment.amount)?;
        let local = crate::engine::translate(cfg, payment.amount.abs(), currency, &cfg.local_currency, s.date)?;
        total = total.checked_add(local).ok_or(Rejection::Overflow)?;
    }
    Ok(total)
}

pub(crate) fn submit(cfg: &Config, st: &State, s: &Submit, ctx: &Context) -> R<Draft> {
    let p = policy(cfg).ok_or_else(|| invalid("no control policy".into()))?;
    let o = &s.object;
    if !matches!(o.kind, ObjectKind::Requisition | ObjectKind::PaymentProposal) {
        return Err(invalid(format!("{} is released from the ledger, not submitted", o.kind.name())));
    }
    if o.id.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "object id" });
    }
    auth::require(cfg, p, ctx, Activity::Submit, o.kind.name())?;
    let value = if o.kind == ObjectKind::PaymentProposal {
        if s.payments.is_empty() {
            return Err(invalid(format!("payment proposal {} has no payments", o.id)));
        }
        proposal_value(cfg, st, s)?
    } else {
        s.value
    };
    if value <= Decimal::ZERO {
        return Err(invalid(format!("{} {} has no value", o.kind.name(), o.id)));
    }
    let fp = fingerprint(&(value, &s.payments, &s.text));
    let text = format!("{} {} submitted ({value})", o.kind.name(), o.id);
    Ok(event_draft(cfg, s.date, text, ControlsEvent::Submitted { object: o.clone(), value, fingerprint: fp, payments: s.payments.clone() }))
}

fn needs(cfg: &Config, p: &Controls, st: &State, o: &ObjectRef) -> R<bool> {
    if !p.strategies.iter().any(|s| s.object == o.kind) {
        return Ok(false);
    }
    let f = facts(cfg, st, o)?;
    Ok(strategy(p, o.kind, &f).is_some_and(|s| !required(s, f.value).is_empty()))
}

fn require_released(cfg: &Config, p: &Controls, st: &State, o: &ObjectRef) -> R<()> {
    if needs(cfg, p, st, o)? && !is_released(cfg, st, o)? {
        return Err(Rejection::ReleaseRequired(o.id.clone()));
    }
    Ok(())
}

/// A vendor invoice item: a credit on a vendor line of a document that is not a payment.
pub(crate) fn vendor_invoice_item(cfg: &Config, st: &State, r: &ItemRef) -> bool {
    let Some(d) = st.documents.get(&r.document) else { return false };
    if d.lines.iter().any(|l| l.role == LineRole::Payment) {
        return false;
    }
    d.lines
        .iter()
        .find(|l| l.no == r.line)
        .is_some_and(|l| l.local < Decimal::ZERO && cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Vendor))
}

/// Release checks of postings: parked entries and invoices, order follow-on documents, order
/// changes, payment documents.
pub(crate) fn check_request(cfg: &Config, p: &Controls, st: &State, req: &Request, d: &mut Draft, ctx: &Context) -> R<()> {
    use crate::gl::model::GlRequest as G;
    use crate::logistics::LogisticsRequest as L;
    let _ = ctx;
    let po_ref = |po: &str| ObjectRef::new(ObjectKind::PurchaseOrder, po);
    match req {
        Request::Gl(G::PostParked(r)) => require_released(cfg, p, st, &ObjectRef::new(ObjectKind::ParkedDocument, &r.id))?,
        Request::Logistics(L::PostParked(r)) => {
            let o = ObjectRef::new(ObjectKind::ParkedInvoice, &r.id);
            if needs(cfg, p, st, &o)? {
                let changed =
                    r.invoice.as_deref().is_some_and(|inv| fingerprint(inv) != facts(cfg, st, &o).map(|f| f.fingerprint).unwrap_or_default());
                if changed || !is_released(cfg, st, &o)? {
                    return Err(Rejection::ReleaseRequired(r.id.clone()));
                }
            }
        }
        Request::Logistics(L::Receipt(x)) => {
            for po in x.lines.iter().map(|l| l.po.as_str()).collect::<std::collections::BTreeSet<_>>() {
                require_released(cfg, p, st, &po_ref(po))?;
            }
        }
        Request::Logistics(L::Invoice(x)) => {
            for po in x.lines.iter().map(|l| l.po.as_str()).collect::<std::collections::BTreeSet<_>>() {
                require_released(cfg, p, st, &po_ref(po))?;
            }
        }
        Request::Logistics(L::PurchaseOrder(o)) => {
            let r = po_ref(&o.po);
            if st.logistics.orders.contains_key(&o.po) {
                let f = facts(cfg, st, &r)?;
                let fixed = strategy(p, ObjectKind::PurchaseOrder, &f).is_some_and(|s| s.changeability == Changeability::Fixed);
                if fixed && st.controls.approvals.get(&r).is_some_and(|v| !v.is_empty()) {
                    return Err(Rejection::NotChangeable { field: format!("purchase order {}", o.po), reason: "its release has started".into() });
                }
            } else {
                d.controls.get_or_insert_with(ControlsRecord::default).created = Some(r);
            }
        }
        _ => {}
    }
    // Payments: items awaiting payment release, and payment-run documents only from a
    // released proposal.
    // A reversal pays nothing: it takes a payment back (a returned transfer, a bounced cheque).
    let payment = d.reverses.is_none() && d.lines.iter().any(|l| l.role == LineRole::Payment);
    if !payment {
        return Ok(());
    }
    let clearing = payment_clearing(req);
    if p.strategies.iter().any(|s| s.object == ObjectKind::InvoicePayment) {
        // Items the payment clears, items named in the request (a partial payment clears
        // nothing but pays the item it names) and items the payment lines refer to.
        let mut paid: std::collections::BTreeSet<&ItemRef> = d.clears.iter().collect();
        paid.extend(clearing.into_iter().flat_map(|c| c.items.iter()));
        paid.extend(d.lines.iter().filter_map(|l| l.invoice_ref.as_ref()));
        // A payment on account pays the vendor without naming an item: refused while an open
        // invoice item of that vendor awaits its payment release.
        if let Some(c) = clearing.filter(|c| c.mode == ClearingMode::OnAccount) {
            paid.extend(st.open.iter().filter(|r| {
                st.documents
                    .get(&r.document)
                    .and_then(|x| x.lines.iter().find(|l| l.no == r.line))
                    .is_some_and(|l| l.account == c.account && l.partner == c.partner)
            }));
        }
        for r in paid {
            if vendor_invoice_item(cfg, st, r) {
                require_released(cfg, p, st, &ObjectRef::new(ObjectKind::InvoicePayment, &format!("{}/{}", r.document, r.line)))?;
            }
        }
    }
    if p.payment_run_doc_types.contains(&d.doc_type) {
        let c = clearing.ok_or_else(|| invalid(format!("documents of type {} come only from a released payment proposal", d.doc_type)))?;
        let mut items = c.items.clone();
        items.sort();
        let covered = st.controls.submissions.iter().filter(|(o, _)| o.kind == ObjectKind::PaymentProposal).any(|(o, s)| {
            is_released(cfg, st, o).unwrap_or(false)
                && s.payments.iter().any(|x| {
                    let mut xi = x.items.clone();
                    xi.sort();
                    // The released amount is paid in full, no more and no less (a residual
                    // or partial payment is not the released payment).
                    let amount = c.bank.as_ref().map_or(Decimal::ZERO, |b| b.1);
                    x.account == c.account && x.partner == c.partner && xi == items && c.mode == ClearingMode::Full && amount == x.amount.abs()
                })
        });
        if !covered {
            return Err(invalid(format!("payment to {} {} is not in a released payment proposal", c.account, c.partner.clone().unwrap_or_default())));
        }
    }
    Ok(())
}

/// The payment run uses a tax payment for electronic transfers with withholding.
/// Additional charges and customer deductions are outside the proposal.
fn payment_clearing(req: &Request) -> Option<&Clearing> {
    match req {
        Request::Clearing(c) => Some(c),
        Request::Cheque(crate::cheques::ChequeRequest::Pay { clearing, .. }) => Some(clearing),
        Request::Tax(crate::tax::TaxRequest::Payment(p)) => {
            let standard = p.withholding && p.charges.is_empty() && p.customer_wht.is_empty() && p.wht_base.is_none();
            standard.then_some(&p.clearing)
        }
        _ => None,
    }
}
