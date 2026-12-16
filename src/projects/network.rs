//! Networks, activities, confirmations and milestones (PROJ-056…PROJ-068).
//!
//! A network belongs to a project element; each activity may be assigned to its own element
//! (activity-level account assignment), otherwise its costs go to the network's element. An
//! internal activity is confirmed in hours: the confirmation is an activity allocation from the
//! work centre's cost centre to the element at the activity price (controlling), and the hours
//! and cost per activity are kept here. A milestone with a billing event releases the billing
//! date of the sales item on its billing element (the sales event).

use super::*;
use crate::controlling::alloc::ActivityAllocation;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityKind {
    /// Internal work: hours of an activity type of a cost centre (work centre).
    Internal { cost_center: String, activity_type: String, planned_hours: Decimal },
    /// General costs activity: planned cost; actuals are posted directly.
    General { planned_cost: Decimal },
    /// External processing or service: planned quantity x the agreed (purchase) price (PROJ-038);
    /// actuals come with the purchase order's receipt and invoice.
    External { quantity: Decimal, price: Decimal },
}

/// Material component of an activity (PROJ-038, PROJ-063): planned quantity x price (the given
/// price, else the material's standard price, else the plant's moving average price).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Component {
    pub activity: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    #[serde(default)]
    pub price: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub description: String,
    pub kind: ActivityKind,
    /// Activity-level account assignment (default the network's element).
    #[serde(default)]
    pub element: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkMilestone {
    pub description: String,
    /// Element of the milestone (default the network's element); its billing element (itself or
    /// the nearest billing element above) carries the sales item.
    #[serde(default)]
    pub element: Option<String>,
    /// Sales event the milestone releases (billing-plan date blocked until the event).
    #[serde(default)]
    pub billing_event: Option<String>,
    #[serde(default)]
    pub percent: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Network {
    pub description: String,
    pub element: String,
    pub activities: BTreeMap<String, Activity>,
    #[serde(default)]
    pub milestones: BTreeMap<String, NetworkMilestone>,
    /// Header-assigned network (PROJ-056): the network is a cost object of its own, an order in
    /// controlling with the network's id; confirmations and direct postings go to it, it is
    /// released with its project element and settled to it (by default) in the project's
    /// settlement run. Otherwise (default) costs go to the activities' project elements.
    #[serde(default)]
    pub header_assigned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityConfirmation {
    pub date: Date,
    pub network: String,
    pub activity: String,
    pub hours: Decimal,
    #[serde(default)]
    pub final_confirmation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MilestoneReached {
    pub date: Date,
    pub network: String,
    pub milestone: String,
}

/// Status change of a network (PROJ-030, PROJ-064).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NetworkAction {
    /// No more confirmations; open requisitions of the network are cancelled.
    TechnicallyComplete,
    RevokeTechnicallyComplete,
    /// Activities closed: needs technical completion first.
    Close,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkStatusChange {
    pub network: String,
    pub action: NetworkAction,
    pub date: Date,
}

/// Status of a network (PROJ-030): released with its project element; partially / finally confirmed
/// from the confirmations of its internal activities; technically complete and closed by
/// status changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetworkStatus {
    Created,
    Released,
    PartiallyConfirmed,
    FinallyConfirmed,
    TechnicallyComplete,
    Closed,
}

pub fn network_status(cfg: &Config, st: &State, id: &str) -> Option<NetworkStatus> {
    let n = cfg.projects.networks.get(id)?;
    match st.projects.network_status.get(id) {
        Some(NetworkAction::Close) => return Some(NetworkStatus::Closed),
        Some(NetworkAction::TechnicallyComplete) => return Some(NetworkStatus::TechnicallyComplete),
        _ => {}
    }
    if st.controlling.status_of(&Obj::Wbs(n.element.clone())).status == Status::Created {
        return Some(NetworkStatus::Created);
    }
    let internal: Vec<&String> = n.activities.iter().filter(|(_, a)| matches!(a.kind, ActivityKind::Internal { .. })).map(|(k, _)| k).collect();
    let conf: Vec<&state::ActivityState> = internal.iter().filter_map(|a| st.projects.activities.get(&(id.to_string(), (*a).clone()))).collect();
    if !internal.is_empty() && conf.len() == internal.len() && conf.iter().all(|c| c.final_confirmation) {
        return Some(NetworkStatus::FinallyConfirmed);
    }
    if conf.iter().any(|c| !c.hours.is_zero()) {
        return Some(NetworkStatus::PartiallyConfirmed);
    }
    Some(NetworkStatus::Released)
}

pub(crate) fn change_status(cfg: &Config, st: &State, c: &NetworkStatusChange) -> R<Draft> {
    let n = network(cfg, &c.network)?;
    let cur = network_status(cfg, st, &c.network).unwrap_or(NetworkStatus::Created);
    let bad = |status: &'static str| {
        err(ProjectsRejection::SystemStatusForbids { element: c.network.clone(), status, transaction: Business::TechnicallyComplete })
    };
    let mut rec = ProjectsRecord::new(ProjectsKind::NetworkStatus);
    match c.action {
        NetworkAction::TechnicallyComplete => {
            match cur {
                NetworkStatus::Created => return Err(bad("created")),
                NetworkStatus::TechnicallyComplete | NetworkStatus::Closed => return Err(bad("technically complete")),
                _ => {}
            }
            allowed(cfg, st, &n.element, Business::TechnicallyComplete)?;
            // Open requisitions of the network are no longer needed (PROJ-064).
            for (no, q) in st.projects.requisitions.iter().filter(|(_, q)| q.network.as_deref() == Some(c.network.as_str()) && !q.open.is_zero()) {
                rec.requisitions.push(RequisitionDelta {
                    number: no.clone(),
                    element: q.element.clone(),
                    date: q.date,
                    open: -q.open,
                    network: q.network.clone(),
                });
            }
            // Open component reservations too (PROJ-063).
            rec.reservations.extend(actproc::open_reservations(st, &c.network));
        }
        NetworkAction::RevokeTechnicallyComplete => {
            if cur != NetworkStatus::TechnicallyComplete {
                return Err(err(ProjectsRejection::Invalid("the network is not technically complete")));
            }
        }
        NetworkAction::Close => {
            if cur != NetworkStatus::TechnicallyComplete {
                return Err(err(ProjectsRejection::Invalid("a network is closed after technical completion")));
            }
        }
    }
    rec.networks.push((c.network.clone(), c.action));
    let mut d = draft(cfg, c.date, format!("Network {} {:?}", c.network, c.action), rec)?;
    d.event = true;
    Ok(d)
}

fn network<'a>(cfg: &'a Config, id: &str) -> R<&'a Network> {
    cfg.projects.networks.get(id).ok_or_else(|| err(ProjectsRejection::Unknown { what: "network", id: id.to_string() }))
}

