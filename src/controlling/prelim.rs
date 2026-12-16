//! Preliminary settlement and the receivers network and general cost object (the assets and controlling spec
//! AST-B66 to AST-B68).
//!
//! Preliminary settlement: during the period an order (internal, production or process order)
//! or project element passes the costs collected so far (material, activities, overhead) on to
//! cost-accounting receivers or G/L accounts, by its rules of kind `Preliminary` (or, for
//! production and process orders, `ControllingConfig.preliminary_rules`). As in standard practice,
//! assets and materials are not receivers of a preliminary settlement. The next periodic or
//! full settlement of the sender reverses every preliminary settlement still standing (in its
//! own document: the ledger lines and cost-accounting entries of the preliminary settlement
//! with the opposite sign) and settles the whole balance again by its own rules, so the
//! period ends with the period-end settlement alone. Reversing that settlement brings the
//! preliminary settlements back; a replaced preliminary settlement cannot be reversed on its
//! own.
//!
//! Network receiver: a network with header account assignment is a cost object of its own (an
//! order with the network's id); costs settled to it are collected there. A network whose
//! costs go to its activities' project elements is not a receiver (settle to the element).
//!
//! General cost object: a cost collector outside orders and projects (`ControllingConfig.cost_objects`),
//! posted to and settled like an order.

use super::settle::{distribute, receiver_obj, sender_assign, split, Settle};
use super::*;
use crate::engine::account;

/// Preliminary-settlement rules of an order without rules of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreliminaryRule {
    /// Settlement profile (internal settlement element, settlement account).
    pub profile: String,
    pub rules: Vec<Distribution>,
}

/// The cost object of a network receiver.
pub(crate) fn network_object(cfg: &Config, id: &str) -> R<Obj> {
    let n = cfg.projects.networks.get(id).ok_or_else(|| err(ControllingRejection::Unknown { what: "network", id: id.to_string() }))?;
    if !n.header_assigned || !cfg.controlling.orders.contains_key(id) {
        return Err(err(ControllingRejection::Invalid(
            "only a network with header account assignment receives a settlement; settle to its project element",
        )));
    }
    Ok(Obj::order(id))
}

/// The cost object of a general-cost-object receiver.
pub(crate) fn cost_object(cfg: &Config, id: &str) -> R<Obj> {
    let m =
        cfg.controlling.cost_objects.get(id).ok_or_else(|| err(ControllingRejection::Unknown { what: "general cost object", id: id.to_string() }))?;
    if cfg.controlling.orders.contains_key(id) {
        return Err(err(ControllingRejection::Invalid("a general cost object id is also an order id")));
    }
    if m.statistical {
        return Err(err(ControllingRejection::Invalid("a statistical cost object receives no settlement")));
    }
    Ok(Obj::order(id))
}

fn valid(d: &Distribution, at: (i32, u32)) -> bool {
    d.from.is_none_or(|f| f <= at) && d.to.is_none_or(|t| at <= t)
}

/// Preliminary rules and settlement profile of a sender.
fn rules_of<'a>(cfg: &'a Config, st: &'a State, sender: &Obj) -> R<(Vec<&'a Distribution>, &'a SettlementProfile)> {
    let (id, own) = match sender {
        Obj::Order(o) if st.controlling.production.contains_key(o) => (o.as_str(), None),
        Obj::Order(o) => {
            let m = order_master_any(cfg, st, o)?;
            if m.statistical {
                return Err(err(ControllingRejection::Invalid("a statistical order is not settled")));
            }
            (o.as_str(), Some((&m.settlement, m.settlement_profile.as_ref())))
        }
        Obj::Wbs(w) => {
            let m = wbs_master(cfg, w)?;
            (w.as_str(), Some((&m.settlement, m.settlement_profile.as_ref())))
        }
        _ => return Err(err(ControllingRejection::Invalid("only orders and project elements are settled"))),
    };
    let profile_of = |p: Option<&String>| {
        p.and_then(|p| cfg.controlling.settlement_profiles.get(p)).ok_or_else(|| err(ControllingRejection::NotConfigured("settlement profile")))
    };
    if let Some((rules, profile)) = own {
        let pre: Vec<&Distribution> = rules.iter().filter(|d| d.kind == RuleKind::Preliminary).collect();
        if !pre.is_empty() {
            return Ok((pre, profile_of(profile)?));
        }
    }
    let r = cfg.controlling.preliminary_rules.get(id).ok_or_else(|| err(ControllingRejection::NoSettlementRule(sender.clone())))?;
    Ok((r.rules.iter().collect(), profile_of(Some(&r.profile))?))
}

