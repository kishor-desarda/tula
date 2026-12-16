//! Commitments on project elements (PROJ-080…PROJ-085): purchase requisitions (a project document) and
//! account-assigned purchase-order lines whose object is a project element. The order commitment is
//! derived from the order and its line status: open quantity (ordered minus received for a
//! valuated receipt, minus invoiced otherwise) at the order price in company currency; nothing
//! once delivery is completed.
//!
//! Requisitions of planning (`planning::Requisition`) commit on a project element as well: those
//! account-assigned to it (or to a header-assigned network of it) and those for its
//! non-valuated project stock, at their open quantity and valuation price. Converting one into
//! a purchase order moves the commitment to the order line (the requisition's open quantity
//! falls by what is ordered), so nothing counts twice.
//!
//! Commitment date (AST-B12, PROJ-080): the delivery date of the order line or requisition (the
//! standard practice; an order line without one: the order date); `co.commitment_by_order_date`
//! dates by the order date (requisition: its release date). A carry-forward moves the date of
//! a whole order (PROJ-084).

use super::*;
use crate::engine::{decimals, div, mul, round_to, translate};
use crate::logistics::{LineStatus, OrderLine, PurchaseOrder};

/// Purchase requisition with a project element: `amount` is the new open value (company
/// currency); 0 closes it (converted into an order or cancelled).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requisition {
    pub number: String,
    pub date: Date,
    pub element: String,
    pub amount: Decimal,
    /// Network (activity) the requisition is for (PROJ-059, PROJ-064).
    #[serde(default)]
    pub network: Option<String>,
    /// Delivery date: the commitment date (standard practice), unless
    /// `co.commitment_by_order_date`; none: the requisition's date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Date>,
}

pub(crate) fn requisition(cfg: &Config, st: &State, q: &Requisition) -> R<Draft> {
    element(cfg, &q.element)?;
    if q.amount < Decimal::ZERO {
        return Err(Rejection::NotPositive("requisition value"));
    }
    if q.amount > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let old = st.projects.requisitions.get(&q.number);
    if let Some(o) = old {
        if o.element != q.element {
            return Err(err(ProjectsRejection::Requisition("a requisition keeps its project element")));
        }
    } else if q.amount.is_zero() {
        return Err(err(ProjectsRejection::Requisition("unknown requisition")));
    }
    if let Some(n) = &q.network {
        if !cfg.projects.networks.contains_key(n) {
            return Err(err(ProjectsRejection::Unknown { what: "network", id: n.clone() }));
        }
        if matches!(network::network_status(cfg, st, n), Some(network::NetworkStatus::TechnicallyComplete | network::NetworkStatus::Closed))
            && q.amount > Decimal::ZERO
        {
            return Err(err(ProjectsRejection::SystemStatusForbids {
                element: n.clone(),
                status: "technically complete",
                transaction: Business::Commitment,
            }));
        }
    }
    let before = old.map_or(Decimal::ZERO, |o| o.open);
    let delta = q.amount - before;
    if delta.is_zero() {
        return Err(err(ProjectsRejection::Requisition("no change")));
    }
    let dated = if cfg.controlling.commitment_by_order_date { q.date } else { q.delivery.unwrap_or(q.date) };
    let mut rec = ProjectsRecord::new(ProjectsKind::Requisition);
    rec.requisitions.push(RequisitionDelta {
        number: q.number.clone(),
        element: q.element.clone(),
        date: old.map_or(dated, |o| o.date),
        open: delta,
        network: old.map_or(q.network.clone(), |o| o.network.clone()),
    });
    let mut d = draft(cfg, q.date, format!("Requisition {} {}", q.number, q.element), rec)?;
    d.event = true;
    Ok(d)
}

/// project element an order line commits on: its object, or the element of the header-assigned
/// network it names (PROJ-059).
pub(crate) fn wbs_of(cfg: &Config, l: &OrderLine) -> Option<String> {
    let o = l.account_assignment.as_ref().and_then(|a| a.object.clone())?;
    if cfg.controlling.projects.contains_key(&o) {
        return Some(o);
    }
    cfg.projects.networks.get(&o).filter(|n| n.header_assigned).map(|n| n.element.clone())
}

