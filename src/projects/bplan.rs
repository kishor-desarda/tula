//! Down-payment requests of a project (PROJ-103).
//!
//! Down-payment requests of the sales items assigned to the project's billing elements are
//! listed per element with what is still open; the down payments received carry the element
//! (statistical value, project result valuation, project cash). The billing plan of a billing element
//! without a sales order (PROJ-101) is `planrun::WbsBillingPlan`.

use super::*;

/// A down-payment request of a sales item on a project element (PROJ-103).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DpRequestRow {
    pub request: String,
    pub order: String,
    pub item: u32,
    pub element: String,
    /// Requested amount, tax included (order currency).
    pub amount: Decimal,
    /// Not yet paid.
    pub open: bool,
}

/// Down-payment requests of the sales items assigned to elements of a project.
pub fn down_payment_requests(cfg: &Config, st: &State, top: &str) -> Vec<DpRequestRow> {
    let sub = controlling::subtree(cfg, top);
    let mut out = Vec::new();
    for (n, r) in &st.sales.dp_requests {
        let Some(crate::sales::SalesRecord::DownPaymentRequest(q)) = st.documents.get(n).and_then(|d| d.sales.as_deref()) else { continue };
        let Some(w) = sales_item_wbs(st, &q.order, q.item).filter(|w| sub.contains(w)) else { continue };
        out.push(DpRequestRow { request: n.clone(), order: q.order.clone(), item: q.item, element: w, amount: r.amount, open: r.open });
    }
    out
}
