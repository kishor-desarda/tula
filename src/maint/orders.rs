//! Technical objects, installations, maintenance orders and plan calls (MNT-001..MNT-016,
//! MNT-020..MNT-022, MNT-059).

use super::*;
use crate::controlling::{Distribution, OrderKind, OrderMaster};
use crate::engine::{fiscal, mul, round_to};

/// Cost centre, profit centre and asset of a technical object on a date: the object's own
/// values, completed from the location the equipment is installed at on that date and from
/// the superior locations (MNT-001..MNT-003).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Receivers {
    pub cost_center: Option<String>,
    pub profit_center: Option<String>,
    pub asset: Option<String>,
}

pub fn receivers(cfg: &Config, st: &State, id: &str, date: Date) -> R<Receivers> {
    let o = object(cfg, id)?;
    let mut r = Receivers { cost_center: o.cost_center.clone(), profit_center: o.profit_center.clone(), asset: o.asset.clone() };
    let mut next = match o.kind {
        ObjectKind::Equipment => st.maint.location_on(id, date).map(str::to_string),
        ObjectKind::Location => o.parent.clone(),
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    while let Some(l) = next {
        if !seen.insert(l.clone()) {
            break;
        }
        let Some(lo) = cfg.maint.objects.get(&l) else { break };
        if r.cost_center.is_none() {
            r.cost_center = lo.cost_center.clone();
        }
        if r.profit_center.is_none() {
            r.profit_center = lo.profit_center.clone();
        }
        if r.asset.is_none() && o.kind == ObjectKind::Location {
            r.asset = lo.asset.clone();
        }
        next = lo.parent.clone();
    }
    Ok(r)
}

/// MNT-004: the object's company is the company's, its asset exists in the register.
fn check_object<'a>(cfg: &'a Config, id: &str) -> R<&'a TechnicalObject> {
    let o = object(cfg, id)?;
    if o.company.as_ref().is_some_and(|c| *c != cfg.company) {
        return Err(rule(id, "the technical object belongs to another company"));
    }
    if let Some(a) = &o.asset {
        if !cfg.assets.assets.contains_key(a) {
            return Err(rule(a.clone(), "the asset of the technical object is not in the asset register"));
        }
    }
    Ok(o)
}

pub(super) fn install(cfg: &Config, st: &State, x: &Install) -> R<Draft> {
    let e = check_object(cfg, &x.equipment)?;
    if e.kind != ObjectKind::Equipment {
        return Err(rule(x.equipment.clone(), "only equipment is installed"));
    }
    if check_object(cfg, &x.location)?.kind != ObjectKind::Location {
        return Err(rule(x.location.clone(), "equipment is installed at a functional location"));
    }
    history_order(st, &x.equipment, x.date)?;
    if st.maint.location_on(&x.equipment, x.date) == Some(x.location.as_str()) {
        return Err(rule(x.equipment.clone(), "the equipment is already installed there"));
    }
    let ev = MaintEvent::Installed { equipment: x.equipment.clone(), location: x.location.clone(), date: x.date };
    record(cfg, x.date, format!("Install {} at {}", x.equipment, x.location), vec![ev])
}

pub(super) fn dismantle(cfg: &Config, st: &State, x: &Dismantle) -> R<Draft> {
    history_order(st, &x.equipment, x.date)?;
    if st.maint.location_on(&x.equipment, x.date).is_none() {
        return Err(rule(x.equipment.clone(), "the equipment is not installed"));
    }
    let ev = MaintEvent::Dismantled { equipment: x.equipment.clone(), date: x.date };
    record(cfg, x.date, format!("Dismantle {}", x.equipment), vec![ev])
}

/// The history is kept in date order: no change before the latest one.
fn history_order(st: &State, eq: &str, date: Date) -> R<()> {
    if st.maint.installations.get(eq).and_then(|h| h.last()).is_some_and(|(d, _)| *d > date) {
        return Err(rule(eq, "a later installation change exists"));
    }
    Ok(())
}

