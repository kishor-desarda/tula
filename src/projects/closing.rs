//! Project closing and project reports built on the documents (PROJ-055, PROJ-085, PROJ-124, PROJ-126,
//! PROJ-128, PROJ-131): return of unused budget, the closing check list, line items per element,
//! project-result-valuation values in the margin report and the Ind AS 115 contract-balance
//! disclosure.

use super::*;
use crate::controlling::RaCategory;

/// Return the unused budget of a project's elements (budget minus assigned value) at technical
/// completion or closure (PROJ-055).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnUnused {
    pub project: String,
    pub date: Date,
}

pub(crate) fn return_unused(cfg: &Config, st: &State, r: &ReturnUnused) -> R<Draft> {
    element(cfg, &r.project)?;
    let s = st.controlling.status_of(&Obj::Wbs(r.project.clone())).status;
    if !matches!(s, Status::TechnicallyComplete | Status::Closed) {
        return Err(err(ProjectsRejection::Invalid("unused budget is returned at technical completion or closure")));
    }
    let rows = report::hierarchy(cfg, st, &r.project, None);
    // Lowest elements first: a parent's budget can only shrink to what stays distributed.
    let mut lines: Vec<budget::BudgetLine> = Vec::new();
    for row in rows.iter().rev() {
        if !st.projects.has_budget(&row.element, None) {
            continue;
        }
        let dist: Decimal = rows
            .iter()
            .filter(|x| cfg.controlling.projects.get(&x.element).and_then(|m| m.parent.as_deref()) == Some(row.element.as_str()))
            .map(|x| {
                let returned: Decimal = lines.iter().filter(|l| l.element == x.element).map(|l| l.amount).sum();
                x.budget - returned
            })
            .sum();
        // The budget keeps what it covers itself plus what stays distributed (as the budget
        // check and the closing check count it).
        let keep = row.assigned.max(Decimal::ZERO).checked_add(dist).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
        let unused = row.budget - keep;
        if unused > Decimal::ZERO {
            lines.push(budget::BudgetLine { element: row.element.clone(), year: None, amount: unused });
        }
    }
    if lines.is_empty() {
        return Err(err(ProjectsRejection::Invalid("no unused budget")));
    }
    budget::post(
        cfg,
        st,
        &budget::BudgetDoc { date: r.date, kind: budget::BudgetKind::Return, lines, text: format!("Unused budget of {}", r.project) },
    )
}

/// What still stops a project from being closed (PROJ-124).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClosingIssue {
    NotTechnicallyComplete(String),
    /// Cost or revenue not settled.
    Balance(String, Decimal),
    OpenCommitment(String, Decimal),
    /// Project-result-valuation values still posted (final project result valuation not run).
    ResultsAnalysis(String),
    UnusedBudget(String, Decimal),
}

pub fn closing_check(cfg: &Config, st: &State, top: &str) -> Vec<ClosingIssue> {
    let mut out = Vec::new();
    for row in report::hierarchy(cfg, st, top, None) {
        let w = row.element;
        let o = Obj::Wbs(w.clone());
        let s = st.controlling.status_of(&o).status;
        if !matches!(s, Status::TechnicallyComplete | Status::Closed) {
            out.push(ClosingIssue::NotTechnicallyComplete(w.clone()));
        }
        let bal = st.controlling.balance(&o, None).local;
        if !bal.is_zero() {
            out.push(ClosingIssue::Balance(w.clone(), bal));
        }
        let c = commit::commitment_of(cfg, st, &w, None);
        if !c.is_zero() {
            out.push(ClosingIssue::OpenCommitment(w.clone(), c));
        }
        if st.controlling.ra.iter().any(|((x, _), v)| *x == o && !(v.local.is_zero() && v.group.is_zero())) {
            out.push(ClosingIssue::ResultsAnalysis(w.clone()));
        }
        let dist: Decimal = budget::children(cfg, &w).iter().map(|x| st.projects.budget_of(x, None)).sum();
        let unused = row.budget - dist - row.assigned.max(Decimal::ZERO);
        if st.projects.has_budget(&w, None) && unused > Decimal::ZERO {
            out.push(ClosingIssue::UnusedBudget(w.clone(), unused));
        }
    }
    out
}

/// Kind of a project line item (PROJ-126).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ItemKind {
    Actual,
    Statistical,
    Settlement,
    Commitment,
    Budget,
    Plan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineItem {
    pub kind: ItemKind,
    pub document: String,
    pub date: Date,
    /// Cost type (budget: empty).
    pub element: String,
    pub amount: Decimal,
}

