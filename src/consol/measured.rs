//! Unrealised profit in stock measured by the buyer's posted group view (MAT-099 with CON-036):
//! instead of a closing stock at transfer price and a margin, the consolidation takes the
//! profit from the buyer company's group-valuation postings (`materials_ext::parallel`, view posting):
//! the credit balance of the group stock-adjustment account on lines whose trading partner is
//! the seller, in the ledger the views are posted to. The entry the consolidation makes from
//! it (`InventoryProfit` at a margin of 100 % of the price) then equals the group view posted
//! in the company, so the two reconcile.

use super::model::{InventoryProfit, Margin};
use crate::model::Date;
use crate::state::Kernel;
use rust_decimal::Decimal;

/// Where the buyer's group view is posted: its ledger (none: the main ledger) and the
/// group stock-adjustment account.
#[derive(Clone, Copy, Debug)]
pub struct ViewSource<'a> {
    pub ledger: Option<&'a str>,
    pub account: &'a str,
}

/// Unrealised profit of `seller`'s goods in `buyer`'s stock at `key` (and at the end of the
/// previous fiscal year, the day before `fy_start`), read from `k` (the buyer's kernel): the
/// credit balance of the source's account on lines with trading partner `seller` in its
/// ledger, in `currency` (the buyer's company or group currency).
pub fn inventory_profit(
    seller: &str,
    buyer: &str,
    k: &Kernel,
    src: ViewSource,
    fy_start: Date,
    key: Date,
    currency: &str,
) -> Result<InventoryProfit, String> {
    let group = if k.config.local_currency == currency {
        false
    } else if k.config.group_currency == currency {
        true
    } else {
        return Err(format!("unrealised profit of {buyer}: neither its company nor its group currency is {currency}"));
    };
    let (ledger, account) = (src.ledger, src.account);
    let docs: Vec<&crate::model::Document> = match ledger {
        None => k.state.order.iter().filter_map(|n| k.state.documents.get(n)).collect(),
        Some(l) => crate::dims::ledgers::all_docs(&k.state).into_iter().filter(|d| crate::dims::ledgers::in_ledger(&k.config, d, l)).collect(),
    };
    let (mut closing, mut opening) = (Decimal::ZERO, Decimal::ZERO);
    for d in docs.into_iter().filter(|d| d.date <= key) {
        for l in d.lines.iter().filter(|l| l.account == account && l.trading_partner.as_deref() == Some(seller)) {
            let a = if group { l.group } else { l.local };
            closing = closing.checked_sub(a).ok_or("unrealised profit: overflow")?;
            if d.date < fy_start {
                opening = opening.checked_sub(a).ok_or("unrealised profit: overflow")?;
            }
        }
    }
    Ok(InventoryProfit {
        seller: seller.to_string(),
        buyer: buyer.to_string(),
        closing,
        opening,
        margin: Margin::OnPrice(Decimal::ONE_HUNDRED),
        opening_margin: None,
    })
}
