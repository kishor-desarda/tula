//! Input bounds for asset requests.
//!
//! Amounts and quantities above the engine's line limit are refused with
//! an overflow rejection before any value is accumulated, so that adding
//! them to the totals of an asset cannot overflow.

use super::*;
use crate::engine::MAX_AMOUNT;

fn tax(lines: &[TaxLine]) -> impl Iterator<Item = Decimal> + '_ {
    lines.iter().map(|t| t.amount)
}

fn share(s: &Share) -> Option<Decimal> {
    match s {
        Share::Full => None,
        Share::Amount(x) | Share::Percent(x) | Share::Quantity(x) => Some(*x),
    }
}

/// Refuses a request whose amounts or quantities exceed the line limit.
pub(crate) fn check(r: &AssetRequest) -> R<()> {
    let values: Vec<Decimal> = match r {
        AssetRequest::Acquisition(a) => {
            std::iter::once(a.amount).chain(a.quantity).chain(a.accumulated).chain(a.area_amounts.values().copied()).chain(tax(&a.tax)).collect()
        }
        AssetRequest::Retirement(a) => {
            let mut v: Vec<Decimal> = a.items.iter().filter_map(|i| share(&i.share)).collect();
            match &a.proceeds {
                Proceeds::Scrap => {}
                Proceeds::Customer { amount, tax: t, .. } => {
                    v.push(*amount);
                    v.extend(tax(t));
                }
                Proceeds::Clearing(x) => v.push(*x),
                Proceeds::Affiliated { amount, .. } => v.push(*amount),
            }
            v
        }
        AssetRequest::Transfer(a) => share(&a.share).into_iter().collect(),
        AssetRequest::Change(a) => vec![a.amount],
        AssetRequest::Grant(a) => vec![a.amount],
        AssetRequest::DownPayment(a) => vec![a.amount],
        AssetRequest::AfterRetirement(a) => vec![a.amount],
        AssetRequest::Settlement(a) => a.rules.iter().flat_map(|r| r.pct.into_iter().chain(r.equivalence).chain(r.amount)).collect(),
        AssetRequest::GoodsReceipt(a) => vec![a.quantity, a.amount],
        AssetRequest::Invoice(a) => std::iter::once(a.quantity).chain(std::iter::once(a.amount)).chain(tax(&a.tax)).collect(),
        AssetRequest::Legacy(a) => {
            a.areas.values().flat_map(|l| [l.cost, l.ordinary, l.special, l.unplanned, l.current_ordinary, l.quantity]).collect()
        }
        AssetRequest::Run(_) | AssetRequest::Periodic(_) | AssetRequest::LeaseStart(_) | AssetRequest::LeasePayment(_) => Vec::new(),
    };
    if values.iter().any(|x| x.abs() > MAX_AMOUNT) {
        return Err(Rejection::Overflow);
    }
    Ok(())
}
