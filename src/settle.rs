//! Manual payment completeness (the payables and receivables spec WP3/WP4): the clearing extensions (items
//! of linked accounts and other currencies, typed rate, several reason codes, extra lines,
//! payee/payer), reset of a clearing that keeps the payment on account, changes of item data,
//! and automatic clearing in company currency across document currencies.

use crate::engine::{account, decimals, div, engine_message, factor, mul, new_line, round_to, Draft};
use crate::items::{self, ItemData, ItemRecord};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// What a clearing may do beyond `Clearing`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearingExtra {
    /// Items in other currencies than the clearing (payment) currency are allowed and
    /// translated at the clearing date (APAR-087).
    #[serde(default)]
    pub other_currency: bool,
    /// Rate agreed per item currency: 1 item currency = rate clearing currency.
    #[serde(default)]
    pub item_rates: Vec<(String, Decimal)>,
    /// In a company-currency clearing, items of other currencies count at their book value
    /// (automatic clearing on company currency, APAR-110).
    #[serde(default)]
    pub at_book_value: bool,
    /// Rate typed on the payment (bank's rate): 1 clearing currency = rate company currency,
    /// checked against the table like a journal's rate (APAR-090).
    #[serde(default)]
    pub rate: Option<Decimal>,
    /// The difference split over reason codes, each signed like a difference line (APAR-077).
    #[serde(default)]
    pub differences: Vec<(String, Decimal)>,
    /// Lines posted with the clearing (post with clearing, APAR-085).
    #[serde(default)]
    pub extra_lines: Vec<JournalLine>,
    /// Payer (money in) or payee (money out) other than the partner (APAR-056-058).
    #[serde(default)]
    pub payee: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearingEx {
    pub clearing: Clearing,
    #[serde(default)]
    pub extra: ClearingExtra,
}

pub(crate) fn check_typed_rate(cfg: &Config, rt: &str, cur: &str, date: Date, typed: Decimal, messages: &mut Vec<crate::rules::Message>) -> R<()> {
    if typed <= Decimal::ZERO {
        return Err(Rejection::NotPositive("rate"));
    }
    if cur == cfg.local_currency {
        return Err(Rejection::Internal("a rate cannot be typed for a company-currency document".into()));
    }
    let table = factor(cfg, rt, cur, &cfg.local_currency, date)?;
    if let Some(max) = cfg.max_rate_deviation_pct {
        let dev = div(mul((typed - table).abs(), Decimal::ONE_HUNDRED)?, table)?;
        if dev > max {
            if cfg.rate_deviation_is_error {
                return Err(Rejection::RateDeviation { typed, table });
            }
            messages.push(engine_message("B4", format!("typed rate {typed} differs from table rate {} by more than {max}%", table.round_dp(6))));
        }
    }
    Ok(())
}

/// An item amount of another currency in the clearing currency.
pub(crate) fn in_clearing_currency(cfg: &Config, x: &ClearingExtra, from: &str, to: &str, l: &Line, date: Date) -> R<Decimal> {
    let dp = decimals(cfg, to)?;
    if x.at_book_value && to == cfg.local_currency {
        return Ok(l.local);
    }
    let f = match x.item_rates.iter().find(|(c, _)| c == from) {
        Some((_, r)) => *r,
        None => factor(cfg, &cfg.rate_type, from, to, date)?,
    };
    Ok(round_to(mul(l.doc, f)?, dp))
}

/// Cash discount of an item at `pct`: a fixed discount amount, else `pct` of the discount
/// base (the item's net-of-tax base when it has one, else its amount), in clearing currency.
pub(crate) fn item_discount(l: &Line, dv: Decimal, pct: Decimal, dp: u32) -> R<Decimal> {
    if pct.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let scale = |a: Decimal| -> R<Decimal> {
        if l.doc == dv || l.doc.is_zero() {
            Ok(a)
        } else {
            div(mul(a, dv)?, l.doc)
        }
    };
    let e = l.ext.as_ref();
    if let Some(a) = e.and_then(|e| e.discount_amount) {
        let signed = if l.doc < Decimal::ZERO { -a.abs() } else { a.abs() };
        return Ok(round_to(scale(signed)?, dp));
    }
    let base = scale(e.and_then(|e| e.discount_base).unwrap_or(l.doc))?;
    Ok(round_to(div(mul(base, pct)?, Decimal::ONE_HUNDRED)?, dp))
}

