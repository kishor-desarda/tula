//! Further variance categories of production orders (B40, build decision B-18), on by default
//! (the reference behaviour); `co.variance_split = Some(false)` switches them off.
//!
//! * Lot-size variance: a lot-size independent (setup) quantity of a costing operation is
//!   planned per order, but the plan per unit spreads it over the order quantity; when less
//!   (or more) is made, the setup is not absorbed in the target. The variance is the setup
//!   quantity less its share of the quantity made, at the planned price, taken out of the
//!   input quantity variance of that activity. Read from the order's operations in production
//!   planning (orders created there); an order without them has none.
//! * Mixed-price variance: the product's standard price may differ from the order's planned
//!   cost per unit (a standard from another procurement or production alternative, or an older
//!   estimate). The difference times the quantity processed is taken out of the remaining
//!   variance.
//!
//! An exchange-rate variance does not arise: orders are planned and valued in company currency,
//! and foreign-currency inputs reach them only through stock valued in company currency.

use super::production::VarianceCategory;
use super::*;
use crate::engine::round_to;

pub(crate) fn split(
    st: &State,
    order: &str,
    p: &state::ProdState,
    qt: Decimal,
    actual: &BTreeMap<&Resource, Val>,
    dl: u32,
    v: &mut BTreeMap<VarianceCategory, Decimal>,
) {
    let mut add = |c: VarianceCategory, x: Decimal| *v.entry(c).or_default() += x;
    // Lot size.
    if let Some(plan) = st.planning.orders.get(order) {
        let q = p.order.quantity;
        let mut fixed: BTreeMap<(&str, &str), Decimal> = BTreeMap::new();
        for o in plan.operations.iter().filter(|o| o.costing && !o.rework && o.external.is_none()) {
            for x in o.values.iter().filter(|x| x.per_lot) {
                *fixed.entry((o.cost_center.as_str(), x.activity.as_str())).or_default() += x.value;
            }
        }
        if q > Decimal::ZERO {
            for it in &p.order.plan {
                let Resource::Activity { cost_center, activity } = &it.resource else { continue };
                let Some(f) = fixed.get(&(cost_center.as_str(), activity.as_str())) else { continue };
                let used = actual.get(&it.resource).is_some_and(|a| !(a.quantity.is_zero() && a.local.is_zero()));
                if !used || f.is_zero() {
                    continue;
                }
                let ls = round_to((*f - *f * qt / q) * it.price, dl);
                if !ls.is_zero() {
                    add(VarianceCategory::LotSize, ls);
                    add(VarianceCategory::InputQuantity, -ls);
                }
            }
        }
    }
    // Mixed price.
    let unit: Decimal = p.order.plan.iter().map(CostItem::value).sum::<Decimal>() + p.order.overhead;
    let mp = round_to((unit - p.order.standard) * qt, dl);
    if !mp.is_zero() {
        add(VarianceCategory::MixedPrice, mp);
    }
}
