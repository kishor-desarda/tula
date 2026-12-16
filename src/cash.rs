//! Cash journal (APAR-159, 160): a cash book per cash account. Entries of the day are kept by
//! the caller until posted (deleting one before posting is just removing it); posting turns
//! each entry into a request by its business transaction (expense, revenue, from/to bank,
//! customer, vendor) and refuses the day if the cash balance would go below zero at any
//! entry. A posted entry is corrected by reversal, which must not make the cash negative.

use crate::banking::CashKind;
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashEntry {
    /// Business transaction code (configured in `banking.cash_transactions`).
    pub transaction: String,
    /// Positive = cash received, negative = cash paid out.
    pub amount: Decimal,
    #[serde(default)]
    pub partner: Option<String>,
    /// Customer/vendor items settled (none = payment on account).
    #[serde(default)]
    pub items: Vec<ItemRef>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub cost_center: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashBook {
    pub cash_account: String,
    pub currency: String,
    pub date: Date,
    pub doc_type: String,
    pub entries: Vec<CashEntry>,
    #[serde(default)]
    pub user_group: Option<String>,
}

impl CashBook {
    /// The book without entry `index` (0-based): deleting an entry not yet posted.
    pub fn without(&self, index: usize) -> CashBook {
        let mut b = self.clone();
        if index < b.entries.len() {
            b.entries.remove(index);
        }
        b
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CashResult {
    pub opening: Decimal,
    /// Balance after each entry.
    pub running: Vec<Decimal>,
    pub closing: Decimal,
    pub requests: Vec<Request>,
}

/// Cash balance of the account in the book's currency (all postings so far).
pub fn balance(st: &State, account: &str, currency: &str) -> Decimal {
    st.daily.get(&(account.to_string(), currency.to_string())).map_or(Decimal::ZERO, |m| m.values().map(|t| t.0).sum())
}

fn journal(b: &CashBook, e: &CashEntry, other: &str, partner: Option<String>) -> Request {
    let text = if e.text.is_empty() { None } else { Some(e.text.clone()) };
    Request::Journal(Journal {
        doc_type: b.doc_type.clone(),
        date: b.date,
        currency: b.currency.clone(),
        text: e.text.clone(),
        lines: vec![
            JournalLine { account: b.cash_account.clone(), amount: e.amount, text: text.clone(), ..Default::default() },
            JournalLine { account: other.to_string(), partner, amount: -e.amount, cost_center: e.cost_center.clone(), text, ..Default::default() },
        ],
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Requests for the day's entries, with the running balance. Pure.
pub fn cash_journal(cfg: &Config, st: &State, b: &CashBook) -> R<CashResult> {
    let acc = crate::engine::account(cfg, &b.cash_account)?;
    if acc.kind != AccountKind::Gl || acc.open_items {
        return Err(Rejection::WrongAccountKind { account: b.cash_account.clone(), expected: AccountKind::Gl });
    }
    let opening = balance(st, &b.cash_account, &b.currency);
    let mut bal = opening;
    let mut running = Vec::with_capacity(b.entries.len());
    let mut requests = Vec::with_capacity(b.entries.len());
    for (i, e) in b.entries.iter().enumerate() {
        let t = cfg.banking.cash_transactions.get(&e.transaction).ok_or_else(|| Rejection::UnknownReason(e.transaction.clone()))?;
        if e.amount.is_zero() {
            return Err(Rejection::ZeroAmount { line: i + 1 });
        }
        let gl = || t.account.clone().ok_or_else(|| Rejection::UnknownAccount(format!("cash transaction {}", e.transaction)));
        let inflow = e.amount > Decimal::ZERO;
        let req = match t.kind {
            CashKind::Expense | CashKind::ToBank if inflow => return Err(Rejection::NotPositive("cash paid out")),
            CashKind::Revenue | CashKind::FromBank if !inflow => return Err(Rejection::NotPositive("cash received")),
            CashKind::Expense | CashKind::Revenue | CashKind::FromBank | CashKind::ToBank => journal(b, e, &gl()?, None),
            CashKind::Customer | CashKind::Vendor => {
                let p = e.partner.clone().ok_or_else(|| Rejection::PartnerRequired(e.transaction.clone()))?;
                let account = cfg.partners.get(&p).and_then(|x| x.account.clone()).ok_or_else(|| Rejection::PartnerRequired(p.clone()))?;
                // Without items the cash is a payment on account: in from customers, out to vendors.
                if e.items.is_empty() && inflow != (t.kind == CashKind::Customer) {
                    return Err(Rejection::NotPositive("cash on account goes in from customers, out to vendors"));
                }
                // With items the clearing moves the cash by the items' net side (a customer
                // debit brings money in, a vendor credit sends it out): the entry's sign must
                // agree, or the running balance would differ from the posting (issue #170).
                if !e.items.is_empty() {
                    let mut net = Decimal::ZERO;
                    for it in &e.items {
                        if let Ok((d, l)) = crate::terms::item_line(st, it) {
                            if d.currency == b.currency {
                                net = net.checked_add(l.doc).ok_or(Rejection::Overflow)?;
                            }
                        }
                    }
                    let items_in = if net.is_zero() { t.kind == CashKind::Customer } else { net > Decimal::ZERO };
                    if inflow != items_in {
                        return Err(Rejection::NotPositive("cash direction differs from the items"));
                    }
                }
                Request::Clearing(Clearing {
                    date: b.date,
                    doc_type: b.doc_type.clone(),
                    currency: b.currency.clone(),
                    account,
                    partner: Some(p),
                    items: e.items.clone(),
                    bank: Some((b.cash_account.clone(), e.amount.abs())),
                    mode: if e.items.is_empty() { ClearingMode::OnAccount } else { ClearingMode::Full },
                    user_group: b.user_group.clone(),
                    reason: None,
                    text: e.text.clone(),
                    reference: None,
                    assignment: None,
                    discount_override: vec![],
                    payment_run: false,
                })
            }
        };
        bal += e.amount;
        if bal < Decimal::ZERO {
            return Err(Rejection::NegativeCash { entry: i + 1, balance: bal });
        }
        running.push(bal);
        requests.push(req);
    }
    Ok(CashResult { opening, running, closing: bal, requests })
}

/// Reversal of a posted cash document, refused if the cash would go below zero.
pub fn cash_reversal(st: &State, cash_account: &str, document: &str, date: Date, reason: &str) -> R<Request> {
    let d = st.documents.get(document).ok_or_else(|| Rejection::DocumentNotFound(document.to_string()))?;
    let delta: Decimal = d.lines.iter().filter(|l| l.account == cash_account).map(|l| l.doc).sum();
    let after = balance(st, cash_account, &d.currency) - delta;
    if after < Decimal::ZERO {
        return Err(Rejection::NegativeCash { entry: 1, balance: after });
    }
    Ok(Request::Reversal(Reversal { date, document: document.to_string(), reason: reason.to_string() }))
}