/// Commitment date of an order line: its delivery date (standard practice; none: the order
/// date), or the order date with `co.commitment_by_order_date`.
pub(crate) fn line_date(cfg: &Config, o: &PurchaseOrder, l: &OrderLine) -> Date {
    if cfg.controlling.commitment_by_order_date {
        o.date
    } else {
        l.delivery_date.unwrap_or(o.date)
    }
}

/// Commitment date of an order line on a project element: the date a carry-forward moved the
/// order to (PROJ-084), else the line's date.
fn wbs_line_date(cfg: &Config, st: &State, o: &PurchaseOrder, l: &OrderLine) -> Date {
    st.projects.carried_orders.get(&o.po).copied().unwrap_or_else(|| line_date(cfg, o, l))
}

/// project element a requisition of planning commits on: its account-assignment object when that
/// is a project element (or a header-assigned network of one), else the element whose
/// non-valuated project stock it is for (valuated project stock is stock, not a commitment).
pub(crate) fn requisition_wbs(cfg: &Config, r: &crate::planning::Requisition) -> Option<String> {
    let object = r.purchase.as_deref().and_then(|p| p.assignment.as_ref()).and_then(|a| a.object.as_deref()).filter(|o| !o.trim().is_empty());
    if let Some(o) = object {
        if cfg.controlling.projects.contains_key(o) {
            return Some(o.to_string());
        }
        return cfg.projects.networks.get(o).filter(|n| n.header_assigned).map(|n| n.element.clone());
    }
    match &r.segment {
        crate::planning::Segment::Project { wbs } if cfg.controlling.projects.contains_key(wbs) && !super::pstock::valuated(cfg, wbs) => {
            Some(wbs.clone())
        }
        _ => None,
    }
}

/// Commitment date of a requisition of planning on a project element: the date a carry-forward
/// moved it to (PROJ-084), else its own (delivery or release date).
fn planning_requisition_date(cfg: &Config, st: &State, r: &crate::planning::Requisition) -> Date {
    st.projects.carried_requisitions.get(&r.number).copied().unwrap_or_else(|| controlling::order_commit::requisition_date(cfg, r))
}

/// Open requisitions of planning on project elements: (requisition, element, commitment date, value).
pub(crate) fn planning_requisition_lines(cfg: &Config, st: &State) -> Vec<(String, String, Date, Decimal)> {
    let mut out = Vec::new();
    for r in st.planning.requisitions.values() {
        let Some(w) = requisition_wbs(cfg, r) else { continue };
        // A requisition whose value cannot be computed was refused when it was entered.
        let v = controlling::order_commit::requisition_value(cfg, r).unwrap_or_default();
        if !v.is_zero() {
            out.push((r.number.clone(), w, planning_requisition_date(cfg, st, r), v));
        }
    }
    out
}

/// Open requisitions of planning on project elements: (element, commitment date, value).
fn planning_requisitions(cfg: &Config, st: &State) -> Vec<(String, Date, Decimal)> {
    planning_requisition_lines(cfg, st).into_iter().map(|(_, w, d, v)| (w, d, v)).collect()
}

/// Open commitment of one order line in company currency.
pub(crate) fn line_value(cfg: &Config, o: &PurchaseOrder, l: &OrderLine, ls: &LineStatus) -> R<Decimal> {
    let valuated = l.goods_receipt && !l.gr_non_valuated;
    // A completed delivery clears a valuated line; a non-valuated line stays committed until
    // it is invoiced (PROJ-070, PROJ-082).
    if l.delivery_completed || (valuated && ls.completed > 0) || ls.final_invoice > 0 {
        return Ok(Decimal::ZERO);
    }
    // Receipts and invoices count in base units; the order line in its order unit.
    let done = if valuated { ls.received } else { ls.invoiced };
    let ordered = crate::logistics::ordered_base(cfg, l).unwrap_or(l.quantity);
    let open = ordered.checked_sub(done).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
    let full = div(mul(l.quantity, l.price)?, l.price_unit())?;
    let value = if open == ordered { full } else { div(mul(full, open)?, ordered)? };
    let local = if o.currency == cfg.local_currency {
        value
    } else if let Some(r) = o.fixed_rate {
        mul(value, r)?
    } else {
        translate(cfg, value, &o.currency, &cfg.local_currency, o.date).unwrap_or(value)
    };
    // Rounded to the company currency's decimals.
    Ok(round_to(local, decimals(cfg, &cfg.local_currency)?))
}

