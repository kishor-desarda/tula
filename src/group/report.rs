//! Inter-company reconciliation (GL-057, SAL-113) and the group view of profit and loss with
//! inter-company lines eliminated.

use super::Group;
use crate::gl::{changes, model::ChangeField};
use crate::model::*;
use crate::state::Kernel;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReconStatus {
    /// Both companies posted the same amount (opposite sides).
    Matched,
    /// Same transaction amount, different group-currency values (exchange rates).
    ExchangeDifference,
    /// Both companies posted, amounts differ.
    AmountDiffers,
    /// Only the company of the report posted it.
    OnlyInCompany,
    /// Only the partner company posted it.
    OnlyInPartner,
}

/// One inter-company item (a transaction, or a document) compared between two companies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconItem {
    /// Group transaction, else the document number(s).
    pub key: String,
    pub documents: Vec<String>,
    pub partner_documents: Vec<String>,
    pub currency: String,
    /// Transaction-currency amount on the company's inter-company accounts (debit positive).
    pub amount: Decimal,
    pub partner_amount: Decimal,
    pub group: Decimal,
    pub partner_group: Decimal,
    pub status: ReconStatus,
    pub reason: String,
}

/// An open inter-company item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenIcItem {
    pub company: String,
    pub item: ItemRef,
    pub account: String,
    pub currency: String,
    pub amount: Decimal,
    pub group: Decimal,
}

/// Reconciliation of one company pair at a key date (amounts in group currency).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairReconciliation {
    pub company: String,
    pub partner: String,
    /// Balance-sheet lines of the company carrying the partner as trading partner.
    pub balance: Decimal,
    pub partner_balance: Decimal,
    /// balance + partner_balance: zero when both sides agree.
    pub difference: Decimal,
    /// Profit-and-loss lines (revenue against cost, for elimination).
    pub pl: Decimal,
    pub partner_pl: Decimal,
    pub pl_difference: Decimal,
    pub open_items: Vec<OpenIcItem>,
    pub items: Vec<ReconItem>,
}

#[derive(Clone, Debug, Default)]
struct Entry {
    key: String,
    reference: Option<String>,
    documents: Vec<String>,
    currency: String,
    amount: Decimal,
    group: Decimal,
}

struct Side {
    entries: Vec<Entry>,
    balance: Decimal,
    pl: Decimal,
    open: Vec<OpenIcItem>,
}

fn is_pl(k: &Kernel, account: &str) -> bool {
    k.config.accounts.get(account).is_some_and(|a| a.pl_type.is_some())
}

/// Lines of a company carrying `tp`, up to the key date: entries per transaction (or document).
fn side(company: &str, k: &Kernel, tp: &str, key: Date) -> Side {
    let mut s = Side { entries: Vec::new(), balance: Decimal::ZERO, pl: Decimal::ZERO, open: Vec::new() };
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    for n in &k.state.order {
        let Some(d) = k.state.documents.get(n).filter(|d| d.date <= key) else { continue };
        let lines: Vec<&Line> = d.lines.iter().filter(|l| l.trading_partner.as_deref() == Some(tp)).collect();
        if lines.is_empty() {
            continue;
        }
        let ekey = d.group.as_ref().map_or_else(|| d.number.clone(), |g| g.transaction.clone());
        for l in lines {
            if is_pl(k, &l.account) {
                s.pl += l.group;
                continue;
            }
            s.balance += l.group;
            let i = *at.entry(ekey.clone()).or_insert_with(|| {
                let reference = changes::current(&k.state, d, None, &ChangeField::Reference);
                s.entries.push(Entry { key: ekey.clone(), reference, currency: d.currency.clone(), ..Entry::default() });
                s.entries.len() - 1
            });
            if let Some(e) = s.entries.get_mut(i) {
                if !e.documents.contains(&d.number) {
                    e.documents.push(d.number.clone());
                }
                e.amount += l.doc;
                e.group += l.group;
            }
            let r = ItemRef { document: d.number.clone(), line: l.no };
            if l.open_item && crate::closing::open_at(&k.state, &r, key) {
                s.open.push(OpenIcItem {
                    company: company.to_string(),
                    item: r,
                    account: l.account.clone(),
                    currency: d.currency.clone(),
                    amount: l.doc,
                    group: l.group,
                });
            }
        }
    }
    s
}

fn compare(a: &Entry, b: &Entry) -> (ReconStatus, &'static str) {
    if a.currency == b.currency && a.amount + b.amount == Decimal::ZERO {
        if a.group + b.group == Decimal::ZERO {
            (ReconStatus::Matched, "")
        } else {
            (ReconStatus::ExchangeDifference, "same transaction amount, different group-currency value (exchange rates)")
        }
    } else {
        (ReconStatus::AmountDiffers, "the companies posted different amounts")
    }
}

