//! Non-refundable upfront fees (REV-052; the revenue standard's B48-B51) and customers'
//! unexercised rights (breakage, REV-053; B44-B47).
//!
//! Upfront fee: a fee charged at or near contract inception (joining, activation, set-up,
//! installation that transfers nothing to the customer) is not an obligation of its own; it is
//! an advance payment for the goods and services of the contract. `Contract.fees` adds it to the
//! transaction price; it is allocated by selling prices with the rest of the price, or entirely
//! to one obligation (for example a material right to renew, REV-004, when the fee covers
//! renewals as well), and recognised as those obligations are satisfied. The fee is billed like
//! any contract item (its order item, through the billing clearing account), so until then it
//! waits as contract liability. Without fees the contract is unchanged.
//!
//! Breakage: a prepayment for goods or services the customer may never claim in full
//! (vouchers, gift cards, prepaid service hours, advances never called off). An obligation
//! measured by progress or quantity delivered may carry the share expected to stay unexercised
//! (`Obligation.breakage`, percent). Revenue then follows the pattern of rights exercised:
//! progress = exercised / (1 - expected breakage), at most complete. When the chance that the
//! rest is claimed becomes remote, a catch-up modification sets the breakage to 100 % and the
//! rest is recognised. Without breakage the obligation is unchanged.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpfrontFee {
    pub id: String,
    /// Sales order items that bill the fee and give its amount.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<(String, u32)>,
    /// Amount when no sales item gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<Decimal>,
    /// Allocated entirely to this obligation; none = by selling prices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub obligation: Option<String>,
}

/// Amount of a fee: its own amount, else the net value of its sales items.
pub fn fee_amount(st: &State, f: &UpfrontFee) -> R<Decimal> {
    if let Some(a) = f.amount {
        return Ok(a);
    }
    let mut sum = Decimal::ZERO;
    for (ord, item) in &f.items {
        let rec = crate::sales::order_record(st, ord)?;
        let v =
            rec.values.iter().find(|v| v.item == *item).ok_or_else(|| err(RevenueRejection::UnknownOrderItem { order: ord.clone(), item: *item }))?;
        sum = sum.checked_add(v.net_local).ok_or(Rejection::Overflow)?;
    }
    Ok(sum)
}

/// All upfront fees of a contract.
pub fn fees_total(st: &State, c: &Contract) -> R<Decimal> {
    let mut sum = Decimal::ZERO;
    for f in &c.fees {
        sum = sum.checked_add(fee_amount(st, f)?).ok_or(Rejection::Overflow)?;
    }
    Ok(sum)
}

/// Fees allocated entirely to one obligation.
pub fn fees_to(st: &State, c: &Contract, obligation: &str) -> R<Decimal> {
    let mut sum = Decimal::ZERO;
    for f in c.fees.iter().filter(|f| f.obligation.as_deref() == Some(obligation)) {
        sum = sum.checked_add(fee_amount(st, f)?).ok_or(Rejection::Overflow)?;
    }
    Ok(sum)
}

/// Checks of the fees and the breakage of a contract.
pub(crate) fn validate(st: &State, c: &Contract) -> R<()> {
    let mut ids = std::collections::BTreeSet::new();
    for f in &c.fees {
        if !ids.insert(f.id.as_str()) {
            return Err(err(RevenueRejection::DuplicateObligation(f.id.clone())));
        }
        if f.amount.is_some_and(|a| a < Decimal::ZERO) {
            return Err(Rejection::NotPositive("upfront fee"));
        }
        if f.amount.is_none() && f.items.is_empty() {
            return Err(Rejection::NotPositive("upfront fee"));
        }
        if let Some(o) = &f.obligation {
            if !c.obligations.iter().any(|x| &x.id == o) {
                return Err(err(RevenueRejection::UnknownObligation { contract: c.id.clone(), obligation: o.clone() }));
            }
        }
        for (ord, item) in &f.items {
            if st.sales.orders.get(ord).and_then(|x| x.items.get(item)).is_none() {
                return Err(err(RevenueRejection::UnknownOrderItem { order: ord.clone(), item: *item }));
            }
        }
    }
    for o in &c.obligations {
        let Some(b) = o.breakage else { continue };
        if b < Decimal::ZERO || b > Decimal::ONE_HUNDRED {
            return Err(err(RevenueRejection::BadProgress));
        }
        if !matches!(o.method, Method::Progress | Method::Delivered) {
            return Err(err(RevenueRejection::WrongMethod { obligation: o.id.clone() }));
        }
    }
    Ok(())
}

/// Progress with expected breakage: exercised / (1 - breakage), at most 1; all of it once the
/// breakage is 100 % (the rest will not be claimed).
pub fn with_breakage(o: &Obligation, p: Decimal) -> Decimal {
    let Some(b) = o.breakage else { return p };
    let left = Decimal::ONE - b / Decimal::ONE_HUNDRED;
    if left <= Decimal::ZERO {
        return Decimal::ONE;
    }
    p.checked_div(left).unwrap_or(Decimal::ONE).clamp(Decimal::ZERO, Decimal::ONE)
}
