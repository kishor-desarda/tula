//! Time sheets and transfer prices on projects (PROJ-067, PROJ-073).
//!
//! A time-sheet entry records the hours of a person on a project element or on a project activity:
//! the hours are allocated at the activity price of the person's cost centre (Dr element / Cr
//! cost centre, as an activity confirmation); on a project activity the entry is the activity's
//! confirmation. A transfer-price allocation charges a service of one project to another at an
//! agreed price per unit with its own secondary element (Dr receiver, Cr sender).

use super::*;
use crate::controlling::alloc::ActivityAllocation;
use crate::controlling::{ControllingEntry, ControllingRecord};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSheet {
    pub date: Date,
    pub person: String,
    pub cost_center: String,
    pub activity_type: String,
    pub hours: Decimal,
    /// project element worked on (ignored when a project activity is given).
    #[serde(default)]
    pub element: Option<String>,
    /// Network and activity worked on.
    #[serde(default)]
    pub network: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeSheetDelta {
    pub person: String,
    pub element: String,
    pub hours: Decimal,
    pub cost: Decimal,
}

pub(crate) fn time_sheet(cfg: &Config, st: &State, t: &TimeSheet) -> R<Draft> {
    if t.person.trim().is_empty() {
        return Err(err(ProjectsRejection::Invalid("a time sheet names the person")));
    }
    if let Some((n, a)) = &t.network {
        let net = cfg.projects.networks.get(n).ok_or_else(|| err(ProjectsRejection::Unknown { what: "network", id: n.clone() }))?;
        let act = net.activities.get(a).ok_or_else(|| err(ProjectsRejection::Unknown { what: "activity", id: a.clone() }))?;
        let w = network::activity_element(net, act);
        let mut d = network::confirm(
            cfg,
            st,
            &ActivityConfirmation { date: t.date, network: n.clone(), activity: a.clone(), hours: t.hours, final_confirmation: false },
        )?;
        let cost = d.projects.as_ref().and_then(|r| r.confirmations.first()).map_or(Decimal::ZERO, |c| c.cost);
        if let Some(rec) = d.projects.as_mut() {
            rec.time_sheets.push(TimeSheetDelta { person: t.person.clone(), element: w, hours: t.hours, cost });
        }
        d.text = format!("Time sheet {} {n} {a} {} h", t.person, t.hours);
        return Ok(d);
    }
    let w = t.element.clone().ok_or(err(ProjectsRejection::Invalid("a time sheet names an element or a project activity")))?;
    element(cfg, &w)?;
    allowed(cfg, st, &w, Business::Confirmation)?;
    let receiver = Obj::Wbs(w.clone());
    let mut d = crate::controlling::alloc::activity_allocation(
        cfg,
        st,
        &ActivityAllocation {
            date: t.date,
            cost_center: t.cost_center.clone(),
            activity: t.activity_type.clone(),
            receiver: receiver.clone(),
            quantity: t.hours,
        },
    )?;
    let cost: Decimal = d.controlling.as_ref().map_or(Decimal::ZERO, |r| r.entries.iter().filter(|e| e.object == receiver).map(|e| e.local).sum());
    let mut rec = ProjectsRecord::new(ProjectsKind::TimeSheet);
    rec.time_sheets.push(TimeSheetDelta { person: t.person.clone(), element: w.clone(), hours: t.hours, cost });
    d.projects = Some(rec);
    d.text = format!("Time sheet {} {w} {} h", t.person, t.hours);
    Ok(d)
}

/// Hours and cost per person on the elements of a project, from the time sheets (reversals
/// taken out).
pub fn hours_by_person(cfg: &Config, st: &State, top: &str) -> BTreeMap<String, (Decimal, Decimal)> {
    let sub = controlling::subtree(cfg, top);
    let mut out: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let (rec, s) = match &d.reverses {
            Some(o) => (st.documents.get(o).and_then(|x| x.projects.as_deref()), -Decimal::ONE),
            None => (d.projects.as_deref(), Decimal::ONE),
        };
        let Some(rec) = rec else { continue };
        for t in rec.time_sheets.iter().filter(|t| sub.contains(&t.element)) {
            let e = out.entry(t.person.clone()).or_default();
            e.0 += t.hours * s;
            e.1 += t.cost * s;
        }
    }
    out.retain(|_, v| !v.0.is_zero() || !v.1.is_zero());
    out
}

/// Internal service of one element charged to another at an agreed price (PROJ-073).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPrice {
    pub date: Date,
    pub sender: String,
    pub receiver: String,
    pub quantity: Decimal,
    /// Agreed price per unit (company currency).
    pub price: Decimal,
    /// Secondary element of the charge (activity-allocation category).
    pub element: String,
}

pub(crate) fn transfer_price(cfg: &Config, st: &State, t: &TransferPrice) -> R<Draft> {
    element(cfg, &t.sender)?;
    element(cfg, &t.receiver)?;
    if t.sender == t.receiver {
        return Err(err(ProjectsRejection::Invalid("sender and receiver are the same element")));
    }
    if t.quantity <= Decimal::ZERO || t.price <= Decimal::ZERO {
        return Err(Rejection::NotPositive("transfer quantity and price"));
    }
    let el =
        cfg.controlling.cost_elements.get(&t.element).ok_or_else(|| err(ProjectsRejection::Unknown { what: "cost type", id: t.element.clone() }))?;
    if el.category != controlling::ElementCategory::ActivityAllocation {
        return Err(err(ProjectsRejection::Invalid("a transfer price is charged with an activity-allocation element")));
    }
    let l = crate::engine::round_to(t.quantity * t.price, controlling::dl(cfg)?);
    let dt = controlling::doc_type(cfg)?;
    let g = controlling::group_of(cfg, &dt, l, t.date)?;
    let (from, to) = (Obj::Wbs(t.sender.clone()), Obj::Wbs(t.receiver.clone()));
    let mut rec = ControllingRecord::new(ControllingKind::ActivityAllocation);
    let mut dr = ControllingEntry::new(to.clone(), &t.element, l, g);
    dr.quantity = t.quantity;
    dr.partner = Some(from.clone());
    let mut cr = ControllingEntry::new(from.clone(), &t.element, -l, -g);
    cr.quantity = -t.quantity;
    cr.partner = Some(to.clone());
    rec.entries.push(dr);
    rec.entries.push(cr);
    let lines = crate::controlling::alloc::crossing(cfg, st, t.date, ControllingKind::ActivityAllocation, &from, &to, &t.element, (l, g))?;
    let mut d = controlling::draft(cfg, t.date, format!("Transfer price {} to {} {} x {}", t.sender, t.receiver, t.quantity, t.price), rec)?;
    d.lines = lines;
    Ok(d)
}