fn order_type<'a>(cfg: &'a Config, id: &str) -> R<&'a OrderType> {
    cfg.maint.order_types.get(id).ok_or_else(|| rule(id, "unknown maintenance order type"))
}

/// Planned costs by value category (MNT-020): own labour at the activity price, stock
/// components at the current price, non-stock material and services at the requisition price.
pub(super) fn planned(
    cfg: &Config,
    st: &State,
    date: Date,
    ops: &[Operation],
    comps: &[Component],
    svcs: &[Service],
) -> R<(BTreeMap<ValueCategory, Decimal>, Vec<Decimal>)> {
    let (fy, _) = fiscal(cfg, date)?;
    let dl = crate::controlling::dl(cfg)?;
    let mut out: BTreeMap<ValueCategory, Decimal> = BTreeMap::new();
    for o in ops {
        if o.hours <= Decimal::ZERO {
            return Err(Rejection::NotPositive("hours"));
        }
        let price = crate::controlling::activity_price(cfg, &o.cost_center, &o.activity, fy)?;
        *out.entry(ValueCategory::Labour).or_default() += round_to(mul(o.hours, price)?, dl);
    }
    let mut prices = Vec::with_capacity(comps.len());
    for c in comps {
        if c.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("component quantity"));
        }
        crate::engine::material(cfg, &c.material)?;
        let have = st.stock_of(&c.material, &c.plant);
        let price = crate::valuation::unit_price(cfg, st, &c.material, &c.plant, &have)?.unwrap_or_default();
        prices.push(price);
        *out.entry(ValueCategory::Material).or_default() += round_to(mul(c.quantity, price)?, dl);
    }
    for s in svcs {
        if s.amount < Decimal::ZERO {
            return Err(Rejection::NotPositive("service amount"));
        }
        crate::engine::check_scale(cfg, &cfg.local_currency, s.amount)?;
        let cat = if s.material { ValueCategory::Material } else { ValueCategory::Service };
        *out.entry(cat).or_default() += s.amount;
    }
    for v in out.values() {
        if v.abs() > crate::engine::MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
    }
    Ok((out, prices))
}

/// Receivers a maintenance order may settle to (MNT-016: no customer, sales order or
/// profitability segment: customer service is billed, not settled).
fn check_rules(cfg: &Config, id: &str, activity: Activity, rules: &[MaintRule], reason: &Option<String>) -> R<()> {
    for r in rules {
        match &r.receiver {
            Receiver::Market(_) | Receiver::SalesOrder { .. } => {
                return Err(rule(id, "a maintenance order is not settled to a customer or profitability segment"))
            }
            Receiver::Asset(a) => {
                if !cfg.assets.assets.contains_key(a) {
                    return Err(rule(a.clone(), "unknown asset receiver"));
                }
                if !activity.capitalisable() {
                    return Err(rule(id, "only overhaul and improvement orders are capitalised"));
                }
                if reason.as_deref().is_none_or(|x| x.trim().is_empty()) {
                    return Err(rule(id, "an asset receiver needs the reason for capitalisation"));
                }
            }
            Receiver::CostCenter(c) => crate::controlling::check_cost_center(cfg, c)?,
            Receiver::Account(_)
            | Receiver::Order(_)
            | Receiver::Wbs(_)
            | Receiver::Material { .. }
            | Receiver::Network(_)
            | Receiver::CostObject(_) => {}
        }
        let (SettleShare::Percent(p) | SettleShare::Amount(p) | SettleShare::Equivalence(p)) = r.share;
        if p < Decimal::ZERO {
            return Err(Rejection::NotPositive("settlement share"));
        }
    }
    Ok(())
}

