//! Partner reports derived from the documents: payment history (APAR-065) and balance
//! confirmations with reply tracking (APAR-178). Pure: nothing is posted or stored.

use crate::model::*;
use crate::reports::{line_items, ItemRow, ItemStatus, Selection};
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// How a partner paid its invoices cleared in a period (payment behaviour for credit
/// management and cash forecasting).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentHistory {
    pub partner: String,
    /// Invoices cleared by a payment in the period.
    pub invoices: usize,
    /// Their company-currency amount (positive).
    pub amount: Decimal,
    /// Paid on or before the net due date / after it.
    pub on_time: usize,
    pub late: usize,
    /// Amount-weighted days between the net due date and the clearing date (negative: early),
    /// two decimals.
    pub average_days_late: Decimal,
    /// Amount-weighted days between the invoice date and the clearing date, two decimals.
    pub average_days_to_pay: Decimal,
    pub max_days_late: i64,
}

/// An invoice-like item: a customer debit or a vendor credit on the normal reconciliation
/// account, not itself cleared by its reversal.
fn is_invoice(cfg: &Config, st: &State, r: &ItemRow) -> bool {
    let kind = cfg.accounts.get(&r.account).map(|a| a.kind);
    let side = match kind {
        Some(AccountKind::Customer) => r.local > Decimal::ZERO,
        Some(AccountKind::Vendor) => r.local < Decimal::ZERO,
        _ => false,
    };
    let Some(d) = st.documents.get(&r.item.document) else { return false };
    let special = d.lines.iter().find(|l| l.no == r.item.line).is_some_and(|l| l.special.is_some() || l.noted.is_some());
    let reversed = st.reversed.contains(&r.item.document)
        || r.cleared_by.as_ref().and_then(|(by, _)| st.documents.get(by)).is_some_and(|c| c.reverses.as_deref() == Some(r.item.document.as_str()));
    side && !special && !reversed
}

/// Payment history of a partner over the invoices cleared between `from` and `to`.
pub fn payment_history(cfg: &Config, st: &State, partner: &str, from: Date, to: Date) -> R<PaymentHistory> {
    let sel = Selection {
        account: None,
        partner: Some(partner.to_string()),
        kind: None,
        status: ItemStatus::Cleared { from, to },
        due_from: None,
        due_to: None,
        today: to,
        offset: 0,
        limit: None,
    };
    let mut h = PaymentHistory { partner: partner.to_string(), ..Default::default() };
    let (mut late_w, mut pay_w) = (Decimal::ZERO, Decimal::ZERO);
    for r in line_items(cfg, st, &sel)?.iter().filter(|r| is_invoice(cfg, st, r)) {
        let (Some(days), Some((_, on))) = (r.days_overdue, &r.cleared_by) else { continue };
        let amount = r.local.abs();
        h.invoices += 1;
        h.amount += amount;
        if days > 0 {
            h.late += 1;
        } else {
            h.on_time += 1;
        }
        h.max_days_late = if h.invoices == 1 { days } else { h.max_days_late.max(days) };
        late_w += Decimal::from(days) * amount;
        pay_w += Decimal::from(on.day_number() - r.date.day_number()) * amount;
    }
    if !h.amount.is_zero() {
        h.average_days_late = (late_w / h.amount).round_dp(2);
        h.average_days_to_pay = (pay_w / h.amount).round_dp(2);
    }
    Ok(h)
}

/// What is sent to a partner to confirm: its open items and balance at the key date (normal
/// and special-ledger items, company currency, our sign: receivable positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BalanceConfirmation {
    pub partner: String,
    pub key_date: Date,
    pub balance: Decimal,
    pub items: Vec<ItemRef>,
}

/// The partner's answer: the balance it holds for us, in our sign; none = it agrees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmationReply {
    pub partner: String,
    pub key_date: Date,
    #[serde(default)]
    pub balance: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplyStatus {
    NoReply,
    Agreed,
    /// Their balance minus ours.
    Differs(Decimal),
}

/// Balance confirmations for the partners at a key date.
pub fn balance_confirmations(cfg: &Config, st: &State, partners: &[String], key_date: Date) -> R<Vec<BalanceConfirmation>> {
    let mut out = Vec::new();
    for p in partners {
        if !cfg.partners.contains_key(p) {
            return Err(Rejection::PartnerRequired(p.clone()));
        }
        let sel = Selection {
            account: None,
            partner: Some(p.clone()),
            kind: None,
            status: ItemStatus::Open { key_date: Some(key_date) },
            due_from: None,
            due_to: None,
            today: key_date,
            offset: 0,
            limit: None,
        };
        let rows: Vec<ItemRow> = line_items(cfg, st, &sel)?
            .into_iter()
            .filter(|r| r.open && cfg.accounts.get(&r.account).is_some_and(|a| matches!(a.kind, AccountKind::Customer | AccountKind::Vendor)))
            .collect();
        let noted = |r: &ItemRow| {
            st.documents.get(&r.item.document).and_then(|d| d.lines.iter().find(|l| l.no == r.item.line)).is_some_and(|l| l.noted.is_some())
        };
        out.push(BalanceConfirmation {
            partner: p.clone(),
            key_date,
            balance: rows.iter().filter(|r| !noted(r)).map(|r| r.local).sum(),
            items: rows.iter().map(|r| r.item.clone()).collect(),
        });
    }
    Ok(out)
}

/// The status of each confirmation against the replies received.
pub fn reply_status(confirmations: &[BalanceConfirmation], replies: &[ConfirmationReply]) -> Vec<(String, ReplyStatus)> {
    confirmations
        .iter()
        .map(|c| {
            let st = match replies.iter().find(|r| r.partner == c.partner && r.key_date == c.key_date) {
                None => ReplyStatus::NoReply,
                Some(r) => match r.balance {
                    Some(b) if b != c.balance => ReplyStatus::Differs(b - c.balance),
                    _ => ReplyStatus::Agreed,
                },
            };
            (c.partner.clone(), st)
        })
        .collect()
}
