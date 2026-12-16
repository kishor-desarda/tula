//! Line-item reports for customers, vendors and G/L accounts (backlog 25).
//!
//! Every figure is derived from the documents: open on a key date, cleared in a range, all
//! items, with due dates, days overdue, discount still obtainable and the valuated amount.

use crate::closing::{cleared_at, open_at, valuation_of};
use crate::engine::div;
use crate::model::*;
use crate::state::State;
use crate::terms::{item_discount_pct, item_due, DueDates};
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Which items (L1-L4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemStatus {
    /// Open at the end of the key date, accounting for clearings and reopenings.
    /// No key date = open now (L1, L2).
    Open { key_date: Option<Date> },
    /// Cleared within a clearing-date range (L3).
    Cleared { from: Date, to: Date },
    /// Open at the key date but cleared since (L3 with key date).
    ClearedSince { key_date: Date },
    /// Every item posted in the range, open or cleared (L4).
    All { from: Date, to: Date },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub account: Option<String>,
    pub partner: Option<String>,
    pub kind: Option<AccountKind>,
    pub status: ItemStatus,
    /// Net due date range (L16).
    pub due_from: Option<Date>,
    pub due_to: Option<Date>,
    /// Today: the reference for "discount still obtainable" and for overdue days without a
    /// key date (L9, L13).
    pub today: Date,
    /// Paging instead of a hard stop (L16).
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemRow {
    pub item: ItemRef,
    pub account: String,
    pub partner: Option<String>,
    pub doc_type: String,
    pub date: Date,
    pub currency: String,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
    pub assignment: Option<String>,
    pub text: Option<String>,
    /// Open at the report's key date (L6).
    pub open: bool,
    pub cleared_by: Option<(String, Date)>,
    /// Due dates; none for accounts without open-item management (L15).
    pub due: Option<DueDates>,
    /// Open: key date (or today) - net due date; cleared: clearing date - net due date (L9).
    pub days_overdue: Option<i64>,
    /// The same against the first discount date (L10).
    pub days_past_discount: Option<i64>,
    /// Open: discount % still obtainable today. Cleared: the tier the clearing date reached
    /// (L13).
    pub discount_pct: Option<Decimal>,
    /// Company-currency amount plus the valuation difference recorded up to the key date (L12).
    pub valuated_local: Decimal,
    /// Company-currency amount / line amount for nonzero foreign-currency lines (L14).
    pub effective_rate: Option<Decimal>,
    /// Days overdue x amount / 36,500 (L14).
    pub interest_figure: Option<Decimal>,
}

fn clamp(d: i64) -> i64 {
    d.clamp(-99_999, 99_999)
}

/// Line items for a selection, sorted by account, partner, date and item.
pub fn line_items(cfg: &Config, st: &State, sel: &Selection) -> R<Vec<ItemRow>> {
    if let Some(a) = &sel.account {
        if !cfg.accounts.contains_key(a) {
            return Err(Rejection::UnknownAccount(a.clone()));
        }
    }
    let mut rows = Vec::new();
    for no in &st.order {
        let Some(d) = st.documents.get(no) else { continue };
        for l in &d.lines {
            if sel.account.as_ref().is_some_and(|a| *a != l.account) || sel.partner.as_ref().is_some_and(|p| Some(p) != l.partner.as_ref()) {
                continue;
            }
            let Some(acc) = cfg.accounts.get(&l.account) else { continue };
            if sel.kind.is_some_and(|k| k != acc.kind) {
                continue;
            }
            let item = ItemRef { document: d.number.clone(), line: l.no };
            let managed = matches!(acc.kind, AccountKind::Customer | AccountKind::Vendor) || acc.open_items;
            // Accounts without open-item management have no open/cleared status: only the
            // "all items" view lists them (L15).
            let cleared = match sel.status {
                ItemStatus::All { to, .. } => cleared_at(st, &item, to),
                _ => st.cleared.get(&item),
            }
            .cloned();
            let (take, key) = match &sel.status {
                ItemStatus::Open { key_date } if managed && l.open_item => match key_date {
                    Some(k) => (open_at(st, &item, *k), *k),
                    None => (st.open.contains(&item), sel.today),
                },
                ItemStatus::Cleared { from, to } if managed && l.open_item => {
                    (cleared.as_ref().is_some_and(|(_, c)| c >= from && c <= to), sel.today)
                }
                ItemStatus::ClearedSince { key_date } if managed && l.open_item => (cleared.is_some() && open_at(st, &item, *key_date), *key_date),
                ItemStatus::All { from, to } => (d.date >= *from && d.date <= *to, *to),
                _ => (false, sel.today),
            };
            if !take {
                continue;
            }
            // Cleared listings show cleared items; the other views show the status at the key
            // date (L6).
            let open = match sel.status {
                // Open-now selection follows the live index even when today predates a posting.
                ItemStatus::Open { .. } => d.date <= key,
                ItemStatus::All { .. } => managed && l.open_item && cleared.is_none(),
                _ => false,
            };
            let due = if managed && l.open_item { Some(item_due(cfg, st, &item)?) } else { None };
            if let Some(dd) = &due {
                if sel.due_from.is_some_and(|f| dd.net < f) || sel.due_to.is_some_and(|t| dd.net > t) {
                    continue;
                }
            } else if sel.due_from.is_some() || sel.due_to.is_some() {
                continue;
            }
            let reference = if open { Some(key) } else { cleared.as_ref().map(|c| c.1) };
            let days_overdue = due.as_ref().zip(reference).map(|(dd, on)| clamp(on.day_number() - dd.net.day_number()));
            let days_past_discount =
                due.as_ref().zip(reference).and_then(|(dd, on)| dd.discount1.map(|(d1, _)| clamp(on.day_number() - d1.day_number())));
            let discount_pct = match (&due, open, &cleared) {
                (None, _, _) => None,
                (Some(_), true, _) => Some(item_discount_pct(cfg, st, &item, sel.today, 0)?),
                (Some(_), false, Some((_, on))) => Some(item_discount_pct(cfg, st, &item, *on, 0)?),
                (Some(_), false, None) => None,
            };
            let currency = d.line_currency(l);
            let effective_rate = if l.doc.is_zero() || currency == cfg.local_currency { None } else { Some(div(l.local, l.doc)?.round_dp(6)) };
            let interest_figure = days_overdue.filter(|n| *n > 0).map(|n| (Decimal::from(n) * l.local / Decimal::from(36_500)).round_dp(2));
            rows.push(ItemRow {
                item: item.clone(),
                account: l.account.clone(),
                partner: l.partner.clone(),
                doc_type: d.doc_type.clone(),
                date: d.date,
                currency: currency.to_string(),
                doc: l.doc,
                local: l.local,
                group: l.group,
                assignment: l.assignment.clone(),
                text: l.text.clone(),
                open,
                cleared_by: cleared.filter(|_| !open),
                due,
                days_overdue,
                days_past_discount,
                discount_pct,
                valuated_local: l.local + valuation_of(st, &item, key).0,
                effective_rate,
                interest_figure,
            });
        }
    }
    rows.sort_by(|a, b| {
        (&a.account, &a.partner, a.date, &a.item.document, a.item.line).cmp(&(&b.account, &b.partner, b.date, &b.item.document, b.item.line))
    });
    let rows = rows.into_iter().skip(sel.offset);
    Ok(match sel.limit {
        Some(n) => rows.take(n).collect(),
        None => rows.collect(),
    })
}
