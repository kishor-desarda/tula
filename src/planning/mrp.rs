//! Requirements planning run (PLN-060…PLN-077): a pure function of (configuration, state, run
//! request) that returns the proposals to delete and to create, recorded on a document.
//!
//! Order of work: groups (material, plant, segment) in low-level order (a material after all
//! its parents; a supplying plant after the plant it supplies; within a material the stock at
//! a subcontractor first, the sales-order and project segments next, plant stock last). For a
//! group in scope the run deletes its unfirmed proposals and nets, by date (receipts before
//! requirements on the same day):
//!   available = stock − safety stock + receipts (open purchase-order lines, open production
//!   orders, kept planned orders and requisitions) − requirements (open sales-order
//!   quantities, independent and project requirements, dependent requirements of planned
//!   orders and of subcontracting, open reservations of production orders).
//! Each shortage becomes one or more proposals sized by the lot-size procedure and scheduled
//! backwards from the requirement date (forwards from the run date when the start would lie in
//! the past). An in-house proposal explodes its bill of material into dependent requirements
//! at its start date; a subcontracting requisition puts its components into the
//! subcontractor's segment, whose shortage becomes a requirement on plant stock; a stock
//! transfer requisition becomes a requirement in the supplying plant.

use super::bom::{self, ComponentKind, Purpose};
use super::*;
use std::collections::BTreeMap;

#[path = "mrp_direct.rs"]
mod direct;

type Group = (String, String, Segment);

/// Sort key of a group: (rank, material, plant, segment order, segment).
type Key = (u32, String, String, u8, Segment);

fn seg_order(s: &Segment) -> u8 {
    match s {
        Segment::Vendor { .. } => 0,
        Segment::SalesOrder { .. } => 1,
        Segment::Project { .. } => 2,
        Segment::Plant => 3,
    }
}

/// One dated quantity: positive receipt, negative requirement.
#[derive(Clone, Debug)]
struct Elem {
    date: Date,
    qty: Decimal,
}

pub(crate) struct Ctx<'a> {
    cfg: &'a Config,
    st: &'a State,
    run: &'a Run,
    levels: BTreeMap<String, u32>,
    plant_rank: BTreeMap<(String, String), u32>,
    next: u64,
    rec: PlanningRecord,
    demand: BTreeMap<Group, Vec<Elem>>,
    queue: BTreeSet<Key>,
    done: BTreeSet<Group>,
    reached: BTreeSet<Group>,
    closure: Option<BTreeSet<String>>,
    /// A requirement reached a group already planned (would be lost): an ordering error.
    late: Option<Group>,
}

fn add_days(d: Date, n: i64) -> Date {
    d.add_days(n)
}

/// Schedule a proposal available on `need`: (start, finish, available) for in-house or
/// (release, delivery, available) for external procurement.
pub(crate) fn schedule(today: Date, need: Date, lead: u32, gr: u32) -> (Date, Date, Date) {
    let finish = add_days(need, -i64::from(gr));
    let start = add_days(finish, -i64::from(lead));
    if start >= today {
        (start, finish, need)
    } else {
        let finish = add_days(today, i64::from(lead));
        (today, finish, add_days(finish, i64::from(gr)))
    }
}

/// Lot sizes for a shortage (PLN-005): the procedure's lot, then minimum, rounding and the
/// split at the maximum. `period_need` is the shortage plus the net requirements of the rest
/// of the period; `running` the available quantity before the shortage is covered (negative).
pub fn lots(l: &LotSize, shortage: Decimal, period_need: Decimal, running: Decimal) -> Vec<Decimal> {
    let mut q = match l.kind {
        LotKind::LotForLot => shortage,
        LotKind::Fixed(f) if f > Decimal::ZERO => (shortage / f).ceil() * f,
        LotKind::Fixed(_) => shortage,
        LotKind::ReplenishToMax(m) => (m - running).max(shortage),
        LotKind::Period(_) | LotKind::Optimum(_) => period_need.max(shortage),
    };
    if q < l.minimum {
        q = l.minimum;
    }
    if l.rounding > Decimal::ZERO {
        q = (q / l.rounding).ceil() * l.rounding;
    }
    let q = round_up(q);
    if l.maximum > Decimal::ZERO && q > l.maximum {
        let mut out = Vec::new();
        let mut rest = q;
        while rest > l.maximum {
            out.push(round_up(l.maximum));
            rest -= l.maximum;
        }
        out.push(round_up(rest));
        out
    } else {
        vec![q]
    }
}