/// A rule is complete when its plain lines (not by element group) reach 100 % or use
/// equivalence numbers.
pub(super) fn complete(rules: &[MaintRule]) -> bool {
    let plain = || rules.iter().filter(|r| r.elements.is_empty());
    let pct: Decimal = plain().filter_map(|r| if let SettleShare::Percent(p) = r.share { Some(p) } else { None }).sum();
    pct == Decimal::ONE_HUNDRED || plain().any(|r| matches!(r.share, SettleShare::Equivalence(_)))
}

pub(super) fn create(cfg: &Config, st: &State, x: &OrderCreate, call: Option<MaintEvent>) -> R<Draft> {
    let id = x.order.trim();
    if id.is_empty() {
        return Err(rule("", "the order needs a number"));
    }
    if st.maint.orders.contains_key(id) || cfg.controlling.orders.contains_key(id) || st.controlling.production.contains_key(id) {
        return Err(rule(id, "the order number exists"));
    }
    let ot = order_type(cfg, &x.order_type)?;
    if !cfg.controlling.settlement_profiles.contains_key(&ot.settlement_profile) {
        return Err(rule(ot.settlement_profile.clone(), "unknown settlement profile"));
    }
    if let Some(s) = &x.superior {
        order(st, s)?;
    }
    match (ot.kind, &x.refurbishment) {
        (MaintKind::Refurbishment, None) => return Err(rule(id, "a refurbishment order needs its material and valuation types")),
        (MaintKind::Refurbishment, Some(rf)) => {
            let split = cfg.inventory.split.get(&rf.material).ok_or_else(|| rule(rf.material.clone(), "the spare is not valued by condition"))?;
            for t in [&rf.issue_type, &rf.receipt_type] {
                if !split.types.contains_key(t) {
                    return Err(rule(t.clone(), "unknown valuation type"));
                }
            }
        }
        (_, Some(_)) => return Err(rule(id, "only refurbishment orders carry refurbishment data")),
        _ => {}
    }
    if ot.kind == MaintKind::Overhaul && !x.activity.capitalisable() {
        return Err(rule(id, "an overhaul order needs the activity overhaul or improvement"));
    }
    let recv = match &x.object {
        Some(o) => {
            check_object(cfg, o)?;
            receivers(cfg, st, o, x.date)?
        }
        None if ot.kind == MaintKind::Refurbishment => Receivers::default(),
        None => return Err(rule(id, "the order needs a technical object")),
    };
    let (mut ops, mut comps, mut svcs) = (Vec::new(), Vec::new(), Vec::new());
    if let Some(t) = &x.task_list {
        let tl = cfg.maint.task_lists.get(t).ok_or_else(|| rule(t.clone(), "unknown task list"))?;
        ops.extend(tl.operations.iter().cloned());
        comps.extend(tl.components.iter().cloned());
        svcs.extend(tl.services.iter().cloned());
    }
    ops.extend(x.operations.iter().cloned());
    comps.extend(x.components.iter().cloned());
    svcs.extend(x.services.iter().cloned());
    let (plan, prices) = planned(cfg, st, x.date, &ops, &comps, &svcs)?;
    for v in x.estimated.values() {
        if *v < Decimal::ZERO {
            return Err(Rejection::NotPositive("estimated cost"));
        }
        crate::engine::check_scale(cfg, &cfg.local_currency, *v)?;
    }
    // MNT-012: the default rule from the object and the order type.
    let rules = if !x.settlement.is_empty() {
        x.settlement.clone()
    } else if let Some(s) = &x.superior {
        vec![MaintRule::full(Receiver::Order(s.clone()))]
    } else {
        let r = match (ot.kind, &x.refurbishment) {
            (MaintKind::Refurbishment, Some(rf)) => {
                Receiver::Material { material: rf.material.clone(), plant: crate::valuation::type_key(&rf.plant, &rf.receipt_type) }
            }
            (MaintKind::Overhaul, _) => Receiver::Asset(recv.asset.clone().ok_or_else(|| rule(id, "the technical object has no asset"))?),
            _ => Receiver::CostCenter(recv.cost_center.clone().ok_or_else(|| rule(id, "the technical object has no cost centre"))?),
        };
        vec![MaintRule::full(r)]
    };
    check_rules(cfg, id, x.activity, &rules, &x.capitalise_reason)?;
    let by_group = rules.iter().any(|r| !r.elements.is_empty());
    let settlement: Vec<Distribution> = if by_group {
        Vec::new()
    } else {
        rules.iter().map(|r| Distribution { receiver: r.receiver.clone(), share: r.share, kind: r.kind, from: None, to: None }).collect()
    };
    let mut budget = x.budget.clone().unwrap_or_default();
    if x.budget.is_some() && budget.profile.is_none() {
        budget.profile = ot.budget_profile.clone();
    }
    let master = OrderMaster {
        description: x.description.clone(),
        kind: OrderKind::Maintenance,
        statistical: false,
        cost_center: recv.cost_center.clone(),
        profit_center: recv.profit_center.clone(),
        budget,
        settlement,
        settlement_profile: Some(ot.settlement_profile.clone()),
        costing_sheet: ot.costing_sheet.clone(),
    };
    let o = MaintOrder {
        order: id.to_string(),
        order_type: x.order_type.clone(),
        kind: ot.kind,
        activity: x.activity,
        object: x.object.clone(),
        created: x.date,
        superior: x.superior.clone(),
        operations: ops,
        components: comps,
        component_prices: prices,
        services: svcs,
        planned: plan,
        estimated: x.estimated.clone(),
        rules,
        master,
        capitalise_reason: x.capitalise_reason.clone(),
        refurbishment: x.refurbishment.clone(),
    };
    let mut events = Vec::new();
    events.extend(call);
    events.push(MaintEvent::Order(Box::new(o)));
    record(cfg, x.date, format!("Maintenance order {id}: {}", x.description), events)
}

