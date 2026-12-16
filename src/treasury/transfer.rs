//! Bank-to-bank transfers with cash in transit (TRY-010): the sending bank is credited on the day
//! the money leaves and an open-item "cash in transit" account takes it, marked with the
//! transfer's id as assignment; on the day the receiving bank is credited the open transit item
//! is cleared against the receiving bank. A transfer between currencies (a foreign-currency
//! account paying into a company-currency account) is cleared in company currency at the
//! amount the receiving bank booked, so the realised exchange difference falls out of the
//! clearing. While the money is in transit the transit item is an expected movement in the
//! cash position of every bank account that lists the transit account among its clearing
//! accounts (`cash::cash_position`).
//!
//! Both steps only build requests (journal and clearing) for the caller to post; the engine
//! checks and posts them like any other.

use super::*;
use crate::gl::model::{GlClear, GlRequest};

/// The sending half of a transfer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferOut {
    /// Transfer id: the assignment that links the two halves.
    pub id: String,
    pub date: Date,
    /// Sending bank G/L account.
    pub from_bank: String,
    /// Cash-in-transit account (open items).
    pub transit: String,
    /// Currency of the money sent (the sending account's currency).
    pub currency: String,
    /// Amount sent, positive.
    pub amount: Decimal,
}

/// The receiving half of a transfer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferIn {
    pub id: String,
    pub date: Date,
    pub transit: String,
    /// Receiving bank G/L account.
    pub to_bank: String,
    /// Amount credited by the receiving bank in that account's currency, positive.
    pub amount: Decimal,
}

fn in_transit_text(id: &str) -> String {
    format!("Bank transfer {id} in transit")
}

/// Journal of the day the money leaves: Dr cash in transit / Cr sending bank.
pub fn send(cfg: &Config, x: &TransferOut) -> R<Request> {
    account(cfg, &x.from_bank)?;
    let t = account(cfg, &x.transit)?;
    if !t.open_items {
        return Err(invalid(format!("{} is not managed by open items", x.transit)));
    }
    if x.amount <= Decimal::ZERO || x.id.is_empty() {
        return Err(invalid("transfer amount must be positive and the transfer needs an id".into()));
    }
    let jl = |acc: &str, amount: Decimal| JournalLine {
        account: acc.to_string(),
        partner: None,
        amount,
        assignment: Some(x.id.clone()),
        text: Some(in_transit_text(&x.id)),
        ..Default::default()
    };
    Ok(Request::Journal(Journal {
        doc_type: cfg.treasury.doc_type.clone(),
        date: x.date,
        currency: x.currency.clone(),
        text: format!("Bank transfer {} from {}", x.id, x.from_bank),
        lines: vec![jl(&x.transit, x.amount), jl(&x.from_bank, -x.amount)],
        import: false,
        reference: Some(x.id.clone()),
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    }))
}

/// Open items of a transfer on its transit account (posted up to `date`), with their currency.
pub fn in_transit(st: &State, transit: &str, id: &str, date: Date) -> Vec<(ItemRef, String)> {
    st.open
        .iter()
        .filter_map(|r| {
            let (d, l) = crate::terms::item_line(st, r).ok()?;
            (l.account == transit && l.assignment.as_deref() == Some(id) && d.date <= date).then(|| (r.clone(), d.line_currency(l).to_string()))
        })
        .collect()
}

/// Clearing of the day the receiving bank is credited: the transit items of the transfer are
/// cleared against the receiving bank. In the items' currency when the receiving account keeps
/// that currency; otherwise in company currency (the receiving account must then keep company
/// currency), which realises the exchange difference.
pub fn receive(cfg: &Config, st: &State, x: &TransferIn) -> R<Request> {
    let bank = account(cfg, &x.to_bank)?;
    account(cfg, &x.transit)?;
    if x.amount <= Decimal::ZERO {
        return Err(invalid("received amount must be positive".into()));
    }
    let open = in_transit(st, &x.transit, &x.id, x.date);
    if open.is_empty() {
        return Err(invalid(format!("no transfer {} in transit on {}", x.id, x.transit)));
    }
    let receiving = bank.currency.clone().unwrap_or_else(|| cfg.local_currency.clone());
    let items: Vec<ItemRef> = open.iter().map(|(r, _)| r.clone()).collect();
    let text = format!("Bank transfer {} received", x.id);
    if open.iter().all(|(_, c)| *c == receiving) {
        return Ok(Request::Clearing(Clearing {
            date: x.date,
            doc_type: cfg.treasury.doc_type.clone(),
            currency: receiving,
            account: x.transit.clone(),
            partner: None,
            items,
            bank: Some((x.to_bank.clone(), x.amount)),
            mode: ClearingMode::Full,
            user_group: None,
            reason: None,
            text,
            reference: Some(x.id.clone()),
            assignment: Some(x.id.clone()),
            discount_override: vec![],
            payment_run: false,
        }));
    }
    if receiving != cfg.local_currency {
        return Err(invalid(format!("{} keeps {receiving}: the transfer {} cannot be received there", x.to_bank, x.id)));
    }
    Ok(Request::Gl(GlRequest::Clear(GlClear {
        date: x.date,
        doc_type: cfg.treasury.doc_type.clone(),
        account: x.transit.clone(),
        items,
        bank: Some((x.to_bank.clone(), x.amount)),
        user_group: None,
        reason: None,
        text,
    })))
}