fn same_period(cfg: &Config, p: Period, a: Date, b: Date) -> bool {
    match p {
        Period::PostingPeriod => super::lotsize::same_posting_period(cfg, a, b),
        Period::Day => a == b,
        Period::Month => (a.y, a.m) == (b.y, b.m),
        // Weeks run Monday to Sunday; day number 0 (1 Jan 1970) was a Thursday.
        Period::Week => (a.day_number() + 3).div_euclid(7) == (b.day_number() + 3).div_euclid(7),
    }
}

impl<'a> Ctx<'a> {
    fn rank(&self, m: &str, plant: &str) -> u32 {
        let lvl = self.levels.get(m).copied().unwrap_or(0);
        let pr = self.plant_rank.get(&(m.to_string(), plant.to_string())).copied().unwrap_or(0);
        lvl * 100 + pr
    }

    fn key(&self, g: &Group) -> Key {
        (self.rank(&g.0, &g.1), g.0.clone(), g.1.clone(), seg_order(&g.2), g.2.clone())
    }

    fn push(&mut self, g: Group) {
        if !self.done.contains(&g) {
            let k = self.key(&g);
            self.queue.insert(k);
        }
    }

    fn add_demand(&mut self, g: Group, date: Date, qty: Decimal, reached: bool) {
        if qty <= Decimal::ZERO {
            return;
        }
        if self.done.contains(&g) {
            self.late = Some(g);
            return;
        }
        if reached {
            self.reached.insert(g.clone());
        }
        self.demand.entry(g.clone()).or_default().push(Elem { date, qty: -qty });
        self.push(g);
    }

    /// Is the group planned by this run?
    fn in_scope(&self, g: &Group) -> bool {
        let (m, plant, seg) = g;
        let Some(mp) = self.cfg.planning.material(m, plant) else { return false };
        if self.run.plant.as_ref().is_some_and(|p| p != plant) {
            return false;
        }
        if mp.blocked.contains(&Blocked::Planning) {
            return false;
        }
        if self.run.master_schedule_only != mp.master_schedule {
            return false;
        }
        if self.run.long_lead_only && !mp.long_lead {
            return false;
        }
        if let Some(c) = &self.closure {
            if !c.contains(m) {
                return false;
            }
        }
        self.run.segments.is_empty() || self.run.segments.contains(seg) || self.reached.contains(g)
    }

    fn number(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{:07}", self.next)
    }

    /// Register the dependent requirements of a kept proposal (open share of its components).
    fn kept_components(&mut self, comps: &[DependentReq], open: Decimal, quantity: Decimal) {
        if quantity <= Decimal::ZERO || open <= Decimal::ZERO {
            return;
        }
        for c in comps {
            let q = round_up(c.quantity * open / quantity);
            self.add_demand((c.material.clone(), c.plant.clone(), c.segment.clone()), c.date, q, false);
        }
    }

    /// Stock available to the group.
    fn stock(&self, g: &Group) -> Decimal {
        let (m, plant, seg) = g;
        let buckets = self.st.logistics.stock.iter().filter(|(k, _)| k.material == *m && k.plant == *plant);
        match seg {
            Segment::Plant => plant_available(self.cfg, self.st, m, plant),
            _ => {
                let owner = seg.owner();
                let special = seg.special();
                let bucket: Decimal = buckets.filter(|(k, _)| k.special == special && k.owner == owner).map(|(_, q)| *q).sum();
                // Valuated sales-order / project stock has its own valuation record.
                let record = match seg {
                    Segment::SalesOrder { .. } => self.st.stock_of(m, &format!("{plant}|SO|{owner}")).quantity,
                    Segment::Project { .. } => self.st.stock_of(m, &format!("{plant}|PRJ|{owner}")).quantity,
                    _ => Decimal::ZERO,
                };
                bucket.max(record)
            }
        }
    }

