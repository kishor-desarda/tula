//! Inclusive free goods (SAL-028): a rule gives part of the ordered quantity free of charge
//! ("of every 3 units ordered, 1 is free"). The free part is priced like the rest and taken off
//! again by a free-goods element (a 100 % deduction of the free units' share of the price), so
//! revenue shows only what the customer pays while the whole quantity is delivered and its
//! cost goes through the goods issue. Exclusive free goods are a separate free-of-charge item
//! (item type `free_of_charge`), not a rule here.

use super::*;

/// One inclusive free-goods rule. The most specific valid rule applies (customer before all
/// customers, then the latest start).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeGoodsRule {
    pub material: String,
    /// Only for this customer (sold-to party); none = every customer.
    #[serde(default)]
    pub customer: Option<String>,
    pub valid_from: Date,
    #[serde(default)]
    pub valid_to: Option<Date>,
    /// Smallest ordered quantity the rule applies to.
    #[serde(default)]
    pub minimum: Decimal,
    /// For every `per` units ordered ...
    pub per: Decimal,
    /// ... this many are free (part of the ordered quantity).
    pub free: Decimal,
}

/// The rule that applies to a customer, material and pricing date.
pub fn rule_for<'a>(cfg: &'a Config, customer: &str, material: &str, date: Date) -> Option<&'a FreeGoodsRule> {
    cfg.sales
        .free_goods
        .iter()
        .filter(|r| r.material == material && r.customer.as_deref().is_none_or(|c| c == customer))
        .filter(|r| r.valid_from <= date && r.valid_to.is_none_or(|t| date <= t))
        .max_by_key(|r| (r.customer.is_some(), r.valid_from))
}

/// Free quantity of an ordered quantity: whole multiples of `per` give `free` units each.
pub fn free_quantity(cfg: &Config, customer: &str, material: &str, quantity: Decimal, date: Date) -> Decimal {
    let Some(r) = rule_for(cfg, customer, material, date) else { return Decimal::ZERO };
    if r.per <= Decimal::ZERO || r.free <= Decimal::ZERO || quantity < r.minimum || quantity <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let lots = (quantity / r.per).trunc();
    (lots * r.free).min(quantity)
}

/// Value (positive) of the free units: their share of the price subtotal `base`.
pub(crate) fn value(base: Decimal, quantity: Decimal, free: Decimal) -> R<Decimal> {
    if quantity.is_zero() || free.is_zero() {
        return Ok(Decimal::ZERO);
    }
    Ok(crate::engine::mul(base, free)? / quantity)
}
