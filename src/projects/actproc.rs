//! Procurement and material components of project activities (PROJ-059, PROJ-060, PROJ-063).
//!
//! * A purchase requisition is created from a project activity: an external processing or
//!   service activity requests its planned quantity (or a part of it) at the agreed price; a
//!   non-stock component of an activity requests its quantity at the component price. The
//!   requisition is a commitment of the activity's project element (as every requisition, PROJ-080)
//!   and remembers its activity.
//! * The purchase order created from such a requisition (`convert`, PROJ-081) remembers the
//!   activity for each order line on the activity's element. Receipt and invoice post as for
//!   any account-assigned order line (PROJ-082): the cost reaches the activity's element, the
//!   commitment goes down.
//! * A service is received by a service entry sheet (PROJ-060): the sheet is entered (no value)
//!   and accepted; acceptance posts the receipt of the sheet's quantity on the order line
//!   (Dr cost on the element, Cr GR/IR). Reversing the acceptance document takes it back; the
//!   sheet is then entered again and can be accepted anew.
//! * A stock component of an activity is reserved (PROJ-063): the reservation is a commitment
//!   of the element at the component price (PROJ-083) with its quantity; the issue against the
//!   reservation charges the element (Dr consumption on the element, Cr stock) and lowers the
//!   reservation in proportion to the quantity issued (to zero at the last or final issue).
//!   Technical completion of the network cancels its open component reservations (PROJ-064).
//!
//! Activity values (`activity_values`): plan from the network costing, commitment of the
//! activity's requisitions, order lines and reservations, actual of the ledger lines of those
//! order lines and issues on the activity's element.
//!
//! Costs of an activity go to the activity's project element (activity-level account assignment,
//! the default) or, for a header-assigned network, to the network (the order line names the
//! network; its commitment counts on the network's element; build decision 92).

use super::*;
use crate::logistics::{line_key, LogisticsRequest};
use crate::po_receipt::{OrderReceipt, ReceiptAction, ReceiptLine};

/// What a requisition, order line, reservation or service sheet belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LinkKind {
    Requisition,
    /// Purchase-order line (`<order>/<item>`).
    OrderLine,
    /// Component reservation.
    Reservation,
}

/// Link of a requisition, order line or reservation to a project activity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityLink {
    pub kind: LinkKind,
    pub key: String,
    pub network: String,
    pub activity: String,
}

/// Purchase requisition created from a project activity (PROJ-059, PROJ-060, PROJ-063).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityRequisition {
    pub number: String,
    pub date: Date,
    pub network: String,
    pub activity: String,
    /// Non-stock component of the activity; none: the external activity itself.
    #[serde(default)]
    pub material: Option<String>,
    /// Quantity requested; none: the planned quantity of the activity or component.
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// Service entry sheet for a service order line (PROJ-060).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceEntry {
    pub number: String,
    pub date: Date,
    pub po: String,
    pub item: u32,
    /// Service performed, in the order unit.
    pub quantity: Decimal,
    /// Accept the sheet (posts the receipt); false: enter it only.
    #[serde(default)]
    pub accepted: bool,
}

/// Reservation of a stock component for a project activity (PROJ-063).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentReservation {
    pub number: String,
    pub date: Date,
    pub network: String,
    pub activity: String,
    pub material: String,
    /// Quantity reserved; none: the component's planned quantity.
    #[serde(default)]
    pub quantity: Option<Decimal>,
}

/// Goods issue against a component reservation (PROJ-063).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentIssue {
    pub reservation: String,
    pub date: Date,
    pub quantity: Decimal,
    /// Issue movement type (offsetting account), e.g. issue to a project.
    pub movement_type: String,
    /// Last issue: the rest of the reservation is no longer needed.
    #[serde(default)]
    pub final_issue: bool,
}

/// Change of a service entry sheet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SheetDelta {
    pub number: String,
    pub po: String,
    pub item: u32,
    pub quantity: Decimal,
    /// +1: the sheet is entered by this document.
    #[serde(default)]
    pub entered: i32,
    /// +1: the sheet is accepted by this document.
    #[serde(default)]
    pub accepted: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SheetState {
    pub po: String,
    pub item: u32,
    pub quantity: Decimal,
    pub accepted: bool,
}

