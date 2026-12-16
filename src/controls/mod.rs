//! Approvals, access control and internal controls (the controls spec).
//!
//! Everything here is pure policy: the configuration holds users, roles, release strategies,
//! sensitive fields, separation-of-duties rules and the audit-trail setting
//! (`Config.controls`); the caller (the service) only says who is acting and when
//! (`Context.user`, `Context.today`, `Context.entered_at`). Every step of a person
//! (release, rejection, submission, confirmation, master-data or configuration change) is a
//! value-less document in the change series, so the state of approvals is re-derived from the
//! documents alone (`audit`).
//!
//! Without a policy (`Config.controls == None`) nothing here changes the engine's behaviour.

pub mod auth;
pub mod logon;
pub mod master;
pub mod release;
pub mod reports;
pub mod sod;
pub mod trail;

use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use auth::{Activity, Grant, PeriodWindow, Range, Role, RoleAssignment, User, UserKind};
pub use master::{FieldChange, Sensitive};
pub use release::{Changeability, ObjectKind, ObjectRef, ProposalPayment, ReleaseLevel, ReleaseStrategy};
pub use sod::{Function, Mitigation, Risk, SodRule};

type R<T> = Result<T, Rejection>;

fn is_false(b: &bool) -> bool {
    !*b
}

// ---------------------------------------------------------------- configuration

/// The control policy. Absent = no controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Controls {
    #[serde(default)]
    pub users: BTreeMap<String, User>,
    #[serde(default)]
    pub roles: BTreeMap<String, Role>,
    /// Release strategies (parked entries and invoices, orders, requisitions, payment
    /// proposals, invoice payment release); the first matching strategy of a kind applies.
    #[serde(default)]
    pub strategies: Vec<ReleaseStrategy>,
    /// Substitutes: `to` acts for `from` between the dates (approvals).
    #[serde(default)]
    pub delegations: Vec<Delegation>,
    /// Document types of payment-run documents: such a payment must be part of a released
    /// payment proposal (CTL-040).
    #[serde(default)]
    pub payment_run_doc_types: Vec<String>,
    /// Partner fields whose change needs confirmation by a second person (CTL-043).
    #[serde(default)]
    pub sensitive: Vec<Sensitive>,
    #[serde(default)]
    pub sod_rules: Vec<SodRule>,
    #[serde(default)]
    pub mitigations: Vec<Mitigation>,
    /// Refuse requests of users with an unmitigated high-risk conflict (CTL-055).
    #[serde(default)]
    pub enforce_sod: bool,
    /// Companies Act 2013 audit trail: every document carries user and entry time, the hash
    /// chain is on, and the setting cannot be switched off (CTL-069, CTL-070).
    #[serde(default)]
    pub audit_trail: bool,
    /// Years the books are kept after the end of the financial year (default 8, CTL-072).
    #[serde(default)]
    pub retention_years: Option<u32>,
    /// A partner created with sensitive fields filled is unconfirmed until a second person
    /// confirms it, as a change is (controls decision 10). None = yes (the reference
    /// behaviour); `Some(false)` holds changes of existing partners only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm_new_partners: Option<bool>,
    /// Failed logons in a row after which a user is locked until unlocked (CTL-075); none =
    /// never locked by the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_failed_logons: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delegation {
    pub from: String,
    pub to: String,
    pub valid_from: Date,
    pub valid_to: Date,
}

// ---------------------------------------------------------------- requests

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlsRequest {
    /// Submit an object that lives outside the ledger (requisition, payment proposal) for
    /// release; a new submission replaces the old one and needs a new release.
    Submit(Submit),
    /// Release the next level of an object.
    Approve(Step),
    /// Refuse the release: the chain is cleared; no release until the object changes.
    Reject(Step),
    /// Withdraw one's own last release before the follow-on step.
    Revoke(Step),
    /// Record master-data or configuration changes (field level, old and new value).
    Change(master::ChangeRecord),
    /// Confirm or reject the unconfirmed sensitive changes of a partner.
    Confirm(master::Confirm),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Submit {
    pub date: Date,
    pub object: ObjectRef,
    /// Value in company currency (requisitions); a proposal's value is the sum of its payments.
    #[serde(default)]
    pub value: Decimal,
    /// The payments of a payment proposal.
    #[serde(default)]
    pub payments: Vec<ProposalPayment>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub date: Date,
    pub object: ObjectRef,
    /// Reason (required for a rejection).
    #[serde(default)]
    pub note: Option<String>,
}

// ---------------------------------------------------------------- records and state

/// What a document records for the controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlsRecord {
    /// Posted under the Companies Act audit trail.
    #[serde(default, skip_serializing_if = "is_false")]
    pub trail: bool,
    /// Object created by this document (purchase order): its creator for four eyes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<ObjectRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<ControlsEvent>,
}

