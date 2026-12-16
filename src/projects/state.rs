//! Project state, re-derived from the `projects` records of the documents.

use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityState {
    pub hours: Decimal,
    pub cost: Decimal,
    pub final_confirmation: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequisitionState {
    pub element: String,
    pub date: Date,
    pub open: Decimal,
    /// Network the requisition was created for (cancelled at its technical completion).
    pub network: Option<String>,
}

/// A project interest run: (document, (from, to)).
pub type InterestRunRef = (String, (Date, Date));

/// Progress of an activity entered for a period: (fiscal year, period, percent).
pub type ProgressAt = (i32, u32, Decimal);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectsState {
    /// Budget per (element, fiscal year; `None` = overall).
    pub budget: BTreeMap<(String, Option<i32>), Decimal>,
    pub released: BTreeMap<(String, Option<i32>), Decimal>,
    /// Budget documents per element (line-item report).
    pub budget_documents: BTreeMap<String, Vec<String>>,
    /// User statuses set per element.
    pub user: BTreeMap<String, BTreeSet<String>>,
    pub requisitions: BTreeMap<String, RequisitionState>,
    pub activities: BTreeMap<(String, String), ActivityState>,
    pub milestones: BTreeSet<(String, String)>,
    /// Borrowing-cost runs per project: (document, capitalised interval).
    pub capitalised: BTreeMap<String, Vec<(String, CapitalisedDelta)>>,
    /// Resource-related billing: processed cost per (element, source, state).
    pub rrb: BTreeMap<(String, String, RrbState), Decimal>,
    /// Entered progress per element: (fiscal year, period, percent) (PROJ-068).
    pub progress: BTreeMap<String, Vec<(i32, u32, Decimal)>>,
    /// Entered cost to complete per element (PROJ-088).
    pub to_complete: BTreeMap<String, Vec<(i32, u32, Decimal)>>,
    /// Contract price changes (variable consideration, PROJ-094).
    pub price_changes: Vec<ra::PriceDelta>,
    /// Flags set per element (deletion flag, locks; PROJ-016, PROJ-025).
    pub flags: BTreeMap<String, BTreeSet<Flag>>,
    /// Network status set by status changes (technically complete, closed; PROJ-030).
    pub network_status: BTreeMap<String, network::NetworkAction>,
    /// Plan values per (element, version, fiscal year, period (0: whole year), cost type).
    pub plan: BTreeMap<(String, u32, i32, u32, String), Decimal>,
    /// Project interest runs per project: (document, (from, to)) (PROJ-076).
    pub interest_runs: BTreeMap<String, Vec<InterestRunRef>>,
    /// Cancelled resource-related billing requests (PROJ-109).
    pub rrb_cancelled: BTreeSet<String>,
    /// Open reservations (components, funds reservations; PROJ-083).
    pub reservations: BTreeMap<String, funds::ReservationState>,
    /// Commitment date of purchase orders carried forward (PROJ-084).
    pub carried_orders: BTreeMap<String, Date>,
    /// Commitment date of requisitions of planning carried forward (PROJ-084).
    pub carried_requisitions: BTreeMap<String, Date>,
    /// Overhead on commitments per (element, fiscal year, overhead element) (PROJ-078).
    pub overhead_commitment: BTreeMap<(String, i32, String), Decimal>,
    /// Billed to joint-venture partners per (project, partner) (PROJ-019).
    pub jv_billed: BTreeMap<(String, String), Decimal>,
    /// Entered progress per (network, activity): (fiscal year, period, percent) (PROJ-068).
    pub activity_progress: BTreeMap<(String, String), Vec<ProgressAt>>,
    /// Revenue and cost of sales passed on to profitability per project-result-valuation element (PROJ-116).
    pub ra_transferred: BTreeMap<String, (Decimal, Decimal)>,
    /// Project activity of requisitions, order lines and reservations (PROJ-059, PROJ-063).
    pub activity_links: BTreeMap<(actproc::LinkKind, String), (String, String)>,
    /// Service entry sheets (PROJ-060).
    pub sheets: BTreeMap<String, actproc::SheetState>,
    /// Component reservations of activities (PROJ-063).
    pub components: BTreeMap<String, actproc::ComponentState>,
}

impl ProjectsState {
    pub fn apply(&mut self, d: &Document, docs: &BTreeMap<String, Document>) {
        if let Some(o) = &d.reverses {
            if let Some(rec) = docs.get(o).and_then(|x| x.projects.as_deref()) {
                self.record(o, rec, -Decimal::ONE);
            }
        }
        if let Some(rec) = d.projects.as_deref() {
            self.record(&d.number, rec, Decimal::ONE);
        }
    }

    fn record(&mut self, number: &str, rec: &ProjectsRecord, s: Decimal) {
        let pos = s > Decimal::ZERO;
        for b in &rec.budget {
            let k = (b.element.clone(), b.year);
            *self.budget.entry(k.clone()).or_default() += b.budget * s;
            *self.released.entry(k.clone()).or_default() += b.released * s;
            let docs = self.budget_documents.entry(b.element.clone()).or_default();
            if pos {
                if !docs.iter().any(|x| x == number) {
                    docs.push(number.to_string());
                }
            } else {
                docs.retain(|x| x != number);
            }
        }
        self.budget.retain(|_, v| !v.is_zero());
        self.released.retain(|_, v| !v.is_zero());
        self.budget_documents.retain(|_, v| !v.is_empty());
        for u in &rec.user_status {
            let on = u.set == pos;
            let set = self.user.entry(u.element.clone()).or_default();
            if on {
                set.insert(u.status.clone());
            } else {
                set.remove(&u.status);
            }
        }
        self.user.retain(|_, v| !v.is_empty());
        for q in &rec.requisitions {
            let e = self.requisitions.entry(q.number.clone()).or_insert_with(|| RequisitionState {
                element: q.element.clone(),
                date: q.date,
                open: Decimal::ZERO,
                network: q.network.clone(),
            });
            e.open += q.open * s;
            if !pos && e.open.is_zero() && q.open > Decimal::ZERO {
                // Reversal of the creation removes the requisition.
                self.requisitions.remove(&q.number);
            }
        }
        for r in &rec.reservations {
            let e = self.reservations.entry(r.number.clone()).or_insert_with(|| funds::ReservationState {
                kind: r.kind,
                element: r.element.clone(),
                date: r.date,
                open: Decimal::ZERO,
            });
            e.open += r.open * s;
            if !pos && e.open.is_zero() && r.open > Decimal::ZERO {
                self.reservations.remove(&r.number);
            }
        }
        for c in &rec.carried {
            let date = if pos { c.to } else { c.from };
            match c.kind {
                funds::CarriedKind::Requisition => {
                    if let Some(q) = self.requisitions.get_mut(&c.number) {
                        q.date = date;
                    }
                }
                funds::CarriedKind::Reservation => {
                    if let Some(q) = self.reservations.get_mut(&c.number) {
                        q.date = date;
                    }
                }
                funds::CarriedKind::Order => {
                    if pos {
                        self.carried_orders.insert(c.number.clone(), date);
                    } else if self.carried_orders.get(&c.number) == Some(&c.to) {
                        self.carried_orders.remove(&c.number);
                    }
                }
                funds::CarriedKind::PlanningRequisition => {
                    if pos {
                        self.carried_requisitions.insert(c.number.clone(), date);
                    } else if self.carried_requisitions.get(&c.number) == Some(&c.to) {
                        self.carried_requisitions.remove(&c.number);
                    }
                }
            }
        }
        for c in &rec.confirmations {
            let a = self.activities.entry((c.network.clone(), c.activity.clone())).or_default();
            a.hours += c.hours * s;
            a.cost += c.cost * s;
            let f = Decimal::from(c.final_confirmation) * s;
            if f > Decimal::ZERO {
                a.final_confirmation = true;
            } else if f < Decimal::ZERO {
                a.final_confirmation = false;
            }
            if *a == ActivityState::default() {
                self.activities.remove(&(c.network.clone(), c.activity.clone()));
            }
        }
        for m in &rec.milestones {
            if pos {
                self.milestones.insert(m.clone());
            } else {
                self.milestones.remove(m);
            }
        }
        for c in &rec.capitalised {
            let v = self.capitalised.entry(c.project.clone()).or_default();
            if pos {
                v.push((number.to_string(), c.clone()));
            } else {
                v.retain(|(n, _)| n != number);
            }
        }
        self.capitalised.retain(|_, v| !v.is_empty());
        for r in &rec.rrb {
            *self.rrb.entry((r.element.clone(), r.source.clone(), r.state)).or_default() += r.cost * s;
        }
        self.rrb.retain(|_, v| !v.is_zero());
        for p in &rec.progress {
            let map = if p.to_complete { &mut self.to_complete } else { &mut self.progress };
            let v = map.entry(p.element.clone()).or_default();
            let e = (p.fiscal_year, p.period, p.percent);
            if pos {
                v.push(e);
            } else if let Some(i) = v.iter().position(|x| *x == e) {
                v.remove(i);
            }
        }
        self.progress.retain(|_, v| !v.is_empty());
        self.to_complete.retain(|_, v| !v.is_empty());
        for (n, a) in &rec.networks {
            use network::NetworkAction as A;

            let next = match (a, pos) {
                (A::TechnicallyComplete, true) | (A::Close, false) => Some(A::TechnicallyComplete),
                (A::Close, true) => Some(A::Close),
                (A::TechnicallyComplete, false) | (A::RevokeTechnicallyComplete, true) => None,
                (A::RevokeTechnicallyComplete, false) => Some(A::TechnicallyComplete),
            };
            match next {
                Some(x) => {
                    self.network_status.insert(n.clone(), x);
                }
                None => {
                    self.network_status.remove(n);
                }
            }
        }
        for p in &rec.plan {
            let l = &p.line;
            *self.plan.entry((l.element.clone(), p.version, l.fiscal_year, l.period.unwrap_or(0), l.cost_element.clone())).or_default() +=
                l.amount * s;
        }
        self.plan.retain(|_, v| !v.is_zero());
        for c in &rec.interest {
            let v = self.interest_runs.entry(c.project.clone()).or_default();
            if pos {
                v.push((number.to_string(), (c.from, c.to)));
            } else {
                v.retain(|(n, _)| n != number);
            }
        }
        self.interest_runs.retain(|_, v| !v.is_empty());
        for r in &rec.rrb_cancelled {
            if pos {
                self.rrb_cancelled.insert(r.clone());
            } else {
                self.rrb_cancelled.remove(r);
            }
        }
        for f in &rec.flags {
            let set = self.flags.entry(f.element.clone()).or_default();
            if f.set == pos {
                set.insert(f.flag);
            } else {
                set.remove(&f.flag);
            }
        }
        self.flags.retain(|_, v| !v.is_empty());
        for o in &rec.overhead_commitments {
            *self.overhead_commitment.entry((o.element.clone(), o.fiscal_year, o.cost_element.clone())).or_default() += o.amount * s;
        }
        self.overhead_commitment.retain(|_, v| !v.is_zero());
        for j in &rec.jv {
            *self.jv_billed.entry((j.project.clone(), j.partner.clone())).or_default() += j.amount * s;
        }
        self.jv_billed.retain(|_, v| !v.is_zero());
        for a in &rec.activity_progress {
            let v = self.activity_progress.entry((a.network.clone(), a.activity.clone())).or_default();
            let e = (a.fiscal_year, a.period, a.percent);
            if pos {
                v.push(e);
            } else if let Some(i) = v.iter().position(|x| *x == e) {
                v.remove(i);
            }
        }
        self.activity_progress.retain(|_, v| !v.is_empty());
        for t in &rec.ra_transfers {
            let x = self.ra_transferred.entry(t.wbs.clone()).or_default();
            x.0 += t.revenue * s;
            x.1 += t.cost_of_sales * s;
        }
        self.ra_transferred.retain(|_, v| !v.0.is_zero() || !v.1.is_zero());
        for l in &rec.activity_links {
            let k = (l.kind, l.key.clone());
            if pos {
                self.activity_links.insert(k, (l.network.clone(), l.activity.clone()));
            } else {
                self.activity_links.remove(&k);
            }
        }
        for x in &rec.service_sheets {
            let entered = Decimal::from(x.entered) * s;
            let accepted = Decimal::from(x.accepted) * s;
            if entered > Decimal::ZERO {
                self.sheets.insert(x.number.clone(), actproc::SheetState { po: x.po.clone(), item: x.item, quantity: x.quantity, accepted: false });
            }
            if let Some(sh) = self.sheets.get_mut(&x.number) {
                if accepted > Decimal::ZERO {
                    sh.accepted = true;
                } else if accepted < Decimal::ZERO {
                    sh.accepted = false;
                }
            }
            if entered < Decimal::ZERO {
                self.sheets.remove(&x.number);
            }
        }
        for c in &rec.components {
            let e = self.components.entry(c.number.clone()).or_insert_with(|| actproc::ComponentState {
                network: c.network.clone(),
                activity: c.activity.clone(),
                element: c.element.clone(),
                material: c.material.clone(),
                plant: c.plant.clone(),
                ..actproc::ComponentState::default()
            });
            e.quantity += c.quantity * s;
            e.issued += c.issued * s;
            e.value += c.value * s;
        }
        self.components.retain(|_, c| !c.quantity.is_zero() || !c.issued.is_zero() || !c.value.is_zero());
        for p in &rec.price_changes {
            if pos {
                self.price_changes.push(p.clone());
            } else if let Some(i) = self.price_changes.iter().position(|x| x == p) {
                self.price_changes.remove(i);
            }
        }
    }

    pub fn user_statuses(&self, element: &str) -> BTreeSet<String> {
        self.user.get(element).cloned().unwrap_or_default()
    }

    pub fn budget_of(&self, element: &str, year: Option<i32>) -> Decimal {
        self.budget.get(&(element.to_string(), year)).copied().unwrap_or_default()
    }

    pub fn released_of(&self, element: &str, year: Option<i32>) -> Decimal {
        self.released.get(&(element.to_string(), year)).copied().unwrap_or_default()
    }

    /// Whether the element carries a budget for the key (any budget document on it).
    pub fn has_budget(&self, element: &str, year: Option<i32>) -> bool {
        self.budget.contains_key(&(element.to_string(), year))
    }
}
