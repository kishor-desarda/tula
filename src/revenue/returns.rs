//! Right of return (REV-050; the revenue standard's guidance on sales with a right of return,
//! B20-B27). An option per obligation (`Obligation.returns`), off unless set: a company that
//! does not set it posts exactly as before.
//!
//! The period run recognises the obligation's consideration as for any other obligation. A
//! returns assessment at each reporting date then holds back the part expected to come back:
//! - refund liability = expected returns in percent of the consideration recognised and not
//!   refunded (Dr the obligation's revenue account / Cr refund liability);
//! - asset for the right to recover the goods = the same percent of the former carrying amount
//!   of the goods sold and not returned, less the expected costs to recover them and any
//!   expected loss in their value, not below zero (Dr return asset / Cr the cost-of-sales
//!   account of the return right).
//!
//! Each assessment moves both to the new estimate (remeasurement, B24 and B27 with the
//! cumulative catch-up of variable consideration); one dated after the return period releases
//! what is left to revenue and cost of sales (the right has expired).
//!
//! An actual return is two steps: logistics brings the goods back into stock (a returns
//! delivery or a receipt at the former carrying amount, crediting cost of sales as any return
//! does), and the customer's refund or credit memo is settled here. The settlement debits the
//! refund liability with the refund (beyond it: revenue, the return was not expected) and
//! credits the account the refund is booked to; it debits cost of sales and credits the return
//! asset with the carrying amount of the goods back (beyond the asset nothing: logistics has
//! already reduced cost of sales). With the billing clearing account as refund account, a
//! returns credit memo of the contract's (returns) order is taken over against the refund
//! liability instead of the contract position.
//!
//! Amounts in the company currency; not available for contracts in the customer's currency.
//! Refund liability and return asset of each obligation are part of the contract state and
//! are checked against their accounts by the audit.

use super::*;

/// The customer may return the goods of the obligation until `until` (last day).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnRight {
    pub until: Date,
    /// Cost of sales account of the goods (credited with the return asset, debited when it is
    /// released or settled).
    pub cost_account: String,
}

/// Estimate of returns of one obligation at a reporting date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnEstimate {
    pub contract: String,
    pub obligation: String,
    pub date: Date,
    /// Goods expected back, in percent of the goods sold and not returned.
    pub percent: Decimal,
    /// Former carrying amount of the goods sold and not returned (company currency).
    pub carrying: Decimal,
    /// Expected costs to recover the goods expected back.
    #[serde(default)]
    pub recovery_cost: Decimal,
    /// Expected loss in value of the goods expected back.
    #[serde(default)]
    pub value_loss: Decimal,
}

/// Goods actually returned and the refund to the customer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoodsReturned {
    pub contract: String,
    pub obligation: String,
    pub date: Date,
    /// Consideration refunded or credited to the customer (company currency).
    pub refund: Decimal,
    /// Account the refund is booked to (the billing clearing account for a returns credit memo
    /// of the contract, or a refund clearing account).
    pub refund_account: String,
    /// Former carrying amount of the goods back in stock (company currency).
    pub carrying: Decimal,
}

/// Change of one obligation's return positions posted by an assessment or a settlement
/// (company currency, signed as deltas).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnEntry {
    pub contract: String,
    pub obligation: String,
    /// Change of the refund liability (positive: larger liability).
    pub liability: Decimal,
    /// Change of the return asset (positive: larger asset).
    pub asset: Decimal,
    /// Change of the obligation's revenue (negative: held back or refunded beyond the
    /// liability).
    pub revenue: Decimal,
    /// Refund settled and carrying amount of the goods returned (settlements only).
    pub refunded: Decimal,
    pub returned: Decimal,
}

/// Return positions of an obligation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReturnPosition {
    pub liability: Decimal,
    pub asset: Decimal,
    /// Revenue adjustment so far (held back, released, refunded beyond the liability).
    pub revenue: Decimal,
    pub refunded: Decimal,
    pub returned: Decimal,
}

