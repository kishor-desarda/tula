//! Expected credit loss on contract assets (REV-031): contract assets are assessed for
//! impairment like receivables (the financial instruments standard, simplified approach:
//! lifetime expected loss), here as a rate of each contract's asset (a provision matrix with
//! one rate, and rates per contract for customers with another risk or an individual
//! assessment). Each assessment moves the allowance of a contract to the rate of its contract
//! asset as posted by the last run: Dr impairment loss on contract assets / Cr allowance, or
//! back. The allowance of each contract is part of the contract state.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allowance {
    pub date: Date,
    /// Expected loss in percent of the contract asset.
    pub percent: Decimal,
    /// Contracts with another rate (percent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rates: Vec<(String, Decimal)>,
    /// One contract only; none = every contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
}

fn rate_ok(p: Decimal) -> R<()> {
    if p < Decimal::ZERO || p > Decimal::ONE_HUNDRED {
        return Err(Rejection::NotPositive("expected loss rate"));
    }
    Ok(())
}

/// Allowance each contract needs: its rate of its contract asset.
pub fn targets(cfg: &Config, st: &State, a: &Allowance) -> R<BTreeMap<String, Decimal>> {
    rate_ok(a.percent)?;
    for (c, p) in &a.rates {
        contract_of(st, c)?;
        rate_ok(*p)?;
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let list: Vec<&ContractState> = match &a.contract {
        Some(id) => vec![contract_of(st, id)?],
        None => st.contracts.contracts.values().collect(),
    };
    let mut out = BTreeMap::new();
    for cs in list {
        let id = &cs.contract.id;
        let p = a.rates.iter().find(|(c, _)| c == id).map_or(a.percent, |x| x.1);
        let v = cs.asset.checked_mul(p).ok_or(Rejection::Overflow)? / Decimal::ONE_HUNDRED;
        out.insert(id.clone(), round_to(v, dl));
    }
    Ok(out)
}

pub(crate) fn post(cfg: &Config, st: &State, a: &Allowance) -> R<Draft> {
    let k = &cfg.contracts;
    let allowance = k.asset_allowance.clone().ok_or(err(RevenueRejection::NotConfigured("contract asset allowance account")))?;
    let expense = k.allowance_expense.clone().ok_or(err(RevenueRejection::NotConfigured("contract asset impairment account")))?;
    if k.doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("document type")));
    }
    let mut entries = Vec::new();
    let mut lines = Vec::new();
    for (id, target) in targets(cfg, st, a)? {
        let cs = contract_of(st, &id)?;
        let delta = target - cs.allowance;
        if delta.is_zero() {
            continue;
        }
        let g = translate(cfg, delta, &cfg.local_currency, &cfg.group_currency, a.date)?;
        let mut dr = new_line(LineRole::Entered, expense.clone());
        (dr.doc, dr.local, dr.group) = (delta, delta, g);
        dr.assignment = Some(id.clone());
        dr.text = Some("expected credit loss on contract asset".into());
        let mut cr = new_line(LineRole::Entered, allowance.clone());
        (cr.doc, cr.local, cr.group) = (-delta, -delta, -g);
        cr.assignment = Some(id.clone());
        cr.text = Some("allowance on contract asset".into());
        lines.push(dr);
        lines.push(cr);
        entries.push(RunEntry { contract: id, allowance: delta, ..RunEntry::default() });
    }
    if entries.is_empty() {
        return Err(err(RevenueRejection::NothingDue));
    }
    Ok(Draft {
        doc_type: k.doc_type.clone(),
        date: a.date,
        currency: cfg.local_currency.clone(),
        text: format!("Expected credit loss on contract assets {}", a.date),
        reference: a.contract.clone(),
        lines,
        revenue: Some(RevenueRecord::Run(entries)),
        ..Draft::default()
    })
}