/// Change of a component reservation: quantity reserved, issued and reserved value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentDelta {
    pub number: String,
    pub network: String,
    pub activity: String,
    pub element: String,
    pub material: String,
    pub plant: String,
    #[serde(default)]
    pub quantity: Decimal,
    #[serde(default)]
    pub issued: Decimal,
    #[serde(default)]
    pub value: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComponentState {
    pub network: String,
    pub activity: String,
    pub element: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub issued: Decimal,
    pub value: Decimal,
}

/// Plan, commitment and actual cost of one activity (company currency).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityValues {
    pub plan: Decimal,
    pub commitment: Decimal,
    pub actual: Decimal,
}

fn invalid(reason: &'static str) -> Rejection {
    err(ProjectsRejection::Invalid(reason))
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// The network, the activity and the element its costs go to; refused for a header-assigned
/// network, a technically complete or closed network and an element that takes no
/// commitment.
fn activity_of<'a>(cfg: &'a Config, st: &State, network: &str, activity: &str) -> R<(&'a network::Network, &'a network::Activity, String)> {
    let n = cfg.projects.networks.get(network).ok_or_else(|| err(ProjectsRejection::Unknown { what: "network", id: network.to_string() }))?;
    let a = n.activities.get(activity).ok_or_else(|| err(ProjectsRejection::Unknown { what: "activity", id: activity.to_string() }))?;
    if let Some(s @ (network::NetworkStatus::TechnicallyComplete | network::NetworkStatus::Closed)) = network::network_status(cfg, st, network) {
        return Err(err(ProjectsRejection::SystemStatusForbids {
            element: network.to_string(),
            status: if s == network::NetworkStatus::Closed { "closed" } else { "technically complete" },
            transaction: Business::Commitment,
        }));
    }
    let w = if n.header_assigned { n.element.clone() } else { network::activity_element(n, a) };
    element(cfg, &w)?;
    allowed(cfg, st, &w, Business::Commitment)?;
    Ok((n, a, w))
}

/// Component of an activity for a material.
fn component<'a>(cfg: &'a Config, network: &str, activity: &str, material: &str) -> R<&'a network::Component> {
    cfg.projects
        .components
        .get(network)
        .and_then(|v| v.iter().find(|c| c.activity == activity && c.material == material))
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "component", id: format!("{network} {activity} {material}") }))
}

/// Price of a component: its own price, else the material's standard price, else the plant's
/// moving average price (as in network costing, PROJ-038).
fn component_price(cfg: &Config, st: &State, c: &network::Component) -> R<Decimal> {
    if let Some(p) = c.price {
        return Ok(p);
    }
    if let Some(p) = crate::engine::material(cfg, &c.material)?.standard_price {
        return Ok(p);
    }
    let s = st.stock_of(&c.material, &c.plant);
    if s.quantity > Decimal::ZERO {
        return crate::engine::div(s.local, s.quantity);
    }
    Err(Rejection::NoStandardPrice(c.material.clone()))
}

fn positive(q: Decimal, what: &'static str) -> R<Decimal> {
    if q <= Decimal::ZERO {
        return Err(Rejection::NotPositive(what));
    }
    if q > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    Ok(q)
}

fn value_of(cfg: &Config, q: Decimal, price: Decimal) -> R<Decimal> {
    let v = crate::engine::round_to(crate::engine::mul(q, price)?, controlling::dl(cfg)?);
    if v <= Decimal::ZERO {
        return Err(Rejection::NotPositive("requisition value"));
    }
    Ok(v)
}