impl Group {
    /// Inter-company reconciliation per company pair at a key date (GL-057): balances and
    /// profit-and-loss by trading partner, open inter-company items, and the items of both
    /// companies matched by group transaction, then reference, then amount.
    pub fn reconcile(&self, key: Date) -> Vec<PairReconciliation> {
        let mut out = Vec::new();
        let names: Vec<&String> = self.companies.keys().collect();
        for (i, a) in names.iter().enumerate() {
            for b in names.iter().skip(i + 1) {
                let (Some(ka), Some(kb)) = (self.companies.get(*a), self.companies.get(*b)) else { continue };
                let sa = side(a, ka, &self.config.trading_partner(b), key);
                let sb = side(b, kb, &self.config.trading_partner(a), key);
                if sa.entries.is_empty() && sb.entries.is_empty() && sa.pl.is_zero() && sb.pl.is_zero() {
                    continue;
                }
                out.push(pair_report(a, b, sa, sb));
            }
        }
        out
    }

    /// Profit and loss of the group in group currency between two dates, per account:
    /// total, inter-company part (trading partner inside the group) and external part.
    pub fn eliminated(&self, from: Date, to: Date) -> BTreeMap<String, (Decimal, Decimal, Decimal)> {
        let tps: BTreeSet<String> = self.companies.keys().map(|c| self.config.trading_partner(c)).collect();
        let mut out: BTreeMap<String, (Decimal, Decimal, Decimal)> = BTreeMap::new();
        for k in self.companies.values() {
            for d in k.state.documents.values().filter(|d| from <= d.date && d.date <= to) {
                for l in d.lines.iter().filter(|l| is_pl(k, &l.account)) {
                    let e = out.entry(l.account.clone()).or_default();
                    e.0 += l.group;
                    if l.trading_partner.as_ref().is_some_and(|t| tps.contains(t)) {
                        e.1 += l.group;
                    } else {
                        e.2 += l.group;
                    }
                }
            }
        }
        out
    }
}

fn pair_report(a: &str, b: &str, sa: Side, sb: Side) -> PairReconciliation {
    let mut items = Vec::new();
    let mut left: Vec<Option<Entry>> = sa.entries.into_iter().map(Some).collect();
    let mut right: Vec<Option<Entry>> = sb.entries.into_iter().map(Some).collect();
    let push = |x: &Entry, y: &Entry, items: &mut Vec<ReconItem>| {
        let (status, reason) = compare(x, y);
        items.push(ReconItem {
            key: x.key.clone(),
            documents: x.documents.clone(),
            partner_documents: y.documents.clone(),
            currency: x.currency.clone(),
            amount: x.amount,
            partner_amount: y.amount,
            group: x.group,
            partner_group: y.group,
            status,
            reason: reason.to_string(),
        });
    };
    // Matching passes: same group transaction, same reference, same amount.
    let passes: [fn(&Entry, &Entry) -> bool; 3] = [
        |x, y| x.key == y.key && x.key.starts_with("IC"),
        |x, y| x.reference.is_some() && x.reference == y.reference,
        |x, y| x.currency == y.currency && x.amount + y.amount == Decimal::ZERO,
    ];
    for test in passes {
        for l in left.iter_mut() {
            let Some(x) = l.as_ref() else { continue };
            if let Some(r) = right.iter_mut().find(|r| r.as_ref().is_some_and(|y| test(x, y))) {
                if let Some(y) = r.take() {
                    push(x, &y, &mut items);
                    *l = None;
                }
            }
        }
    }
    let only = |e: &Entry, mine: bool| ReconItem {
        key: e.key.clone(),
        documents: if mine { e.documents.clone() } else { Vec::new() },
        partner_documents: if mine { Vec::new() } else { e.documents.clone() },
        currency: e.currency.clone(),
        amount: if mine { e.amount } else { Decimal::ZERO },
        partner_amount: if mine { Decimal::ZERO } else { e.amount },
        group: if mine { e.group } else { Decimal::ZERO },
        partner_group: if mine { Decimal::ZERO } else { e.group },
        status: if mine { ReconStatus::OnlyInCompany } else { ReconStatus::OnlyInPartner },
        reason: "posted by one company only".to_string(),
    };
    items.extend(left.iter().flatten().map(|e| only(e, true)));
    items.extend(right.iter().flatten().map(|e| only(e, false)));
    let mut open_items = sa.open;
    open_items.extend(sb.open);
    PairReconciliation {
        company: a.to_string(),
        partner: b.to_string(),
        balance: sa.balance,
        partner_balance: sb.balance,
        difference: sa.balance + sb.balance,
        pl: sa.pl,
        partner_pl: sb.pl,
        pl_difference: sa.pl + sb.pl,
        open_items,
        items,
    }
}

impl PairReconciliation {
    /// Items that do not match.
    pub fn differences(&self) -> Vec<&ReconItem> {
        self.items.iter().filter(|i| i.status != ReconStatus::Matched).collect()
    }
}
