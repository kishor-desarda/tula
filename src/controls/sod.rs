//! Separation of duties (CTL-050..055): rules of conflicting functions as data, the conflict
//! report over user -> role assignments, mitigations, a preview before a role is assigned and
//! optional enforcement.

use super::auth::{self, Activity, Grant, RoleAssignment, User};
use super::Controls;
use crate::model::*;
use crate::periods::Context;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Risk {
    #[default]
    High,
    Medium,
    Low,
}

/// A business function: an activity, optionally limited to transactions or objects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Function {
    pub activity: Activity,
    #[serde(default)]
    pub transactions: Vec<String>,
    #[serde(default)]
    pub objects: Vec<String>,
}

/// Holding any function of `left` and any of `right` is a conflict; with `right` empty,
/// holding a `left` function is itself a critical authorisation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SodRule {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub risk: Risk,
    pub left: Vec<Function>,
    #[serde(default)]
    pub right: Vec<Function>,
}

/// An accepted conflict with its compensating control.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mitigation {
    pub user: String,
    pub rule: String,
    pub control: String,
    pub owner: String,
    #[serde(default)]
    pub valid_to: Option<Date>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub user: String,
    pub rule: String,
    pub risk: Risk,
    pub left_roles: Vec<String>,
    pub right_roles: Vec<String>,
    /// The compensating control, when the conflict is accepted.
    pub mitigation: Option<String>,
}

fn overlap(a: &[String], b: &[String]) -> bool {
    a.is_empty() || b.is_empty() || a.iter().any(|x| b.contains(x))
}

fn objects_overlap(g: &[String], f: &[String]) -> bool {
    g.is_empty() || f.is_empty() || f.iter().any(|o| auth::object_allows(g, o)) || g.iter().any(|o| auth::object_allows(f, o))
}

fn grant_has(g: &Grant, f: &Function) -> bool {
    g.activity == f.activity && overlap(&g.transactions, &f.transactions) && objects_overlap(&g.objects, &f.objects)
}

fn roles_with(p: &Controls, u: &User, today: Date, fs: &[Function]) -> Vec<String> {
    auth::active_roles(p, u, today).filter(|(_, r)| r.grants.iter().any(|g| fs.iter().any(|f| grant_has(g, f)))).map(|(n, _)| n.to_string()).collect()
}

fn user_conflicts(p: &Controls, name: &str, u: &User, today: Date) -> Vec<Conflict> {
    let mut out = Vec::new();
    for r in &p.sod_rules {
        let left = roles_with(p, u, today, &r.left);
        if left.is_empty() {
            continue;
        }
        let right = if r.right.is_empty() { Vec::new() } else { roles_with(p, u, today, &r.right) };
        if !r.right.is_empty() && right.is_empty() {
            continue;
        }
        let mitigation =
            p.mitigations.iter().find(|m| m.user == name && m.rule == r.id && m.valid_to.is_none_or(|t| today <= t)).map(|m| m.control.clone());
        out.push(Conflict { user: name.to_string(), rule: r.id.clone(), risk: r.risk, left_roles: left, right_roles: right, mitigation });
    }
    out
}

/// Conflicts of every active, unlocked user on a day (CTL-052).
pub fn conflicts(p: &Controls, today: Date) -> Vec<Conflict> {
    p.users
        .iter()
        .filter(|(_, u)| {
            !u.locked && u.kind != auth::UserKind::Reference && u.valid_from.is_none_or(|f| f <= today) && u.valid_to.is_none_or(|t| today <= t)
        })
        .flat_map(|(n, u)| user_conflicts(p, n, u, today))
        .collect()
}

/// New conflicts a role assignment would create (CTL-054).
pub fn simulate(p: &Controls, user: &str, role: &str, today: Date) -> Vec<Conflict> {
    let base = p.users.get(user).cloned().unwrap_or_default();
    let before = user_conflicts(p, user, &base, today);
    let mut with = base;
    with.roles.push(RoleAssignment::always(role));
    user_conflicts(p, user, &with, today).into_iter().filter(|c| !before.iter().any(|b| b.rule == c.rule)).collect()
}

/// Strict installations: a user with an unmitigated high-risk conflict may not act (CTL-055).
pub(crate) fn enforce(p: &Controls, ctx: &Context) -> R<()> {
    if !p.enforce_sod {
        return Ok(());
    }
    let (name, u, today) = auth::active_user(p, ctx)?;
    if let Some(c) = user_conflicts(p, name, u, today).into_iter().find(|c| c.risk == Risk::High && c.mitigation.is_none()) {
        return Err(Rejection::NotAuthorised(format!("segregation of duties: {name} conflicts with rule {}", c.rule)));
    }
    Ok(())
}