/// Preliminary settlement of a sender's balance up to the settlement period.
pub(crate) fn settle(cfg: &Config, st: &State, r: &Settle) -> R<Draft> {
    let (fy, period) = fiscal(cfg, r.date)?;
    if let Some(last) = st.controlling.last_settlement(&r.sender) {
        if (fy, period) < last {
            return Err(err(ControllingRejection::SettlementSequence { object: r.sender.clone(), last }));
        }
    }
    let (rules, profile) = rules_of(cfg, st, &r.sender)?;
    let active: Vec<&Distribution> = rules.into_iter().filter(|d| valid(d, (fy, period))).collect();
    if active.is_empty() {
        return Err(err(ControllingRejection::NoSettlementRule(r.sender.clone())));
    }
    if active.iter().any(|d| matches!(d.receiver, Receiver::Asset(_) | Receiver::Material { .. })) {
        return Err(err(ControllingRejection::Invalid("a preliminary settlement does not go to an asset or a material")));
    }
    let by_el = st.controlling.by_element(&r.sender, Some((fy, period)));
    let total = by_el.values().fold(Val::default(), |mut a, v| {
        a.local += v.local;
        a.group += v.group;
        a
    });
    if total.local.is_zero() && total.group.is_zero() {
        return Err(err(ControllingRejection::NothingToSettle(r.sender.clone())));
    }
    let (dl, dg) = (dl(cfg)?, decimals(cfg, &cfg.group_currency)?);
    let parts = distribute(&active, total, false, &r.sender, dl, dg)?;
    let assign = sender_assign(&r.sender);
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    rec.preliminary = true;
    let mut lines: Vec<Line> = Vec::new();
    let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
    for (recv, l, g) in parts {
        if l.is_zero() && g.is_zero() {
            continue;
        }
        sl += l;
        sg += g;
        let by_element = if profile.by_cost_element { split(&by_el, l, g, dl, dg)? } else { Vec::new() };
        if let Receiver::Account(a) = recv {
            account(cfg, a)?;
            if cfg.controlling.cost_elements.contains_key(a) {
                return Err(err(ControllingRejection::ReceiverIsCostElement(a.clone())));
            }
            lines.push(ledger_line(a, l, g, None));
            if by_element.is_empty() {
                lines.push(ledger_line(&profile.external_account, -l, -g, assign.clone()));
            } else {
                for (el, x, y) in by_element {
                    let primary = cfg.controlling.cost_elements.get(&el).is_none_or(|e| !e.category.secondary());
                    let acc = if primary { el } else { profile.external_account.clone() };
                    lines.push(ledger_line(&acc, -x, -y, assign.clone()));
                }
            }
            continue;
        }
        let Some(to) = receiver_obj(cfg, st, recv)? else { continue };
        let shares = if by_element.is_empty() { vec![(profile.internal_element.clone(), l, g)] } else { by_element };
        for (el, a, b) in shares {
            let mut dr = ControllingEntry::new(to.clone(), &el, a, b);
            dr.partner = Some(r.sender.clone());
            let mut cr = ControllingEntry::new(r.sender.clone(), &el, -a, -b);
            cr.partner = Some(to.clone());
            cr.settled = true;
            rec.entries.push(dr);
            rec.entries.push(cr);
        }
        lines.extend(alloc::crossing(cfg, st, r.date, ControllingKind::Settlement, &r.sender, &to, &profile.internal_element, (l, g))?);
    }
    rec.events.push(ControllingEvent::Settled { object: r.sender.clone(), full: false, local: sl, group: sg });
    let mut d = draft(cfg, r.date, format!("Preliminary settlement {:?} {fy}/{period}", r.sender), rec)?;
    d.lines = lines;
    Ok(d)
}

