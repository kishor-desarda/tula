//! Accrual calculation in cost accounting (AST-B24).
//!
//! One-off or irregular costs (bonus, leave, insurance) reach the ledger when they are paid or
//! provided for; cost accounting smooths them over the periods. An accrual rule debits its
//! receiver cost centres each period on an accrual element and credits an accrual object (an
//! accrual order or a cost centre), either as a percentage of the receivers' costs on base
//! elements (surcharge) or as the planned cost of the period at the receiver's operating rate
//! (target = actual). The ledger accrual stays a ledger posting (provision or payment) with the
//! accrual object as its cost object; the object's balance is then the difference between
//! what cost accounting accrued and what the ledger booked (`reconcile`).
//!
//! The run is a cost-module document: cost entries only, plus ledger lines on the accrual
//! reconciliation account where a receiver and the accrual object lie in different profit
//! centres or segments (B50). A rule runs once per period; reverse the run to repeat it.

use super::*;
use crate::engine::{div, mul, round_to, MAX_AMOUNT};

/// How an accrual rule computes the amount of a receiver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccrualMethod {
    /// Percentage of the receiver's values in the period on the base elements.
    Percentage { base: BTreeSet<String>, percent: Decimal },
    /// Planned cost per receiver for the fiscal year, spread evenly over its periods and
    /// multiplied by the receiver's operating rate: the value of statistical quantity
    /// `rate_key` in the period, in percent (none = 100 %).
    TargetActual {
        plan: BTreeMap<String, Decimal>,
        #[serde(default)]
        rate_key: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccrualRule {
    pub method: AccrualMethod,
    /// Accrual element (category `Accrual`) the receivers are debited and the accrual object
    /// credited with.
    pub element: String,
    /// Accrual object credited: an accrual order or a cost centre.
    pub credit: Obj,
    /// Receiver cost centres.
    pub receivers: Vec<String>,
}

/// Run of an accrual rule for the period of `date`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccrualRun {
    pub rule: String,
    pub date: Date,
}

/// Name under which a rule's runs are recorded (one run per rule and period).
fn run_name(rule: &str) -> String {
    format!("accrual {rule}")
}

pub(crate) fn rule<'a>(cfg: &'a Config, name: &str) -> R<&'a AccrualRule> {
    cfg.controlling.accruals.get(name).ok_or_else(|| err(ControllingRejection::Unknown { what: "accrual rule", id: name.to_string() }))
}

/// The element must be an accrual element of the configuration.
pub(crate) fn accrual_element(cfg: &Config, element: &str) -> R<()> {
    match cfg.controlling.cost_elements.get(element) {
        Some(e) if e.category == ElementCategory::Accrual => Ok(()),
        Some(_) => Err(err(ControllingRejection::Invalid("the element is not an accrual element"))),
        None => Err(err(ControllingRejection::Unknown { what: "cost type", id: element.to_string() })),
    }
}

/// Check the object credited by an accrual or imputed-cost run.
pub(crate) fn check_credit(cfg: &Config, st: &State, o: &Obj) -> R<()> {
    match o {
        Obj::CostCenter(c) => check_cost_center(cfg, c),
        Obj::Order(id) if !st.controlling.production.contains_key(id) => order_master_any(cfg, st, id).map(|_| ()),
        _ => Err(err(ControllingRejection::Invalid("an accrual is credited to an internal order or a cost centre"))),
    }
}

/// Amount of one receiver in company currency (rounded), before the group translation.
#[allow(clippy::too_many_arguments)]
fn amount(cfg: &Config, st: &State, r: &AccrualRule, name: &str, cc: &str, fy: i32, period: u32, dl: u32) -> R<Decimal> {
    let v = match &r.method {
        AccrualMethod::Percentage { base, percent } => {
            let mut b = Decimal::ZERO;
            for (e, v) in st.controlling.in_period(&Obj::cc(cc), fy, period) {
                if base.contains(&e) {
                    b = b.checked_add(v.local).ok_or(Rejection::Overflow)?;
                }
            }
            round_to(div(mul(b, *percent)?, Decimal::ONE_HUNDRED)?, dl)
        }
        AccrualMethod::TargetActual { plan, rate_key } => {
            let annual = plan.get(cc).copied().unwrap_or_default();
            let periods = Decimal::from(crate::assets::calc::calendar_periods(cfg, fy));
            let rate = match rate_key {
                None => Decimal::ONE_HUNDRED,
                Some(k) => st
                    .controlling
                    .key_figures
                    .get(&(Obj::cc(cc), k.clone(), fy, period))
                    .copied()
                    .ok_or_else(|| err(ControllingRejection::NoTracingFactor(name.to_string())))?,
            };
            round_to(div(mul(div(annual, periods)?, rate)?, Decimal::ONE_HUNDRED)?, dl)
        }
    };
    if v.abs() > MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    Ok(v)
}