/// A line typed into a clearing.
pub(crate) fn extra_line(cfg: &Config, j: &JournalLine) -> R<Line> {
    let acc = account(cfg, &j.account)?;
    if acc.automatic_only {
        return Err(Rejection::AutomaticOnly(j.account.clone()));
    }
    if acc.kind != AccountKind::Gl && j.partner.as_deref().is_none_or(str::is_empty) {
        return Err(Rejection::PartnerRequired(j.account.clone()));
    }
    if j.amount.is_zero() {
        return Err(Rejection::ZeroAmount { line: 0 });
    }
    let mut l = new_line(LineRole::Entered, j.account.clone());
    l.partner = j.partner.clone().filter(|x| !x.is_empty());
    l.cost_center = j.cost_center.clone().filter(|x| !x.is_empty());
    l.profit_center = j.profit_center.clone();
    l.segment = j.segment.clone();
    l.functional_area = j.functional_area.clone();
    l.assignment = j.assignment.clone().filter(|x| !x.is_empty());
    l.text = j.text.clone().filter(|x| !x.is_empty());
    l.terms = j.terms.clone().filter(|x| !x.is_empty());
    l.baseline = j.baseline;
    l.invoice_ref = j.invoice_ref.clone();
    l.special = j.special.clone().filter(|x| !x.is_empty());
    l.ext = j.ext.clone();
    Ok(l)
}

// ---------------------------------------------------------------- reset of a clearing

/// Reset a clearing only (APAR-104, APAR-105): nothing is posted. The cleared items open
/// again, the clearing document keeps all its lines (cash discount and payment differences
/// stay booked) and its own partner line opens again at its full amount. A clearing with
/// exchange differences, withholding at payment or a net-method discount is reset and
/// reversed instead (`GlRequest::ResetClearing` with a reason, or `Reversal`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResetClearing {
    pub date: Date,
    pub doc_type: String,
    pub document: String,
    #[serde(default)]
    pub text: String,
}

pub(crate) fn reset_clearing(cfg: &Config, st: &State, r: &ResetClearing) -> R<Draft> {
    let orig = st.documents.get(&r.document).ok_or_else(|| Rejection::DocumentNotFound(r.document.clone()))?;
    let blocked = |reason: &'static str| Rejection::ReversalBlocked { document: r.document.clone(), reason };
    if orig.reverses.is_some() || st.reversed.contains(&orig.number) {
        return Err(blocked("a reversal or a reversed document cannot be reset"));
    }
    if orig.clears.is_empty() {
        return Err(blocked("not a clearing"));
    }
    if r.date < orig.date {
        return Err(Rejection::ReversalBeforeOriginal { original: orig.date });
    }
    if orig.lines.iter().any(|l| l.special.is_some() || l.noted.is_some() || l.role == LineRole::Entered) || !orig.records.is_empty() {
        return Err(blocked("special-ledger or typed lines: reverse the clearing instead"));
    }
    for it in &orig.clears {
        if st.cleared.get(it).map(|c| c.0.as_str()) != Some(orig.number.as_str()) {
            return Err(blocked("already reset"));
        }
    }
    // Statutory tax events of the clearing are corrected by new events, not reset (#127).
    crate::tax::check_reversal(cfg, st, orig)?;
    let partners: std::collections::BTreeSet<(String, Option<String>)> =
        orig.lines.iter().filter(|l| l.role == LineRole::Clearing).map(|l| (l.account.clone(), l.partner.clone())).collect();
    if partners.len() > 1 {
        return Err(blocked("a netting clearing is reversed, not reset"));
    }
    // An own open item of the clearing (its partner line) cleared since by another document
    // must be reset there first.
    for l in orig.lines.iter().filter(|l| l.open_item) {
        let it = ItemRef { document: orig.number.clone(), line: l.no };
        if let Some((by, _)) = st.cleared.get(&it) {
            if *by != orig.number {
                return Err(Rejection::ItemCleared { item: it, by: by.clone() });
            }
        }
    }
    // Reset only posts nothing (APAR-104/105): the same path as the G/L reset (GL-070).
    let text = Some(r.text.clone()).filter(|t| !t.is_empty());
    crate::gl::glclear::reset_only(cfg, st, orig, r.date, text)
}

// ---------------------------------------------------------------- item data changes

/// Change data of an open item: terms, payment method, house and partner bank, dunning block
/// and key, assignment, payee (APAR-023). Moves no value; recorded with the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeData {
    pub date: Date,
    pub item: ItemRef,
    pub data: ItemData,
    pub user: String,
}

