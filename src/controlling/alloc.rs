//! Allocation cost module (B18-B23, B57, B61) and the ledger adjustment for cost-accounting
//! flows that cross a profit centre or segment (B50).
//!
//! Assessment, distribution, direct activity allocation, reposting and the revaluation of
//! activity allocations at the actual price move values between cost objects only: their
//! documents carry cost entries and no ledger lines, unless sender and receiver belong to
//! different profit centres or segments. Then the ledger gets the same movement by profit
//! centre (debit at the receiver's, credit at the sender's), on the original account for
//! distribution and reposting and on the transaction's reconciliation account otherwise.

use super::*;
use crate::engine::{account, div, mul, round_to, share, MAX_AMOUNT};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AllocKind {
    /// Sender credited with an assessment element; primary accounts stay on the sender.
    #[default]
    Assessment,
    /// Primary elements move to the receivers unchanged.
    Distribution,
}

/// Tracing factor of a segment (B18, B57).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tracing {
    /// Fixed percentages, one per receiver; below 100 % the rest stays on the sender.
    Fixed(Vec<Decimal>),
    /// Fixed portions (ratios), one per receiver.
    Portions(Vec<Decimal>),
    /// Statistical quantity of the receivers in the period.
    KeyFigure(String),
    /// Values the receivers have on these elements in the period.
    Posted(BTreeSet<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocReceiver {
    pub object: Obj,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub name: String,
    pub senders: Vec<String>,
    /// Sender elements; empty = every element with a value.
    #[serde(default)]
    pub elements: BTreeSet<String>,
    /// Share of the sender values sent, in percent (default 100).
    #[serde(default = "hundred")]
    pub percent: Decimal,
    /// Assessment element (assessment cycles).
    #[serde(default)]
    pub assessment_element: Option<String>,
    pub receivers: Vec<AllocReceiver>,
    pub tracing: Tracing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub kind: AllocKind,
    pub segments: Vec<Segment>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allocate {
    pub cycle: String,
    pub date: Date,
}

/// Direct activity allocation (B21): quantity x plan price from a cost centre to a receiver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityAllocation {
    pub date: Date,
    pub cost_center: String,
    pub activity: String,
    pub receiver: Obj,
    pub quantity: Decimal,
}

/// Manual reposting of primary costs between cost objects (B20).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reposting {
    pub date: Date,
    pub from: Obj,
    pub to: Obj,
    pub element: String,
    pub amount: Decimal,
}

/// Actual activity price of a cost centre for a fiscal year and revaluation of the year's
/// allocations at that price (B22, B61).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceRevaluation {
    pub cost_center: String,
    pub activity: String,
    pub date: Date,
}

/// Profit centre of a cost object on a date: the cost-module master data, else the profit
/// centre of the (order's) cost centre in the ledger-dimension master data.
fn profit_center_at(cfg: &Config, st: &State, o: &Obj, date: Date) -> Option<String> {
    if let Some(pc) = profit_center_of(cfg, st, o) {
        return Some(pc);
    }
    let cc = match o {
        Obj::CostCenter(c) => Some(c.as_str()),
        Obj::Order(id) if !st.controlling.production.contains_key(id) => cfg.controlling.orders.get(id).and_then(|m| m.cost_center.as_deref()),
        _ => None,
    }?;
    crate::dims::profit_center_of_cost_center(cfg, cc, date)
}

/// Segment of a cost object: the cost-module master data, else the segment of its profit
/// centre in the ledger-dimension master data.
fn segment_of(cfg: &Config, st: &State, o: &Obj, pc: Option<&str>) -> Option<String> {
    let own = match o {
        Obj::CostCenter(c) => cfg.controlling.cost_centers.get(c).and_then(|x| x.segment.clone()),
        Obj::Market(m) => m.get("segment").cloned(),
        _ => profit_center_of(cfg, st, o).and_then(|pc| {
            cfg.controlling.cost_centers.values().find(|c| c.profit_center.as_deref() == Some(pc.as_str())).and_then(|c| c.segment.clone())
        }),
    };
    own.or_else(|| pc.and_then(|p| cfg.dims.profit_centers.get(p)).and_then(|p| p.segment.clone()))
}

