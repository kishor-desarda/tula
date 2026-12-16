//! Individual purchase order (SAL-107): a sales item whose goods are bought for that one order
//! (bought-in parts for one machine). The purchase order is created from the sales item: the
//! open quantity of the item, the item's material, delivered into the sales-order stock of the
//! item (its own valuation record), so the goods receipt, the invoice variance and the issue
//! by the delivery all stay with the order. The item's category must issue from sales-order
//! stock. Pure: the caller posts the returned purchase order like any other.

use super::*;
use crate::logistics::{ItemCategory as PoCategory, OrderLine, PurchaseOrder, StockType};

/// What the buyer adds to the sales item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndividualPurchase {
    pub order: String,
    pub item: u32,
    /// Purchase order number.
    pub po: String,
    pub vendor: String,
    pub date: Date,
    /// Price per unit in the purchase currency.
    pub price: Decimal,
    /// Purchase currency; default the company currency.
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub tax_code: Option<String>,
}

/// Valuation record (plant key) of the sales-order stock of an order item.
pub fn stock_key(plant: &str, order: &str, item: u32) -> String {
    crate::valuation::object_key(plant, crate::valuation::SALES_ORDER, &format!("{order}/{item}"))
}

/// The purchase order for a sales item that is procured individually.
pub fn purchase_order(cfg: &Config, st: &State, r: &IndividualPurchase) -> R<PurchaseOrder> {
    let rec = order_record(st, &r.order)?;
    let oi = rec
        .order
        .items
        .iter()
        .find(|i| i.item == r.item)
        .ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: r.order.clone(), item: r.item }))?;
    let cat = item_category(cfg, &oi.category)?;
    if cat.special != Some(crate::special_stock::SalesSpecial::SalesOrderStock) {
        return Err(sales_err(SalesRejection::WrongCategory("the item is not delivered from sales-order stock")));
    }
    let os = st.sales.orders.get(&r.order).ok_or_else(|| unknown("order", &r.order))?;
    let open = os.items.get(&r.item).map_or(Decimal::ZERO, |i| i.ordered - i.delivered);
    if open <= Decimal::ZERO {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    if r.price < Decimal::ZERO {
        return Err(Rejection::NotPositive("price"));
    }
    let vendor = cfg.partners.get(&r.vendor).filter(|p| p.kind == AccountKind::Vendor).ok_or_else(|| unknown("vendor", &r.vendor))?;
    let vendor_account = vendor.account.clone().ok_or_else(|| Rejection::PartnerRequired(r.vendor.clone()))?;
    let plant = oi.plant.clone().ok_or(Rejection::HeaderFieldRequired { field: "plant" })?;
    Ok(PurchaseOrder {
        po: r.po.clone(),
        date: r.date,
        vendor: r.vendor.clone(),
        vendor_account,
        currency: r.currency.clone().unwrap_or_else(|| cfg.local_currency.clone()),
        fixed_rate: None,
        terms: vendor.payment_terms.clone(),
        validity: None,
        lines: vec![OrderLine {
            item: 10,
            category: PoCategory::Standard,
            material: Some(oi.material.clone()),
            plant: stock_key(&plant, &r.order, r.item),
            storage_location: None,
            stock_type: StockType::Unrestricted,
            quantity: open,
            unit: None,
            price: r.price,
            price_unit: None,
            price_uom: None,
            account_assignment: None,
            goods_receipt: true,
            gr_non_valuated: false,
            gr_based: false,
            free_of_charge: false,
            returns_item: false,
            over_tolerance_pct: None,
            under_tolerance_pct: None,
            unlimited_over: false,
            delivery_completed: false,
            delivery_date: None,
            estimated_price: false,
            conditions: vec![],
            limit: None,
            tax_code: r.tax_code.clone(),
            components: vec![],
            supplying_plant: None,
        }],
    })
}