pub(crate) fn requisition(cfg: &Config, st: &State, r: &ActivityRequisition) -> R<Draft> {
    let (_, a, w) = activity_of(cfg, st, &r.network, &r.activity)?;
    if st.projects.requisitions.contains_key(&r.number) {
        return Err(err(ProjectsRejection::Requisition("a requisition number is used once")));
    }
    let value = match &r.material {
        None => {
            let network::ActivityKind::External { quantity, price } = &a.kind else {
                return Err(invalid("only an external activity or a component of an activity is procured"));
            };
            value_of(cfg, positive(r.quantity.unwrap_or(*quantity), "quantity")?, *price)?
        }
        Some(m) => {
            let c = component(cfg, &r.network, &r.activity, m)?;
            value_of(cfg, positive(r.quantity.unwrap_or(c.quantity), "quantity")?, component_price(cfg, st, c)?)?
        }
    };
    let mut rec = ProjectsRecord::new(ProjectsKind::ActivityProcurement);
    rec.requisitions.push(RequisitionDelta {
        number: r.number.clone(),
        element: w.clone(),
        date: r.date,
        open: value,
        network: Some(r.network.clone()),
    });
    rec.activity_links.push(ActivityLink {
        kind: LinkKind::Requisition,
        key: r.number.clone(),
        network: r.network.clone(),
        activity: r.activity.clone(),
    });
    let mut d = draft(cfg, r.date, format!("Requisition {} from activity {} {}", r.number, r.network, r.activity), rec)?;
    d.event = true;
    Ok(d)
}

/// Links of the order lines on the requisition's element when the requisition belongs to an
/// activity (called by the conversion into a purchase order, PROJ-081).
pub(crate) fn order_links(cfg: &Config, st: &State, requisition: &str, order: &crate::logistics::PurchaseOrder, element: &str) -> Vec<ActivityLink> {
    let Some((network, activity)) = st.projects.activity_links.get(&(LinkKind::Requisition, requisition.to_string())) else { return Vec::new() };
    order
        .lines
        .iter()
        .filter(|l| commit::wbs_of(cfg, l).as_deref() == Some(element))
        .map(|l| ActivityLink { kind: LinkKind::OrderLine, key: line_key(&order.po, l.item), network: network.clone(), activity: activity.clone() })
        .collect()
}

pub(crate) fn service_entry(cfg: &Config, st: &State, r: &ServiceEntry) -> R<Draft> {
    positive(r.quantity, "quantity")?;
    let key = line_key(&r.po, r.item);
    let (_, l) = st.logistics.order_line(&key).ok_or_else(|| Rejection::UnknownOrderLine(key.clone()))?;
    if l.material.is_some() {
        return Err(invalid("a service entry sheet is for a service line (no material)"));
    }
    let w = commit::wbs_of(cfg, l);
    let w = w.ok_or(invalid("a service entry sheet of a project needs an order line on a project element"))?;
    if !l.goods_receipt || l.gr_non_valuated {
        return Err(invalid("a service entry sheet is accepted as a valuated receipt of its order line"));
    }
    let old = st.projects.sheets.get(&r.number);
    if let Some(o) = old {
        if o.po != r.po || o.item != r.item || o.quantity != r.quantity {
            return Err(invalid("a service entry sheet keeps its order line and quantity"));
        }
        if o.accepted {
            return Err(invalid("the service entry sheet is accepted already"));
        }
        if !r.accepted {
            return Err(invalid("the service entry sheet is entered already"));
        }
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::ServiceEntry);
    rec.service_sheets.push(SheetDelta {
        number: r.number.clone(),
        po: r.po.clone(),
        item: r.item,
        quantity: r.quantity,
        entered: i32::from(old.is_none()),
        accepted: i32::from(r.accepted),
    });
    let text = format!("Service entry sheet {} for {} {}", r.number, key, if r.accepted { "accepted" } else { "entered" });
    if !r.accepted {
        element(cfg, &w)?;
        let mut d = draft(cfg, r.date, text, rec)?;
        d.event = true;
        return Ok(d);
    }
    let receipt = OrderReceipt {
        date: r.date,
        delivery_note: Some(r.number.clone()),
        bill_of_lading: None,
        text: None,
        lines: vec![ReceiptLine {
            po: r.po.clone(),
            item: r.item,
            quantity: r.quantity,
            unit: None,
            action: ReceiptAction::Receipt,
            stock_type: None,
            storage_location: None,
            delivery_completed: false,
            receipt: None,
            reason: None,
        }],
    };
    let mut d = crate::logistics::build(cfg, st, &LogisticsRequest::Receipt(Box::new(receipt)))?;
    d.projects = Some(rec);
    d.text = text;
    Ok(d)
}

