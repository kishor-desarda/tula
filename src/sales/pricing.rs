//! Pricing (SAL-016 to SAL-028): price records found most-specific first, a pricing scheme of
//! ordered elements with calculation kinds, scales, group and header conditions, statistical
//! elements, manual changes and conversion of records in another currency; and the sales
//! account derivation by account key, customer and material account groups (SAL-001 to
//! SAL-003). Pure: nothing is posted here.

use super::*;
use crate::engine::{div, material, standard_price, translate};
use crate::pricing_bases::{periods, Bases};

/// The value of one pricing element of one item (document currency, signed: deductions
/// negative).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionValue {
    pub step: u32,
    pub condition: String,
    pub class: ConditionClass,
    pub rate: Decimal,
    pub value: Decimal,
    #[serde(default)]
    pub statistical: bool,
    #[serde(default)]
    pub account_key: Option<String>,
    #[serde(default)]
    pub accrual_key: Option<String>,
    #[serde(default)]
    pub no_cash_discount: bool,
    #[serde(default)]
    pub manual: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PricedItem {
    pub item: u32,
    pub material: String,
    pub quantity: Decimal,
    pub conditions: Vec<ConditionValue>,
    /// Free of charge: not priced.
    pub free: bool,
}

impl PricedItem {
    /// Net value: the sum of the elements that post.
    pub fn net(&self) -> Decimal {
        self.conditions.iter().filter(|c| !c.statistical).map(|c| c.value).sum()
    }
    pub fn value_of(&self, condition: &str) -> Decimal {
        self.conditions.iter().filter(|c| c.condition == condition).map(|c| c.value).sum()
    }
    fn base(&self, upto: Option<u32>) -> Decimal {
        self.conditions.iter().filter(|c| !c.statistical && upto.is_none_or(|u| c.step <= u)).map(|c| c.value).sum()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pricing {
    pub date: Date,
    pub currency: String,
    pub items: Vec<PricedItem>,
    pub rounding: Option<RoundingRule>,
}

impl Pricing {
    pub fn item(&self, item: u32) -> Option<&PricedItem> {
        self.items.iter().find(|i| i.item == item)
    }
}

fn record_for<'a>(cfg: &'a Config, cond: &str, customer: &str, material: &str, date: Date) -> Option<&'a PriceRecord> {
    let pg = customer_sales(cfg, customer).and_then(|c| c.price_group.as_deref());
    let mg = material_sales(cfg, material).and_then(|m| m.price_group.as_deref());
    cfg.sales
        .prices
        .iter()
        .filter(|r| r.condition == cond)
        .filter(|r| r.valid_from <= date && r.valid_to.is_none_or(|t| date <= t))
        .filter(|r| r.customer.as_deref().is_none_or(|c| c == customer))
        .filter(|r| r.price_group.is_none() || r.price_group.as_deref() == pg)
        .filter(|r| r.material.as_deref().is_none_or(|m| m == material))
        .filter(|r| r.material_group.is_none() || r.material_group.as_deref() == mg)
        .max_by_key(|r| (r.customer.is_some(), r.material.is_some(), r.price_group.is_some(), r.material_group.is_some(), r.valid_from))
}

fn scaled_rate(r: &PriceRecord, scale_value: Decimal) -> Decimal {
    r.scales.iter().rev().find(|(from, _)| *from <= scale_value).map_or(r.rate, |(_, rate)| *rate)
}

/// Rate of a record for the scale values in `b`: a two-dimensional scale, else the scale by
/// the element's scale base, else the record's rate.
fn record_rate(r: &PriceRecord, ct: &ConditionType, b: &Bases) -> Decimal {
    match &r.grid {
        Some(g) if !g.steps.is_empty() => g.rate(r.rate, b.get(g.first), b.get(g.second)),
        _ if !r.scales.is_empty() => scaled_rate(r, b.get(ct.scale_base.dimension())),
        _ => r.rate,
    }
}

/// The calculation bases of an order item for an element (SAL-021a..): quantity in the
/// element's unit, base value, weights, volume, distance, shipping units and period.
fn item_bases(cfg: &Config, ct: &ConditionType, x: &PricedItem, oi: Option<&OrderItem>, value: Decimal) -> R<Bases> {
    let gross = material_sales(cfg, &x.material).map(|m| m.weight);
    let mut b = Bases::of(cfg, &x.material, x.quantity, gross, oi.and_then(|o| o.distance), oi.and_then(|o| o.shipping_units))?;
    if let Some(u) = ct.unit.as_deref() {
        b.quantity = crate::logistics::from_base(cfg, Some(&x.material), Some(u), x.quantity)?;
    }
    b.value = value;
    b.period = oi.and_then(|o| o.period.or_else(|| o.service.filter(|(_, m)| *m > 0).map(|(st, m)| (st, st.add_months(m, None).add_days(-1)))));
    Ok(b)
}

