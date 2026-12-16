//! Reporting dimensions of sales postings (SAL-005): with profitability derivation switched on
//! (`co.market_derivation`), every revenue, deduction and accrual line of a billed item carries
//! the material and plant of the item, and each line on a cost or revenue element carries the
//! profitability segment of the sale: customer (the party whose item the invoice posts, as the
//! general derivation does), sold-to party, product, sales order, sales unit and the
//! customer and material account groups. Without the derivation the lines are unchanged. Cost of sales posted by the
//! delivery gets the same segment, so margin per customer, product or order comes straight
//! from the ledger. An item that belongs to a project element keeps the project as its object
//! (PROJ-100), and a line that already has an object is left alone.

use super::*;

/// Characteristics of the profitability segment of one order item.
pub fn characteristics(cfg: &Config, order_number: &str, o: &SalesOrder, oi: &OrderItem) -> BTreeMap<String, String> {
    let mut m = BTreeMap::new();
    let payer = o.payer.clone().unwrap_or_else(|| o.sold_to.clone());
    let posted_to = customer_sales(cfg, &payer).and_then(|c| c.head_office.clone()).unwrap_or(payer);
    m.insert("customer".to_string(), posted_to);
    m.insert("sold_to".to_string(), o.sold_to.clone());
    m.insert("product".to_string(), oi.material.clone());
    m.insert("sales_order".to_string(), order_number.to_string());
    if let Some(org) = &o.sales_org {
        m.insert("sales_org".to_string(), org.clone());
    }
    if let Some(g) = customer_sales(cfg, &o.sold_to).and_then(|c| c.account_group.clone()) {
        m.insert("customer_group".to_string(), g);
    }
    if let Some(g) = material_sales(cfg, &oi.material).and_then(|x| x.account_group.clone()) {
        m.insert("material_group".to_string(), g);
    }
    m
}

/// Profitability segment on the lines of one item that post to a cost or revenue element.
fn assign_segment(cfg: &Config, lines: &mut [Line], order_number: &str, o: &SalesOrder, oi: &OrderItem) {
    if !cfg.controlling.market_derivation || oi.wbs.as_deref().is_some_and(|w| !w.trim().is_empty()) {
        return;
    }
    let m = characteristics(cfg, order_number, o, oi);
    for l in lines.iter_mut() {
        if !cfg.controlling.cost_elements.contains_key(&l.account) || l.cost_center.is_some() || l.controlling.as_ref().is_some_and(|c| !c.is_empty())
        {
            continue;
        }
        l.controlling = Some(crate::controlling::ControllingAssign { market: m.clone(), ..crate::controlling::ControllingAssign::default() });
    }
}

/// Dimensions of the billing lines of one item (material, plant, profitability segment).
pub(crate) fn billing_lines(cfg: &Config, lines: &mut [Line], order_number: &str, o: &SalesOrder, oi: &OrderItem) {
    if !cfg.controlling.market_derivation {
        return;
    }
    for l in lines.iter_mut() {
        if l.material.is_none() {
            l.material = Some(oi.material.clone());
        }
        if l.plant.is_none() {
            l.plant = oi.plant.clone();
        }
    }
    assign_segment(cfg, lines, order_number, o, oi);
}

/// Profitability segment of the cost-of-sales line of a delivery item.
pub(crate) fn delivery_line(cfg: &Config, l: &mut Line, order_number: &str, o: &SalesOrder, oi: &OrderItem) {
    if l.role == LineRole::Offsetting {
        // A component whose cost is cumulated into its header carries the header's segment
        // (SAL-123).
        let oi = super::bom::cost_carrier(cfg, o, oi);
        assign_segment(cfg, std::slice::from_mut(l), order_number, o, oi);
    }
}
