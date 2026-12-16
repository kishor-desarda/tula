//! Resource-related billing (PROJ-107…PROJ-111).
//!
//! The costs posted on a billing element and the elements below it, up to a date, are grouped
//! by the profile's rules (sets of source cost types) into billing items priced at cost plus
//! the rule's markup. The run creates a sales order (billing request) for the customer whose
//! items carry the billing element, so the sales billing posts revenue on it; each cost source
//! keeps how much of it was billed or rejected, so no cost is offered twice.

use super::*;
use crate::engine::round_to;
use crate::sales::{ManualCondition, OrderItem, SalesOrder};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RrbRule {
    /// Source cost types (primary elements or activity-allocation elements).
    pub sources: BTreeSet<String>,
    /// Sales material of the billing item.
    pub material: String,
    /// Markup on cost in percent.
    #[serde(default)]
    pub markup_percent: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RrbProfile {
    pub rules: Vec<RrbRule>,
    /// Manual price condition of the billing items.
    pub condition: String,
    /// Item type of the billing items.
    pub category: String,
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub tax_code: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceBilling {
    pub date: Date,
    /// Billing element.
    pub element: String,
    pub profile: String,
    pub sold_to: String,
    /// Costs posted up to this date are billed.
    pub upto: Date,
    /// Cost per source element not to be billed (written off; never offered again).
    #[serde(default)]
    pub reject: BTreeMap<String, Decimal>,
    /// Source elements postponed to a later run.
    #[serde(default)]
    pub postpone: BTreeSet<String>,
}

/// Cost per source element posted on the element's subtree up to a date.
pub fn costs(cfg: &Config, st: &State, element: &str, upto: Date) -> BTreeMap<String, Decimal> {
    let sub = controlling::subtree(cfg, element);
    let mut out: BTreeMap<String, Decimal> = BTreeMap::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date > upto {
            continue;
        }
        let (rec, sign) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), Decimal::ONE),
            (None, Some(o)) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), -Decimal::ONE),
            _ => (None, Decimal::ONE),
        };
        let Some(rec) = rec else { continue };
        for e in rec.entries.iter().filter(|e| !e.statistical && !e.settled && matches!(&e.object, Obj::Wbs(w) if sub.contains(w))) {
            if cfg.controlling.cost_elements.get(&e.element).is_some_and(|c| c.category.revenue()) {
                continue;
            }
            *out.entry(e.element.clone()).or_default() += e.local * sign;
        }
    }
    out.retain(|_, v| !v.is_zero());
    out
}

/// Cost of a source still open for billing on a billing element.
pub fn open(cfg: &Config, st: &State, element: &str, source: &str, upto: Date) -> Decimal {
    let posted = costs(cfg, st, element, upto).get(source).copied().unwrap_or_default();
    let done: Decimal = [RrbState::Billed, RrbState::Rejected]
        .iter()
        .map(|s| st.projects.rrb.get(&(element.to_string(), source.to_string(), *s)).copied().unwrap_or_default())
        .sum();
    posted - done
}

pub(crate) fn bill(cfg: &Config, st: &State, b: &ResourceBilling) -> R<Draft> {
    element(cfg, &b.element)?;
    if !cfg.controlling.projects.get(&b.element).is_some_and(|m| m.billing) {
        return Err(err(ProjectsRejection::Invalid("resource-related billing needs a billing element")));
    }
    allowed(cfg, st, &b.element, Business::Billing)?;
    let p = cfg
        .projects
        .rrb_profiles
        .get(&b.profile)
        .ok_or_else(|| err(ProjectsRejection::Unknown { what: "resource-related billing profile", id: b.profile.clone() }))?;
    let dp = controlling::dl(cfg)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::ResourceBilling);
    let mut items = Vec::new();
    for (src, amount) in &b.reject {
        let o = open(cfg, st, &b.element, src, b.upto);
        if *amount <= Decimal::ZERO || *amount > o {
            return Err(err(ProjectsRejection::Invalid("rejected cost must be positive and not above the open cost")));
        }
        rec.rrb.push(RrbDelta { element: b.element.clone(), source: src.clone(), state: RrbState::Rejected, cost: *amount, value: Decimal::ZERO });
    }
    // A source belongs to the first rule that lists it: it is billed once per run.
    let mut taken: BTreeSet<&String> = BTreeSet::new();
    for (i, rule) in p.rules.iter().enumerate() {
        let mut cost = Decimal::ZERO;
        for src in rule.sources.iter().filter(|s| !b.postpone.contains(*s)) {
            if !taken.insert(src) {
                continue;
            }
            let o = open(cfg, st, &b.element, src, b.upto).checked_sub(b.reject.get(src).copied().unwrap_or_default()).ok_or(Rejection::Overflow)?;
            // Nothing open, or more billed than posted up to the cut-off (an earlier cut-off
            // than a previous run, or cost reversed after billing): no item, never a credit.
            if o <= Decimal::ZERO {
                continue;
            }
            let value = round_to(o * (Decimal::ONE_HUNDRED + rule.markup_percent) / Decimal::ONE_HUNDRED, dp);
            rec.rrb.push(RrbDelta { element: b.element.clone(), source: src.clone(), state: RrbState::Billed, cost: o, value });
            cost += o;
        }
        if cost.is_zero() {
            continue;
        }
        let price = round_to(cost * (Decimal::ONE_HUNDRED + rule.markup_percent) / Decimal::ONE_HUNDRED, dp);
        items.push(OrderItem {
            item: u32::try_from(10 * (i + 1)).unwrap_or(10),
            material: rule.material.clone(),
            quantity: Decimal::ONE,
            category: p.category.clone(),
            plant: p.plant.clone(),
            tax_code: p.tax_code.clone(),
            manual: vec![ManualCondition { condition: p.condition.clone(), rate: price }],
            wbs: Some(b.element.clone()),
            ..OrderItem::default()
        });
    }
    if items.is_empty() {
        if rec.rrb.is_empty() {
            return Err(err(ProjectsRejection::NothingToBill(b.element.clone())));
        }
        // Only rejections: a project document without a billing request.
        let mut d = draft(cfg, b.date, format!("Resource-related billing: costs rejected on {}", b.element), rec)?;
        d.event = true;
        return Ok(d);
    }
    let order = SalesOrder { date: b.date, sold_to: b.sold_to.clone(), currency: cfg.local_currency.clone(), items, ..SalesOrder::default() };
    let mut d = crate::sales::billing::order(cfg, st, &order)?;
    d.projects = Some(rec);
    d.text = format!("Resource-related billing request {} up to {}", b.element, b.upto);
    Ok(d)
}

