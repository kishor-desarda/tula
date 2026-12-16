//! Project reports (PROJ-125, PROJ-126, PROJ-128, PROJ-130): hierarchy report with roll-up, budget
//! line items, revenue and margin per project and the ageing of project costs not yet settled
//! (capital work in progress by project, Schedule III).

use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HierarchyRow {
    pub element: String,
    pub level: usize,
    /// Actual costs (not settled credits) and revenues of the element itself.
    pub actual: Decimal,
    pub revenue: Decimal,
    /// Settled out of the element.
    pub settled: Decimal,
    pub commitment: Decimal,
    pub budget: Decimal,
    pub released: Decimal,
    /// Totals of the element and every element below it.
    pub total_actual: Decimal,
    pub total_revenue: Decimal,
    pub total_commitment: Decimal,
    /// Assigned (actual + commitment) and available budget at the budget-carrying element.
    pub assigned: Decimal,
    pub available: Decimal,
    /// Operative plan (version 0) of the element: cost and revenue (PROJ-037, PROJ-039, PROJ-125).
    pub plan_cost: Decimal,
    pub plan_revenue: Decimal,
    pub total_plan_cost: Decimal,
}

/// Entries of the documents (a reversal with its original's record, negated) up to a date.
pub(crate) fn entries(st: &State, upto: Option<Date>) -> Vec<(Date, controlling::ControllingEntry)> {
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if upto.is_some_and(|u| d.date > u) {
            continue;
        }
        let (rec, neg) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), false),
            (None, Some(o)) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), true),
            _ => (None, false),
        };
        let Some(rec) = rec else { continue };
        for e in &rec.entries {
            let mut e = e.clone();
            if neg {
                e.local = -e.local;
                e.group = -e.group;
                e.quantity = -e.quantity;
            }
            out.push((d.date, e));
        }
    }
    out
}

/// (actual cost, revenue, settled) of one element, optionally of one fiscal year.
fn own_values(cfg: &Config, st: &State, w: &str, year: Option<i32>) -> (Decimal, Decimal, Decimal) {
    let o = Obj::Wbs(w.to_string());
    let (mut actual, mut revenue, mut settled) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for (d, e) in entries(st, None) {
        if e.object != o || e.statistical {
            continue;
        }
        if year.is_some_and(|y| crate::engine::fiscal(cfg, d).ok().map(|f| f.0) != Some(y)) {
            continue;
        }
        if e.settled {
            settled -= e.local;
        } else if cfg.controlling.cost_elements.get(&e.element).is_some_and(|c| c.category.revenue()) {
            revenue -= e.local;
        } else {
            actual += e.local;
        }
    }
    (actual, revenue, settled)
}

/// Hierarchy report of a project (overall, or one fiscal year).
pub fn hierarchy(cfg: &Config, st: &State, top: &str, year: Option<i32>) -> Vec<HierarchyRow> {
    let mut rows = Vec::new();
    walk(cfg, st, top, 0, year, &mut rows);
    // Roll up totals bottom-up.
    let sub: Vec<String> = rows.iter().map(|r| r.element.clone()).collect();
    for w in &sub {
        let members = controlling::subtree(cfg, w);
        let (ta, tr, tc, tp) =
            rows.iter().filter(|r| members.contains(&r.element)).fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |acc, r| {
                (acc.0 + r.actual, acc.1 + r.revenue, acc.2 + r.commitment, acc.3 + r.plan_cost)
            });
        if let Some(r) = rows.iter_mut().find(|r| &r.element == w) {
            (r.total_actual, r.total_revenue, r.total_commitment, r.total_plan_cost) = (ta, tr, tc, tp);
        }
    }
    let exempt = project_of(cfg, top)
        .and_then(|(_, p)| p.availability.as_ref())
        .and_then(|a| cfg.projects.availability.get(a))
        .map(|p| p.exempt.clone())
        .unwrap_or_default();
    for r in &mut rows {
        if st.projects.has_budget(&r.element, year) {
            r.assigned = budget::covered(cfg, st, &st.projects.budget, &r.element, year, &exempt);
            let dist: Decimal = budget::children(cfg, &r.element).iter().map(|c| st.projects.budget_of(c, year)).sum();
            r.available = r.budget - dist - r.assigned;
        }
    }
    rows
}

fn walk(cfg: &Config, st: &State, w: &str, level: usize, year: Option<i32>, rows: &mut Vec<HierarchyRow>) {
    let (actual, revenue, settled) = own_values(cfg, st, w, year);
    rows.push(HierarchyRow {
        element: w.to_string(),
        level,
        actual,
        revenue,
        settled,
        commitment: commit::commitment_of(cfg, st, w, year),
        budget: st.projects.budget_of(w, year),
        released: st.projects.released_of(w, year),
        plan_cost: plan::plan_of(cfg, st, w, 0, year, None).0,
        plan_revenue: plan::plan_of(cfg, st, w, 0, year, None).1,
        ..HierarchyRow::default()
    });
    for c in budget::children(cfg, w) {
        walk(cfg, st, &c, level + 1, year, rows);
    }
}

