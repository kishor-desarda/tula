//! Non-cash consideration (Ind AS 115.66-69): the customer pays part of the price in kind (an
//! old reel or rewinder taken in part exchange, material it supplies). The goods received are
//! recorded at their fair value at contract inception, debited to the account of what was
//! received and credited to the billing clearing account with the contract as assignment: for
//! the contract the receipt is a billing that the next run takes over like an invoice. The fair
//! value is part of the contract's transaction price (its fixed price or an obligation's price).

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NonCash {
    pub contract: String,
    pub date: Date,
    /// Fair value at contract inception (company currency).
    pub amount: Decimal,
    /// Account of what was received (stock, asset under construction, clearing).
    pub account: String,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn post(cfg: &Config, st: &State, n: &NonCash) -> R<Draft> {
    let cs = contract_of(st, &n.contract)?;
    super::fx::refuse(cfg, &cs.contract, "non-cash consideration")?;
    if cs.terminated {
        return Err(err(RevenueRejection::Terminated(n.contract.clone())));
    }
    // Lines and record carry the same amount, rounded to the company currency (#103).
    let amount = round_to(n.amount, decimals(cfg, &cfg.local_currency)?);
    if amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    let k = &cfg.contracts;
    if k.doc_type.is_empty() || k.billing_clearing.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("revenue accounting accounts")));
    }
    let g = translate(cfg, amount, &cfg.local_currency, &cfg.group_currency, n.date)?;
    let text = if n.text.is_empty() { "non-cash consideration".to_string() } else { n.text.clone() };
    let mut dr = new_line(LineRole::Entered, n.account.clone());
    (dr.doc, dr.local, dr.group) = (amount, amount, g);
    dr.assignment = Some(n.contract.clone());
    dr.text = Some(text.clone());
    let mut cr = new_line(LineRole::Entered, k.billing_clearing.clone());
    (cr.doc, cr.local, cr.group) = (-amount, -amount, -g);
    cr.assignment = Some(n.contract.clone());
    cr.text = Some(text);
    Ok(Draft {
        doc_type: k.doc_type.clone(),
        date: n.date,
        currency: cfg.local_currency.clone(),
        text: format!("Non-cash consideration {}", n.contract),
        reference: Some(n.contract.clone()),
        lines: vec![dr, cr],
        revenue: Some(RevenueRecord::NonCash { contract: n.contract.clone(), amount }),
        ..Draft::default()
    })
}