/// Cost object an activity's costs go to: the network (header assignment) or the
/// activity's project element.
pub fn cost_object(n: &Network, id: &str, a: &Activity) -> Obj {
    if n.header_assigned {
        Obj::Order(id.to_string())
    } else {
        Obj::Wbs(activity_element(n, a))
    }
}

/// Header-assigned networks to release with the project elements a status document releases
/// (PROJ-056: a network is released with its element).
pub(crate) fn release_with(cfg: &Config, st: &State, rec: &mut ControllingRecord) {
    let releasing: BTreeSet<String> = rec
        .events
        .iter()
        .filter_map(|e| match e {
            controlling::ControllingEvent::Status { object: Obj::Wbs(w), action: StatusAction::Release } => Some(w.clone()),
            _ => None,
        })
        .collect();
    for (id, n) in &cfg.projects.networks {
        let o = Obj::Order(id.clone());
        if n.header_assigned
            && releasing.contains(&n.element)
            && cfg.controlling.orders.contains_key(id)
            && st.controlling.status_of(&o).status == Status::Created
        {
            rec.events.push(controlling::ControllingEvent::Status { object: o, action: StatusAction::Release });
        }
    }
}

/// Plan and actual cost of a network (PROJ-038, PROJ-061): plan from its activities (hours x
/// activity price of the work centre, planned general costs); actual on the network
/// (header-assigned) or on its activities' confirmations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct NetworkCosts {
    pub plan: Decimal,
    pub actual: Decimal,
    pub settled: Decimal,
}