/// Ledger lines of a cost-accounting flow from `from` to `to` when it crosses a profit centre
/// or segment (B50): debit at the receiver's profit centre, credit at the sender's. The lines
/// carry the profit centre and segment in their ledger-dimension fields, so the profit-centre
/// and segment balances move with the costs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn crossing(
    cfg: &Config,
    st: &State,
    date: Date,
    kind: ControllingKind,
    from: &Obj,
    to: &Obj,
    element: &str,
    amt: (Decimal, Decimal),
) -> R<Vec<Line>> {
    let (pf, pt) = (profit_center_at(cfg, st, from, date), profit_center_at(cfg, st, to, date));
    let (sf, sg) = (segment_of(cfg, st, from, pf.as_deref()), segment_of(cfg, st, to, pt.as_deref()));
    let crosses = (pf.is_some() && pt.is_some() && pf != pt) || (sf.is_some() && sg.is_some() && sf != sg);
    // Functional areas (company option): the account the flow reaches the ledger on decides
    // first, then the cost centre of each side.
    let ledger_account = |k: ControllingKind| match k {
        ControllingKind::Distribution | ControllingKind::Reposting => Some(element.to_string()),
        k => cfg.controlling.reconciliation_accounts.get(&k).cloned(),
    };
    let (ff, ft) = match ledger_account(kind) {
        Some(a) if cfg.controlling.reconcile_functional_area && crate::dims::func::active(cfg) => {
            (functional_area_at(cfg, st, &a, from, date), functional_area_at(cfg, st, &a, to, date))
        }
        _ => (None, None),
    };
    let crosses_function = ff.is_some() && ft.is_some() && ff != ft;
    if !(crosses || crosses_function) || (amt.0.is_zero() && amt.1.is_zero()) {
        return Ok(Vec::new());
    }
    let acc = ledger_account(kind).ok_or_else(|| err(ControllingRejection::NotConfigured("reconciliation account")))?;
    account(cfg, &acc)?;
    let mut dr = ledger_line(&acc, amt.0, amt.1, None);
    let mut cr = ledger_line(&acc, -amt.0, -amt.1, None);
    // The original account of a distribution carries the cost objects (it is a primary
    // element); a reconciliation account carries only the profit centres.
    if matches!(kind, ControllingKind::Distribution | ControllingKind::Reposting) {
        cost_object_on(&mut dr, to);
        cost_object_on(&mut cr, from);
    }
    set_profit_center(&mut dr, pt.as_deref(), sg.as_deref());
    set_profit_center(&mut cr, pf.as_deref(), sf.as_deref());
    if crosses_function {
        dr.functional_area = ft;
        cr.functional_area = ff;
    }
    Ok(vec![dr, cr])
}

/// Cost centre behind a cost object: the cost centre itself, or the responsible cost centre
/// of an internal order.
fn cost_center_behind(cfg: &Config, st: &State, o: &Obj) -> Option<String> {
    match o {
        Obj::CostCenter(c) => Some(c.clone()),
        Obj::Order(id) if !st.controlling.production.contains_key(id) => cfg.controlling.orders.get(id).and_then(|m| m.cost_center.clone()),
        _ => None,
    }
}

/// Functional area of one side of a flow on a ledger account (B50): the account's functional
/// area, else the one of the object's cost centre valid on the date; none for objects without
/// a cost centre or a cost centre unknown to the ledger-dimension master data.
fn functional_area_at(cfg: &Config, st: &State, account: &str, o: &Obj, date: Date) -> Option<String> {
    let cc = cost_center_behind(cfg, st, o);
    crate::dims::func::functional_area_of(cfg, account, cc.as_deref(), date).ok().flatten()
}

fn cost_object_on(l: &mut Line, o: &Obj) {
    match o {
        Obj::CostCenter(c) => l.cost_center = Some(c.clone()),
        other => l.controlling = settle::sender_assign(other),
    }
}