impl ReturnPosition {
    pub(crate) fn apply(&mut self, e: &ReturnEntry, s: Decimal) {
        self.liability += s * e.liability;
        self.asset += s * e.asset;
        self.revenue += s * e.revenue;
        self.refunded += s * e.refunded;
        self.returned += s * e.returned;
    }
}

fn accounts(cfg: &Config) -> R<(String, String)> {
    let k = &cfg.contracts;
    let l = k.refund_liability.clone().ok_or(err(RevenueRejection::NotConfigured("refund liability account")))?;
    let a = k.return_asset.clone().ok_or(err(RevenueRejection::NotConfigured("return asset account")))?;
    if k.doc_type.is_empty() {
        return Err(err(RevenueRejection::NotConfigured("document type")));
    }
    Ok((l, a))
}

/// The contract, the obligation and its return right.
fn right<'a>(cfg: &Config, st: &'a State, contract: &str, obligation: &str) -> R<(&'a ContractState, &'a Obligation, &'a ReturnRight)> {
    let cs = contract_of(st, contract)?;
    super::fx::refuse(cfg, &cs.contract, "right of return")?;
    let o = cs.obligation(obligation)?;
    let r = o.returns.as_ref().ok_or_else(|| err(RevenueRejection::NoReturnRight(obligation.to_string())))?;
    Ok((cs, o, r))
}

fn amount(x: Decimal, what: &'static str) -> R<()> {
    if x.abs() > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    if x < Decimal::ZERO {
        return Err(Rejection::NotPositive(what));
    }
    Ok(())
}

/// Refund liability and return asset an obligation needs at the estimate's date.
pub fn targets(cfg: &Config, st: &State, e: &ReturnEstimate) -> R<(Decimal, Decimal)> {
    let (cs, o, r) = right(cfg, st, &e.contract, &e.obligation)?;
    amount(e.carrying, "carrying amount")?;
    amount(e.recovery_cost, "recovery cost")?;
    amount(e.value_loss, "loss in value")?;
    if e.percent < Decimal::ZERO || e.percent > Decimal::ONE_HUNDRED {
        return Err(err(RevenueRejection::BadProgress));
    }
    // The right has expired: nothing is expected back.
    if e.date > r.until {
        return Ok((Decimal::ZERO, Decimal::ZERO));
    }
    let dl = decimals(cfg, &cfg.local_currency)?;
    let pos = cs.returns.get(&o.id).cloned().unwrap_or_default();
    let base = (cs.revenue.get(&o.id).copied().unwrap_or_default() - pos.refunded).max(Decimal::ZERO);
    let share = |x: Decimal| -> R<Decimal> { Ok(round_to(x.checked_mul(e.percent).ok_or(Rejection::Overflow)? / Decimal::ONE_HUNDRED, dl)) };
    let liability = share(base)?;
    let costs = round_to(e.recovery_cost, dl).checked_add(round_to(e.value_loss, dl)).ok_or(Rejection::Overflow)?;
    let asset = share(e.carrying)?.checked_sub(costs).ok_or(Rejection::Overflow)?.max(Decimal::ZERO);
    Ok((liability, asset))
}

struct Out {
    lines: Vec<Line>,
}

impl Out {
    /// Adds a line translated at the date; returns its group currency amount.
    fn push(&mut self, cfg: &Config, account: &str, local: Decimal, date: Date, contract: &str, text: &str) -> R<Decimal> {
        let g = translate(cfg, local, &cfg.local_currency, &cfg.group_currency, date)?;
        self.line(account, (local, g), contract, text);
        Ok(g)
    }

    fn line(&mut self, account: &str, (local, g): (Decimal, Decimal), contract: &str, text: &str) {
        if local.is_zero() && g.is_zero() {
            return;
        }
        let mut x = new_line(LineRole::Entered, account.to_string());
        (x.doc, x.local, x.group) = (local, local, g);
        x.assignment = Some(contract.to_string());
        x.text = Some(text.to_string());
        self.lines.push(x);
    }
}