pub(crate) fn reserve(cfg: &Config, st: &State, r: &ComponentReservation) -> R<Draft> {
    let (_, _, w) = activity_of(cfg, st, &r.network, &r.activity)?;
    if st.projects.reservations.contains_key(&r.number) || st.projects.components.contains_key(&r.number) {
        return Err(invalid("a reservation number is used once"));
    }
    let c = component(cfg, &r.network, &r.activity, &r.material)?;
    let q = positive(r.quantity.unwrap_or(c.quantity), "quantity")?;
    let value = value_of(cfg, q, component_price(cfg, st, c)?)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Component);
    rec.reservations.push(funds::ReservationDelta {
        number: r.number.clone(),
        kind: ReservationKind::Component,
        element: w.clone(),
        date: r.date,
        open: value,
    });
    rec.components.push(ComponentDelta {
        number: r.number.clone(),
        network: r.network.clone(),
        activity: r.activity.clone(),
        element: w,
        material: r.material.clone(),
        plant: c.plant.clone(),
        quantity: q,
        issued: Decimal::ZERO,
        value,
    });
    rec.activity_links.push(ActivityLink {
        kind: LinkKind::Reservation,
        key: r.number.clone(),
        network: r.network.clone(),
        activity: r.activity.clone(),
    });
    let mut d = draft(cfg, r.date, format!("Reservation {} for activity {} {} {}", r.number, r.network, r.activity, r.material), rec)?;
    d.event = true;
    Ok(d)
}

pub(crate) fn issue(cfg: &Config, st: &State, r: &ComponentIssue) -> R<Draft> {
    let q = positive(r.quantity, "quantity")?;
    let c = st
        .projects
        .components
        .get(&r.reservation)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "reservation", id: r.reservation.clone() }))?;
    element(cfg, &c.element)?;
    allowed(cfg, st, &c.element, Business::Actual)?;
    let movement = crate::stock_types::StockMovement {
        movement_type: r.movement_type.clone(),
        date: r.date,
        material: c.material.clone(),
        plant: c.plant.clone(),
        quantity: q,
        storage_location: None,
        stock_type: crate::logistics::StockType::Unrestricted,
        to_storage_location: None,
        to_stock_type: None,
        to_plant: None,
        value: None,
        cost_center: None,
        account: None,
        reason: None,
    };
    // A header-assigned network takes the cost itself (PROJ-056).
    let object = match cfg.projects.networks.get(&c.network) {
        Some(n) if n.header_assigned => crate::materials_assign::Consumption::Order(c.network.clone()),
        _ => crate::materials_assign::Consumption::Wbs(c.element.clone()),
    };
    let assigned = crate::materials_assign::AssignedMovement { movement, object };
    let mut d = crate::materials_assign::movement(cfg, st, &assigned)?;
    // The reservation goes down by the share issued; the last or final issue closes it.
    let open = st.projects.reservations.get(&r.reservation).map_or(Decimal::ZERO, |x| x.open);
    let rest = c.quantity.checked_sub(add(c.issued, q)?).ok_or(Rejection::Overflow)?;
    let after = if r.final_issue || rest <= Decimal::ZERO {
        Decimal::ZERO
    } else {
        crate::engine::share(c.value, rest, c.quantity, controlling::dl(cfg)?)?.min(open)
    };
    let mut rec = ProjectsRecord::new(ProjectsKind::Component);
    if after != open {
        rec.reservations.push(funds::ReservationDelta {
            number: r.reservation.clone(),
            kind: ReservationKind::Component,
            element: c.element.clone(),
            date: st.projects.reservations.get(&r.reservation).map_or(r.date, |x| x.date),
            open: after - open,
        });
    }
    rec.components.push(ComponentDelta {
        number: r.reservation.clone(),
        network: c.network.clone(),
        activity: c.activity.clone(),
        element: c.element.clone(),
        material: c.material.clone(),
        plant: c.plant.clone(),
        quantity: Decimal::ZERO,
        issued: q,
        value: Decimal::ZERO,
    });
    d.projects = Some(rec);
    d.text = format!("Issue {} {} x {} to activity {} {}", r.reservation, c.material, q, c.network, c.activity);
    Ok(d)
}