/// Open order lines on project elements: (order, element, commitment date, value). The commitment
/// date is the line's (`line_date`), or the date a carry-forward moved the order to (PROJ-084).
pub(crate) fn order_lines(cfg: &Config, st: &State) -> Vec<(String, String, Date, Decimal)> {
    let mut out = Vec::new();
    for o in st.logistics.orders.values() {
        for l in &o.lines {
            let date = wbs_line_date(cfg, st, o, l);
            if let Some(w) = wbs_of(cfg, l) {
                let ls = st.logistics.line(&crate::logistics::line_key(&o.po, l.item));
                // A line whose value cannot be computed was refused when it was ordered.
                let v = line_value(cfg, o, l, &ls).unwrap_or_default();
                if !v.is_zero() {
                    out.push((o.po.clone(), w, date, v));
                }
            }
        }
    }
    out
}

/// Commitments of all order lines on project elements: (element, commitment date, value).
fn order_commitments(cfg: &Config, st: &State) -> Vec<(String, Date, Decimal)> {
    order_lines(cfg, st).into_iter().map(|(_, w, d, v)| (w, d, v)).collect()
}

/// Commitment of one element (requisitions and order lines), optionally of one fiscal year.
pub fn commitment_of(cfg: &Config, st: &State, w: &str, year: Option<i32>) -> Decimal {
    let in_year = |d: Date| year.is_none_or(|y| crate::engine::fiscal(cfg, d).ok().map(|f| f.0) == Some(y));
    let req: Decimal = st.projects.requisitions.values().filter(|r| r.element == w && in_year(r.date)).map(|r| r.open).sum();
    let ord: Decimal = order_commitments(cfg, st).into_iter().filter(|(e, d, _)| e == w && in_year(*d)).map(|(_, _, v)| v).sum();
    let plan: Decimal = planning_requisitions(cfg, st).into_iter().filter(|(e, d, _)| e == w && in_year(*d)).map(|(_, _, v)| v).sum();
    // Overhead on commitments (PROJ-078; zero unless the project option is set).
    req + plan + ord + funds::reserved(cfg, st, w, year) + overhead::commitment(st, w, year)
}

/// Open commitments of an element and every element below it.
pub fn open_commitment(cfg: &Config, st: &State, w: &str) -> Decimal {
    controlling::subtree(cfg, w).iter().map(|e| commitment_of(cfg, st, e, None)).sum()
}

/// Line status after a document's change of the line.
pub(crate) fn with_delta(ls: &LineStatus, x: &crate::logistics::LineDelta) -> R<LineStatus> {
    let add = |a: Decimal, b: Decimal| a.checked_add(b).ok_or(Rejection::Overflow);
    let addi = |a: i32, b: i32| a.checked_add(b).ok_or(Rejection::Overflow);
    Ok(LineStatus {
        received: add(ls.received, x.received)?,
        blocked: add(ls.blocked, x.blocked)?,
        invoiced: add(ls.invoiced, x.invoiced)?,
        invoiced_amount: add(ls.invoiced_amount, x.invoiced_amount)?,
        quality: add(ls.quality, x.quality)?,
        completed: addi(ls.completed, x.completed)?,
        final_invoice: addi(ls.final_invoice, x.final_invoice)?,
    })
}