/// Unit cost of a material in a plant (company currency): standard price, else moving average.
pub(crate) fn unit_cost(cfg: &Config, st: &State, mat: &str, plant: Option<&str>) -> R<Option<Decimal>> {
    let Some(p) = plant else { return Ok(None) };
    material(cfg, mat)?;
    if let Some(sp) = standard_price(cfg, st, mat, p)? {
        return Ok(Some(sp));
    }
    let s = st.stock_of(mat, p);
    if s.quantity <= Decimal::ZERO {
        return Ok(None);
    }
    Ok(Some(div(s.local, s.quantity)?))
}

struct Value {
    rate: Decimal,
    currency: Option<String>,
    per: Decimal,
    manual: bool,
    record: Option<PriceRecord>,
}

/// Price all items of an order at `date`. `extra` are manual changes on top of the order's
/// (an invoice correction).
pub fn price_order(cfg: &Config, st: &State, order: &SalesOrder, date: Date, extra: &[ItemCondition]) -> R<Pricing> {
    let name = order.procedure.as_deref().unwrap_or(cfg.sales.default_procedure.as_str());
    let proc = cfg.sales.procedures.get(name).ok_or_else(|| unknown("pricing scheme", name))?;
    let cur = order.currency.as_str();
    let dd = decimals(cfg, cur)?;
    let mut items = Vec::with_capacity(order.items.len());
    for i in &order.items {
        items.push(PricedItem {
            item: i.item,
            material: i.material.clone(),
            quantity: i.quantity,
            conditions: Vec::new(),
            // A structure item priced at its other level is not priced (SAL-123, SAL-125).
            free: item_category(cfg, &i.category)?.free_of_charge || super::bom::unpriced(cfg, order, i),
        });
    }
    let mut steps: Vec<&Step> = proc.steps.iter().collect();
    steps.sort_by_key(|s| s.step);
    for step in steps {
        let ct = cfg.sales.conditions.get(&step.condition).ok_or_else(|| unknown("price element", &step.condition))?;
        let cv = |rate: Decimal, value: Decimal, manual: bool| ConditionValue {
            step: step.step,
            condition: step.condition.clone(),
            class: ct.class,
            rate,
            value: round_to(if matches!(ct.class, ConditionClass::Discount | ConditionClass::FreeGoods) { -value } else { value }, dd),
            statistical: step.statistical || ct.class == ConditionClass::Cost,
            account_key: step.account_key.clone(),
            accrual_key: step.accrual_key.clone(),
            no_cash_discount: ct.no_cash_discount,
            manual,
        };
        let weight_of = |m: &str| material_sales(cfg, m).map_or(Decimal::ZERO, |x| x.weight);
        if ct.header {
            // Header condition: entered for the document; a fixed amount is spread over the
            // items (remainder to the largest), a percentage applies to each item.
            let Some(m) = order.header_conditions.iter().find(|m| m.condition == step.condition) else {
                if step.mandatory {
                    return Err(sales_err(SalesRejection::NoPrice { item: 0, condition: step.condition.clone() }));
                }
                continue;
            };
            if ct.manual == ManualRule::NotAllowed {
                return Err(sales_err(SalesRejection::ManualNotAllowed(step.condition.clone())));
            }
            let priced: Vec<usize> = (0..items.len()).filter(|i| items.get(*i).is_some_and(|x| !x.free)).collect();
            if ct.calc == Calc::Fixed {
                let weights: Vec<Decimal> = priced
                    .iter()
                    .filter_map(|i| items.get(*i))
                    .map(|x| match ct.distribution {
                        Distribution::Value => Ok(x.base(step.from)),
                        Distribution::Quantity => Ok(x.quantity),
                        Distribution::Weight => mul(x.quantity, weight_of(&x.material)),
                    })
                    .collect::<R<_>>()?;
                let shares = spread(m.rate, &weights, dd)?;
                for (i, v) in priced.iter().zip(shares) {
                    if let Some(x) = items.get_mut(*i) {
                        x.conditions.push(cv(m.rate, v, true));
                    }
                }
            } else {
                for i in priced {
                    if let Some(x) = items.get_mut(i) {
                        let b = item_bases(cfg, ct, x, order.items.get(i), x.base(step.from))?;
                        let v = calc(ct.calc, m.rate, &b, Decimal::ONE)?;
                        x.conditions.push(cv(m.rate, v, true));
                    }
                }
            }
            continue;
        }
        // Group condition: the scale is read with the total of all items.
        let group_total = if ct.group {
            let mut t: Option<Bases> = None;
            for (x, oi) in items.iter().zip(&order.items).filter(|(x, _)| !x.free) {
                let b = item_bases(cfg, ct, x, Some(oi), x.base(step.from))?;
                t = Some(match t {
                    Some(t) => t.add(&b)?,
                    None => b,
                });
            }
            t
        } else {
            None
        };
        // Values of a group element with rounding-difference handling: (item, element, exact).
        let mut group_values: Vec<(usize, usize, Decimal)> = Vec::new();
        for (ix, (x, oi)) in items.iter_mut().zip(&order.items).enumerate() {
            if x.free {
                continue;
            }
            // A correction's changed element wins over the order's manual value.
            let manual = extra
                .iter()
                .find(|m| m.item == oi.item && m.condition == step.condition)
                .map(|m| m.rate)
                .or_else(|| oi.manual.iter().find(|m| m.condition == step.condition).map(|m| m.rate));
            if manual.is_some() && ct.manual == ManualRule::NotAllowed {
                return Err(sales_err(SalesRejection::ManualNotAllowed(step.condition.clone())));
            }
            let base = x.base(step.from);
            // Inclusive free goods (SAL-028): the free part of the quantity at 100 %.
            if ct.class == ConditionClass::FreeGoods && manual.is_none() {
                let free = super::freegoods::free_quantity(cfg, &order.sold_to, &x.material, x.quantity, date);
                let value = super::freegoods::value(base, x.quantity, free)?;
                if !value.is_zero() {
                    x.conditions.push(cv(free, value, false));
                }
                continue;
            }
            let found = match manual {
                Some(rate) => Some(Value { rate, currency: None, per: Decimal::ONE, manual: true, record: None }),
                None if ct.manual == ManualRule::Only => None,
                // Cost cumulated from a structure's components into its header (SAL-123).
                None if ct.class == ConditionClass::Cost => super::bom::cumulated_cost(cfg, st, order, oi)?
                    .map_or_else(|| unit_cost(cfg, st, &x.material, oi.plant.as_deref()), |c| Ok(Some(c)))?
                    .map(|c| Value { rate: c, currency: Some(cfg.local_currency.clone()), per: Decimal::ONE, manual: false, record: None }),
                None => record_for(cfg, &step.condition, &order.sold_to, &x.material, date).map(|r| Value {
                    rate: r.rate,
                    currency: r.currency.clone(),
                    per: r.per.unwrap_or(Decimal::ONE),
                    manual: false,
                    record: Some(r.clone()),
                }),
            };
            let Some(v) = found else {
                if step.mandatory {
                    return Err(sales_err(SalesRejection::NoPrice { item: x.item, condition: step.condition.clone() }));
                }
                continue;
            };
            let b = item_bases(cfg, ct, x, Some(oi), base)?;
            let rate = match &v.record {
                Some(r) => record_rate(r, ct, group_total.as_ref().unwrap_or(&b)),
                None => v.rate,
            };
            let mut value = calc(ct.calc, rate, &b, v.per)?;
            // An amount kept in another currency is converted at the pricing date (SAL-027).
            if let Some(c) = v.currency.as_deref().filter(|c| *c != cur && !matches!(ct.calc, Calc::Percent | Calc::PercentIncluded | Calc::PerMille))
            {
                value = translate(cfg, value, c, cur, date)?;
            }
            if value.is_zero() && !step.mandatory {
                continue;
            }
            x.conditions.push(cv(rate, value, v.manual));
            if ct.group && ct.rounding_difference {
                let exact = if matches!(ct.class, ConditionClass::Discount | ConditionClass::FreeGoods) { -value } else { value };
                group_values.push((ix, x.conditions.len() - 1, exact));
            }
        }
        group_rounding(&mut items, &group_values, dd)?;
    }
    Ok(Pricing { date, currency: cur.to_string(), items, rounding: proc.rounding.clone() })
}