pub(crate) fn change_data(cfg: &Config, st: &State, r: &ChangeData) -> R<Draft> {
    if !st.open.contains(&r.item) {
        return Err(match st.cleared.get(&r.item) {
            Some((by, _)) => Rejection::ItemCleared { item: r.item.clone(), by: by.clone() },
            None => Rejection::ItemNotOpen(r.item.clone()),
        });
    }
    if r.user.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "user" });
    }
    if r.data == ItemData::default() {
        return Err(Rejection::NothingToChange);
    }
    let (d, l) = crate::terms::item_line(st, &r.item)?;
    let kind = cfg.accounts.get(&l.account).map_or(AccountKind::Gl, |a| a.kind);
    let given = |v: &Option<String>| v.as_deref().filter(|x| !x.is_empty()).map(str::to_string);
    if let Some(t) = given(&r.data.terms) {
        crate::terms::check_kind(cfg, &t, kind)?;
    }
    if let Some(b) = given(&r.data.dunning_block) {
        if !cfg.apar.dunning_block_reasons.contains_key(&b) {
            return Err(Rejection::UnknownReason(b));
        }
    }
    if let Some(k) = given(&r.data.dunning_key) {
        if !cfg.apar.dunning_keys.contains_key(&k) {
            return Err(Rejection::UnknownReason(k));
        }
    }
    if let Some(h) = given(&r.data.house_bank) {
        account(cfg, &h)?;
    }
    if let Some(m) = given(&r.data.payment_method) {
        if !cfg.payment_methods.iter().any(|x| x.code == m) {
            return Err(Rejection::UnknownReason(m));
        }
    }
    if let Some(p) = given(&r.data.payee) {
        crate::partners::check_payee(cfg, l.partner.as_deref(), &p)?;
    }
    Ok(Draft {
        doc_type: DOC_CHANGE.to_string(),
        date: r.date,
        currency: d.currency.clone(),
        text: format!("Change of item data {}/{}", r.item.document, r.item.line),
        records: vec![ItemRecord::Data { item: r.item.clone(), data: r.data.clone(), user: r.user.clone() }],
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- automatic clearing

/// Automatic clearing on company currency (APAR-110): open items of one account and partner
/// with equal values of the rule's criteria, in any document currency, whose company-currency
/// amounts net to zero; cleared in company currency at book value.
pub fn auto_clear_local(cfg: &Config, st: &State, a: &crate::payments::AutoClear) -> R<Vec<Request>> {
    type Key = (String, Option<String>, Vec<String>);
    let mut groups: BTreeMap<Key, Vec<(ItemRef, Decimal, Date, String)>> = BTreeMap::new();
    for it in &st.open {
        let (d, l) = crate::terms::item_line(st, it)?;
        if l.noted.is_some() {
            continue;
        }
        let Some(rule) = a.rules.iter().find(|r| r.from_account <= l.account && l.account <= r.to_account) else { continue };
        let values = rule
            .criteria
            .iter()
            .map(|c| match c {
                crate::payments::Criterion::Assignment => l.assignment.clone().unwrap_or_default(),
                crate::payments::Criterion::Reference => d.reference.clone().unwrap_or_default(),
                crate::payments::Criterion::PurchaseOrder => l.po.clone().unwrap_or_default(),
                crate::payments::Criterion::InvoiceRef => {
                    l.invoice_ref.as_ref().map_or_else(|| format!("{}/{}", it.document, it.line), |r| format!("{}/{}", r.document, r.line))
                }
            })
            .collect();
        groups.entry((l.account.clone(), l.partner.clone(), values)).or_default().push((it.clone(), l.local, d.date, d.line_currency(l).to_string()));
    }
    let mut out = Vec::new();
    for ((account, partner, _), items) in groups {
        let currencies: std::collections::BTreeSet<&String> = items.iter().map(|x| &x.3).collect();
        let sum: Decimal = items.iter().map(|x| x.1).sum();
        if items.len() < 2 || currencies.len() < 2 || !sum.is_zero() {
            continue; // one currency: the normal automatic clearing does it
        }
        let latest = items.iter().map(|x| x.2).max().unwrap_or_default();
        out.push(Request::Items(items::ItemRequest::ClearingEx(ClearingEx {
            clearing: Clearing {
                date: a.date.unwrap_or(latest),
                doc_type: a.doc_type.clone(),
                currency: cfg.local_currency.clone(),
                account,
                partner,
                discount_override: items.iter().map(|x| (x.0.clone(), Decimal::ZERO)).collect(),
                payment_run: false,
                items: items.into_iter().map(|x| x.0).collect(),
                bank: None,
                mode: ClearingMode::Full,
                user_group: None,
                reason: None,
                text: "Automatic clearing in company currency".to_string(),
                reference: None,
                assignment: None,
            },
            extra: ClearingExtra { other_currency: true, at_book_value: true, ..Default::default() },
        })));
    }
    Ok(out)
}
