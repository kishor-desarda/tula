//! Element data and status flags of projects (PROJ-004, PROJ-007, PROJ-008, PROJ-016, PROJ-022, PROJ-025,
//! PROJ-027…PROJ-031): project data per project element on top of the controlling master
//! (statistical element, planning element, responsible and requesting cost centre), the
//! deletion flag and the separate locks as status documents, the derived system statuses and
//! the status history of an element.

use super::*;
use crate::controlling::ControllingEvent;

/// Project data of a project element (beside the controlling master `controlling::WbsElement`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementData {
    /// Statistical element: values are recorded statistically only, a real object (cost
    /// centre) must be on the line, the element is never settled (PROJ-007).
    #[serde(default)]
    pub statistical: bool,
    /// Planning element: may carry plan values (PROJ-003).
    #[serde(default = "yes")]
    pub planning: bool,
    /// Responsible cost centre: default settlement receiver (PROJ-008, PROJ-113).
    #[serde(default)]
    pub responsible_cost_center: Option<String>,
    /// Requesting cost centre (reporting, PROJ-008).
    #[serde(default)]
    pub requesting_cost_center: Option<String>,
    /// Plant of the element (default for components, procurement, project stock; PROJ-020).
    #[serde(default)]
    pub plant: Option<String>,
    /// Functional area of the lines posted to the element (PROJ-009).
    #[serde(default)]
    pub functional_area: Option<String>,
    /// Profile keys overriding the inherited ones (PROJ-015).
    #[serde(default)]
    pub profiles: super::structure::Profiles,
    /// Asset under construction of the element of a capital project (PROJ-014); none: the number
    /// the investment profile generates.
    #[serde(default)]
    pub cwip_asset: Option<String>,
    /// Company of the element when it is not the project's (cross-company project, PROJ-010);
    /// inherited by the elements below.
    #[serde(default)]
    pub company: Option<String>,
}

/// Separate locks of an element (PROJ-025).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum LockKind {
    /// Actual postings, commitments, confirmations, billing and settlement.
    AccountAssignment,
    Budget,
    Planning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Flag {
    /// Deletion flag: no postings at all; set only on closed or empty elements (PROJ-016, PROJ-028).
    Deletion,
    Lock(LockKind),
}

/// Set or reset a flag on an element; it applies to every element below it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlagChange {
    pub element: String,
    pub flag: Flag,
    pub set: bool,
    pub date: Date,
}

pub fn data<'a>(cfg: &'a Config, w: &str) -> Option<&'a ElementData> {
    cfg.projects.elements.get(w)
}

pub fn is_statistical(cfg: &Config, w: &str) -> bool {
    data(cfg, w).is_some_and(|d| d.statistical)
}

/// Flags on an element and every element above it.
pub fn flags(cfg: &Config, st: &State, w: &str) -> BTreeSet<Flag> {
    let mut out = st.projects.flags.get(w).cloned().unwrap_or_default();
    for a in controlling::ancestors(cfg, w) {
        out.extend(st.projects.flags.get(&a).cloned().unwrap_or_default());
    }
    out
}

/// The flag and lock rules of a business transaction on an element.
pub(crate) fn check(cfg: &Config, st: &State, w: &str, t: Business) -> R<()> {
    let f = flags(cfg, st, w);
    let forbid = |status: &'static str| Err(err(ProjectsRejection::SystemStatusForbids { element: w.to_string(), status, transaction: t }));
    if f.contains(&Flag::Deletion) {
        return forbid("deletion flag");
    }
    let lock = match t {
        Business::Actual | Business::Commitment | Business::Confirmation | Business::Billing | Business::Settlement => {
            Some(LockKind::AccountAssignment)
        }
        Business::Budget => Some(LockKind::Budget),
        Business::Plan => Some(LockKind::Planning),
        _ => None,
    };
    if let Some(k) = lock {
        if f.contains(&Flag::Lock(k)) {
            return forbid(match k {
                LockKind::AccountAssignment => "locked for account assignment",
                LockKind::Budget => "locked for budgeting",
                LockKind::Planning => "locked for planning",
            });
        }
    }
    // Commitments and confirmations only on account-assignment elements (PROJ-004).
    if matches!(t, Business::Commitment | Business::Confirmation) && cfg.controlling.projects.get(w).is_some_and(|m| !m.account_assignment) {
        return Err(err(ProjectsRejection::NotAccountAssignment(w.to_string())));
    }
    if t == Business::Plan && data(cfg, w).is_some_and(|d| !d.planning) {
        return Err(err(ProjectsRejection::NotPlanningElement(w.to_string())));
    }
    Ok(())
}

/// Whether an element has no values at all: no cost-module values, commitments or budget.
fn empty(cfg: &Config, st: &State, w: &str) -> bool {
    let o = Obj::Wbs(w.to_string());
    !st.controlling.values.keys().any(|(x, ..)| *x == o)
        && !st.controlling.statistical.keys().any(|(x, ..)| *x == o)
        && commit::commitment_of(cfg, st, w, None).is_zero()
        && !st.projects.budget.keys().any(|(x, _)| x == w)
}

pub(crate) fn change_flag(cfg: &Config, st: &State, f: &FlagChange) -> R<Draft> {
    element(cfg, &f.element)?;
    let on = st.projects.flags.get(&f.element).is_some_and(|s| s.contains(&f.flag));
    if on == f.set {
        return Err(err(ProjectsRejection::Invalid("flag already in that state")));
    }
    if f.flag == Flag::Deletion && f.set {
        for w in controlling::subtree(cfg, &f.element) {
            let closed = st.controlling.status_of(&Obj::Wbs(w.clone())).status == Status::Closed;
            if !closed && !empty(cfg, st, &w) {
                return Err(err(ProjectsRejection::NotClosedOrEmpty(w)));
            }
        }
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::Flag);
    rec.flags.push(f.clone());
    let mut d = draft(cfg, f.date, format!("{:?} {} {}", f.flag, f.element, if f.set { "set" } else { "reset" }), rec)?;
    d.event = true;
    Ok(d)
}