/// Group element with rounding-difference handling (SAL-020a): the items' rounded values are
/// brought to the rounded total of their exact values; the difference goes to the item with
/// the largest value (the first of equals).
fn group_rounding(items: &mut [PricedItem], values: &[(usize, usize, Decimal)], dd: u32) -> R<()> {
    if values.len() < 2 {
        return Ok(());
    }
    let mut exact = Decimal::ZERO;
    let mut rounded = Decimal::ZERO;
    let mut largest: Option<(usize, usize, Decimal)> = None;
    for (i, c, e) in values {
        exact = exact.checked_add(*e).ok_or(Rejection::Overflow)?;
        let v = items.get(*i).and_then(|x| x.conditions.get(*c)).map_or(Decimal::ZERO, |c| c.value);
        rounded = rounded.checked_add(v).ok_or(Rejection::Overflow)?;
        if largest.is_none_or(|(_, _, l)| v.abs() > l.abs()) {
            largest = Some((*i, *c, v));
        }
    }
    let diff = round_to(exact, dd).checked_sub(rounded).ok_or(Rejection::Overflow)?;
    if let Some((i, c, _)) = largest.filter(|_| !diff.is_zero()) {
        if let Some(x) = items.get_mut(i).and_then(|x| x.conditions.get_mut(c)) {
            x.value = x.value.checked_add(diff).ok_or(Rejection::Overflow)?;
        }
    }
    Ok(())
}

