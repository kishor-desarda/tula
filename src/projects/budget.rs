//! Budget documents and availability control over the WBS hierarchy (PROJ-041…PROJ-055).
//!
//! Budget is entered by documents (original, supplement, return, transfer, release, carry
//! forward), per element and per fiscal year or overall. A parent's budget must cover what is
//! distributed to its children; no budget may fall below what it covers (actual costs and
//! commitments of the element and of the lower elements without a budget of their own).
//! Availability control compares, at the nearest element that carries a budget, the assigned
//! value after each posting with the budget and acts on the highest tolerance exceeded for the
//! activity group of the posting.

use super::*;
use crate::controlling::BudgetAction;
use crate::engine::{engine_message, fiscal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BudgetKind {
    /// Original budget (entry or change, amounts are changes).
    Original,
    /// Supplement (positive amounts add).
    Supplement,
    /// Return (positive amounts are taken away).
    Return,
    /// Transfer between elements / projects: lines net to zero.
    Transfer,
    /// Release of budget (amounts are changes of the released budget).
    Release,
    /// Unused budget of `year` moved to the next fiscal year.
    CarryForward,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetLine {
    pub element: String,
    /// Fiscal year; `None` = overall budget.
    #[serde(default)]
    pub year: Option<i32>,
    pub amount: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BudgetDoc {
    pub date: Date,
    pub kind: BudgetKind,
    pub lines: Vec<BudgetLine>,
    #[serde(default)]
    pub text: String,
}

/// Activity group of a tolerance limit (PROJ-050).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ToleranceGroup {
    All,
    /// Actual postings (ledger and cost-module entries).
    Actual,
    Requisition,
    /// Purchase-order lines.
    Order,
    /// Reservations of components and manual funds reservations (PROJ-083).
    Reservation,
}

/// When availability control becomes active for a project (PROJ-048).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Activation {
    /// Active from the first budget of the project.
    #[default]
    FirstBudget,
    /// Never active.
    Never,
    /// Active once the assigned value of a budget carrier of the project passes this percentage
    /// of its budget (the posting that passes it is still accepted).
    Usage(Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tolerance {
    pub group: ToleranceGroup,
    /// Usage in percent above which the action applies.
    pub percent: Decimal,
    pub action: BudgetAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailabilityProfile {
    pub tolerances: Vec<Tolerance>,
    /// Cost types exempt from availability control (settlement, interest, overhead).
    #[serde(default)]
    pub exempt: BTreeSet<String>,
    /// Control against the annual budget of the posting year (else the overall budget).
    #[serde(default)]
    pub annual: bool,
    /// Control against the released budget instead of the budget (PROJ-046).
    #[serde(default)]
    pub against_release: bool,
    /// When the control becomes active (PROJ-048).
    #[serde(default)]
    pub activation: Activation,
}

fn key_year(annual: bool, y: Option<i32>) -> Option<i32> {
    if annual {
        y
    } else {
        None
    }
}

/// Children of an element (WBS master).
pub(crate) fn children(cfg: &Config, w: &str) -> Vec<String> {
    cfg.controlling.projects.iter().filter(|(_, m)| m.parent.as_deref() == Some(w)).map(|(id, _)| id.clone()).collect()
}

/// A cost type that is not a revenue element (balance-sheet lines are statistical only).
pub(crate) fn is_cost(cfg: &Config, el: &str) -> bool {
    cfg.controlling.cost_elements.get(el).is_some_and(|c| !c.category.revenue())
}

/// Actual (not settled, not exempt) plus commitments of the element itself.
pub(crate) fn own_assigned(cfg: &Config, st: &State, w: &str, year: Option<i32>, exempt: &BTreeSet<String>) -> Decimal {
    let o = Obj::Wbs(w.to_string());
    let actual: Decimal = st
        .controlling
        .assigned
        .iter()
        .filter(|((obj, y, el), _)| obj == &o && year.is_none_or(|fy| fy == *y) && !exempt.contains(el) && is_cost(cfg, el))
        .map(|(_, v)| *v)
        .sum();
    actual + commit::commitment_of(cfg, st, w, year)
}

/// Assigned value covered by an element's budget: its own and that of lower elements without
/// a budget for the key (budgeted children cover their own subtrees).
pub(crate) fn covered(
    cfg: &Config,
    st: &State,
    budgets: &BTreeMap<(String, Option<i32>), Decimal>,
    w: &str,
    year: Option<i32>,
    exempt: &BTreeSet<String>,
) -> Decimal {
    let mut v = own_assigned(cfg, st, w, year, exempt);
    for c in children(cfg, w) {
        if !budgets.contains_key(&(c.clone(), year)) {
            v += covered(cfg, st, budgets, &c, year, exempt);
        }
    }
    v
}

fn distributed(cfg: &Config, budgets: &BTreeMap<(String, Option<i32>), Decimal>, w: &str, year: Option<i32>) -> Decimal {
    children(cfg, w).iter().map(|c| budgets.get(&(c.clone(), year)).copied().unwrap_or_default()).sum()
}

fn profile_of<'a>(cfg: &'a Config, w: &str) -> Option<&'a AvailabilityProfile> {
    project_of(cfg, w).and_then(|(_, p)| p.availability.as_ref()).and_then(|a| cfg.projects.availability.get(a))
}

pub(crate) fn post(cfg: &Config, st: &State, b: &BudgetDoc) -> R<Draft> {
    if b.lines.is_empty() {
        return Err(err(ProjectsRejection::Invalid("budget document without lines")));
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::Budget);
    for l in &b.lines {
        // Beyond the kernel's line limit the budget totals of the hierarchy would overflow.
        if l.amount.abs() > crate::engine::MAX_AMOUNT {
            return Err(Rejection::Overflow);
        }
        element(cfg, &l.element)?;
        allowed(cfg, st, &l.element, Business::Budget)?;
        if st.controlling.status_of(&Obj::Wbs(l.element.clone())).status == Status::Closed {
            return Err(err(ProjectsRejection::SystemStatusForbids { element: l.element.clone(), status: "closed", transaction: Business::Budget }));
        }
        let e =
            |budget: Decimal, released: Decimal, year: Option<i32>| BudgetEntry { element: l.element.clone(), year, kind: b.kind, budget, released };
        match b.kind {
            BudgetKind::Original | BudgetKind::Transfer => rec.budget.push(e(l.amount, Decimal::ZERO, l.year)),
            BudgetKind::Supplement | BudgetKind::Return => {
                if l.amount <= Decimal::ZERO {
                    return Err(Rejection::NotPositive("budget supplement / return"));
                }
                let a = if b.kind == BudgetKind::Return { -l.amount } else { l.amount };
                rec.budget.push(e(a, Decimal::ZERO, l.year));
            }
            BudgetKind::Release => rec.budget.push(e(Decimal::ZERO, l.amount, l.year)),
            BudgetKind::CarryForward => {
                let y = l.year.ok_or(err(ProjectsRejection::Invalid("carry-forward needs the year it comes from")))?;
                if l.amount <= Decimal::ZERO {
                    return Err(Rejection::NotPositive("carry-forward amount"));
                }
                let exempt = profile_of(cfg, &l.element).map(|p| p.exempt.clone()).unwrap_or_default();
                let cov = super::avccur::to_budget(cfg, &l.element, covered(cfg, st, &st.projects.budget, &l.element, Some(y), &exempt), b.date)?;
                let unused = st.projects.budget_of(&l.element, Some(y)) - cov - distributed(cfg, &st.projects.budget, &l.element, Some(y));
                if l.amount > unused {
                    return Err(err(ProjectsRejection::BelowAssigned {
                        element: l.element.clone(),
                        year: Some(y),
                        budget: unused,
                        assigned: l.amount,
                    }));
                }
                // Released budget moves with it as far as it is released.
                let rel = st.projects.released_of(&l.element, Some(y)).min(l.amount);
                rec.budget.push(e(-l.amount, -rel, Some(y)));
                rec.budget.push(e(l.amount, rel, Some(y + 1)));
            }
        }
    }
    if b.kind == BudgetKind::Transfer && !rec.budget.iter().map(|e| e.budget).sum::<Decimal>().is_zero() {
        return Err(err(ProjectsRejection::TransferNotBalanced));
    }
    check(cfg, st, &rec, b.date)?;
    funds::check_programme(cfg, st, &rec)?;
    let text = if b.text.is_empty() { format!("Budget {:?}", b.kind) } else { b.text.clone() };
    let mut d = draft(cfg, b.date, text, rec)?;
    d.event = true;
    Ok(d)
}

/// Consistency of the budgets after a budget document (PROJ-042, PROJ-043, PROJ-046).
fn check(cfg: &Config, st: &State, rec: &ProjectsRecord, date: Date) -> R<()> {
    let mut budgets = st.projects.budget.clone();
    let mut released = st.projects.released.clone();
    for e in &rec.budget {
        *budgets.entry((e.element.clone(), e.year)).or_default() += e.budget;
        *released.entry((e.element.clone(), e.year)).or_default() += e.released;
    }
    let mut keys: BTreeSet<(String, Option<i32>)> = BTreeSet::new();
    for e in &rec.budget {
        keys.insert((e.element.clone(), e.year));
        if let Some(p) = cfg.controlling.projects.get(&e.element).and_then(|m| m.parent.clone()) {
            keys.insert((p, e.year));
        }
    }
    for (w, y) in &keys {
        let b = budgets.get(&(w.clone(), *y)).copied().unwrap_or_default();
        if b < Decimal::ZERO {
            return Err(err(ProjectsRejection::NegativeBudget { element: w.clone(), year: *y }));
        }
        let dist = distributed(cfg, &budgets, w, *y);
        let parent_budget = budgets.contains_key(&(w.clone(), *y)) || dist > Decimal::ZERO;
        if parent_budget && dist > b {
            return Err(err(ProjectsRejection::DistributionExceeded { element: w.clone(), year: *y, budget: b, distributed: dist }));
        }
        let r = released.get(&(w.clone(), *y)).copied().unwrap_or_default();
        if r > b || r < Decimal::ZERO {
            return Err(err(ProjectsRejection::ReleaseExceedsBudget { element: w.clone(), year: *y }));
        }
    }
    // Reductions: the budget still covers what is assigned below it.
    for e in rec.budget.iter().filter(|e| e.budget < Decimal::ZERO) {
        let exempt = profile_of(cfg, &e.element).map(|p| p.exempt.clone()).unwrap_or_default();
        let b = budgets.get(&(e.element.clone(), e.year)).copied().unwrap_or_default();
        // Assigned values in the budget currency (PROJ-052; company currency by default).
        let cov = super::avccur::to_budget(cfg, &e.element, covered(cfg, st, &budgets, &e.element, e.year, &exempt), date)?;
        let need = cov + distributed(cfg, &budgets, &e.element, e.year);
        if b < need {
            return Err(err(ProjectsRejection::BelowAssigned { element: e.element.clone(), year: e.year, budget: b, assigned: need }));
        }
    }
    Ok(())
}

/// Consistency of the budgets after the reversal of a budget document: the same checks as
/// for a new document with the opposite amounts.
pub(crate) fn check_reversal(cfg: &Config, st: &State, rec: &ProjectsRecord, date: Date) -> R<()> {
    let mut neg = ProjectsRecord::new(ProjectsKind::Budget);
    neg.budget = rec.budget.iter().map(|e| BudgetEntry { budget: -e.budget, released: -e.released, ..e.clone() }).collect();
    check(cfg, st, &neg, date)
}

/// The element carrying the budget for an element: itself or the nearest element above with a
/// budget for the key; `None` when the project has no budget for the key at all.
fn carrier(cfg: &Config, st: &State, w: &str, year: Option<i32>) -> Option<String> {
    if st.projects.has_budget(w, year) {
        return Some(w.to_string());
    }
    controlling::ancestors(cfg, w).into_iter().find(|a| st.projects.has_budget(a, year))
}

/// Whether any element of the project carries a budget (availability control is activated by
/// the first budget, PROJ-048).
pub(crate) fn activated(cfg: &Config, st: &State, top: &str) -> bool {
    let sub = controlling::subtree(cfg, top);
    let Some(p) = profile_of(cfg, top) else { return st.projects.budget.keys().any(|(w, _)| sub.contains(w)) };
    match p.activation {
        Activation::FirstBudget => st.projects.budget.keys().any(|(w, _)| sub.contains(w)),
        Activation::Never => false,
        Activation::Usage(pct) => st
            .projects
            .budget
            .iter()
            .filter(|((w, _), b)| sub.contains(w) && **b > Decimal::ZERO)
            .any(|((w, y), b)| covered(cfg, st, &st.projects.budget, w, *y, &p.exempt) * Decimal::ONE_HUNDRED >= pct * *b),
    }
}

/// Availability control of a document (PROJ-049…PROJ-052): actual entries on project elements,
/// requisition and purchase-order commitment increases.
pub(crate) fn availability(cfg: &Config, st: &State, d: &mut Draft, fy: i32) -> R<()> {
    // (element, year of the value, group) -> increase
    let mut deltas: BTreeMap<(String, i32, ToleranceGroup), Decimal> = BTreeMap::new();
    if let Some(rec) = &d.controlling {
        for e in rec.entries.iter().filter(|e| !e.statistical && !e.settled) {
            if let Obj::Wbs(w) = &e.object {
                if is_cost(cfg, &e.element) && profile_of(cfg, w).is_some_and(|p| !p.exempt.contains(&e.element)) {
                    *deltas.entry((w.clone(), fy, ToleranceGroup::Actual)).or_default() += e.local;
                }
            }
        }
    }
    for (w, date, v, g) in commit::doc_deltas(cfg, st, d)? {
        if v > Decimal::ZERO {
            if g == ToleranceGroup::Order {
                if let Some(text) = super::order_allowed(cfg, st, &w)? {
                    d.messages.push(engine_message("PROJ-023", text));
                }
            } else {
                allowed(cfg, st, &w, Business::Commitment)?;
            }
        }
        let y = fiscal(cfg, date)?.0;
        *deltas.entry((w, y, g)).or_default() += v;
    }
    // Group by budget carrier and key.
    let mut by_carrier: BTreeMap<(String, Option<i32>), BTreeMap<ToleranceGroup, Decimal>> = BTreeMap::new();
    for ((w, y, g), v) in deltas {
        let Some(p) = profile_of(cfg, &w) else { continue };
        let Some((top, _)) = project_of(cfg, &w) else { continue };
        if !activated(cfg, st, top) {
            continue;
        }
        let key = key_year(p.annual, Some(y));
        let c = carrier(cfg, st, &w, key).unwrap_or_else(|| top.clone());
        *by_carrier.entry((c, key)).or_default().entry(g).or_default() += v;
    }
    for ((c, key), groups) in by_carrier {
        let Some(p) = profile_of(cfg, &c) else { continue };
        let total: Decimal = groups.values().sum();
        if total <= Decimal::ZERO {
            continue;
        }
        let before = covered(cfg, st, &st.projects.budget, &c, key, &p.exempt);
        // In the budget currency of the profile (PROJ-052; company currency by default).
        let assigned = super::avccur::to_budget(cfg, &c, before.checked_add(total).unwrap_or(Decimal::MAX), d.date)?;
        let budget = if p.against_release { st.projects.released_of(&c, key) } else { st.projects.budget_of(&c, key) };
        // Past the decimal range the usage counts as unlimited (every tolerance is exceeded).
        let usage = if budget.is_zero() {
            Decimal::MAX
        } else {
            assigned.checked_mul(Decimal::ONE_HUNDRED).and_then(|x| x.checked_div(budget)).unwrap_or(Decimal::MAX)
        };
        for (g, v) in groups {
            if v <= Decimal::ZERO {
                continue;
            }
            let hit = p
                .tolerances
                .iter()
                .filter(|t| (t.group == g || t.group == ToleranceGroup::All) && usage > t.percent)
                .max_by_key(|t| (t.percent, t.action as u8));
            if let Some(t) = hit {
                match t.action {
                    BudgetAction::Error => {
                        return Err(err(ProjectsRejection::BudgetExceeded { element: c.clone(), year: key, budget, assigned }));
                    }
                    BudgetAction::Warning | BudgetAction::Mail => {
                        let code = if t.action == BudgetAction::Mail { "PROJ-050M" } else { "PROJ-050" };
                        let pct = if budget.is_zero() { "no budget".to_string() } else { format!("{}%", usage.round_dp(1)) };
                        d.messages.push(engine_message(code, format!("budget of {c} {key:?}: assigned {assigned} of {budget} ({pct}, {g:?})")));
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether availability control is active for the element's project (PROJ-027, PROJ-048).
pub(crate) fn avc_active(cfg: &Config, st: &State, w: &str) -> bool {
    profile_of(cfg, w).is_some() && project_of(cfg, w).is_some_and(|(top, _)| activated(cfg, st, top))
}

/// Whether the budget carrier of `w` is above an error tolerance for actual postings in fiscal
/// year `fy` (release of an invoice blocked for the budget, MAT-160).
pub(crate) fn over_budget(cfg: &Config, st: &State, w: &str, fy: i32) -> bool {
    let Some(p) = profile_of(cfg, w) else { return false };
    let Some((top, _)) = project_of(cfg, w) else { return false };
    if !activated(cfg, st, top) {
        return false;
    }
    let key = key_year(p.annual, Some(fy));
    let c = carrier(cfg, st, w, key).unwrap_or_else(|| top.clone());
    let Some(p) = profile_of(cfg, &c) else { return false };
    let assigned = covered(cfg, st, &st.projects.budget, &c, key, &p.exempt);
    let budget = if p.against_release { st.projects.released_of(&c, key) } else { st.projects.budget_of(&c, key) };
    let usage = if budget.is_zero() {
        Decimal::MAX
    } else {
        assigned.checked_mul(Decimal::ONE_HUNDRED).and_then(|x| x.checked_div(budget)).unwrap_or(Decimal::MAX)
    };
    p.tolerances
        .iter()
        .any(|t| t.action == BudgetAction::Error && matches!(t.group, ToleranceGroup::Actual | ToleranceGroup::All) && usage > t.percent)
}