/// Derived system statuses of an element (PROJ-022, PROJ-027): the controlling status, partially
/// released, locked, budgeted, availability control active, settlement rule created, results
/// analysis carried out, statistical, deletion flag and the separate locks.
pub fn system_statuses(cfg: &Config, st: &State, w: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    let s = st.controlling.status_of(&Obj::Wbs(w.to_string()));
    out.push(status_name(s.status));
    if s.status == Status::Created
        && controlling::subtree(cfg, w).iter().any(|x| st.controlling.status_of(&Obj::Wbs(x.clone())).status != Status::Created)
    {
        out.push("partially released");
    }
    if s.locked {
        out.push("locked");
    }
    if st.projects.budget.keys().any(|(x, _)| x == w) {
        out.push("budgeted");
    }
    if budget::avc_active(cfg, st, w) {
        out.push("availability control active");
    }
    if cfg.controlling.projects.get(w).is_some_and(|m| !m.settlement.is_empty()) {
        out.push("settlement rule created");
    }
    if st.controlling.ra.keys().any(|(o, _)| *o == Obj::Wbs(w.to_string())) {
        out.push("project result valuation carried out");
    }
    if is_statistical(cfg, w) {
        out.push("statistical");
    }
    let f = flags(cfg, st, w);
    for (flag, name) in [
        (Flag::Deletion, "deletion flag"),
        (Flag::Lock(LockKind::AccountAssignment), "locked for account assignment"),
        (Flag::Lock(LockKind::Budget), "locked for budgeting"),
        (Flag::Lock(LockKind::Planning), "locked for planning"),
    ] {
        if f.contains(&flag) {
            out.push(name);
        }
    }
    out
}

/// One status change of an element (PROJ-031).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusHistoryRow {
    pub document: String,
    pub date: Date,
    pub user: Option<String>,
    pub change: String,
    /// The change was reversed (a later document reverses it).
    pub reversed: bool,
}

/// Status history of an element: system status changes (controlling), user statuses and
/// flags, in posting order, with the reversal of each marked.
pub fn status_history(st: &State, w: &str) -> Vec<StatusHistoryRow> {
    let reversed: BTreeSet<&String> = st.order.iter().filter_map(|n| st.documents.get(n).and_then(|d| d.reverses.as_ref())).collect();
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() {
            continue;
        }
        let mut changes = Vec::new();
        if let Some(rec) = d.controlling.as_deref() {
            for e in &rec.events {
                if let ControllingEvent::Status { object: Obj::Wbs(x), action } = e {
                    if x == w {
                        changes.push(format!("{action:?}"));
                    }
                }
            }
        }
        if let Some(rec) = d.projects.as_deref() {
            for u in rec.user_status.iter().filter(|u| u.element == w) {
                changes.push(format!("{} {}", if u.set { "set" } else { "reset" }, u.status));
            }
            for f in rec.flags.iter().filter(|f| f.element == w) {
                changes.push(format!("{} {:?}", if f.set { "set" } else { "reset" }, f.flag));
            }
        }
        for change in changes {
            out.push(StatusHistoryRow {
                document: n.clone(),
                date: d.date,
                user: d.gl().and_then(|g| g.entered_by.clone()),
                change,
                reversed: reversed.contains(n),
            });
        }
    }
    out
}

/// Strategy of settlement-rule generation (PROJ-113).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleStrategy {
    /// 100 % to the element's responsible cost centre.
    ResponsibleCostCenter,
    /// 100 % to the nearest billing element above (customer projects: costs meet revenue).
    BillingElementAbove,
    /// 100 % to the element's asset under construction (capital projects, PROJ-014).
    Cwip,
}

/// Settlement rules a strategy generates for the account-assignment elements of a project that
/// have none yet (statistical and billing elements excluded for the billing strategy). Master
/// data is configuration: the caller stores the result in the WBS masters.
pub fn generate_rules(cfg: &Config, top: &str, strategy: RuleStrategy) -> BTreeMap<String, Vec<controlling::Distribution>> {
    let rule = |receiver| controlling::Distribution {
        receiver,
        share: controlling::SettleShare::Percent(Decimal::ONE_HUNDRED),
        kind: controlling::RuleKind::Periodic,
        from: None,
        to: None,
    };
    let mut out = BTreeMap::new();
    for w in controlling::subtree(cfg, top) {
        let Some(m) = cfg.controlling.projects.get(&w) else { continue };
        if !m.account_assignment || !m.settlement.is_empty() || is_statistical(cfg, &w) {
            continue;
        }
        let receiver = match strategy {
            RuleStrategy::ResponsibleCostCenter => {
                data(cfg, &w).and_then(|d| d.responsible_cost_center.clone()).map(controlling::Receiver::CostCenter)
            }
            RuleStrategy::BillingElementAbove if m.billing => None,
            RuleStrategy::Cwip => invest::cwip_rule(cfg, &w),
            RuleStrategy::BillingElementAbove => controlling::ancestors(cfg, &w)
                .into_iter()
                .find(|a| cfg.controlling.projects.get(a).is_some_and(|x| x.billing))
                .map(controlling::Receiver::Wbs),
        };
        if let Some(r) = receiver {
            out.insert(w, vec![rule(r)]);
        }
    }
    out
}