fn calc(kind: Calc, rate: Decimal, b: &Bases, per: Decimal) -> R<Decimal> {
    let per = if per.is_zero() { Decimal::ONE } else { per };
    let h = Decimal::ONE_HUNDRED;
    let base = b.value;
    let per_unit = |n: Decimal| -> R<Decimal> { div(mul(rate, n)?, per) };
    Ok(match kind {
        Calc::Percent => div(mul(base, rate)?, h)?,
        Calc::Fixed => rate,
        Calc::PerQuantity => per_unit(b.quantity)?,
        Calc::PerWeight => per_unit(b.gross_weight)?,
        Calc::PerMille => div(mul(base, rate)?, Decimal::ONE_THOUSAND)?,
        Calc::PerNetWeight => per_unit(b.net_weight)?,
        Calc::PerVolume => per_unit(b.volume)?,
        Calc::PerDistance => per_unit(b.distance)?,
        Calc::PerShippingUnit => per_unit(b.shipping_units)?,
        Calc::PerPeriod(u) => match b.period {
            Some((from, to)) => per_unit(mul(b.quantity, periods(u, from, to)?)?)?,
            None => Decimal::ZERO,
        },
        Calc::PercentIncluded => {
            // A percentage included in the base: the base is (100 + rate)% of the net, so a
            // rate of -100 or less has no net value; it is refused rather than dividing by zero.
            if rate <= -h {
                return Err(sales_err(SalesRejection::InvalidRate(rate)));
            }
            let net = div(mul(base, h)?, h.checked_add(rate).ok_or(Rejection::Overflow)?)?;
            net.checked_sub(base).ok_or(Rejection::Overflow)?
        }
    })
}

/// Sales account derivation: the access levels are tried in order (most specific first);
/// at each level an entry must match the key and exactly the fields the level uses.
pub fn account_rule<'a>(cfg: &'a Config, key: &str, cg: Option<&str>, mg: Option<&str>, org: Option<&str>) -> R<&'a SalesAccountRule> {
    let default = [
        AccessLevel { customer_group: true, material_group: true, sales_org: false },
        AccessLevel { customer_group: true, material_group: false, sales_org: false },
        AccessLevel { customer_group: false, material_group: true, sales_org: false },
        AccessLevel::default(),
    ];
    let levels: &[AccessLevel] = if cfg.sales.access.is_empty() { &default } else { &cfg.sales.access };
    for lv in levels {
        if (lv.customer_group && cg.is_none()) || (lv.material_group && mg.is_none()) || (lv.sales_org && org.is_none()) {
            continue;
        }
        let (c, m, o) = (cg.filter(|_| lv.customer_group), mg.filter(|_| lv.material_group), org.filter(|_| lv.sales_org));
        let found = cfg
            .sales
            .account_rules
            .iter()
            .find(|r| r.key == key && r.customer_group.as_deref() == c && r.material_group.as_deref() == m && r.sales_org.as_deref() == o);
        if let Some(r) = found {
            return Ok(r);
        }
    }
    Err(sales_err(SalesRejection::NoSalesAccount {
        key: key.to_string(),
        customer_group: cg.map(str::to_string),
        material_group: mg.map(str::to_string),
    }))
}

/// Account of an account key for a payer and material.
pub fn sales_account<'a>(cfg: &'a Config, key: &str, payer: &str, material: &str, org: Option<&str>) -> R<&'a SalesAccountRule> {
    let cg = customer_sales(cfg, payer).and_then(|c| c.account_group.as_deref());
    let mg = material_sales(cfg, material).and_then(|m| m.account_group.as_deref());
    account_rule(cfg, key, cg, mg, org)
}
