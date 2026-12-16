//! Settlement of a whole project in one run (PROJ-115, PROJ-066).
//!
//! The run settles, for one period, every sender of the project in dependency order: first
//! the header-assigned networks of the project (to their own rule, or by default to their WBS
//! element) and the internal orders that settle to an element of the project, then the WBS
//! elements from the lowest level up, so that what a lower element passes on has arrived
//! before its receiver is settled. Each sender is settled by the controlling settlement
//! (`controlling::settle`) on the state as it stands after the senders before it; the result is one
//! document with one settlement event per sender, reversed as a whole (latest run first).

use super::*;
use crate::controlling::settle::{settle_source, settle_with, Settle};
use crate::controlling::{ControllingRejection, Distribution, Receiver, RuleKind, SettleShare};

/// Source assignment (PROJ-114): the costs of an element on these cost types settle by their
/// own rules (e.g. material to the asset, labour to another asset, the rest to expense).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRule {
    pub elements: BTreeSet<String>,
    pub rules: Vec<Distribution>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSettlement {
    /// Top element of the project.
    pub project: String,
    pub date: Date,
    /// Full (final) settlement of every sender.
    #[serde(default)]
    pub full: bool,
}

/// Default settlement rule of a header-assigned network: 100 % to its project element (PROJ-066).
pub fn network_rule(n: &Network) -> Vec<Distribution> {
    vec![Distribution {
        receiver: Receiver::Wbs(n.element.clone()),
        share: SettleShare::Percent(Decimal::ONE_HUNDRED),
        kind: RuleKind::Periodic,
        from: None,
        to: None,
    }]
}

/// Senders of a project in settlement order: networks and orders first, then project elements by
/// level, lowest first (ties by id).
pub fn sequence(cfg: &Config, project: &str) -> Vec<Obj> {
    let sub = controlling::subtree(cfg, project);
    let mut out = Vec::new();
    for (id, n) in &cfg.projects.networks {
        if n.header_assigned && sub.contains(&n.element) {
            out.push(Obj::Order(id.clone()));
        }
    }
    for (id, o) in &cfg.controlling.orders {
        if cfg.projects.networks.contains_key(id) || o.statistical {
            continue;
        }
        if o.settlement.iter().any(|d| matches!(&d.receiver, Receiver::Wbs(w) if sub.contains(w))) {
            out.push(Obj::Order(id.clone()));
        }
    }
    let mut els: Vec<(usize, String)> = sub.into_iter().map(|w| (controlling::ancestors(cfg, &w).len(), w)).collect();
    els.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    out.extend(els.into_iter().filter(|(_, w)| !master::is_statistical(cfg, w)).map(|(_, w)| Obj::Wbs(w)));
    out
}

pub(crate) fn run(cfg: &Config, st: &State, r: &ProjectSettlement) -> R<Draft> {
    element(cfg, &r.project)?;
    if project_of(cfg, &r.project).is_none_or(|(top, _)| top != &r.project) {
        return Err(err(ProjectsRejection::Unknown { what: "project (top element)", id: r.project.clone() }));
    }
    let (fy, period) = crate::engine::fiscal(cfg, r.date)?;
    let mut work = st.clone();
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    let mut material_movement = false;
    let mut asset_values = Vec::new();
    let mut skipped = Vec::new();
    for sender in sequence(cfg, &r.project) {
        let default = match &sender {
            Obj::Order(id) => cfg.projects.networks.get(id).map(network_rule),
            _ => None,
        };
        let req = Settle { sender: sender.clone(), date: r.date, full: r.full };
        let sources = match &sender {
            Obj::Wbs(w) => cfg.projects.source_assignments.get(w).filter(|v| !v.is_empty()),
            _ => None,
        };
        let results: Vec<R<Draft>> = match (sources, &sender) {
            (Some(sources), Obj::Wbs(w)) => {
                let m = cfg.controlling.projects.get(w).ok_or_else(|| err(ProjectsRejection::Unknown { what: "project element", id: w.clone() }))?;
                // The credits stay on the source elements only when the profile settles by cost
                // element.
                if !m.settlement_profile.as_ref().and_then(|p| cfg.controlling.settlement_profiles.get(p)).is_some_and(|p| p.by_cost_element) {
                    return Err(err(ProjectsRejection::Invalid("a source assignment needs a settlement profile that settles by cost type")));
                }
                let mut out = Vec::new();
                let mut tmp = work.clone();
                for sr in sources {
                    let res = settle_source(cfg, &tmp, &req, &sr.rules, &|el| sr.elements.contains(el));
                    if let Ok(d) = &res {
                        if let Some(part) = &d.controlling {
                            tmp.controlling.record_pending("(project settlement run)", fy, period, part);
                        }
                    }
                    out.push(res);
                }
                let rest = |el: &str| !sources.iter().any(|sr| sr.elements.contains(el));
                out.push(settle_source(cfg, &tmp, &req, &m.settlement, &rest));
                out
            }
            _ => vec![settle_with(cfg, &work, &req, default.as_deref())],
        };
        for res in results {
            let d = match res {
                Ok(d) => d,
                Err(Rejection::Controlling(ControllingRejection::NothingToSettle(_))) => continue,
                Err(Rejection::Controlling(ControllingRejection::NoSettlementRule(o))) => {
                    skipped.push(o);
                    continue;
                }
                Err(e) => return Err(e),
            };
            if let Some(part) = &d.controlling {
                work.controlling.record_pending("(project settlement run)", fy, period, part);
                rec.entries.extend(part.entries.iter().cloned());
                rec.events.extend(part.events.iter().cloned());
            }
            lines.extend(d.lines);
            stock.extend(d.stock);
            material_movement |= d.material_movement;
            if let Some(a) = d.assets {
                asset_values.extend(a.values);
            }
        }
    }
    if rec.events.is_empty() {
        return Err(err(ProjectsRejection::Invalid("nothing to settle in the project")));
    }
    let mut d = controlling::draft(cfg, r.date, format!("Project settlement {} {fy}/{period}", r.project), rec)?;
    d.lines = lines;
    d.stock = stock;
    d.material_movement = material_movement;
    if !asset_values.is_empty() {
        d.assets = Some(crate::assets::AssetPosting { values: asset_values, run: None, grir: Vec::new() });
    }
    for o in skipped {
        d.messages
            .push(crate::engine::engine_message("PROJ-115", format!("{o:?} has a balance but no settlement rule for {fy}/{period}: not settled")));
    }
    Ok(d)
}
