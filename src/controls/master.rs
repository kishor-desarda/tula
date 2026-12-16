//! Master-data and configuration change log, dual control of sensitive partner fields
//! (CTL-043..048, CTL-065..068, CTL-070, CTL-076).
//!
//! The service computes the field-level changes between the configuration in force and the
//! one it wants (`diff`), posts them as a change record (`ControlsRequest::Change`) and only
//! then applies the new configuration. The engine checks that the recorded old values are the
//! current ones, that the user may change each area, and that the audit trail is not switched
//! off; sensitive partner fields stay unconfirmed until a second person confirms them, and
//! payments to that partner are refused meanwhile.

use super::auth::{self, Activity};
use super::{event_draft, policy, Controls, ControlsEvent};
use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// One changed field: `area` is the top-level setting ("partners", "periods", "gl"), `key`
/// the entry within it (partner id, account number, setting name), `field` the path below.
/// No old value = inserted, no new value = deleted.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FieldChange {
    pub area: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub field: String,
    #[serde(default)]
    pub old: Option<String>,
    #[serde(default)]
    pub new: Option<String>,
}

impl FieldChange {
    pub fn path(&self) -> String {
        [self.area.as_str(), self.key.as_str(), self.field.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/")
    }
    /// 'I' inserted, 'D' deleted, 'U' updated.
    pub fn indicator(&self) -> char {
        match (&self.old, &self.new) {
            (None, _) => 'I',
            (_, None) => 'D',
            _ => 'U',
        }
    }
}

/// A partner field whose change needs a second person (e.g. `bank_account`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sensitive {
    /// Field of the partner master (`partners/<partner>/<field>`).
    #[serde(default)]
    pub field: String,
    /// Or any configuration path holding partner data, with `*` for the partner id (the first
    /// `*`) and for any other single segment, e.g. `apar/partner_controls/*/alt_payee` or
    /// `banking/partners/*/methods`. Fields below the path are covered too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Partner kinds it applies to (empty = all).
    #[serde(default)]
    pub kinds: Vec<AccountKind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub date: Date,
    pub changes: Vec<FieldChange>,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Confirm {
    pub date: Date,
    pub partner: String,
    pub accept: bool,
    #[serde(default)]
    pub note: Option<String>,
}

fn text_of(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

fn leaves(prefix: &str, v: &Value, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let p = if prefix.is_empty() { k.clone() } else { format!("{prefix}/{k}") };
                leaves(&p, x, out);
            }
        }
        other => {
            if let Some(t) = text_of(other) {
                out.insert(prefix.to_string(), t);
            }
        }
    }
}

/// Every setting of a configuration as (area, key, field) -> value text.
pub fn flatten(cfg: &Config) -> BTreeMap<(String, String, String), String> {
    let mut out = BTreeMap::new();
    let Ok(Value::Object(top)) = serde_json::to_value(cfg) else { return out };
    for (area, v) in &top {
        match v {
            Value::Object(m) => {
                for (key, x) in m {
                    let mut l = BTreeMap::new();
                    leaves("", x, &mut l);
                    for (field, t) in l {
                        out.insert((area.clone(), key.clone(), field), t);
                    }
                }
            }
            other => {
                if let Some(t) = text_of(other) {
                    out.insert((area.clone(), String::new(), String::new()), t);
                }
            }
        }
    }
    out
}

