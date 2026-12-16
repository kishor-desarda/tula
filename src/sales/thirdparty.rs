//! Third-party items (SAL-105, SAL-106): the supplier ships straight to our customer. Nothing
//! touches our stock: the supplier's invoice posts its amount to cost of sales against the
//! vendor and records the quantity supplied for the order item; the item is billed to the
//! customer for the quantity the supplier invoiced, not more.

use super::*;
use crate::engine::{account, determine, new_line, rt_for};

/// Supplier invoice for a third-party order item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupplierInvoice {
    pub date: Date,
    pub doc_type: String,
    pub order: String,
    pub item: u32,
    pub vendor_account: String,
    pub vendor: String,
    pub quantity: Decimal,
    /// Invoice amount in the document currency (positive).
    pub amount: Decimal,
    pub currency: String,
    /// The supplier's invoice number.
    #[serde(default)]
    pub reference: Option<String>,
    /// Cost of sales account; default the consumption account of the material's valuation category.
    #[serde(default)]
    pub cost_account: Option<String>,
}

pub(crate) fn supplier_invoice(cfg: &Config, st: &State, r: &SupplierInvoice) -> R<Draft> {
    let os = st.sales.orders.get(&r.order).ok_or_else(|| unknown("order", &r.order))?;
    let it = os.items.get(&r.item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: r.order.clone(), item: r.item }))?;
    if item_category(cfg, &it.category)?.billing != BillingRelevance::ThirdParty {
        return Err(sales_err(SalesRejection::WrongCategory("not a third-party item")));
    }
    if r.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let open = it.ordered - it.supplied;
    if r.quantity > open {
        return Err(sales_err(SalesRejection::OverDelivery { order: r.order.clone(), item: r.item, open }));
    }
    if account(cfg, &r.vendor_account)?.kind != AccountKind::Vendor {
        return Err(Rejection::WrongAccountKind { account: r.vendor_account.clone(), expected: AccountKind::Vendor });
    }
    if r.vendor.is_empty() {
        return Err(Rejection::PartnerRequired(r.vendor_account.clone()));
    }
    let cost = match &r.cost_account {
        Some(a) => a.clone(),
        None => {
            // The item's plant refines the class by its plant grouping (MAT-006).
            let plant = crate::sales::order_record(st, &r.order)?.order.items.iter().find(|x| x.item == r.item).and_then(|x| x.plant.clone());
            let class = crate::valuation::class_for(cfg, &it.material, plant.as_deref())?;
            determine(cfg, AutoKey::Consumption, Some(class.as_str()))?
        }
    };
    crate::engine::check_scale(cfg, &r.currency, r.amount)?;
    let rt = rt_for(cfg, &r.doc_type);
    let local = translate_rt(cfg, rt, r.amount, &r.currency, &cfg.local_currency, r.date)?;
    let group = to_group(cfg, rt, r.amount, local, &r.currency, r.date)?;
    let mut c = new_line(LineRole::Entered, cost);
    (c.doc, c.local, c.group) = (r.amount, local, group);
    c.text = Some(format!("Third-party {} item {}", r.order, r.item));
    let mut v = new_line(LineRole::Vendor, r.vendor_account.clone());
    v.partner = Some(r.vendor.clone());
    (v.doc, v.local, v.group) = (-r.amount, -local, -group);
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: r.currency.clone(),
        text: format!("Supplier invoice for order {} item {}", r.order, r.item),
        reference: r.reference.clone(),
        lines: vec![c, v],
        sales: Some(SalesRecord::Supplied { order: r.order.clone(), item: r.item, quantity: r.quantity }),
        ..Draft::default()
    })
}