    /// Open purchase-order quantities of the group (plant stock lines only).
    fn order_receipts(&self, g: &Group) -> R<Vec<Elem>> {
        let (m, plant, seg) = g;
        let mut out = Vec::new();
        if !seg.is_plant() {
            return Ok(out);
        }
        let gr = self.cfg.planning.material(m, plant).map(|x| x.gr_days).unwrap_or(0);
        for o in self.st.logistics.orders.values() {
            for l in &o.lines {
                if l.material.as_deref() != Some(m.as_str()) || l.plant != *plant || !l.is_stock() || l.returns_item || l.delivery_completed {
                    continue;
                }
                let key = crate::logistics::line_key(&o.po, l.item);
                let status = self.st.logistics.line(&key);
                if status.completed > 0 {
                    continue;
                }
                let ordered = crate::logistics::to_base(self.cfg, l.material.as_deref(), l.unit.as_deref(), l.quantity)?;
                let open = ordered - status.received;
                if open > Decimal::ZERO {
                    let d = l.delivery_date.unwrap_or(o.date);
                    out.push(Elem { date: add_days(d, i64::from(gr)), qty: open });
                }
            }
        }
        Ok(out)
    }

    /// Open quantities of the production orders of the group (PLN-061): order quantity less the
    /// quantity delivered, available at the start plus the in-house production and
    /// goods-receipt processing times; none once the order is technically complete.
    fn production_receipts(&self, g: &Group, mp: &MaterialPlanning) -> Vec<Elem> {
        let (m, plant, seg) = g;
        let mut out = Vec::new();
        for o in self.st.planning.orders.values() {
            if o.material != *m || o.plant != *plant || o.segment != *seg || o.completed {
                continue;
            }
            let delivered = self.st.controlling.production.get(&o.order).map(|p| p.delivered).unwrap_or_default();
            let open = o.quantity - delivered;
            if open > Decimal::ZERO {
                let date = add_days(o.start, i64::from(mp.in_house_days) + i64::from(mp.gr_days));
                out.push(Elem { date, qty: open });
            }
        }
        out
    }