impl ControlsRecord {
    pub fn is_empty(&self) -> bool {
        !self.trail && self.created.is_none() && self.event.is_none()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlsEvent {
    Submitted { object: ObjectRef, value: Decimal, fingerprint: String, payments: Vec<ProposalPayment> },
    Approved { object: ObjectRef, level: u32, group: String, value: Decimal, fingerprint: String, on_behalf: Option<String> },
    Rejected { object: ObjectRef, value: Decimal, fingerprint: String, reason: String },
    Revoked { object: ObjectRef, level: u32 },
    Changed { changes: Vec<FieldChange>, sensitive: Vec<FieldChange> },
    Confirmed { partner: String, accept: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub level: u32,
    pub user: String,
    pub on_behalf: Option<String>,
    pub group: String,
    pub value: Decimal,
    pub fingerprint: String,
    pub document: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Submission {
    pub user: String,
    pub value: Decimal,
    pub fingerprint: String,
    pub payments: Vec<ProposalPayment>,
    pub document: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub user: String,
    pub value: Decimal,
    pub fingerprint: String,
    pub document: String,
}

/// Unconfirmed sensitive changes of one partner: field -> (confirmed value, current value).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    pub fields: BTreeMap<String, (Option<String>, Option<String>)>,
    pub changed_by: Vec<String>,
    pub rejected: bool,
    pub documents: Vec<String>,
}

/// Derived from the documents' controls records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlsState {
    /// Releases in order (cleared by a rejection or a new submission).
    pub approvals: BTreeMap<ObjectRef, Vec<Approval>>,
    pub rejections: BTreeMap<ObjectRef, Refusal>,
    pub submissions: BTreeMap<ObjectRef, Submission>,
    /// Object -> (document that created it, user).
    pub created: BTreeMap<ObjectRef, (String, Option<String>)>,
    /// Partner -> unconfirmed sensitive changes.
    pub pending: BTreeMap<String, Pending>,
    /// First document posted under the audit trail.
    pub trail_from: Option<String>,
}

impl ControlsState {
    pub fn apply(&mut self, d: &Document) {
        let Some(r) = d.controls.as_deref() else { return };
        let user = d.gl().and_then(|x| x.entered_by.clone());
        if r.trail && self.trail_from.is_none() {
            self.trail_from = Some(d.number.clone());
        }
        if let Some(o) = &r.created {
            self.created.entry(o.clone()).or_insert_with(|| (d.number.clone(), user.clone()));
        }
        let u = user.unwrap_or_default();
        match &r.event {
            None => {}
            Some(ControlsEvent::Submitted { object, value, fingerprint, payments }) => {
                self.approvals.remove(object);
                self.rejections.remove(object);
                self.submissions.insert(
                    object.clone(),
                    Submission { user: u, value: *value, fingerprint: fingerprint.clone(), payments: payments.clone(), document: d.number.clone() },
                );
            }
            Some(ControlsEvent::Approved { object, level, group, value, fingerprint, on_behalf }) => {
                // A release of level n replaces any earlier (stale) release of n and above.
                let v = self.approvals.entry(object.clone()).or_default();
                v.retain(|a| a.level < *level);
                v.push(Approval {
                    level: *level,
                    user: u,
                    on_behalf: on_behalf.clone(),
                    group: group.clone(),
                    value: *value,
                    fingerprint: fingerprint.clone(),
                    document: d.number.clone(),
                });
            }
            Some(ControlsEvent::Rejected { object, value, fingerprint, .. }) => {
                self.approvals.remove(object);
                self.rejections
                    .insert(object.clone(), Refusal { user: u, value: *value, fingerprint: fingerprint.clone(), document: d.number.clone() });
            }
            Some(ControlsEvent::Revoked { object, level }) => {
                if let Some(v) = self.approvals.get_mut(object) {
                    v.retain(|a| a.level < *level);
                    if v.is_empty() {
                        self.approvals.remove(object);
                    }
                }
            }
            Some(ControlsEvent::Changed { sensitive, .. }) => {
                for c in sensitive {
                    let p = self.pending.entry(c.key.clone()).or_default();
                    let back = match p.fields.get(&c.field) {
                        Some((confirmed, _)) => *confirmed == c.new,
                        None => c.old == c.new,
                    };
                    if back {
                        p.fields.remove(&c.field);
                    } else {
                        let confirmed = p.fields.get(&c.field).map_or_else(|| c.old.clone(), |x| x.0.clone());
                        p.fields.insert(c.field.clone(), (confirmed, c.new.clone()));
                        if !p.changed_by.contains(&u) {
                            p.changed_by.push(u.clone());
                        }
                        p.rejected = false;
                    }
                    p.documents.push(d.number.clone());
                    if p.fields.is_empty() {
                        self.pending.remove(&c.key);
                    }
                }
            }
            Some(ControlsEvent::Confirmed { partner, accept }) => {
                if *accept {
                    self.pending.remove(partner);
                } else if let Some(p) = self.pending.get_mut(partner) {
                    p.rejected = true;
                    p.documents.push(d.number.clone());
                }
            }
        }
    }
}

// ---------------------------------------------------------------- engine entry points

pub(crate) fn policy(cfg: &Config) -> Option<&Controls> {
    cfg.controls.as_deref()
}

/// The effective caller context: with a policy, the user must exist and be active today;
/// authorisation groups come from the user's roles and the tolerance profile from the user
/// master (a different one given by the caller is refused).
pub(crate) fn context(cfg: &Config, ctx: &Context) -> R<Context> {
    let Some(p) = policy(cfg) else { return Ok(ctx.clone()) };
    let (name, user, today) = auth::active_user(p, ctx)?;
    let mut out = ctx.clone();
    out.groups = auth::groups(p, user, today);
    if ctx.user_group.is_some() && ctx.user_group != user.tolerance_group {
        return Err(Rejection::NotAuthorised(format!("user {name} belongs to tolerance profile {:?}", user.tolerance_group)));
    }
    out.user_group = user.tolerance_group.clone();
    Ok(out)
}

/// Requests of the controls themselves.
pub(crate) fn build(cfg: &Config, st: &State, r: &ControlsRequest, ctx: &Context) -> R<Draft> {
    match r {
        ControlsRequest::Submit(s) => release::submit(cfg, st, s, ctx),
        ControlsRequest::Approve(s) => release::approve(cfg, st, s, ctx),
        ControlsRequest::Reject(s) => release::reject(cfg, st, s, ctx),
        ControlsRequest::Revoke(s) => release::revoke(cfg, st, s, ctx),
        ControlsRequest::Change(c) => master::change(cfg, st, c, ctx),
        ControlsRequest::Confirm(c) => master::confirm(cfg, st, c, ctx),
    }
}

/// A value-less record in the change series.
pub(crate) fn event_draft(cfg: &Config, date: Date, text: String, event: ControlsEvent) -> Draft {
    Draft {
        doc_type: DOC_CHANGE.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        event: true,
        controls: Some(ControlsRecord { event: Some(event), ..Default::default() }),
        ..Draft::default()
    }
}

/// Checks of every request once its draft is built (no-op without a policy): authority,
/// separation of duties, releases, payments, audit trail.
pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft, transaction: &str, ctx: &Context) -> R<()> {
    let Some(p) = policy(cfg) else { return Ok(()) };
    // A request posted to one ledger set (parallel ledgers) is controlled as the request it
    // carries: same authority, releases and payment checks.
    let mut req = req;
    // An actual posting that relieves encumbrances is controlled as the posting it carries.
    loop {
        match req {
            Request::Ledger(l) => req = &l.request,
            _ => match crate::encumbrance::settled(req) {
                Some(inner) => req = inner,
                None => break,
            },
        }
    }
    if !matches!(req, Request::Controls(_)) {
        auth::check_request(cfg, p, st, req, d, transaction, ctx)?;
    }
    sod::enforce(p, ctx)?;
    release::check_request(cfg, p, st, req, d, ctx)?;
    master::check_payment(cfg, st, req, d)?;
    trail::mark(cfg, p, d, ctx)
}

/// Re-derive the controls state from the documents and check the audit trail.
pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    trail::audit(cfg, st)
}

/// Hex SHA-256 of a value's canonical JSON: what an approver approved.
pub fn fingerprint<T: Serialize>(x: &T) -> String {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(x).unwrap_or_default();
    Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
}
