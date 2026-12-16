//! Rejected goods held in blocked stock at period end (the quality spec QUA-044): proposals
//! for the write-down allowance that value the blocked quantity at its own recoverable value
//! (claim or scrap value) and the rest of the stock at its market price, each part at the
//! lower of its share of the book value and that value. The proposals post through the
//! write-down allowance of the materials valuation (`valuation_run::WriteDown`, MAT-092), so
//! stock value and price stay and a later write-back releases the allowance.

use crate::engine::{decimals, mul, round_to, share};
use crate::logistics::StockType;
use crate::model::*;
use crate::state::State;
use crate::valuation_run::{record_key, WriteDown};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Values per unit for one material and valuation key (plant).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverablePrices {
    /// Recoverable value per unit of the blocked quantity.
    pub blocked: Decimal,
    /// Market (net realisable) price per unit of the rest; none = not tested.
    #[serde(default)]
    pub market: Option<Decimal>,
}

/// Write-down (positive) or write-back (negative) proposals per material and valuation key:
/// the allowance needed against the allowance standing.
pub fn blocked_stock_proposals(
    cfg: &Config,
    st: &State,
    date: Date,
    prices: &BTreeMap<(String, String), RecoverablePrices>,
) -> Result<Vec<WriteDown>, Rejection> {
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut out = Vec::new();
    for ((m, k), p) in prices {
        let b = st.stock_of(m, k);
        let mut need = Decimal::ZERO;
        if b.quantity > Decimal::ZERO && b.local > Decimal::ZERO {
            let blocked = st.logistics.of_type(st, m, k, StockType::Blocked).clamp(Decimal::ZERO, b.quantity);
            let blocked_book = share(b.local, blocked, b.quantity, dl)?;
            let blocked_value = round_to(mul(blocked, p.blocked.max(Decimal::ZERO))?, dl);
            need = (blocked_book - blocked_value).max(Decimal::ZERO);
            if let Some(price) = p.market {
                let rest_book = b.local - blocked_book;
                let rest_value = round_to(mul(b.quantity - blocked, price.max(Decimal::ZERO))?, dl);
                need = need.checked_add((rest_book - rest_value).max(Decimal::ZERO)).ok_or(Rejection::Overflow)?;
            }
        }
        let held = st.logistics.inventory.allowances.get(&record_key(m, k)).map(|a| a.local).unwrap_or_default();
        if need != held {
            out.push(WriteDown { date, material: m.clone(), plant: k.clone(), amount: need - held });
        }
    }
    Ok(out)
}