/// Profit centre and segment of a ledger line (the dims fields of the line).
fn set_profit_center(l: &mut Line, pc: Option<&str>, segment: Option<&str>) {
    l.profit_center = pc.map(str::to_string);
    l.segment = segment.map(str::to_string);
    l.text = Some(format!("profit centre {} segment {}", pc.unwrap_or("-"), segment.unwrap_or("-")));
}

pub(crate) fn check_receiver(cfg: &Config, st: &State, o: &Obj) -> R<()> {
    match o {
        Obj::CostCenter(c) => {
            check_cost_center(cfg, c)?;
            if cfg.controlling.cost_centers.get(c).is_some_and(|x| x.lock_secondary) {
                return Err(err(ControllingRejection::StatusForbids { object: o.clone(), status: "locked for secondary costs" }));
            }
            Ok(())
        }
        Obj::Order(id) if st.controlling.production.contains_key(id) => Ok(()),
        Obj::Order(id) => order_master_any(cfg, st, id).map(|_| ()),
        Obj::Wbs(w) => wbs_master(cfg, w).map(|_| ()),
        Obj::Market(_) => Ok(()),
    }
}

/// Weights of the receivers of a segment.
fn weights(st: &State, s: &Segment, fy: i32, period: u32) -> R<(Vec<Decimal>, bool)> {
    let n = s.receivers.len();
    let w: Vec<Decimal> = match &s.tracing {
        Tracing::Fixed(p) | Tracing::Portions(p) => {
            if p.len() != n {
                return Err(err(ControllingRejection::NoTracingFactor(s.name.clone())));
            }
            p.clone()
        }
        Tracing::KeyFigure(k) => s
            .receivers
            .iter()
            .map(|r| st.controlling.key_figures.get(&(r.object.clone(), k.clone(), fy, period)).copied().unwrap_or_default())
            .collect(),
        Tracing::Posted(els) => s
            .receivers
            .iter()
            .map(|r| st.controlling.in_period(&r.object, fy, period).iter().filter(|(e, _)| els.contains(*e)).map(|(_, v)| v.local).sum())
            .collect(),
    };
    let checked_sum = |v: &[Decimal]| v.iter().try_fold(Decimal::ZERO, |s, x| s.checked_add(*x)).ok_or(Rejection::Overflow);
    let total = checked_sum(w.as_slice())?;
    if total <= Decimal::ZERO || w.iter().any(|x| *x < Decimal::ZERO) {
        return Err(err(ControllingRejection::NoTracingFactor(s.name.clone())));
    }
    match &s.tracing {
        Tracing::Fixed(p) => {
            let sum = checked_sum(p.as_slice())?;
            if sum > Decimal::ONE_HUNDRED {
                return Err(err(ControllingRejection::NoTracingFactor(s.name.clone())));
            }
            // Percentages of the sender value; complete only at 100 %.
            Ok((p.iter().map(|x| *x / Decimal::ONE_HUNDRED).collect(), sum == Decimal::ONE_HUNDRED))
        }
        _ => Ok((w.iter().map(|x| div(*x, total)).collect::<R<Vec<_>>>()?, true)),
    }
}

/// Distribute (l, g) by fractions; when complete the last receiver takes the rest.
fn by_weights(fr: &[Decimal], complete: bool, l: Decimal, g: Decimal, dl: u32, dg: u32) -> Vec<(Decimal, Decimal)> {
    let mut out = Vec::with_capacity(fr.len());
    let (mut rl, mut rg) = (l, g);
    for (i, f) in fr.iter().enumerate() {
        let (a, b) = if complete && i + 1 == fr.len() { (rl, rg) } else { (round_to(l * f, dl), round_to(g * f, dg)) };
        rl -= a;
        rg -= b;
        out.push((a, b));
    }
    out
}

