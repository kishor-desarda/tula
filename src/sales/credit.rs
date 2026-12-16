//! Credit management in sales (SAL-118, SAL-119): the exposure counts open receivables, open
//! orders, delivered-not-billed values and billings held for accounting; orders over the
//! limit are blocked, deliveries and billing of blocked orders refused until a credit
//! representative releases the order.

use super::*;

/// Credit exposure of a customer in company currency.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Exposure {
    pub receivables: Decimal,
    pub open_orders: Decimal,
    pub delivered_not_billed: Decimal,
    pub held_billings: Decimal,
    pub total: Decimal,
}

fn part(gross: Decimal, q: Decimal, ordered: Decimal, dp: u32) -> R<Decimal> {
    if ordered.is_zero() || q <= Decimal::ZERO {
        return Ok(Decimal::ZERO);
    }
    crate::engine::share(gross, q, ordered, dp)
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn sub(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_sub(b).ok_or(Rejection::Overflow)
}

pub fn exposure(cfg: &Config, st: &State, customer: &str) -> R<Exposure> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut e = Exposure { receivables: crate::credit::receivables(cfg, st, customer)?, ..Exposure::default() };
    for o in st.sales.orders.values().filter(|o| o.payer == customer && o.kind == OrderKind::Standard) {
        for it in o.items.values() {
            let Some(cat) = cfg.sales.item_categories.get(&it.category) else { continue };
            match cat.billing {
                BillingRelevance::Delivery => {
                    let open = part(it.gross_local, sub(it.ordered, it.delivered.max(it.billed))?, it.ordered, dl)?;
                    e.open_orders = add(e.open_orders, open)?;
                    let unbilled = part(it.gross_local, sub(it.delivered, it.billed)?, it.ordered, dl)?;
                    e.delivered_not_billed = add(e.delivered_not_billed, unbilled)?;
                }
                BillingRelevance::Order | BillingRelevance::ThirdParty => {
                    let open = part(it.gross_local, sub(it.ordered, it.billed)?, it.ordered, dl)?;
                    e.open_orders = add(e.open_orders, open)?;
                }
                BillingRelevance::Plan => {
                    let open = sub(Decimal::ONE, it.fraction)?.max(Decimal::ZERO);
                    e.open_orders = add(e.open_orders, round_to(mul(it.gross_local, open)?, dl))?;
                }
                BillingRelevance::None => {}
            }
        }
    }
    for h in st.sales.held.values().filter(|h| h.payer == customer && h.released.is_none()) {
        e.held_billings = add(e.held_billings, h.value)?;
    }
    e.total = add(add(add(e.receivables, e.open_orders)?, e.delivered_not_billed)?, e.held_billings)?;
    Ok(e)
}

/// Exposure and limit when `extra` more would exceed the limit (or the customer is blocked);
/// None when the check passes or does not apply (no credit data, check switched off).
pub(crate) fn blocked(cfg: &Config, st: &State, customer: &str, extra: Decimal) -> R<Option<(Decimal, Decimal)>> {
    if !cfg.sales.credit_check {
        return Ok(None);
    }
    let Some(c) = cfg.partners.get(customer).and_then(|p| p.credit.as_ref()) else { return Ok(None) };
    let total = add(exposure(cfg, st, customer)?.total, extra)?;
    if c.blocked || total > c.limit {
        return Ok(Some((total, c.limit)));
    }
    Ok(None)
}

/// A delivery of a blocked order needs a release; others are rechecked.
pub(crate) fn check_delivery(cfg: &Config, st: &State, order: &str) -> R<()> {
    let os = st.sales.orders.get(order).ok_or_else(|| unknown("order", order))?;
    if let Some(released) = os.credit_released {
        // The release covers the order value it was given for.
        let mut value = Decimal::ZERO;
        for i in os.items.values() {
            value = add(value, i.gross_local)?;
        }
        if value <= released {
            return Ok(());
        }
    }
    if os.credit_block {
        let e = exposure(cfg, st, &os.payer)?.total;
        let limit = cfg.partners.get(&os.payer).and_then(|p| p.credit.as_ref()).map_or(Decimal::ZERO, |c| c.limit);
        return Err(sales_err(SalesRejection::CreditBlocked { customer: os.payer.clone(), exposure: e, limit }));
    }
    if let Some((exposure, limit)) = blocked(cfg, st, &os.payer, Decimal::ZERO)? {
        return Err(sales_err(SalesRejection::CreditBlocked { customer: os.payer.clone(), exposure, limit }));
    }
    Ok(())
}