/// Budget documents of an element (line items).
pub fn budget_documents(st: &State, element: &str) -> Vec<String> {
    st.projects.budget_documents.get(element).cloned().unwrap_or_default()
}

/// Revenue, costs and margin of a project from its ledger lines (company currency).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Margin {
    pub revenue: Decimal,
    pub cost: Decimal,
    pub margin: Decimal,
}

pub fn margin(cfg: &Config, st: &State, top: &str) -> Margin {
    let mut m = Margin::default();
    for w in controlling::subtree(cfg, top) {
        let (a, r, _) = own_values(cfg, st, &w, None);
        m.cost += a;
        m.revenue += r;
    }
    m.margin = m.revenue - m.cost;
    m
}

/// Ageing of a project's costs still on the project (not settled) at a date, oldest settled
/// first: (less than 1 year, 1-2 years, 2-3 years, more than 3 years). Schedule III asks this per
/// project of capital work in progress, split in progress / temporarily suspended.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Ageing {
    pub buckets: [Decimal; 4],
    pub suspended: bool,
}

pub fn ageing(cfg: &Config, st: &State, top: &str, at: Date) -> Ageing {
    let exp = interest::expenditure(cfg, st, top, at);
    // Settled credits of the subtree up to the date.
    let sub = controlling::subtree(cfg, top);
    let mut settled = Decimal::ZERO;
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date > at {
            continue;
        }
        let (rec, sign) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), Decimal::ONE),
            (None, Some(o)) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), -Decimal::ONE),
            _ => (None, Decimal::ONE),
        };
        let Some(rec) = rec else { continue };
        settled -=
            rec.entries.iter().filter(|e| e.settled && matches!(&e.object, Obj::Wbs(w) if sub.contains(w))).map(|e| e.local).sum::<Decimal>() * sign;
    }
    let mut out = Ageing::default();
    let mut left = settled;
    for (d, v) in exp {
        let take = left.min(v).max(Decimal::ZERO);
        left -= take;
        let rest = v - take;
        if rest.is_zero() {
            continue;
        }
        let days = d.days_until(at);
        let i = if days < 365 {
            0
        } else if days < 730 {
            1
        } else if days < 1095 {
            2
        } else {
            3
        };
        if let Some(b) = out.buckets.get_mut(i) {
            *b += rest;
        }
    }
    out.suspended = cfg.projects.borrowing.get(top).is_some_and(|c| c.suspended.iter().any(|(a, b)| *a <= at && at <= *b));
    out
}

/// Reconciliation of one project element with the ledger (PROJ-129).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ReconRow {
    pub element: String,
    /// Project values from ledger lines (primary costs, revenues, settlement credits to ledger
    /// receivers), as recorded in cost accounting.
    pub project: Decimal,
    /// Ledger lines carrying the element on cost-element accounts.
    pub ledger: Decimal,
    /// Values moved in cost accounting only (allocations, internal settlement, reposting):
    /// not in the ledger, shown for completeness.
    pub cost_only: Decimal,
}

impl ReconRow {
    pub fn difference(&self) -> Decimal {
        self.project - self.ledger
    }
}

/// Project values against the ledger per element of a project (PROJ-129): what cost accounting
/// holds from ledger lines must equal the ledger lines with the element.
pub fn reconcile(cfg: &Config, st: &State, top: &str) -> Vec<ReconRow> {
    let sub = controlling::subtree(cfg, top);
    let mut rows: BTreeMap<String, ReconRow> = sub.iter().map(|w| (w.clone(), ReconRow { element: w.clone(), ..ReconRow::default() })).collect();
    let ledger_element = |a: &str| cfg.controlling.cost_elements.get(a).is_some_and(|c| !c.category.secondary());
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let (rec, sign) = match (&d.controlling, &d.reverses) {
            (Some(r), _) => (Some(r.as_ref()), Decimal::ONE),
            (None, Some(o)) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), -Decimal::ONE),
            _ => (None, Decimal::ONE),
        };
        // Distribution and reposting lines repeat cost-accounting values by profit centre.
        let repeats = rec.is_some_and(|r| matches!(r.kind, ControllingKind::Distribution | ControllingKind::Reposting));
        if !repeats {
            for l in &d.lines {
                let Some(w) = l.controlling.as_ref().and_then(|c| c.wbs.as_ref()) else { continue };
                if let Some(r) = rows.get_mut(w) {
                    if ledger_element(&l.account) {
                        r.ledger += l.local;
                    }
                }
            }
        }
        let Some(rec) = rec else { continue };
        for e in &rec.entries {
            let Obj::Wbs(w) = &e.object else { continue };
            let Some(r) = rows.get_mut(w) else { continue };
            if e.line.is_some() && !repeats && ledger_element(&e.element) {
                r.project += e.local * sign;
            } else if !e.statistical {
                r.cost_only += e.local * sign;
            }
        }
    }
    rows.into_values().collect()
}