/// Simulation of a resource-related billing run (PROJ-111): the billing items (material, price)
/// the run would create, without posting anything.
pub fn simulate(cfg: &Config, st: &State, b: &ResourceBilling) -> R<Vec<(String, Decimal)>> {
    let d = bill(cfg, st, b)?;
    Ok(match d.sales {
        Some(crate::sales::SalesRecord::Order(o)) => {
            o.order.items.iter().map(|i| (i.material.clone(), i.manual.first().map(|m| m.rate).unwrap_or_default())).collect()
        }
        _ => Vec::new(),
    })
}

/// Cancellation of a resource-related billing request (PROJ-109).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelResourceBilling {
    /// Document (billing request) of the resource-related billing run.
    pub request: String,
    pub date: Date,
}

/// Cancel a billing request whose billing is undone (nothing billed on it, or every invoice
/// cancelled): the costs it billed or rejected are open again, and the request can no longer
/// be billed.
pub(crate) fn cancel(cfg: &Config, st: &State, c: &CancelResourceBilling) -> R<Draft> {
    let doc = st.documents.get(&c.request).ok_or_else(|| Rejection::DocumentNotFound(c.request.clone()))?;
    let rec = doc
        .projects
        .as_deref()
        .filter(|r| r.kind == ProjectsKind::ResourceBilling)
        .ok_or(err(ProjectsRejection::Invalid("the document is not a resource-related billing")))?;
    if st.projects.rrb_cancelled.contains(&c.request) {
        return Err(err(ProjectsRejection::Invalid("the resource-related billing is already cancelled")));
    }
    if st.sales.orders.get(&c.request).is_some_and(|o| o.items.values().any(|i| !i.billed.is_zero())) {
        return Err(err(ProjectsRejection::Invalid("the billing request is billed: cancel its billing document first")));
    }
    let mut out = ProjectsRecord::new(ProjectsKind::RrbCancellation);
    for r in &rec.rrb {
        allowed(cfg, st, &r.element, Business::Billing)?;
        out.rrb.push(RrbDelta { cost: -r.cost, value: -r.value, ..r.clone() });
    }
    out.rrb_cancelled.push(c.request.clone());
    let mut d = draft(cfg, c.date, format!("Resource-related billing {} cancelled", c.request), out)?;
    d.event = true;
    Ok(d)
}

/// Sales value of the costs on a billing element's subtree up to a period that are neither
/// billed nor rejected, priced by the profile's rules (PROJ-112: revenue-based project result valuation
/// of resource-related contracts).
pub fn unbilled_value(cfg: &Config, st: &State, element: &str, profile: &RrbProfile, upto: (i32, u32), dp: u32) -> Decimal {
    let sub = controlling::subtree(cfg, element);
    let mut posted: BTreeMap<&str, Decimal> = BTreeMap::new();
    for ((o, fy, p, el), v) in &st.controlling.values {
        let Obj::Wbs(w) = o else { continue };
        if sub.contains(w) && (*fy, *p) <= upto {
            *posted.entry(el.as_str()).or_default() += v.local;
        }
    }
    let mut value = Decimal::ZERO;
    for rule in &profile.rules {
        for src in &rule.sources {
            let done: Decimal = [RrbState::Billed, RrbState::Rejected]
                .iter()
                .map(|s| st.projects.rrb.get(&(element.to_string(), src.clone(), *s)).copied().unwrap_or_default())
                .sum();
            let open = posted.get(src.as_str()).copied().unwrap_or_default() - done;
            if open > Decimal::ZERO {
                let factor = (Decimal::ONE_HUNDRED + rule.markup_percent) / Decimal::ONE_HUNDRED;
                value += round_to(open.checked_mul(factor).unwrap_or_default(), dp);
            }
        }
    }
    value
}