/// Open component reservations of a network, cancelled at its technical completion (PROJ-064).
pub(crate) fn open_reservations(st: &State, network: &str) -> Vec<funds::ReservationDelta> {
    st.projects
        .components
        .iter()
        .filter(|(_, c)| c.network == network)
        .filter_map(|(n, c)| {
            let r = st.projects.reservations.get(n).filter(|r| !r.open.is_zero())?;
            Some(funds::ReservationDelta {
                number: n.clone(),
                kind: ReservationKind::Component,
                element: c.element.clone(),
                date: r.date,
                open: -r.open,
            })
        })
        .collect()
}

/// Keys of a kind linked to an activity.
fn linked(st: &State, kind: LinkKind, network: &str, activity: &str) -> Vec<String> {
    st.projects
        .activity_links
        .iter()
        .filter(|((k, _), (n, a))| *k == kind && n == network && a == activity)
        .map(|((_, key), _)| key.clone())
        .collect()
}

/// Plan, commitment and actual cost of an activity (company currency).
pub fn activity_values(cfg: &Config, st: &State, network: &str, activity: &str, fiscal_year: i32) -> R<ActivityValues> {
    let n = cfg.projects.networks.get(network).ok_or_else(|| err(ProjectsRejection::Unknown { what: "network", id: network.to_string() }))?;
    let a = n.activities.get(activity).ok_or_else(|| err(ProjectsRejection::Unknown { what: "activity", id: activity.to_string() }))?;
    let w = network::activity_element(n, a);
    // Cost object of the activity: the network itself when header-assigned, else its element.
    let on_object = |l: &Line| match l.controlling.as_ref() {
        Some(c) if n.header_assigned => c.order.as_deref() == Some(network),
        Some(c) => c.wbs.as_deref() == Some(w.as_str()),
        None => false,
    };
    let mut out = ActivityValues {
        plan: network::plan_by_activity(cfg, st, network, fiscal_year)?.get(activity).copied().unwrap_or_default(),
        ..ActivityValues::default()
    };
    for q in linked(st, LinkKind::Requisition, network, activity) {
        out.commitment = add(out.commitment, st.projects.requisitions.get(&q).map_or(Decimal::ZERO, |x| x.open))?;
    }
    for r in linked(st, LinkKind::Reservation, network, activity) {
        out.commitment = add(out.commitment, st.projects.reservations.get(&r).map_or(Decimal::ZERO, |x| x.open))?;
    }
    let lines: BTreeSet<String> = linked(st, LinkKind::OrderLine, network, activity).into_iter().collect();
    for key in &lines {
        if let Some((o, l)) = st.logistics.order_line(key) {
            out.commitment = add(out.commitment, commit::line_value(cfg, o, l, &st.logistics.line(key))?)?;
        }
    }
    let reservations: BTreeSet<String> = linked(st, LinkKind::Reservation, network, activity).into_iter().collect();
    for no in &st.order {
        let Some(d) = st.documents.get(no) else { continue };
        let rec = d.projects.as_deref().or_else(|| d.reverses.as_ref().and_then(|o| st.documents.get(o)).and_then(|x| x.projects.as_deref()));
        let issue = rec.is_some_and(|r| {
            r.kind == ProjectsKind::Component && r.components.iter().any(|c| !c.issued.is_zero() && reservations.contains(&c.number))
        });
        for l in &d.lines {
            if !on_object(l) {
                continue;
            }
            if issue || l.po.as_ref().is_some_and(|p| lines.contains(p)) {
                out.actual = add(out.actual, l.local)?;
            }
        }
    }
    Ok(out)
}