pub(crate) fn run(cfg: &Config, st: &State, a: &AccrualRun) -> R<Draft> {
    let r = rule(cfg, &a.rule)?;
    accrual_element(cfg, &r.element)?;
    check_credit(cfg, st, &r.credit)?;
    let (fy, period) = fiscal(cfg, a.date)?;
    let name = run_name(&a.rule);
    if st.controlling.cycle_runs.contains_key(&(name.clone(), fy, period)) {
        return Err(err(ControllingRejection::AlreadyRun { cycle: name, fiscal_year: fy, period }));
    }
    let dt = doc_type(cfg)?;
    let dl = dl(cfg)?;
    let mut rec = ControllingRecord::new(ControllingKind::Accrual);
    let mut lines = Vec::new();
    let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
    for cc in &r.receivers {
        let to = Obj::cc(cc);
        super::alloc::check_receiver(cfg, st, &to)?;
        let l = amount(cfg, st, r, &a.rule, cc, fy, period, dl)?;
        if l.is_zero() {
            continue;
        }
        let g = group_of(cfg, &dt, l, a.date)?;
        let mut dr = ControllingEntry::new(to.clone(), &r.element, l, g);
        dr.partner = Some(r.credit.clone());
        rec.entries.push(dr);
        lines.extend(super::alloc::crossing(cfg, st, a.date, ControllingKind::Accrual, &r.credit, &to, &r.element, (l, g))?);
        sl = sl.checked_add(l).ok_or(Rejection::Overflow)?;
        sg = sg.checked_add(g).ok_or(Rejection::Overflow)?;
    }
    if rec.entries.is_empty() {
        return Err(err(ControllingRejection::NothingToPost));
    }
    rec.entries.push(ControllingEntry::new(r.credit.clone(), &r.element, -sl, -sg));
    rec.events.push(ControllingEvent::CycleRun { cycle: name, fiscal_year: fy, period });
    let mut d = draft(cfg, a.date, format!("Accrual {} {fy}/{period}", a.rule), rec)?;
    d.lines = lines;
    Ok(d)
}

/// Accrued against booked on the accrual object of a rule in a fiscal year (company and group
/// currency).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AccrualBalance {
    /// Credited to the accrual object by the accrual runs (positive).
    pub accrued: Val,
    /// Costs the ledger booked on the accrual object (provisions, payments).
    pub booked: Val,
    /// Accrued minus booked: positive = more accrued than booked so far.
    pub difference: Val,
}

/// Reconciliation of a rule's accruals with the ledger accruals booked on its accrual object
/// in a fiscal year: the accrual element's credits against the object's other values.
pub fn reconcile(cfg: &Config, st: &State, rule_name: &str, fiscal_year: i32) -> R<AccrualBalance> {
    let r = rule(cfg, rule_name)?;
    let mut out = AccrualBalance::default();
    for ((o, fy, _, el), v) in &st.controlling.values {
        if *o != r.credit || *fy != fiscal_year {
            continue;
        }
        let slot = if *el == r.element { &mut out.accrued } else { &mut out.booked };
        let sign = if *el == r.element { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
        slot.local = slot.local.checked_add(v.local * sign).ok_or(Rejection::Overflow)?;
        slot.group = slot.group.checked_add(v.group * sign).ok_or(Rejection::Overflow)?;
    }
    out.difference.local = out.accrued.local.checked_sub(out.booked.local).ok_or(Rejection::Overflow)?;
    out.difference.group = out.accrued.group.checked_sub(out.booked.group).ok_or(Rejection::Overflow)?;
    Ok(out)
}