/// Date `months` after `start` (day kept, capped at the month's end).
pub fn add_months(start: Date, months: u32) -> Date {
    let total = i64::from(start.y) * 12 + i64::from(start.m) - 1 + i64::from(months);
    let y = i32::try_from(total.div_euclid(12)).unwrap_or(start.y);
    let m = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(start.m);
    Date::new(y, m, start.d.min(Date::days_in_month(y, m)))
}

/// Due dates of a plan from `from` to `to` (both inclusive): scheduling (MNT-015).
pub fn due_dates(cfg: &Config, plan: &str, from: Date, to: Date) -> Vec<Date> {
    let Some(p) = cfg.maint.plans.get(plan) else { return Vec::new() };
    let mut out = Vec::new();
    if p.cycle_months == 0 {
        return out;
    }
    let mut k = 0u32;
    while let Some(months) = k.checked_mul(p.cycle_months) {
        let d = add_months(p.start, months);
        if d > to || out.len() > 1200 {
            break;
        }
        if d >= from {
            out.push(d);
        }
        let Some(n) = k.checked_add(1) else { break };
        k = n;
    }
    out
}

pub(super) fn plan_call(cfg: &Config, st: &State, x: &PlanCall) -> R<Draft> {
    let p = cfg.maint.plans.get(&x.plan).ok_or_else(|| rule(x.plan.clone(), "unknown maintenance plan"))?;
    if p.schedule.is_some() {
        return Err(rule(x.plan.clone(), "a scheduled plan is called by the scheduling run or a manual call"));
    }
    if !due_dates(cfg, &x.plan, x.due, x.due).contains(&x.due) {
        return Err(rule(x.plan.clone(), "the date is not a due date of the plan"));
    }
    if st.maint.calls.contains_key(&(x.plan.clone(), x.due)) {
        return Err(rule(x.plan.clone(), "the plan was already called for this date"));
    }
    if order_type(cfg, &p.order_type)?.kind != MaintKind::Preventive {
        return Err(rule(p.order_type.clone(), "a plan calls preventive orders"));
    }
    let c = OrderCreate {
        order: x.order.clone(),
        order_type: p.order_type.clone(),
        activity: p.activity,
        object: Some(p.object.clone()),
        date: x.date,
        description: format!("Plan {} due {}-{:02}-{:02}", x.plan, x.due.y, x.due.m, x.due.d),
        task_list: Some(p.task_list.clone()),
        ..OrderCreate::default()
    };
    create(cfg, st, &c, Some(MaintEvent::PlanCalled { plan: x.plan.clone(), due: x.due, order: x.order.clone() }))
}