/// Commitment changes a document makes: (element, date, change, group). Covers the order
/// itself (new or changed lines) and the line changes of receipts and invoices, so that the
/// actual cost of a receipt nets with the commitment it clears in availability control.
pub(crate) fn doc_deltas(cfg: &Config, st: &State, d: &Draft) -> R<Vec<(String, Date, Decimal, budget::ToleranceGroup)>> {
    let mut out = Vec::new();
    if let Some(rec) = &d.projects {
        for q in &rec.requisitions {
            out.push((q.element.clone(), q.date, q.open, budget::ToleranceGroup::Requisition));
        }
        for r in &rec.reservations {
            out.push((r.element.clone(), r.date, r.open, budget::ToleranceGroup::Reservation));
        }
    }
    // Requisitions of planning on project elements: created, changed, ordered or deleted.
    if let Some(prec) = d.planning.as_deref() {
        let mut per: BTreeMap<(String, Date), Decimal> = BTreeMap::new();
        for (before, after) in controlling::order_commit::requisition_changes(st, prec)? {
            if let Some(r) = &after {
                if let Some(w) = requisition_wbs(cfg, r) {
                    element(cfg, &w)?;
                    let e = per.entry((w, planning_requisition_date(cfg, st, r))).or_default();
                    *e = e.checked_add(controlling::order_commit::requisition_value(cfg, r)?).ok_or(Rejection::Overflow)?;
                }
            }
            if let Some(r) = before {
                if let Some(w) = requisition_wbs(cfg, r) {
                    let e = per.entry((w, planning_requisition_date(cfg, st, r))).or_default();
                    *e = e.checked_sub(controlling::order_commit::requisition_value(cfg, r).unwrap_or_default()).ok_or(Rejection::Overflow)?;
                }
            }
        }
        for ((w, date), v) in per {
            if !v.is_zero() {
                out.push((w, date, v, budget::ToleranceGroup::Requisition));
            }
        }
    }
    let Some(lrec) = d.logistics.as_ref() else { return Ok(out) };
    let new_order = lrec.order.as_ref();
    // Order lines the document touches: (order, item).
    let mut keys: BTreeSet<(String, u32)> = BTreeSet::new();
    if let Some(o) = new_order {
        keys.extend(o.lines.iter().map(|l| (o.po.clone(), l.item)));
        if let Some(old) = st.logistics.orders.get(&o.po) {
            keys.extend(old.lines.iter().map(|l| (old.po.clone(), l.item)));
        }
    }
    for x in &lrec.lines {
        if let Some((po, item)) = x.key.rsplit_once('/').and_then(|(po, i)| i.parse::<u32>().ok().map(|i| (po.to_string(), i))) {
            keys.insert((po, item));
        }
    }
    // By element and commitment date: the line's, or the date a carry-forward moved it to.
    let mut per: BTreeMap<(String, Date), Decimal> = BTreeMap::new();
    for (po, item) in &keys {
        let key = crate::logistics::line_key(po, *item);
        let before = st.logistics.line(&key);
        let mut after = before.clone();
        for x in lrec.lines.iter().filter(|x| x.key == key) {
            after = with_delta(&after, x)?;
        }
        let old = st.logistics.orders.get(po);
        let new = new_order.filter(|o| &o.po == po).or(old);
        if let Some((o, l)) = new.and_then(|o| o.lines.iter().find(|l| l.item == *item).map(|l| (o, l))) {
            if let Some(w) = wbs_of(cfg, l) {
                element(cfg, &w)?;
                let e = per.entry((w, wbs_line_date(cfg, st, o, l))).or_default();
                *e = e.checked_add(line_value(cfg, o, l, &after)?).ok_or(Rejection::Overflow)?;
            }
        }
        if let Some((o, l)) = old.and_then(|o| o.lines.iter().find(|l| l.item == *item).map(|l| (o, l))) {
            if let Some(w) = wbs_of(cfg, l) {
                let e = per.entry((w, wbs_line_date(cfg, st, o, l))).or_default();
                *e = e.checked_sub(line_value(cfg, o, l, &before).unwrap_or_default()).ok_or(Rejection::Overflow)?;
            }
        }
    }
    for ((w, date), v) in per {
        if !v.is_zero() {
            out.push((w, date, v, budget::ToleranceGroup::Order));
        }
    }
    Ok(out)
}