pub fn network_costs(cfg: &Config, st: &State, id: &str, fiscal_year: i32) -> R<NetworkCosts> {
    let n = network(cfg, id)?;
    let mut out = NetworkCosts::default();
    for (aid, a) in &n.activities {
        match &a.kind {
            ActivityKind::Internal { cost_center, activity_type, planned_hours } => {
                out.plan += *planned_hours * controlling::activity_price(cfg, cost_center, activity_type, fiscal_year)?;
                if !n.header_assigned {
                    out.actual += st.projects.activities.get(&(id.to_string(), aid.clone())).map(|x| x.cost).unwrap_or_default();
                }
            }
            ActivityKind::General { planned_cost } => out.plan += *planned_cost,
            ActivityKind::External { .. } => {}
        }
    }
    // External activities and components are planned on their activities (PROJ-038).
    let by_activity = plan_by_activity(cfg, st, id, fiscal_year)?;
    for (aid, a) in &n.activities {
        if matches!(a.kind, ActivityKind::External { .. }) {
            out.plan += by_activity.get(aid).copied().unwrap_or_default();
        }
    }
    out.plan += component_plan(cfg, st, id)?.values().copied().sum::<Decimal>();
    if n.header_assigned {
        let o = Obj::Order(id.to_string());
        for (_, e) in report::entries(st, None) {
            if e.object != o || e.statistical {
                continue;
            }
            if e.settled {
                out.settled -= e.local;
            } else {
                out.actual += e.local;
            }
        }
    }
    Ok(out)
}

/// Planned costs of a network by activity (PROJ-038): internal work (hours x activity price of
/// the year), general costs, external processing (quantity x price) and the activity's material
/// components; rounded to company-currency decimals.
pub fn plan_by_activity(cfg: &Config, st: &State, id: &str, fiscal_year: i32) -> R<BTreeMap<String, Decimal>> {
    let n = network(cfg, id)?;
    let dp = controlling::dl(cfg)?;
    let comps = component_plan(cfg, st, id)?;
    let mut out = BTreeMap::new();
    for (aid, a) in &n.activities {
        let own = match &a.kind {
            ActivityKind::Internal { cost_center, activity_type, planned_hours } => {
                crate::engine::mul(*planned_hours, controlling::activity_price(cfg, cost_center, activity_type, fiscal_year)?)?
            }
            ActivityKind::General { planned_cost } => *planned_cost,
            ActivityKind::External { quantity, price } => crate::engine::mul(*quantity, *price)?,
        };
        let v = crate::engine::round_to(own, dp) + comps.get(aid).copied().unwrap_or_default();
        out.insert(aid.clone(), v);
    }
    Ok(out)
}

/// Planned cost of the material components per activity of a network.
pub fn component_plan(cfg: &Config, st: &State, id: &str) -> R<BTreeMap<String, Decimal>> {
    let dp = controlling::dl(cfg)?;
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for c in cfg.projects.components.get(id).map(Vec::as_slice).unwrap_or_default() {
        let price = match c.price {
            Some(p) => p,
            None => {
                let m = crate::engine::material(cfg, &c.material)?;
                match m.standard_price {
                    Some(p) => p,
                    None => {
                        let s = st.stock_of(&c.material, &c.plant);
                        if s.quantity > Decimal::ZERO {
                            crate::engine::div(s.local, s.quantity)?
                        } else {
                            return Err(Rejection::NoStandardPrice(c.material.clone()));
                        }
                    }
                }
            }
        };
        *out.entry(c.activity.clone()).or_default() += crate::engine::round_to(crate::engine::mul(c.quantity, price)?, dp);
    }
    Ok(out)
}

/// Element an activity's costs go to.
pub fn activity_element(n: &Network, a: &Activity) -> String {
    a.element.clone().unwrap_or_else(|| n.element.clone())
}

