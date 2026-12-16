//! Controlling state: cost-object values, statuses, production orders, work in process,
//! project result valuation, estimates and allocation runs. Changed only by the controlling records of
//! posted documents (a reversal applies its original's record with the opposite sign), so
//! `controlling::audit` can re-derive it from the documents.

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Val {
    pub local: Decimal,
    pub group: Decimal,
    pub quantity: Decimal,
}

impl Val {
    /// Add a signed value. Saturating: posting refuses values above the amount limit, so the
    /// totals of the state stay far below the decimal limit; the state never panics.
    fn add(&mut self, l: Decimal, g: Decimal, q: Decimal, s: Decimal) {
        self.local = self.local.saturating_add(l.saturating_mul(s));
        self.group = self.group.saturating_add(g.saturating_mul(s));
        self.quantity = self.quantity.saturating_add(q.saturating_mul(s));
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjStatus {
    pub status: Status,
    pub locked: bool,
}

/// A settlement, work-in-process or project-result-valuation run on an object (latest-first reversal).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub document: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub settlement: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProdState {
    pub order: ProductionOrder,
    pub delivered: Decimal,
    /// Value credited to the order by receipts.
    pub received: Val,
    pub yield_quantity: Decimal,
    pub scrap: Decimal,
    pub final_confirmed: bool,
    /// Final confirmations posted and not reversed: reversing one of two final confirmations
    /// leaves the order finally confirmed.
    pub final_confirmations: u32,
    /// Variance settled (debit of the receiver).
    pub settled: Val,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EstimateState {
    pub marked: Option<Estimate>,
    pub released: Option<Estimate>,
    /// Periods with a release (fiscal year, period).
    pub released_in: BTreeSet<(i32, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControllingState {
    /// Real values by object, fiscal year, period and cost type.
    pub values: BTreeMap<(Obj, i32, u32, String), Val>,
    /// Statistical values by object, fiscal year and element.
    pub statistical: BTreeMap<(Obj, i32, String), Val>,
    /// Statistical values by object, fiscal year, period and element (project result valuation up to
    /// a period).
    pub statistical_periods: BTreeMap<(Obj, i32, u32, String), Val>,
    /// Budget consumption (real and statistical, not settlement credits) by object, year and element.
    pub assigned: BTreeMap<(Obj, i32, String), Decimal>,
    /// Inputs of orders per resource (component material, activity).
    pub resources: BTreeMap<(String, Resource), Val>,
    pub status: BTreeMap<Obj, ObjStatus>,
    pub runs: BTreeMap<Obj, Vec<Run>>,
    pub production: BTreeMap<String, ProdState>,
    /// Work in process posted per object (cumulative).
    pub wip: BTreeMap<Obj, Val>,
    /// Project-result-valuation values posted per object and category (cumulative, main account).
    pub ra: BTreeMap<(Obj, RaCategory), Val>,
    /// Balance-sheet accounts of work in process and project result valuation: what was posted.
    pub ledger: BTreeMap<String, Val>,
    pub variances: BTreeMap<(String, VarianceCategory), Decimal>,
    pub estimates: BTreeMap<(String, String), EstimateState>,
    pub key_figures: BTreeMap<(Obj, String, i32, u32), Decimal>,
    pub cycle_runs: BTreeMap<(String, i32, u32), String>,
    /// Activities received per activity (cost centre, type), fiscal year and receiver.
    pub activity_in: BTreeMap<(Resource, i32, Obj), Val>,
    /// Settlement credits of senders by object, fiscal year, period and cost type (part of
    /// `values`; whatever element the profile credits).
    pub settled_credits: BTreeMap<(Obj, i32, u32, String), Val>,
}

impl ControllingState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(o) = &d.reverses {
            if let Some(rec) = docs.get(o).and_then(|x| x.controlling.as_deref()) {
                self.record(o, d.fiscal_year, d.period, rec, Decimal::NEGATIVE_ONE);
            }
        }
        if let Some(rec) = d.controlling.as_deref() {
            self.record(&d.number, d.fiscal_year, d.period, rec, Decimal::ONE);
        }
    }

    /// Record a controlling record not yet posted (a run that settles several objects in one
    /// document works on the state as each object is settled).
    pub(crate) fn record_pending(&mut self, number: &str, fy: i32, period: u32, rec: &ControllingRecord) {
        self.record(number, fy, period, rec, Decimal::ONE);
    }

    pub fn status_of(&self, o: &Obj) -> ObjStatus {
        self.status.get(o).copied().unwrap_or_default()
    }

    /// Balance of an object (real values) up to and including a period; None = all.
    pub fn balance(&self, o: &Obj, upto: Option<(i32, u32)>) -> Val {
        let mut v = Val::default();
        for ((obj, fy, p, _), x) in &self.values {
            if obj == o && upto.is_none_or(|u| (*fy, *p) <= u) {
                v.add(x.local, x.group, x.quantity, Decimal::ONE);
            }
        }
        v
    }

    /// Values of an object by element up to a period.
    pub fn by_element(&self, o: &Obj, upto: Option<(i32, u32)>) -> BTreeMap<String, Val> {
        let mut out: BTreeMap<String, Val> = BTreeMap::new();
        for ((obj, fy, p, el), x) in &self.values {
            if obj == o && upto.is_none_or(|u| (*fy, *p) <= u) {
                out.entry(el.clone()).or_default().add(x.local, x.group, x.quantity, Decimal::ONE);
            }
        }
        out
    }

    /// Values of an object by element in one period.
    pub fn in_period(&self, o: &Obj, fy: i32, period: u32) -> BTreeMap<String, Val> {
        let mut out: BTreeMap<String, Val> = BTreeMap::new();
        for ((obj, y, p, el), x) in &self.values {
            if obj == o && *y == fy && *p == period {
                out.entry(el.clone()).or_default().add(x.local, x.group, x.quantity, Decimal::ONE);
            }
        }
        out
    }

    /// Budget consumption of an object (one year or all years), exempt elements left out.
    pub fn assigned(&self, o: &Obj, year: Option<i32>, exempt: &BTreeSet<String>) -> Decimal {
        self.assigned.iter().filter(|((obj, y, el), _)| obj == o && year.is_none_or(|fy| fy == *y) && !exempt.contains(el)).map(|(_, v)| *v).sum()
    }

    /// Work in process or project-result-valuation values still posted for an object.
    pub fn open_wip(&self, o: &Obj) -> bool {
        self.wip.get(o).is_some_and(|v| !v.local.is_zero() || !v.group.is_zero())
            || self.ra.iter().any(|((obj, _), v)| obj == o && (!v.local.is_zero() || !v.group.is_zero()))
    }

    /// Latest settlement / WIP / project-result-valuation document of an object.
    pub fn last_run(&self, o: &Obj) -> Option<&str> {
        self.runs.get(o).and_then(|r| r.last()).map(|r| r.document.as_str())
    }

    /// Period of the latest settlement of an object.
    pub fn last_settlement(&self, o: &Obj) -> Option<(i32, u32)> {
        self.runs.get(o).and_then(|r| r.iter().rev().find(|x| x.settlement)).map(|r| (r.fiscal_year, r.period))
    }

    /// Balance-sheet accounts posted by work-in-process and project-result-valuation runs.
    pub fn ledger_accounts(&self) -> BTreeMap<String, Val> {
        self.ledger.clone()
    }

    fn run(&mut self, o: &Obj, number: &str, fy: i32, period: u32, settlement: bool, s: Decimal) {
        let runs = self.runs.entry(o.clone()).or_default();
        if s > Decimal::ZERO {
            if !runs.iter().any(|r| r.document == number) {
                runs.push(Run { document: number.to_string(), fiscal_year: fy, period, settlement });
            }
        } else {
            runs.retain(|r| r.document != number);
        }
        if runs.is_empty() {
            self.runs.remove(o);
        }
    }

    fn record(&mut self, number: &str, fy: i32, period: u32, rec: &ControllingRecord, s: Decimal) {
        for e in &rec.entries {
            if e.statistical {
                self.statistical.entry((e.object.clone(), fy, e.element.clone())).or_default().add(e.local, e.group, e.quantity, s);
                self.statistical_periods.entry((e.object.clone(), fy, period, e.element.clone())).or_default().add(e.local, e.group, e.quantity, s);
            } else {
                self.values.entry((e.object.clone(), fy, period, e.element.clone())).or_default().add(e.local, e.group, e.quantity, s);
                if e.settled {
                    self.settled_credits.entry((e.object.clone(), fy, period, e.element.clone())).or_default().add(e.local, e.group, e.quantity, s);
                }
                if let (Obj::Order(o), Some(r)) = (&e.object, &e.resource) {
                    // Inputs only: the order's own material is its output (receipts).
                    let input = self.production.get(o).is_some_and(|p| *r != Resource::Material(p.order.material.clone()));
                    if input && !e.settled {
                        self.resources.entry((o.clone(), r.clone())).or_default().add(e.local, e.group, e.quantity, s);
                    }
                }
            }
            if let Some(r @ Resource::Activity { cost_center, .. }) = &e.resource {
                if !e.statistical && e.object != Obj::cc(cost_center) {
                    self.activity_in.entry((r.clone(), fy, e.object.clone())).or_default().add(e.local, e.group, e.quantity, s);
                }
            }
            if !e.settled {
                let a = self.assigned.entry((e.object.clone(), fy, e.element.clone())).or_default();
                *a = a.saturating_add(e.local.saturating_mul(s));
            }
        }
        for ev in &rec.events {
            match ev {
                ControllingEvent::Status { object, action } => {
                    if s > Decimal::ZERO {
                        let st = self.status.entry(object.clone()).or_default();
                        match action {
                            StatusAction::Release | StatusAction::RevokeTechnicallyComplete => st.status = Status::Released,
                            StatusAction::TechnicallyComplete => st.status = Status::TechnicallyComplete,
                            StatusAction::Close => st.status = Status::Closed,
                            StatusAction::RevokeClose => st.status = Status::TechnicallyComplete,
                            StatusAction::Lock => st.locked = true,
                            StatusAction::Unlock => st.locked = false,
                        }
                    }
                }
                ControllingEvent::Settled { object, local, group, .. } => {
                    self.run(object, number, fy, period, true, s);
                    if let Obj::Order(o) = object {
                        if let Some(p) = self.production.get_mut(o) {
                            p.settled.add(*local, *group, Decimal::ZERO, s);
                        }
                    }
                }
                ControllingEvent::ProductionOrder(po) => {
                    if s > Decimal::ZERO {
                        self.production.insert(
                            po.order.clone(),
                            ProdState {
                                order: (**po).clone(),
                                delivered: Decimal::ZERO,
                                received: Val::default(),
                                yield_quantity: Decimal::ZERO,
                                scrap: Decimal::ZERO,
                                final_confirmed: false,
                                final_confirmations: 0,
                                settled: Val::default(),
                            },
                        );
                    } else {
                        self.production.remove(&po.order);
                    }
                }
                ControllingEvent::ProductionChanged(po) => {
                    if s > Decimal::ZERO {
                        if let Some(p) = self.production.get_mut(&po.order) {
                            p.order = (**po).clone();
                        }
                    }
                }
                ControllingEvent::Delivered { order, quantity, local, group } => {
                    if let Some(p) = self.production.get_mut(order) {
                        p.delivered = p.delivered.saturating_add(quantity.saturating_mul(s));
                        p.received.add(*local, *group, *quantity, s);
                    }
                }
                ControllingEvent::Confirmed { order, yield_quantity, scrap, final_confirmation } => {
                    if let Some(p) = self.production.get_mut(order) {
                        p.yield_quantity = p.yield_quantity.saturating_add(yield_quantity.saturating_mul(s));
                        p.scrap = p.scrap.saturating_add(scrap.saturating_mul(s));
                        if *final_confirmation {
                            p.final_confirmations =
                                if s > Decimal::ZERO { p.final_confirmations.saturating_add(1) } else { p.final_confirmations.saturating_sub(1) };
                            p.final_confirmed = p.final_confirmations > 0;
                        }
                    }
                }
                ControllingEvent::Wip { object, account, local, group } => {
                    self.run(object, number, fy, period, false, s);
                    self.wip.entry(object.clone()).or_default().add(*local, *group, Decimal::ZERO, s);
                    self.ledger.entry(account.clone()).or_default().add(*local, *group, Decimal::ZERO, s);
                }
                ControllingEvent::Variance { order, category, local } => {
                    let v = self.variances.entry((order.clone(), *category)).or_default();
                    *v = v.saturating_add(local.saturating_mul(s));
                }
                ControllingEvent::Estimate(e) => {
                    let es = self.estimates.entry((e.material.clone(), e.plant.clone())).or_default();
                    if s > Decimal::ZERO {
                        es.marked = Some((**e).clone());
                    } else if es.marked.as_ref() == Some(&**e) {
                        es.marked = None;
                    }
                }
                ControllingEvent::EstimateReleased { material, plant, fiscal_year, period, .. } => {
                    let es = self.estimates.entry((material.clone(), plant.clone())).or_default();
                    if s > Decimal::ZERO {
                        es.released = es.marked.take();
                        es.released_in.insert((*fiscal_year, *period));
                    }
                }
                ControllingEvent::Ra { object, category, account, counter, local, group } => {
                    self.run(object, number, fy, period, false, s);
                    self.ledger.entry(account.clone()).or_default().add(*local, *group, Decimal::ZERO, s);
                    if let Some(c) = counter {
                        self.ledger.entry(c.clone()).or_default().add(-*local, -*group, Decimal::ZERO, s);
                    }
                    self.ra.entry((object.clone(), category.clone())).or_default().add(*local, *group, Decimal::ZERO, s);
                }
                ControllingEvent::KeyFigure { object, key, fiscal_year, period, value } => {
                    let k = self.key_figures.entry((object.clone(), key.clone(), *fiscal_year, *period)).or_default();
                    *k = k.saturating_add(value.saturating_mul(s));
                }
                ControllingEvent::CycleRun { cycle, fiscal_year, period } => {
                    if s > Decimal::ZERO {
                        self.cycle_runs.insert((cycle.clone(), *fiscal_year, *period), number.to_string());
                    } else {
                        self.cycle_runs.remove(&(cycle.clone(), *fiscal_year, *period));
                    }
                }
            }
        }
        // Drop zero rows so a reversal leaves the state as it was before the original.
        self.values.retain(|_, v| *v != Val::default());
        self.settled_credits.retain(|_, v| *v != Val::default());
        self.statistical.retain(|_, v| *v != Val::default());
        self.statistical_periods.retain(|_, v| *v != Val::default());
        self.assigned.retain(|_, v| !v.is_zero());
        self.resources.retain(|_, v| *v != Val::default());
        self.wip.retain(|_, v| *v != Val::default());
        self.ra.retain(|_, v| *v != Val::default());
        self.ledger.retain(|_, v| *v != Val::default());
        self.variances.retain(|_, v| !v.is_zero());
        self.key_figures.retain(|_, v| !v.is_zero());
        self.estimates.retain(|_, v| *v != EstimateState::default());
        self.activity_in.retain(|_, v| *v != Val::default());
    }
}