/// Preliminary settlements of a sender still standing, up to a settlement period, in posting
/// order: those posted after its latest periodic or full settlement and not reversed.
pub(crate) fn open<'a>(cfg: &Config, st: &'a State, sender: &Obj, upto: (i32, u32)) -> R<Vec<&'a Document>> {
    let mut out = Vec::new();
    for n in st.order.iter().rev() {
        let Some(d) = st.documents.get(n) else { continue };
        if d.reverses.is_some() || st.reversed.contains(n) {
            continue;
        }
        let Some(rec) = d.controlling.as_deref() else { continue };
        if rec.kind != ControllingKind::Settlement
            || !rec.events.iter().any(|e| matches!(e, ControllingEvent::Settled { object, .. } if object == sender))
        {
            continue;
        }
        if !rec.preliminary {
            break;
        }
        if fiscal(cfg, d.date)? <= upto {
            out.push(d);
        }
    }
    out.reverse();
    Ok(out)
}

/// What the preliminary settlements took from the sender, by element (to be settled again).
pub(crate) fn addback(docs: &[&Document], sender: &Obj) -> BTreeMap<String, Val> {
    let mut out: BTreeMap<String, Val> = BTreeMap::new();
    for rec in docs.iter().filter_map(|d| d.controlling.as_deref()) {
        for e in rec.entries.iter().filter(|e| &e.object == sender && !e.statistical) {
            let v = out.entry(e.element.clone()).or_default();
            v.local -= e.local;
            v.group -= e.group;
            v.quantity -= e.quantity;
        }
    }
    out
}

pub(crate) fn total(extra: &BTreeMap<String, Val>) -> Val {
    extra.values().fold(Val::default(), |mut a, v| {
        a.local += v.local;
        a.group += v.group;
        a
    })
}

/// Put the reversal of the preliminary settlements into the settlement document: their ledger
/// lines and their cost-accounting entries not derived from lines (those are derived again
/// from the mirrored lines) with the opposite sign, and their settled amounts taken back.
pub(crate) fn replace(d: &mut Draft, docs: &[&Document], sender: &Obj) {
    if docs.is_empty() {
        return;
    }
    let mut lines = Vec::new();
    let mut entries = Vec::new();
    let mut events = Vec::new();
    for doc in docs {
        for l in &doc.lines {
            let mut x = l.clone();
            x.no = 0;
            x.doc = -x.doc;
            x.local = -x.local;
            x.group = -x.group;
            x.split = x.split.iter().map(|p| p.negated()).collect();
            lines.push(x);
        }
        let Some(rec) = doc.controlling.as_deref() else { continue };
        for e in rec.entries.iter().filter(|e| e.line.is_none()) {
            let mut x = e.clone();
            x.local = -x.local;
            x.group = -x.group;
            x.quantity = -x.quantity;
            entries.push(x);
        }
        for e in &rec.events {
            if let ControllingEvent::Settled { object, local, group, .. } = e {
                if object == sender {
                    events.push(ControllingEvent::Settled { object: object.clone(), full: false, local: -*local, group: -*group });
                }
            }
        }
    }
    lines.append(&mut d.lines);
    d.lines = lines;
    let rec = d.controlling.get_or_insert_with(|| ControllingRecord::new(ControllingKind::Settlement));
    entries.append(&mut rec.entries);
    rec.entries = entries;
    events.append(&mut rec.events);
    rec.events = events;
}