    fn plan_group(&mut self, g: &Group) -> R<()> {
        let (m, plant, seg) = g.clone();
        let in_scope = self.in_scope(g);
        // A material without planning (procedure or procurement "none") is not processed: its
        // existing proposals stay as they are (#152).
        let not_planned =
            self.cfg.planning.material(&m, &plant).is_some_and(|mp| mp.procedure == Procedure::None || mp.procurement == Procurement::None);
        let replace = in_scope && !not_planned;
        // Existing proposals of the group: kept (firm, partly converted, out of scope or not
        // planned) or deleted.
        let mut receipts: Vec<Elem> = Vec::new();
        let planned: Vec<PlannedOrder> =
            self.st.planning.planned.values().filter(|p| p.material == m && p.plant == plant && p.segment == seg).cloned().collect();
        for p in planned {
            // A direct proposal (PLN-002) follows its parent and is not netted.
            if let Some(parent) = &p.parent {
                if self.parent_gone(parent) {
                    self.rec.delete_planned.push(p.number.clone());
                } else {
                    self.kept_components(&p.components, p.open(), p.quantity);
                }
                continue;
            }
            if replace && !p.firm && p.converted.is_zero() {
                self.rec.delete_planned.push(p.number.clone());
                continue;
            }
            receipts.push(Elem { date: p.available, qty: p.open() });
            self.kept_components(&p.components, p.open(), p.quantity);
        }
        let reqs: Vec<Requisition> = self
            .st
            .planning
            .requisitions
            .values()
            .filter(|r| r.material == m && r.plant == plant && r.segment == seg && !r.assigned())
            .cloned()
            .collect();
        for r in reqs {
            if let Some(parent) = &r.parent {
                if self.parent_gone(parent) {
                    self.rec.delete_requisitions.push(r.number.clone());
                } else {
                    self.kept_components(&r.components, r.open(), r.quantity);
                }
                continue;
            }
            if replace && !r.firm && r.ordered.is_zero() {
                self.rec.delete_requisitions.push(r.number.clone());
                continue;
            }
            receipts.push(Elem { date: r.available, qty: r.open() });
            self.kept_components(&r.components, r.open(), r.quantity);
        }
        if !in_scope {
            return Ok(());
        }
        // Subcontractor segment: a shortage is a requirement on plant stock (transfer to the
        // vendor), not a proposal.
        if matches!(seg, Segment::Vendor { .. }) {
            let mut elems = self.demand.get(g).cloned().unwrap_or_default();
            elems.sort_by_key(|a| a.date);
            let mut running = self.stock(g);
            for e in &elems {
                running += e.qty;
                if running < Decimal::ZERO {
                    let short = -running;
                    running = Decimal::ZERO;
                    self.add_demand((m.clone(), plant.clone(), Segment::Plant), e.date, short, true);
                }
            }
            return Ok(());
        }
        let Some(mp) = self.cfg.planning.material(&m, &plant).cloned() else { return Ok(()) };
        if mp.procedure == Procedure::None || mp.procurement == Procurement::None || self.cfg.planning.is_phantom(&m, &plant) {
            return Ok(());
        }
        receipts.extend(self.order_receipts(g)?);
        receipts.extend(self.production_receipts(g, &mp));
        let mut elems: Vec<Elem> = receipts.into_iter().filter(|e| e.qty > Decimal::ZERO).collect();
        elems.extend(self.demand.get(g).cloned().unwrap_or_default());
        // Stock below the safety stock is a shortage on the run date.
        elems.push(Elem { date: self.run.date, qty: Decimal::ZERO });
        // Receipts before requirements on the same day; otherwise stable.
        elems.sort_by(|a, b| a.date.cmp(&b.date).then((a.qty < Decimal::ZERO).cmp(&(b.qty < Decimal::ZERO))));
        let mut running = self.stock(g);
        if seg.is_plant() {
            running -= mp.safety_stock;
        }
        if mp.procedure == Procedure::ReorderPoint {
            let available = running + elems.iter().filter(|e| e.qty > Decimal::ZERO).map(|e| e.qty).sum::<Decimal>();
            if available < mp.reorder_level {
                let short = mp.reorder_level - available;
                for q in lots(&mp.lot, short, short, available) {
                    self.propose(&mp, &seg, q, self.run.date)?;
                }
            }
            return Ok(());
        }
        // Follow-up material: shortages from the effective-out date move to it.
        let follow = mp.follow_up.clone();
        let mut i = 0;
        while let Some(e) = elems.get(i).cloned() {
            running += e.qty;
            if running < Decimal::ZERO {
                let shortage = -running;
                if let Some((f, from)) = &follow {
                    if e.date >= *from {
                        running = Decimal::ZERO;
                        self.add_demand((f.clone(), plant.clone(), seg.clone()), e.date, shortage, true);
                        i += 1;
                        continue;
                    }
                }
                let period_need = match mp.lot.kind {
                    LotKind::Period(p) => {
                        shortage - elems.iter().skip(i + 1).filter(|x| same_period(self.cfg, p, x.date, e.date)).map(|x| x.qty).sum::<Decimal>()
                    }
                    LotKind::Optimum(o) => {
                        let later = direct::later_needs(elems.iter().skip(i + 1).map(|x| (x.date, x.qty)));
                        let price = super::lotsize::storage_price(self.cfg, self.st, &m, &plant, self.run.date)?;
                        super::lotsize::optimum_need(&mp.lot, o, price, e.date, shortage, &later)?
                    }
                    _ => shortage,
                };
                for q in lots(&mp.lot, shortage, period_need, running) {
                    running += q;
                    self.propose(&mp, &seg, q, e.date)?;
                }
            }
            i += 1;
        }
        Ok(())
    }

