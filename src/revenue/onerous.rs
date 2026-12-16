//! Onerous contracts (REV-039, SRV-034): when the unavoidable costs of meeting the contract's
//! obligations exceed the consideration still to be recognised, the excess is provided for
//! (the provisions standard on onerous contracts, applied with the revenue standard). The
//! unavoidable cost is the lower of the cost of fulfilling the contract and the cost of leaving
//! it. Capitalised contract costs are tested for impairment first (`CostImpairment`); this
//! provision takes only the loss beyond the remaining consideration.
//!
//! The assessment is entered with the user's estimate of the costs still to be incurred and is
//! remeasured by each later assessment: the provision moves to the new expected loss (it is
//! used up as the work is done and the estimate falls) and is released in full when the loss
//! is gone. The provision of each contract is part of the contract state.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Onerous {
    pub contract: String,
    pub date: Date,
    /// Costs still to be incurred to fulfil the contract (company currency).
    pub remaining_cost: Decimal,
    /// Cost of leaving the contract instead (compensation, penalties); none = no way out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_cost: Option<Decimal>,
}

/// Consideration still to be recognised at a date in the company currency (contract currency
/// translated at the date's rate).
pub fn remaining_consideration(cfg: &Config, st: &State, cs: &ContractState, date: Date) -> R<Decimal> {
    let total: Decimal = calc::total_allocated(cfg, st, cs)?.values().copied().sum();
    let done: Decimal = calc::targets(cfg, st, cs, date)?.values().copied().sum();
    let left = total.checked_sub(done).ok_or(Rejection::Overflow)?;
    match super::fx::foreign(cfg, &cs.contract) {
        Some(cur) => translate(cfg, left, cur, &cfg.local_currency, date),
        None => Ok(left),
    }
}

/// Provision a contract needs at a date: unavoidable cost above the remaining consideration.
pub fn expected_loss(cfg: &Config, st: &State, o: &Onerous) -> R<Decimal> {
    let cs = contract_of(st, &o.contract)?;
    let big = |x: Decimal| x.abs() > crate::engine::MAX_AMOUNT;
    if big(o.remaining_cost) || o.exit_cost.is_some_and(big) {
        return Err(Rejection::Overflow);
    }
    if o.remaining_cost < Decimal::ZERO || o.exit_cost.is_some_and(|x| x < Decimal::ZERO) {
        return Err(Rejection::NotPositive("remaining cost"));
    }
    let unavoidable = o.exit_cost.map_or(o.remaining_cost, |x| x.min(o.remaining_cost));
    let left = remaining_consideration(cfg, st, cs, o.date)?;
    let loss = unavoidable.checked_sub(left).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
    Ok(round_to(loss, decimals(cfg, &cfg.local_currency)?))
}

pub(crate) fn post(cfg: &Config, st: &State, o: &Onerous) -> R<Draft> {
    let k = &cfg.contracts;
    let provision = k.onerous_provision.clone().ok_or(err(RevenueRejection::NotConfigured("onerous contract provision account")))?;
    let expense = k.onerous_expense.clone().ok_or(err(RevenueRejection::NotConfigured("onerous contract expense account")))?;
    if k.doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("document type")));
    }
    let cs = contract_of(st, &o.contract)?;
    let delta = expected_loss(cfg, st, o)? - cs.onerous;
    if delta.is_zero() {
        return Err(err(RevenueRejection::NothingDue));
    }
    let g = translate(cfg, delta, &cfg.local_currency, &cfg.group_currency, o.date)?;
    let mut dr = new_line(LineRole::Entered, expense);
    (dr.doc, dr.local, dr.group) = (delta, delta, g);
    dr.assignment = Some(o.contract.clone());
    dr.text = Some("onerous contract".into());
    let mut cr = new_line(LineRole::Entered, provision);
    (cr.doc, cr.local, cr.group) = (-delta, -delta, -g);
    cr.assignment = Some(o.contract.clone());
    cr.text = Some("onerous contract provision".into());
    Ok(Draft {
        doc_type: k.doc_type.clone(),
        date: o.date,
        currency: cfg.local_currency.clone(),
        text: format!("Onerous contract {}", o.contract),
        reference: Some(o.contract.clone()),
        lines: vec![dr, cr],
        revenue: Some(RevenueRecord::Run(vec![RunEntry { contract: o.contract.clone(), onerous: delta, ..RunEntry::default() }])),
        ..Draft::default()
    })
}