pub(crate) fn confirm(cfg: &Config, st: &State, c: &ActivityConfirmation) -> R<Draft> {
    let n = network(cfg, &c.network)?;
    let a = n.activities.get(&c.activity).ok_or_else(|| err(ProjectsRejection::Unknown { what: "activity", id: c.activity.clone() }))?;
    let ActivityKind::Internal { cost_center, activity_type, .. } = &a.kind else {
        return Err(err(ProjectsRejection::Invalid("only internal activities are confirmed in hours")));
    };
    let w = activity_element(n, a);
    element(cfg, &w)?;
    allowed(cfg, st, &w, Business::Confirmation)?;
    match network_status(cfg, st, &c.network) {
        Some(NetworkStatus::TechnicallyComplete) => {
            return Err(err(ProjectsRejection::SystemStatusForbids {
                element: c.network.clone(),
                status: "technically complete",
                transaction: Business::Confirmation,
            }))
        }
        Some(NetworkStatus::Closed) => {
            return Err(err(ProjectsRejection::SystemStatusForbids {
                element: c.network.clone(),
                status: "closed",
                transaction: Business::Confirmation,
            }))
        }
        _ => {}
    }
    if st.projects.activities.get(&(c.network.clone(), c.activity.clone())).is_some_and(|x| x.final_confirmation) {
        return Err(err(ProjectsRejection::FinallyConfirmed { network: c.network.clone(), activity: c.activity.clone() }));
    }
    let receiver = cost_object(n, &c.network, a);
    let mut d = crate::controlling::alloc::activity_allocation(
        cfg,
        st,
        &ActivityAllocation {
            date: c.date,
            cost_center: cost_center.clone(),
            activity: activity_type.clone(),
            receiver: receiver.clone(),
            quantity: c.hours,
        },
    )?;
    let cost: Decimal = d.controlling.as_ref().map_or(Decimal::ZERO, |r| r.entries.iter().filter(|e| e.object == receiver).map(|e| e.local).sum());
    let mut rec = ProjectsRecord::new(ProjectsKind::Confirmation);
    rec.confirmations.push(ConfirmationDelta {
        network: c.network.clone(),
        activity: c.activity.clone(),
        hours: c.hours,
        cost,
        final_confirmation: i32::from(c.final_confirmation),
    });
    d.projects = Some(rec);
    d.text = format!("Confirmation {} {} {} h", c.network, c.activity, c.hours);
    Ok(d)
}

/// Sales order items assigned to an element or to its nearest billing element above.
fn sales_items_for(cfg: &Config, st: &State, w: &str) -> Vec<(String, u32)> {
    let mut chain = vec![w.to_string()];
    chain.extend(controlling::ancestors(cfg, w));
    for e in chain {
        let mut found = Vec::new();
        for n in &st.order {
            let Some(doc) = st.documents.get(n) else { continue };
            if let Some(crate::sales::SalesRecord::Order(o)) = doc.sales.as_deref() {
                if st.sales.orders.contains_key(n) {
                    for i in o.order.items.iter().filter(|i| i.wbs.as_deref() == Some(e.as_str())) {
                        found.push((n.clone(), i.item));
                    }
                }
            }
        }
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

pub(crate) fn milestone(cfg: &Config, st: &State, m: &MilestoneReached) -> R<Draft> {
    let n = network(cfg, &m.network)?;
    let ms = n.milestones.get(&m.milestone).ok_or_else(|| err(ProjectsRejection::Unknown { what: "milestone", id: m.milestone.clone() }))?;
    let key = (m.network.clone(), m.milestone.clone());
    if st.projects.milestones.contains(&key) {
        return Err(err(ProjectsRejection::MilestoneAlreadyReached { network: m.network.clone(), milestone: m.milestone.clone() }));
    }
    let w = ms.element.clone().unwrap_or_else(|| n.element.clone());
    element(cfg, &w)?;
    allowed(cfg, st, &w, Business::Confirmation)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Milestone);
    rec.milestones.push(key);
    let mut d = match &ms.billing_event {
        Some(ev) => {
            let items = sales_items_for(cfg, st, &w);
            let [(order, item)] = items.as_slice() else {
                return Err(err(ProjectsRejection::NoSalesItem(w)));
            };
            crate::sales::revrec::event(
                cfg,
                st,
                &crate::sales::SalesEvent { order: order.clone(), item: *item, event: ev.clone(), date: m.date, percent: ms.percent },
            )?
        }
        None => {
            let mut d = draft(cfg, m.date, String::new(), ProjectsRecord::default())?;
            d.event = true;
            d
        }
    };
    d.projects = Some(rec);
    d.text = format!("Milestone {} {} reached", m.network, m.milestone);
    Ok(d)
}