/// Line items of an element with their source documents: actual, statistical and settlement
/// entries, requisition commitments, budget and plan documents (reversals included, negated).
pub fn line_items(st: &State, w: &str) -> Vec<LineItem> {
    let o = Obj::Wbs(w.to_string());
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let (controlling_rec, projects_rec, sign) = match &d.reverses {
            Some(orig) => {
                let x = st.documents.get(orig);
                (x.and_then(|x| x.controlling.as_deref()), x.and_then(|x| x.projects.as_deref()), -Decimal::ONE)
            }
            None => (d.controlling.as_deref(), d.projects.as_deref(), Decimal::ONE),
        };
        let item = |kind, element: &str, amount: Decimal| LineItem {
            kind,
            document: n.clone(),
            date: d.date,
            element: element.to_string(),
            amount: amount * sign,
        };
        if let Some(r) = controlling_rec {
            for e in r.entries.iter().filter(|e| e.object == o) {
                let kind = if e.settled {
                    ItemKind::Settlement
                } else if e.statistical {
                    ItemKind::Statistical
                } else {
                    ItemKind::Actual
                };
                out.push(item(kind, &e.element, e.local));
            }
        }
        if let Some(r) = projects_rec {
            for q in r.requisitions.iter().filter(|q| q.element == w) {
                out.push(item(ItemKind::Commitment, "", q.open));
            }
            for b in r.budget.iter().filter(|b| b.element == w) {
                out.push(item(ItemKind::Budget, "", b.budget));
            }
            for p in r.plan.iter().filter(|p| p.line.element == w && p.version == 0) {
                out.push(item(ItemKind::Plan, &p.line.cost_element, p.line.amount));
            }
        }
    }
    out
}

/// Project-result-valuation values of a project (PROJ-128): posted contract asset, contract liability,
/// work in process and reserves of its project-result-valuation elements.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RaPosition {
    pub contract_asset: Decimal,
    pub contract_liability: Decimal,
    pub wip: Decimal,
    pub reserves: Decimal,
    /// Recognised revenue: billed revenue plus the posted revenue adjustment.
    pub recognised_revenue: Decimal,
}

pub fn ra_position(cfg: &Config, st: &State, top: &str) -> RaPosition {
    let sub = controlling::subtree(cfg, top);
    let mut p = RaPosition::default();
    for ((o, c), v) in &st.controlling.ra {
        let Obj::Wbs(w) = o else { continue };
        if !sub.contains(w) {
            continue;
        }
        match c {
            RaCategory::ContractAsset | RaCategory::DownPaymentOffset => p.contract_asset += v.local,
            RaCategory::ContractLiability => p.contract_liability -= v.local,
            RaCategory::Wip => p.wip += v.local,
            RaCategory::LossReserve | RaCategory::UnrealisedCostReserve | RaCategory::Reserve(_) => p.reserves -= v.local,
        }
    }
    let m = report::margin(cfg, st, top);
    p.recognised_revenue = m.revenue + p.contract_asset - p.contract_liability;
    p
}

/// Ind AS 115 contract balances of a project-result-valuation element for a period (PROJ-131).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ContractDisclosure {
    pub opening_asset: Decimal,
    pub opening_liability: Decimal,
    pub closing_asset: Decimal,
    pub closing_liability: Decimal,
    /// Revenue of the period out of the opening contract liability.
    pub revenue_from_opening_liability: Decimal,
    /// Transaction price not yet recognised at the end (remaining performance obligation).
    pub remaining_obligation: Decimal,
}

fn balances(st: &State, w: &str, upto: Date) -> (Decimal, Decimal) {
    let (mut a, mut l) = (Decimal::ZERO, Decimal::ZERO);
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        if d.date > upto {
            continue;
        }
        let (rec, sign) = match &d.reverses {
            Some(o) => (st.documents.get(o).and_then(|x| x.controlling.as_deref()), -Decimal::ONE),
            None => (d.controlling.as_deref(), Decimal::ONE),
        };
        let Some(rec) = rec else { continue };
        for e in &rec.events {
            if let controlling::ControllingEvent::Ra { object: Obj::Wbs(x), category, local, counter, .. } = e {
                if x != w {
                    continue;
                }
                match category {
                    RaCategory::ContractAsset => a += *local * sign,
                    RaCategory::DownPaymentOffset if counter.is_some() => a += *local * sign,
                    RaCategory::ContractLiability => l -= *local * sign,
                    _ => {}
                }
            }
        }
    }
    (a, l)
}

pub fn contract_disclosure(cfg: &Config, st: &State, w: &str, from: Date, to: Date) -> R<ContractDisclosure> {
    let before = from.add_days(-1);
    let (oa, ol) = balances(st, w, before);
    let (ca, cl) = balances(st, w, to);
    let key = cfg
        .controlling
        .projects
        .get(w)
        .and_then(|m| m.results_analysis.as_ref())
        .ok_or(err(ProjectsRejection::Invalid("not a project-result-valuation element")))?;
    let upto = crate::engine::fiscal(cfg, to)?;
    let price = key.planned_revenue + ra::price_changes(st, w, upto);
    let v = controlling::ra::calculate(cfg, st, w, upto)?;
    Ok(ContractDisclosure {
        opening_asset: oa,
        opening_liability: ol,
        closing_asset: ca,
        closing_liability: cl,
        revenue_from_opening_liability: (ol - cl).max(Decimal::ZERO).min(ol),
        remaining_obligation: (price - v.revenue).max(Decimal::ZERO),
    })
}