    /// Create the proposal(s) for `qty` available on `need`.
    fn propose(&mut self, mp: &MaterialPlanning, seg: &Segment, qty: Decimal, need: Date) -> R<()> {
        let cfg = self.cfg;
        let (m, plant) = (mp.material.clone(), mp.plant.clone());
        let special = cfg.planning.special(&m, &plant).cloned();
        let today = self.run.date;
        let fence = |start: Date| mp.time_fence_days > 0 && start <= add_days(today, i64::from(mp.time_fence_days));
        if bom::in_house(cfg, &m, &plant) {
            let (start, finish, available) = schedule(today, need, mp.in_house_days, mp.gr_days);
            // Production in another plant (PLN-002): that plant's list, components required there.
            let producer = match &special {
                Some(SpecialKind::ProductionInPlant { plant: p }) => Some(p.clone()),
                _ => None,
            };
            let e = bom::explode(cfg, &m, producer.as_deref().unwrap_or(&plant), qty, start, seg, Purpose::Planning)?;
            let number = self.number("PL");
            let components = self.dependents(&e.components, seg, start, &number)?;
            self.rec.planned.push(PlannedOrder {
                number,
                material: m,
                plant,
                segment: seg.clone(),
                kind: PlannedKind::InHouse,
                quantity: qty,
                scrap: e.scrap,
                start,
                finish,
                available,
                firm: fence(start),
                converted: Decimal::ZERO,
                components,
                parent: None,
                production_plant: producer,
            });
            return Ok(());
        }
        let (release, delivery, available) = schedule(today, need, mp.delivery_days, mp.gr_days);
        if mp.external_planned_orders {
            let number = self.number("PL");
            self.rec.planned.push(PlannedOrder {
                number,
                material: m,
                plant,
                segment: seg.clone(),
                kind: PlannedKind::External,
                quantity: qty,
                scrap: Decimal::ZERO,
                start: release,
                finish: delivery,
                available,
                firm: fence(release),
                converted: Decimal::ZERO,
                components: Vec::new(),
                parent: None,
                production_plant: None,
            });
            return Ok(());
        }
        let vendor = mp.vendor.clone().or_else(|| fixed_source(cfg, &m, &plant, release).map(|s| s.vendor.clone()));
        let (kind, components) = match &special {
            Some(SpecialKind::Subcontracting) => {
                let e = bom::explode(cfg, &m, &plant, qty, release, &Segment::Plant, Purpose::Planning)?;
                let to = match &vendor {
                    Some(v) => Segment::Vendor { vendor: v.clone() },
                    None => Segment::Plant,
                };
                let mut comps = Vec::new();
                for c in e.components.iter().filter(|c| c.kind == ComponentKind::Stock) {
                    let d =
                        DependentReq { material: c.material.clone(), plant: plant.clone(), segment: to.clone(), quantity: c.quantity, date: release };
                    self.add_demand((d.material.clone(), d.plant.clone(), d.segment.clone()), d.date, d.quantity, true);
                    comps.push(d);
                }
                (RequisitionKind::Subcontracting, comps)
            }
            Some(SpecialKind::StockTransfer { from_plant }) => {
                let d = DependentReq { material: m.clone(), plant: from_plant.clone(), segment: Segment::Plant, quantity: qty, date: release };
                self.add_demand((d.material.clone(), d.plant.clone(), Segment::Plant), d.date, d.quantity, true);
                (RequisitionKind::StockTransfer { from_plant: from_plant.clone() }, vec![d])
            }
            Some(SpecialKind::Consignment) => (RequisitionKind::Consignment, Vec::new()),
            // Schedule lines of a scheduling agreement instead of a requisition (PLN-065).
            _ => match fixed_source(cfg, &m, &plant, release).filter(|s| s.schedule_lines && vendor.as_ref() == Some(&s.vendor)) {
                Some(s) if s.agreement.is_some() => {
                    (RequisitionKind::ScheduleLine { agreement: s.agreement.clone().unwrap_or_default() }, Vec::new())
                }
                _ => (RequisitionKind::Standard, Vec::new()),
            },
        };
        let number = self.number("RQ");
        self.rec.requisitions.push(Requisition {
            number,
            material: m,
            plant,
            segment: seg.clone(),
            kind,
            quantity: qty,
            release,
            delivery,
            available,
            vendor,
            firm: fence(release),
            ordered: Decimal::ZERO,
            components,
            parent: None,
            purchase: None,
        });
        Ok(())
    }

