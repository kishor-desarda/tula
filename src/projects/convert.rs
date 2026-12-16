//! Purchase order created from a requisition with a project element (PROJ-081): one document creates
//! the order and takes the requisition commitment off by what the order commits on the
//! requisition's element (at most the open requisition value), or closes the requisition when
//! the order is its last conversion. The order commitment itself is the order line's value
//! in company currency: a foreign-currency order is translated at the order's fixed rate,
//! else at the rate of the order date (`commit::line_value`).

use super::*;
use crate::logistics::{LineStatus, LogisticsRequest, PurchaseOrder};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderFromRequisition {
    pub requisition: String,
    pub order: PurchaseOrder,
    /// The requisition is fully converted: its whole open value is taken off.
    #[serde(default)]
    pub close: bool,
}

pub(crate) fn post(cfg: &Config, st: &State, r: &OrderFromRequisition) -> R<Draft> {
    let q = st.projects.requisitions.get(&r.requisition).ok_or(err(ProjectsRejection::Requisition("unknown requisition")))?;
    if q.open <= Decimal::ZERO {
        return Err(err(ProjectsRejection::Requisition("the requisition is closed")));
    }
    if st.logistics.orders.contains_key(&r.order.po) {
        return Err(err(ProjectsRejection::Invalid("a requisition is converted into a new purchase order")));
    }
    let on_element: Decimal = r
        .order
        .lines
        .iter()
        .filter(|l| commit::wbs_of(cfg, l).as_deref() == Some(q.element.as_str()))
        .map(|l| commit::line_value(cfg, &r.order, l, &LineStatus::default()))
        .try_fold(Decimal::ZERO, |a, v| v.and_then(|v| a.checked_add(v).ok_or(Rejection::Overflow)))?;
    if on_element.is_zero() {
        return Err(err(ProjectsRejection::Requisition("the order has no line on the requisition's element")));
    }
    let taken = if r.close { q.open } else { on_element.min(q.open) };
    let mut d = crate::logistics::build(cfg, st, &LogisticsRequest::PurchaseOrder(Box::new(r.order.clone())))?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Requisition);
    rec.requisitions.push(RequisitionDelta {
        number: r.requisition.clone(),
        element: q.element.clone(),
        date: q.date,
        open: -taken,
        network: q.network.clone(),
    });
    // Order lines of a requisition from a project activity belong to that activity (PROJ-059).
    rec.activity_links = actproc::order_links(cfg, st, &r.requisition, &r.order, &q.element);
    d.projects = Some(rec);
    d.text = format!("Purchase order {} from requisition {}", r.order.po, r.requisition);
    Ok(d)
}