/// Field-level changes from one configuration to another (CTL-065, CTL-066).
pub fn diff(old: &Config, new: &Config) -> Vec<FieldChange> {
    let a = flatten(old);
    let b = flatten(new);
    let mut keys: Vec<&(String, String, String)> = a.keys().chain(b.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter_map(|k| {
            let (o, n) = (a.get(k), b.get(k));
            (o != n).then(|| FieldChange { area: k.0.clone(), key: k.1.clone(), field: k.2.clone(), old: o.cloned(), new: n.cloned() })
        })
        .collect()
}

/// The change record request for moving from `old` to `new`.
pub fn change_request(old: &Config, new: &Config, date: Date, text: &str) -> Request {
    Request::Controls(super::ControlsRequest::Change(ChangeRecord { date, changes: diff(old, new), text: text.to_string() }))
}

/// Which activity a change of an area needs (CTL-048, CTL-068, CTL-076).
pub fn area_activity(area: &str) -> Activity {
    match area {
        "periods" | "special_periods" | "material_period" => Activity::PeriodControl,
        "controls" => Activity::SecurityAdmin,
        "partners" | "accounts" | "materials" => Activity::ChangeMaster,
        _ => Activity::ChangeConfig,
    }
}

/// Changes that would switch the audit trail off (CTL-070).
fn disables_trail(c: &FieldChange) -> bool {
    let off = c.new.as_deref() != Some("true");
    match (c.area.as_str(), c.key.as_str()) {
        ("controls", "audit_trail") | ("gl", "hash_chain") => off,
        ("controls", "retention_years") => c.new.as_deref().and_then(|v| v.parse::<u32>().ok()).is_some_and(|y| y < 8),
        _ => false,
    }
}

pub fn is_sensitive(cfg: &Config, p: &Controls, c: &FieldChange) -> bool {
    sensitive_partner(cfg, p, c).is_some()
}

/// The partner whose sensitive data a change touches, if any.
pub fn sensitive_partner(cfg: &Config, p: &Controls, c: &FieldChange) -> Option<String> {
    let kind_ok = |s: &Sensitive, partner: &str| s.kinds.is_empty() || cfg.partners.get(partner).is_some_and(|x| s.kinds.contains(&x.kind));
    for s in &p.sensitive {
        match s.path.as_deref().filter(|x| !x.trim().is_empty()) {
            None => {
                if c.area == "partners" && !s.field.is_empty() && s.field == c.field && cfg.partners.contains_key(&c.key) && kind_ok(s, &c.key) {
                    return Some(c.key.clone());
                }
            }
            Some(pattern) => {
                if let Some(partner) = path_partner(pattern, &c.path()) {
                    if kind_ok(s, &partner) {
                        return Some(partner);
                    }
                }
            }
        }
    }
    None
}

/// The segment matched by the first `*` when `path` lies at or below `pattern`.
fn path_partner(pattern: &str, path: &str) -> Option<String> {
    let ps: Vec<&str> = pattern.split('/').collect();
    let xs: Vec<&str> = path.split('/').collect();
    if ps.len() > xs.len() || !ps.iter().zip(&xs).all(|(p, x)| *p == "*" || p == x) {
        return None;
    }
    let i = ps.iter().position(|p| *p == "*")?;
    xs.get(i).filter(|x| !x.is_empty()).map(|x| x.to_string())
}

/// A sensitive field filled when the partner is created (controls decision 10): the partner
/// is not in the configuration yet; its kind comes from the same change record.
pub fn is_sensitive_new(cfg: &Config, p: &Controls, c: &FieldChange, all: &[FieldChange]) -> bool {
    if c.area != "partners" || cfg.partners.contains_key(&c.key) || c.new.is_none() || !p.confirm_new_partners.unwrap_or(true) {
        return false;
    }
    let kind = all
        .iter()
        .find(|x| x.area == "partners" && x.key == c.key && x.field == "kind")
        .and_then(|x| x.new.clone())
        .and_then(|k| serde_json::from_value::<AccountKind>(Value::String(k)).ok());
    p.sensitive.iter().any(|s| !s.field.is_empty() && s.field == c.field && (s.kinds.is_empty() || kind.is_some_and(|k| s.kinds.contains(&k))))
}

pub(crate) fn change(cfg: &Config, st: &State, r: &ChangeRecord, ctx: &Context) -> R<Draft> {
    let _ = st;
    let user = crate::gl::user(ctx)?;
    if r.changes.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    let current = flatten(cfg);
    for c in &r.changes {
        if c.area.is_empty() || c.old == c.new {
            return Err(Rejection::Controls(format!("change of {} is empty", c.path())));
        }
        if current.get(&(c.area.clone(), c.key.clone(), c.field.clone())) != c.old.as_ref() {
            return Err(Rejection::Controls(format!("old value of {} is not the value in force", c.path())));
        }
    }
    let mut sensitive = Vec::new();
    if let Some(p) = policy(cfg) {
        for c in &r.changes {
            auth::require(cfg, p, ctx, area_activity(&c.area), &c.path())?;
            if p.audit_trail && disables_trail(c) {
                return Err(Rejection::Controls(format!("the audit trail cannot be disabled ({})", c.path())));
            }
            match sensitive_partner(cfg, p, c) {
                // Partner master fields keep their own key and field name.
                Some(_) if c.area == "partners" => sensitive.push(c.clone()),
                // Other partner data is recorded under the partner, by its full path.
                Some(partner) => sensitive.push(FieldChange { key: partner, field: c.path(), ..c.clone() }),
                // A partner created with a sensitive field filled (controls decision 10).
                None if is_sensitive_new(cfg, p, c, &r.changes) => sensitive.push(c.clone()),
                None => {}
            }
        }
    }
    let mut areas: Vec<&str> = r.changes.iter().map(|c| c.area.as_str()).collect();
    areas.dedup();
    let text = if r.text.is_empty() { format!("{} field(s) changed by {user}: {}", r.changes.len(), areas.join(", ")) } else { r.text.clone() };
    Ok(event_draft(cfg, r.date, text, ControlsEvent::Changed { changes: r.changes.clone(), sensitive }))
}

pub(crate) fn confirm(cfg: &Config, st: &State, c: &Confirm, ctx: &Context) -> R<Draft> {
    let p = policy(cfg).ok_or_else(|| Rejection::Controls("no control policy".into()))?;
    let name = auth::require(cfg, p, ctx, Activity::ConfirmMaster, &format!("partners/{}", c.partner))?;
    let pending =
        st.controls.pending.get(&c.partner).ok_or_else(|| Rejection::Controls(format!("partner {} has no unconfirmed changes", c.partner)))?;
    if pending.changed_by.contains(&name) {
        return Err(Rejection::NotAuthorised(format!("{name} changed partner {}; a second person confirms", c.partner)));
    }
    if c.accept && pending.rejected {
        return Err(Rejection::Controls(format!(
            "changes of partner {} were rejected; change them again or restore the old values first",
            c.partner
        )));
    }
    if !c.accept {
        if c.note.as_deref().is_none_or(|n| n.trim().is_empty()) {
            return Err(Rejection::HeaderFieldRequired { field: "reason" });
        }
        if pending.rejected {
            return Err(Rejection::NothingToChange);
        }
    }
    let verb = if c.accept { "confirmed" } else { "rejected" };
    let text = format!("Changes of partner {} {verb} by {name}", c.partner);
    Ok(event_draft(cfg, c.date, text, ControlsEvent::Confirmed { partner: c.partner.clone(), accept: c.accept }))
}

/// Payments to a partner with unconfirmed (or rejected) sensitive changes are refused (CTL-044),
/// and so are payments that go to such a partner as the payee of another (CTL-087): the
/// master's alternative payee, a payee entered on a paid item or on the payment.
pub(crate) fn check_payment(cfg: &Config, st: &State, req: &Request, d: &Draft) -> R<()> {
    // A reversal pays nothing: it takes a payment back, whatever changes are pending.
    if st.controls.pending.is_empty() || d.reverses.is_some() || !d.lines.iter().any(|l| l.role == LineRole::Payment) {
        return Ok(());
    }
    let from_request = match req {
        Request::Clearing(c) => c.partner.clone(),
        Request::Cheque(crate::cheques::ChequeRequest::Pay { clearing, .. }) => clearing.partner.clone(),
        _ => None,
    };
    let partners: Vec<String> = d.lines.iter().filter_map(|l| l.partner.clone()).chain(from_request).collect();
    for partner in &partners {
        if let Some(x) = st.controls.pending.get(partner) {
            return Err(unconfirmed(partner, x, None));
        }
    }
    // Payees: of the paid items (item, else master), the masters' alternative payees, and a
    // payee entered on the payment line.
    let mut payees: Vec<(String, String)> = Vec::new();
    for item in &d.clears {
        let (_, l) = crate::terms::item_line(st, item)?;
        if let (Some(payee), Some(partner)) = (crate::partners::payee_for(cfg, st, item)?, l.partner.clone()) {
            payees.push((payee, partner));
        }
    }
    for partner in &partners {
        if let Some(payee) = crate::items::control(cfg, Some(partner)).and_then(|c| c.alt_payee.clone()) {
            payees.push((payee, partner.clone()));
        }
    }
    for l in d.lines.iter().filter(|l| l.role == LineRole::Payment) {
        if let (Some(payee), Some(partner)) = (l.ext.as_ref().and_then(|e| e.payee.clone()), partners.first()) {
            payees.push((payee, partner.clone()));
        }
    }
    for (payee, partner) in payees {
        if let Some(x) = st.controls.pending.get(&payee) {
            return Err(unconfirmed(&payee, x, Some(&partner)));
        }
    }
    Ok(())
}

fn unconfirmed(partner: &str, x: &crate::controls::Pending, payee_of: Option<&str>) -> Rejection {
    let fields: Vec<&str> = x.fields.keys().map(String::as_str).collect();
    let why = if x.rejected { "rejected" } else { "unconfirmed" };
    let role = payee_of.map_or_else(String::new, |p| format!(" (payee for {p})"));
    Rejection::Controls(format!("partner {partner}{role} has {why} changes of {}; no payment until a second person confirms", fields.join(", ")))
}