fn draft(cfg: &Config, date: Date, text: String, contract: &str, lines: Vec<Line>, e: ReturnEntry) -> Draft {
    Draft {
        doc_type: cfg.contracts.doc_type.clone(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        reference: Some(contract.to_string()),
        lines,
        revenue: Some(RevenueRecord::Returns(Box::new(e))),
        ..Draft::default()
    }
}

/// Assessment: refund liability and return asset moved to the estimate (released after the
/// return period).
pub(crate) fn assess(cfg: &Config, st: &State, e: &ReturnEstimate) -> R<Draft> {
    let (liab_acc, asset_acc) = accounts(cfg)?;
    let (cs, o, r) = right(cfg, st, &e.contract, &e.obligation)?;
    let (tl, ta) = targets(cfg, st, e)?;
    let pos = cs.returns.get(&o.id).cloned().unwrap_or_default();
    let dl = tl.checked_sub(pos.liability).ok_or(Rejection::Overflow)?;
    let da = ta.checked_sub(pos.asset).ok_or(Rejection::Overflow)?;
    if dl.is_zero() && da.is_zero() {
        return Err(err(RevenueRejection::NothingDue));
    }
    let id = e.contract.as_str();
    let mut out = Out { lines: Vec::new() };
    let g = out.push(cfg, &o.revenue_account, dl, e.date, id, "revenue held back for expected returns")?;
    out.line(&liab_acc, (-dl, -g), id, "refund liability");
    let g = out.push(cfg, &asset_acc, da, e.date, id, "right to recover returned goods")?;
    out.line(&r.cost_account, (-da, -g), id, "cost of goods expected back");
    let entry =
        ReturnEntry { contract: e.contract.clone(), obligation: o.id.clone(), liability: dl, asset: da, revenue: -dl, ..ReturnEntry::default() };
    Ok(draft(cfg, e.date, format!("Expected returns {}/{}", e.contract, o.id), id, out.lines, entry))
}

/// Settlement of an actual return within the return period.
pub(crate) fn settle(cfg: &Config, st: &State, g: &GoodsReturned) -> R<Draft> {
    let (liab_acc, asset_acc) = accounts(cfg)?;
    let (cs, o, r) = right(cfg, st, &g.contract, &g.obligation)?;
    if g.date > r.until {
        return Err(err(RevenueRejection::ReturnPeriodOver(o.id.clone())));
    }
    amount(g.refund, "refund")?;
    amount(g.carrying, "carrying amount")?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let (refund, carrying) = (round_to(g.refund, dl), round_to(g.carrying, dl));
    if refund.is_zero() && carrying.is_zero() {
        return Err(Rejection::NotPositive("refund"));
    }
    let pos = cs.returns.get(&o.id).cloned().unwrap_or_default();
    // What was expected is settled against the liability and the asset; a refund beyond the
    // liability reduces revenue.
    let from_liability = refund.min(pos.liability.max(Decimal::ZERO));
    let beyond = refund - from_liability;
    let from_asset = carrying.min(pos.asset.max(Decimal::ZERO));
    let id = g.contract.as_str();
    let mut out = Out { lines: Vec::new() };
    // The refund line takes the group currency of both debits, so the document balances.
    let g1 = out.push(cfg, &liab_acc, from_liability, g.date, id, "refund liability settled")?;
    let g2 = out.push(cfg, &o.revenue_account, beyond, g.date, id, "refund beyond the expected returns")?;
    out.line(&g.refund_account, (-refund, -(g1 + g2)), id, "refund to the customer");
    let g3 = out.push(cfg, &r.cost_account, from_asset, g.date, id, "returned goods back in stock")?;
    out.line(&asset_acc, (-from_asset, -g3), id, "right to recover returned goods");
    let entry = ReturnEntry {
        contract: g.contract.clone(),
        obligation: o.id.clone(),
        liability: -from_liability,
        asset: -from_asset,
        revenue: -beyond,
        refunded: refund,
        returned: carrying,
    };
    Ok(draft(cfg, g.date, format!("Goods returned {}/{}", g.contract, o.id), id, out.lines, entry))
}