pub(crate) fn allocate(cfg: &Config, st: &State, a: &Allocate) -> R<Draft> {
    let cycle =
        cfg.controlling.cycles.get(&a.cycle).ok_or_else(|| err(ControllingRejection::Unknown { what: "allocation cycle", id: a.cycle.clone() }))?;
    let (fy, period) = fiscal(cfg, a.date)?;
    if st.controlling.cycle_runs.contains_key(&(a.cycle.clone(), fy, period)) {
        return Err(err(ControllingRejection::AlreadyRun { cycle: a.cycle.clone(), fiscal_year: fy, period }));
    }
    let (dl, dg) = (dl(cfg)?, decimals(cfg, &cfg.group_currency)?);
    let kind = match cycle.kind {
        AllocKind::Assessment => ControllingKind::Assessment,
        AllocKind::Distribution => ControllingKind::Distribution,
    };
    let mut rec = ControllingRecord::new(kind);
    let mut lines = Vec::new();
    for s in &cycle.segments {
        for r in &s.receivers {
            check_receiver(cfg, st, &r.object)?;
        }
        let (fr, complete) = weights(st, s, fy, period)?;
        for sender in &s.senders {
            check_cost_center(cfg, sender)?;
            let from = Obj::cc(sender);
            let vals: Vec<(String, Val)> = st
                .controlling
                .in_period(&from, fy, period)
                .into_iter()
                .filter(|(e, v)| (s.elements.is_empty() || s.elements.contains(e)) && !v.local.is_zero())
                .collect();
            let mut parts: Vec<(String, Decimal, Decimal)> = Vec::new();
            for (e, v) in vals {
                let (l, g) = (
                    round_to(div(mul(v.local, s.percent)?, Decimal::ONE_HUNDRED)?, dl),
                    round_to(div(mul(v.group, s.percent)?, Decimal::ONE_HUNDRED)?, dg),
                );
                parts.push((e, l, g));
            }
            if cycle.kind == AllocKind::Assessment {
                let el = s.assessment_element.clone().ok_or_else(|| err(ControllingRejection::NotConfigured("assessment element")))?;
                let (l, g) = parts.iter().fold((Decimal::ZERO, Decimal::ZERO), |acc, p| (acc.0 + p.1, acc.1 + p.2));
                parts = vec![(el, l, g)];
            }
            for (el, l, g) in parts {
                let shares = by_weights(&fr, complete, l, g, dl, dg);
                let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
                for (r, (x, y)) in s.receivers.iter().zip(shares) {
                    if x.is_zero() && y.is_zero() {
                        continue;
                    }
                    let mut dr = ControllingEntry::new(r.object.clone(), &el, x, y);
                    dr.partner = Some(from.clone());
                    rec.entries.push(dr);
                    lines.extend(crossing(cfg, st, a.date, kind, &from, &r.object, &el, (x, y))?);
                    sl += x;
                    sg += y;
                }
                if !sl.is_zero() || !sg.is_zero() {
                    rec.entries.push(ControllingEntry::new(from.clone(), &el, -sl, -sg));
                }
            }
        }
    }
    if rec.entries.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    rec.events.push(ControllingEvent::CycleRun { cycle: a.cycle.clone(), fiscal_year: fy, period });
    let mut d = draft(cfg, a.date, format!("{:?} cycle {} {fy}/{period}", cycle.kind, a.cycle), rec)?;
    d.lines = lines;
    Ok(d)
}