/// Budget availability control with commitments (MNT-022): actual costs plus commitments plus
/// the new commitment against the order's budget; the error tolerance refuses.
pub(super) fn budget_check(cfg: &Config, st: &State, o: &MaintOrder, date: Date, extra: Decimal) -> R<()> {
    let b = &o.master.budget;
    let Some(pid) = &b.profile else { return Ok(()) };
    let p = cfg.controlling.budget_profiles.get(pid).ok_or_else(|| rule(pid.clone(), "unknown budget settings"))?;
    let (fy, _) = fiscal(cfg, date)?;
    let year = if p.annual { Some(fy) } else { None };
    let budget = if p.annual { b.annual.get(&fy).copied().unwrap_or_default() } else { b.overall.unwrap_or_default() };
    let obj = Obj::order(&o.order);
    let assigned = st.controlling.assigned(&obj, year, &p.exempt) + report::commitment(cfg, st, &o.order) + extra;
    if extra <= Decimal::ZERO {
        return Ok(());
    }
    let usage = if budget.is_zero() { Decimal::MAX } else { assigned * Decimal::ONE_HUNDRED / budget };
    let hit = p.tolerances.iter().filter(|t| usage > t.percent).max_by_key(|t| t.percent);
    if hit.is_some_and(|t| t.action == crate::controlling::BudgetAction::Error) {
        return Err(Rejection::Controlling(crate::controlling::ControllingRejection::BudgetExceeded { object: obj, budget, assigned }));
    }
    Ok(())
}

/// Release of a maintenance order: complete rule (MNT-012), reservations within budget (MNT-022).
pub(super) fn release_check(cfg: &Config, st: &State, o: &MaintOrder) -> R<()> {
    if !complete(&o.rules) {
        return Err(rule(o.order.clone(), "the settlement rule is incomplete: release refused"));
    }
    let dl = crate::controlling::dl(cfg)?;
    let mut reserved = Decimal::ZERO;
    for (c, p) in o.components.iter().zip(o.component_prices.iter()) {
        reserved += round_to(mul(c.quantity, *p)?, dl);
    }
    budget_check(cfg, st, o, o.created, reserved)
}

/// Purchase-order lines assigned to a maintenance order (MNT-013, MNT-022, MNT-023): the order
/// must be released and not technically complete; the new commitment within the budget.
pub(super) fn purchase_check(cfg: &Config, st: &State, p: &crate::logistics::PurchaseOrder) -> R<()> {
    let mut extra: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &p.lines {
        let Some(id) = l.account_assignment.as_ref().and_then(|a| a.object.as_ref()) else { continue };
        if !st.maint.orders.contains_key(id) {
            continue;
        }
        match status(st, id) {
            Status::Released => {}
            Status::Created => return Err(rule(id.clone(), "the maintenance order is not released")),
            Status::TechnicallyComplete | Status::Closed => return Err(rule(id.clone(), "no new purchase orders after technical completion")),
        }
        let key = crate::logistics::line_key(&p.po, l.item);
        let before = st.logistics.order_line(&key).map(|(o, x)| report::line_open(cfg, st, o, x)).unwrap_or_default();
        let after = report::line_value(cfg, p, l, l.quantity);
        *extra.entry(id.clone()).or_default() += after - before;
    }
    for (id, e) in extra {
        budget_check(cfg, st, order(st, &id)?, p.date, e)?;
    }
    Ok(())
}