    /// Dependent requirements of an in-house proposal: stock components only, dated at the
    /// start plus the item's lead-time offset, in the parent's segment unless the component
    /// is planned collectively.
    /// Direct production, direct procurement and item-level stock transfer create their own
    /// proposal for the requirement (not listed, not netted); withdrawal from an alternative
    /// plant puts the requirement into that plant (PLN-002, PLN-036).
    fn dependents(&mut self, comps: &[bom::ComponentReq], seg: &Segment, start: Date, parent: &str) -> R<Vec<DependentReq>> {
        let mut out = Vec::new();
        for c in comps.iter().filter(|c| c.kind == ComponentKind::Stock) {
            let collective = self.cfg.planning.material(&c.material, &c.plant).map(|x| x.requirements) == Some(ReqKind::Collective);
            let s = if collective { Segment::Plant } else { seg.clone() };
            let date = add_days(start, i64::from(c.lead_offset_days));
            if self.direct(c, &s, date, parent)? {
                continue;
            }
            let plant = match self.component_special(c) {
                Some(SpecialKind::Withdrawal { plant }) => plant,
                _ => c.plant.clone(),
            };
            let d = DependentReq { material: c.material.clone(), plant, segment: s, quantity: c.quantity, date };
            self.add_demand((d.material.clone(), d.plant.clone(), d.segment.clone()), d.date, d.quantity, true);
            out.push(d);
        }
        Ok(out)
    }
}

/// The source chosen for a material on a date: the fixed one, else the only valid one.
pub fn fixed_source<'a>(cfg: &'a Config, material: &str, plant: &str, date: Date) -> Option<&'a Source> {
    let valid: Vec<&Source> =
        cfg.planning.sources.iter().filter(|s| s.material == material && s.plant == plant && within(date, s.valid_from, s.valid_to)).collect();
    valid.iter().find(|s| s.fixed).copied().or(if valid.len() == 1 { valid.first().copied() } else { None })
}

/// Materials of the run and everything below them in any bill of material.
fn closure(cfg: &Config, roots: &[String]) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = roots.iter().cloned().collect();
    let mut todo: Vec<String> = roots.to_vec();
    while let Some(m) = todo.pop() {
        for b in cfg.planning.boms.iter().filter(|b| b.material == m) {
            for i in &b.items {
                if out.insert(i.component.clone()) {
                    todo.push(i.component.clone());
                }
            }
        }
    }
    out
}