pub(crate) fn activity_allocation(cfg: &Config, st: &State, a: &ActivityAllocation) -> R<Draft> {
    if a.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("activity quantity"));
    }
    check_cost_center(cfg, &a.cost_center)?;
    check_receiver(cfg, st, &a.receiver)?;
    let (fy, _) = fiscal(cfg, a.date)?;
    let at = activity_type(cfg, &a.activity)?;
    let price = activity_price(cfg, &a.cost_center, &a.activity, fy)?;
    let dt = doc_type(cfg)?;
    if a.quantity > MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let l = round_to(mul(a.quantity, price)?, dl(cfg)?);
    if l.abs() > MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let g = group_of(cfg, &dt, l, a.date)?;
    let from = Obj::cc(&a.cost_center);
    let res = Resource::Activity { cost_center: a.cost_center.clone(), activity: a.activity.clone() };
    let mut rec = ControllingRecord::new(ControllingKind::ActivityAllocation);
    let mut dr = ControllingEntry::new(a.receiver.clone(), &at.element, l, g);
    dr.quantity = a.quantity;
    dr.resource = Some(res.clone());
    dr.partner = Some(from.clone());
    let mut cr = ControllingEntry::new(from.clone(), &at.element, -l, -g);
    cr.quantity = -a.quantity;
    cr.resource = Some(res);
    cr.partner = Some(a.receiver.clone());
    rec.entries.push(dr);
    rec.entries.push(cr);
    let lines = crossing(cfg, st, a.date, ControllingKind::ActivityAllocation, &from, &a.receiver, &at.element, (l, g))?;
    let mut d = draft(cfg, a.date, format!("Activity allocation {} {} x {}", a.cost_center, a.activity, a.quantity), rec)?;
    d.lines = lines;
    Ok(d)
}

pub(crate) fn reposting(cfg: &Config, st: &State, a: &Reposting) -> R<Draft> {
    if a.amount.is_zero() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    if a.amount.abs() > MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    check_receiver(cfg, st, &a.from)?;
    check_receiver(cfg, st, &a.to)?;
    let el = cfg
        .controlling
        .cost_elements
        .get(&a.element)
        .ok_or_else(|| err(ControllingRejection::Unknown { what: "cost type", id: a.element.clone() }))?;
    if el.category != ElementCategory::Primary {
        return Err(err(ControllingRejection::Invalid("only primary costs are reposted")));
    }
    let dt = doc_type(cfg)?;
    let g = group_of(cfg, &dt, a.amount, a.date)?;
    let mut rec = ControllingRecord::new(ControllingKind::Reposting);
    let mut dr = ControllingEntry::new(a.to.clone(), &a.element, a.amount, g);
    dr.partner = Some(a.from.clone());
    let mut cr = ControllingEntry::new(a.from.clone(), &a.element, -a.amount, -g);
    cr.partner = Some(a.to.clone());
    rec.entries.push(dr);
    rec.entries.push(cr);
    let lines = crossing(cfg, st, a.date, ControllingKind::Reposting, &a.from, &a.to, &a.element, (a.amount, g))?;
    let mut d = draft(cfg, a.date, format!("Reposting {} {:?} to {:?}", a.element, a.from, a.to), rec)?;
    d.lines = lines;
    Ok(d)
}

