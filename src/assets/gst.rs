//! Output tax on the sale of used capital goods (AST-058): where the law says so, the supplier
//! pays the higher of the tax on the transaction value and the input tax credit taken on the
//! goods reduced by a number of percentage points for every period since the invoice
//! (`AssetConfig::used_goods_rule`: points per period, period length in months, whether a part
//! period counts as a whole one; never below zero). The rule is configuration only: the
//! kernel holds no country's values and refuses the computation when no rule is configured
//! (a country's rule comes from its compliance pack, e.g. the India pack's
//! `used_goods_rule`).
//!
//! The credit taken is traced from the documents: deductible input-tax lines carry the asset
//! (acquisitions and purchase-order invoices); reversed documents do not count. For a part of
//! an asset (partial retirement) the credit is taken in proportion to the cost retired over
//! the cost ever acquired.

use super::*;
use crate::engine::{decimals, mul, round_to};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Ask a retirement to compute the output tax as for used capital goods.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsedGoodsGst {
    /// Output tax account.
    pub account: String,
    /// Tax rate in percent on the transaction value (e.g. 18).
    pub rate: Decimal,
}

/// How the input tax credit taken on used capital goods is reduced with time
/// (`AssetConfig::used_goods_rule`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsedGoodsRule {
    /// Percentage points the credit is reduced by for every period (the result never goes
    /// below zero).
    pub reduction_pct: Decimal,
    /// Length of a period in months (at least 1).
    pub period_months: u32,
    /// A part of a period counts as a whole period.
    #[serde(default)]
    pub part_counts: bool,
}

/// The two amounts the law compares and the one payable.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsedGoodsTax {
    /// Tax on the transaction value.
    pub on_value: Decimal,
    /// Input tax credit taken on the part sold.
    pub credit_taken: Decimal,
    /// That credit reduced by the rule's points per period.
    pub credit_reduced: Decimal,
    /// Higher of `on_value` and `credit_reduced`.
    pub payable: Decimal,
}

/// Periods of the rule from `from` up to `to` (0 on the same day): whole periods, plus a part
/// period when the rule counts it as whole.
pub fn periods(from: Date, to: Date, rule: &UsedGoodsRule) -> u32 {
    let m = rule.period_months.max(1);
    let cap = 12_000 / m;
    let mut q = 0;
    while q < cap {
        let next = if rule.part_counts { from.add_months(m * q, None) < to } else { from.add_months(m * (q + 1), None) <= to };
        if !next {
            break;
        }
        q += 1;
    }
    q
}

/// Input tax credits taken on an asset: (invoice date, amount in company currency).
pub fn credits(st: &State, asset: &str) -> Vec<(Date, Decimal)> {
    let mut docs: Vec<&String> = st.asset_entries.get(asset).map(|es| es.iter().map(|e| &e.document).collect()).unwrap_or_default();
    docs.sort();
    docs.dedup();
    let mut out = Vec::new();
    for n in docs {
        let Some(d) = st.documents.get(n) else { continue };
        if st.reversed.contains(n) || d.reverses.is_some() {
            continue;
        }
        let amount: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Entered && l.asset.as_deref() == Some(asset)).map(|l| l.local).sum();
        if !amount.is_zero() {
            out.push((d.date, amount));
        }
    }
    out
}

/// Tax due on selling `parts` (asset, cost retired in the leading area) for `value` on `date`.
pub fn used_goods_tax(cfg: &Config, st: &State, parts: &[(String, Decimal)], date: Date, value: Decimal, rate: Decimal) -> R<UsedGoodsTax> {
    if rate < Decimal::ZERO {
        return Err(Rejection::NotPositive("rate"));
    }
    let Some(rule) = cfg.assets.used_goods_rule.clone() else {
        return Err(Rejection::Asset(AssetError::Other(
            "used-goods tax needs a configured used-goods rule (asset settings); the kernel has no default".into(),
        )));
    };
    if rule.reduction_pct < Decimal::ZERO {
        return Err(Rejection::NotPositive("used-goods reduction"));
    }
    if rule.period_months == 0 {
        return Err(Rejection::NotPositive("used-goods period"));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let lead = &cfg.assets.leading_area;
    let mut taken = Decimal::ZERO;
    let mut reduced = Decimal::ZERO;
    for (asset, cost) in parts {
        let acquired: Decimal = entries(st, asset)
            .iter()
            .filter(|e| e.value.area == *lead && e.value.kind == Kind::Cost && e.value.amount > Decimal::ZERO && !st.reversed.contains(&e.document))
            .filter(|e| st.documents.get(&e.document).is_some_and(|d| d.reverses.is_none()))
            .map(|e| e.value.amount)
            .sum();
        if acquired.is_zero() {
            continue;
        }
        let share = (*cost / acquired).min(Decimal::ONE);
        for (inv, itc) in credits(st, asset) {
            let pct = (Decimal::ONE_HUNDRED - mul(rule.reduction_pct, Decimal::from(periods(inv, date, &rule)))?).max(Decimal::ZERO);
            taken += itc * share;
            reduced += itc * share * pct / Decimal::ONE_HUNDRED;
        }
    }
    let on_value = round_to(value * rate / Decimal::ONE_HUNDRED, dl);
    let (taken, reduced) = (round_to(taken, dl), round_to(reduced, dl));
    Ok(UsedGoodsTax { on_value, credit_taken: taken, credit_reduced: reduced, payable: on_value.max(reduced) })
}