/// Rank of a supplying plant (one more than the plant it supplies by stock transfer) and of a
/// follow-up material (one more than the discontinued one).
fn plant_ranks(cfg: &Config) -> BTreeMap<(String, String), u32> {
    let mut rank: BTreeMap<(String, String), u32> = BTreeMap::new();
    let n = cfg.planning.materials.len();
    let supplying = direct::supplying_plants(cfg);
    for _ in 0..n.min(16) {
        let mut changed = false;
        for (to, from) in &supplying {
            let r = rank.get(to).copied().unwrap_or(0) + 1;
            let e = rank.entry(from.clone()).or_insert(0);
            if *e < r {
                *e = r;
                changed = true;
            }
        }
        for mp in &cfg.planning.materials {
            if let Some((f, _)) = &mp.follow_up {
                let r = rank.get(&(mp.material.clone(), mp.plant.clone())).copied().unwrap_or(0) + 1;
                let e = rank.entry((f.clone(), mp.plant.clone())).or_insert(0);
                if *e < r {
                    *e = r;
                    changed = true;
                }
            }
            if let Some(SpecialKind::StockTransfer { from_plant }) = cfg.planning.special(&mp.material, &mp.plant) {
                let r = rank.get(&(mp.material.clone(), mp.plant.clone())).copied().unwrap_or(0) + 1;
                let e = rank.entry((mp.material.clone(), from_plant.clone())).or_insert(0);
                if *e < r {
                    *e = r;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    rank
}

/// Open sales-order demand: (group, date, quantity) per standard order item with a plant.
fn sales_demand(cfg: &Config, st: &State) -> Vec<(Group, Date, Decimal)> {
    let mut out = Vec::new();
    for (number, o) in &st.sales.orders {
        if o.kind != crate::sales::OrderKind::Standard {
            continue;
        }
        let Some(rec) = st.documents.get(number).and_then(|d| d.sales.as_deref()) else { continue };
        let crate::sales::SalesRecord::Order(or) = rec else { continue };
        for (item, it) in &o.items {
            let open = it.ordered - it.delivered;
            if open <= Decimal::ZERO {
                continue;
            }
            let Some(plant) = or.order.items.iter().find(|i| i.item == *item).and_then(|i| i.plant.clone()) else { continue };
            let Some(mp) = cfg.planning.material(&it.material, &plant) else { continue };
            let seg = if mp.strategy == Strategy::MakeToOrder { Segment::SalesOrder { order: number.clone(), item: *item } } else { Segment::Plant };
            let date = st.planning.schedules.get(&(number.clone(), *item)).copied().unwrap_or(or.order.date);
            out.push(((it.material.clone(), plant, seg), date, open));
        }
    }
    out
}

pub(crate) fn run(cfg: &Config, st: &State, r: &Run) -> R<Draft> {
    check_config(cfg).map_err(|e| rule("planning", e))?;
    if r.long_lead_only && r.master_schedule_only {
        return Err(rule("run", "a run is either a long-lead or a master-schedule run"));
    }
    if let Some(p) = &r.plant {
        if !cfg.planning.materials.iter().any(|m| m.plant == *p) {
            return Err(rule(p, "no planning data in the plant"));
        }
    }
    let mut c = Ctx {
        cfg,
        st,
        run: r,
        levels: bom::low_level_codes(cfg)?,
        plant_rank: plant_ranks(cfg),
        next: st.planning.next,
        rec: PlanningRecord::default(),
        demand: BTreeMap::new(),
        queue: BTreeSet::new(),
        done: BTreeSet::new(),
        reached: BTreeSet::new(),
        late: None,
        closure: if r.materials.is_empty() { None } else { Some(closure(cfg, &r.materials)) },
    };
    for m in &r.materials {
        crate::engine::material(cfg, m)?;
    }
    // Groups: plant stock of every planned material, segments with demand or proposals.
    for mp in &cfg.planning.materials {
        c.push((mp.material.clone(), mp.plant.clone(), Segment::Plant));
    }
    for (g, date, q) in sales_demand(cfg, st) {
        c.add_demand(g, date, q, false);
    }
    for i in st.planning.independent.values() {
        c.add_demand((i.material.clone(), i.plant.clone(), i.segment.clone()), i.date, i.quantity, false);
    }
    for p in st.planning.planned.values() {
        c.push((p.material.clone(), p.plant.clone(), p.segment.clone()));
    }
    // Production orders: open reservations are requirements (PLN-060), open order quantities
    // receipts of their own group (PLN-061).
    for (_, res) in super::order::open_reservations(st) {
        c.add_demand((res.material.clone(), res.plant.clone(), res.segment.clone()), res.date, res.open(), false);
    }
    for o in st.planning.orders.values().filter(|o| !o.completed) {
        c.push((o.material.clone(), o.plant.clone(), o.segment.clone()));
    }
    for q in st.planning.requisitions.values().filter(|q| !q.assigned()) {
        c.push((q.material.clone(), q.plant.clone(), q.segment.clone()));
    }
    while let Some(k) = c.queue.pop_first() {
        let g: Group = (k.1, k.2, k.4);
        if !c.done.insert(g.clone()) {
            continue;
        }
        c.plan_group(&g)?;
    }
    if let Some(g) = c.late {
        return Err(rule(&g.0, format!("requirement in plant {} reached the material after it was planned", g.1)));
    }
    c.rec.next = c.next;
    let text = format!("Planning run {}", r.plant.clone().unwrap_or_default());
    Ok(draft(cfg, r.date, text.trim_end().to_string(), c.rec))
}

/// Manual planned orders, firming and deletion of proposals (PLN-071).
pub(crate) fn planned_change(cfg: &Config, st: &State, x: &PlannedOrderChange) -> R<Draft> {
    let mut rec = PlanningRecord { next: st.planning.next, ..Default::default() };
    match &x.change {
        PlannedChange::Create { material, plant, segment, quantity, available } => {
            if *quantity <= Decimal::ZERO {
                return Err(Rejection::NotPositive("quantity"));
            }
            // Quantities beyond the kernel's amount limit would overflow scrap and lot sizes.
            if *quantity > crate::engine::MAX_AMOUNT {
                return Err(Rejection::Overflow);
            }
            let mp = cfg.planning.material(material, plant).ok_or_else(|| rule(material, "no planning data in the plant"))?;
            if mp.blocked.contains(&Blocked::Planning) {
                return Err(rule(material, "material blocked for planning"));
            }
            if !bom::in_house(cfg, material, plant) {
                return Err(rule(material, "a planned order is for in-house production"));
            }
            let (start, finish, avail) = schedule(x.date, *available, mp.in_house_days, mp.gr_days);
            let e = bom::explode(cfg, material, plant, *quantity, start, segment, Purpose::Planning)?;
            let components = e
                .components
                .iter()
                .filter(|c| c.kind == ComponentKind::Stock)
                .map(|c| {
                    let collective = cfg.planning.material(&c.material, &c.plant).map(|m| m.requirements) == Some(ReqKind::Collective);
                    DependentReq {
                        material: c.material.clone(),
                        plant: c.plant.clone(),
                        segment: if collective { Segment::Plant } else { segment.clone() },
                        quantity: c.quantity,
                        date: start.add_days(i64::from(c.lead_offset_days)),
                    }
                })
                .collect();
            rec.next = st.planning.next + 1;
            rec.planned.push(PlannedOrder {
                number: format!("PL{:07}", rec.next),
                material: material.clone(),
                plant: plant.clone(),
                segment: segment.clone(),
                kind: PlannedKind::InHouse,
                quantity: *quantity,
                scrap: e.scrap,
                start,
                finish,
                available: avail,
                firm: true,
                converted: Decimal::ZERO,
                components,
                parent: None,
                production_plant: None,
            });
        }
        PlannedChange::Firm { number } => {
            if let Some(p) = st.planning.planned.get(number) {
                let mut p = p.clone();
                p.firm = true;
                rec.planned.push(p);
            } else if let Some(q) = st.planning.requisitions.get(number) {
                let mut q = q.clone();
                q.firm = true;
                rec.requisitions.push(q);
            } else {
                return Err(rule(number, "unknown planned order or requisition"));
            }
        }
        PlannedChange::Delete { number } => {
            if let Some(p) = st.planning.planned.get(number) {
                if !p.converted.is_zero() {
                    return Err(rule(number, "a converted planned order is not deleted"));
                }
                rec.delete_planned.push(number.clone());
            } else if let Some(q) = st.planning.requisitions.get(number) {
                if !q.ordered.is_zero() {
                    return Err(rule(number, "an ordered requisition is not deleted"));
                }
                rec.delete_requisitions.push(number.clone());
            } else {
                return Err(rule(number, "unknown planned order or requisition"));
            }
        }
    }
    Ok(draft(cfg, x.date, "Planned order change".to_string(), rec))
}

/// Plant stock available to planning: the plant's valuation record less quality and blocked
/// stock (unless planning counts them) and our stock at a vendor or customer.
pub(crate) fn plant_available(cfg: &Config, st: &State, material: &str, plant: &str) -> Decimal {
    let p = &cfg.planning;
    let total = st.stock_of(material, plant).quantity;
    let not_available: Decimal = st
        .logistics
        .stock
        .iter()
        .filter(|(k, _)| k.material == material && k.plant == plant)
        .filter(|(k, _)| {
            (k.special.is_empty()
                && ((k.stock_type == crate::logistics::StockType::Quality && !p.quality_available)
                    || (k.stock_type == crate::logistics::StockType::Blocked && !p.blocked_available)))
                || matches!(k.special.as_str(), "at_vendor" | "at_customer" | "packaging_at_customer")
        })
        .map(|(_, q)| *q)
        .sum();
    total - not_available
}