/// Actual price revaluation (B22, B61). The cost centre's costs of the year are its values
/// with the credits of all its activity allocations added back (credits found by the
/// activity, not by the element, so several activity types may share an element). They are
/// split over the cost centre's activity types by plan value (quantity allocated x plan
/// price); every receiver of the requested type is revalued to its quantity's share of that
/// type's costs (difference only, so a repeated run posts nothing new). The split does not
/// change with revaluations, so the runs of the types do not depend on their order, and once
/// every type is revalued the cost centre is cleared exactly, never credited beyond its costs.
pub(crate) fn revalue(cfg: &Config, st: &State, a: &PriceRevaluation) -> R<Draft> {
    check_cost_center(cfg, &a.cost_center)?;
    let at = activity_type(cfg, &a.activity)?;
    let (fy, _) = fiscal(cfg, a.date)?;
    let (dl, dg) = (dl(cfg)?, decimals(cfg, &cfg.group_currency)?);
    let from = Obj::cc(&a.cost_center);
    let res = Resource::Activity { cost_center: a.cost_center.clone(), activity: a.activity.clone() };
    let add = |x: Decimal, y: Decimal| x.checked_add(y).ok_or(Rejection::Overflow);
    // Values of the cost centre in the year.
    let mut costs = Val::default();
    for ((o, y, _, _), v) in &st.controlling.values {
        if *o == from && *y == fy {
            costs.local = add(costs.local, v.local)?;
            costs.group = add(costs.group, v.group)?;
        }
    }
    // Activities of the cost centre allocated in the year: value and quantity per type.
    let mut types: BTreeMap<String, Val> = BTreeMap::new();
    for ((r, y, _), v) in &st.controlling.activity_in {
        let Resource::Activity { cost_center, activity } = r else { continue };
        if *cost_center != a.cost_center || *y != fy {
            continue;
        }
        // The cost centre was credited what its receivers got: add it back.
        costs.local = add(costs.local, v.local)?;
        costs.group = add(costs.group, v.group)?;
        let t = types.entry(activity.clone()).or_default();
        t.quantity = add(t.quantity, v.quantity)?;
    }
    // Plan value of each type; the type's share of the costs (the last type in key order
    // takes the rest, so the shares add up to the costs exactly).
    let mut plan: Vec<(String, Decimal)> = Vec::new();
    for (t, v) in &types {
        if v.quantity > Decimal::ZERO {
            plan.push((t.clone(), mul(v.quantity, activity_price(cfg, &a.cost_center, t, fy)?)?));
        }
    }
    let total = plan.iter().try_fold(Decimal::ZERO, |s, (_, p)| add(s, *p))?;
    if total <= Decimal::ZERO || plan.iter().any(|(_, p)| *p < Decimal::ZERO) {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let (mut type_l, mut type_g) = (None, None);
    let (mut left_l, mut left_g) = (costs.local, costs.group);
    let n = plan.len();
    for (i, (t, p)) in plan.iter().enumerate() {
        let (tl, tg) = if i + 1 == n { (left_l, left_g) } else { (share(costs.local, *p, total, dl)?, share(costs.group, *p, total, dg)?) };
        left_l -= tl;
        left_g -= tg;
        if *t == a.activity {
            (type_l, type_g) = (Some(tl), Some(tg));
        }
    }
    let (Some(type_l), Some(type_g)) = (type_l, type_g) else { return Err(err(ControllingRejection::NothingToPost)) };
    let received: Vec<(&Obj, &Val)> =
        st.controlling.activity_in.iter().filter(|((r, y, _), _)| *r == res && *y == fy).map(|((_, _, o), v)| (o, v)).collect();
    let qty = received.iter().try_fold(Decimal::ZERO, |s, (_, v)| add(s, v.quantity))?;
    if qty <= Decimal::ZERO {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let mut rec = ControllingRecord::new(ControllingKind::ActivityPriceRevaluation);
    let mut lines = Vec::new();
    let n = received.len();
    let (mut left_l, mut left_g) = (type_l, type_g);
    for (i, (o, v)) in received.into_iter().enumerate() {
        // Each receiver's target value at the actual price; the last takes the rest so the
        // type's costs are credited exactly.
        let (tl, tg) = if i + 1 == n { (left_l, left_g) } else { (share(type_l, v.quantity, qty, dl)?, share(type_g, v.quantity, qty, dg)?) };
        left_l -= tl;
        left_g -= tg;
        let (l, g) = (tl - v.local, tg - v.group);
        if l.is_zero() && g.is_zero() {
            continue;
        }
        if l.abs() > MAX_AMOUNT || g.abs() > MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
        let mut dr = ControllingEntry::new(o.clone(), &at.element, l, g);
        dr.resource = Some(res.clone());
        dr.partner = Some(from.clone());
        let mut cr = ControllingEntry::new(from.clone(), &at.element, -l, -g);
        cr.resource = Some(res.clone());
        cr.partner = Some(o.clone());
        rec.entries.push(dr);
        rec.entries.push(cr);
        lines.extend(crossing(cfg, st, a.date, ControllingKind::ActivityPriceRevaluation, &from, o, &at.element, (l, g))?);
    }
    if rec.entries.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    let mut d = draft(cfg, a.date, format!("Actual price revaluation {} {} {fy}", a.cost_center, a.activity), rec)?;
    d.lines = lines;
    Ok(d)
}
