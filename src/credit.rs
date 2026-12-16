//! Customer credit check (CR1, CR3, CR5-CR7). Pure: the caller runs it before an order or
//! invoice; warnings come back as messages, refusals as `Rejection::Validation`.

use crate::model::*;
use crate::rules::{Message, Severity};
use crate::state::State;
use crate::terms;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

fn msg(rule: &str, severity: Severity, text: String) -> Message {
    Message { rule: rule.to_string(), step: 0, line: None, severity, text }
}

/// Exposure (CR3): open receivables of the customer in company currency.
/// Special-ledger items count only when their indicator is credit relevant; branches count at
/// their head office (APAR-052, APAR-059).
pub fn receivables(cfg: &Config, st: &State, customer: &str) -> R<Decimal> {
    crate::partners::exposure(cfg, st, customer)
}

/// Check a new document of `amount` (company currency) for `customer` on `today`.
pub fn check(cfg: &Config, st: &State, customer: &str, amount: Decimal, today: Date) -> R<Vec<Message>> {
    let credit = cfg.partners.get(customer).and_then(|p| p.credit.as_ref());
    let exposure = receivables(cfg, st, customer)? + amount;
    let mut out = Vec::new();
    let Some(c) = credit else {
        // No credit data: limit 0, refused as soon as anything is owed (CR1).
        if exposure > Decimal::ZERO {
            return Err(Rejection::Validation(vec![msg("CR1", Severity::Error, format!("customer {customer} has no credit limit"))]));
        }
        return Ok(out);
    };
    if c.blocked {
        return Err(Rejection::Validation(vec![msg("CR7", Severity::Error, format!("customer {customer} is blocked in credit management"))]));
    }
    let risk = c.risk_category.as_ref().and_then(|r| cfg.risk_categories.get(r)).cloned().unwrap_or_default();
    let sev = if risk.refuse { Severity::Error } else { Severity::Warning };
    // Seasonal change of the limit within its dates (CR5).
    let limit = match c.seasonal {
        Some((pct, from, to)) if from <= today && today <= to => c.limit + c.limit * pct / Decimal::ONE_HUNDRED,
        _ => c.limit,
    };
    if exposure > limit {
        out.push(msg("CR5", sev, format!("exposure {exposure} exceeds credit limit {limit}")));
    }
    if let Some(max) = risk.max_document_value {
        if amount > max {
            out.push(msg("CR6", sev, format!("document value {amount} exceeds {max}")));
        }
    }
    if let (Some(review), Some(tol)) = (c.next_review, risk.review_tolerance_days) {
        if today > review.add_days(i64::from(tol)) {
            out.push(msg("CR6", sev, format!("credit review was due on {review}")));
        }
    }
    if risk.max_overdue_pct.is_some() || risk.max_oldest_item_days.is_some() {
        let (mut balance, mut overdue, mut oldest) = (Decimal::ZERO, Decimal::ZERO, 0i64);
        for r in &st.open {
            let (_, l) = terms::item_line(st, r)?;
            if l.partner.as_deref() != Some(customer) || !cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer) {
                continue;
            }
            balance += l.local;
            let net = terms::item_due(cfg, st, r)?.net;
            if net < today {
                overdue += l.local;
                oldest = oldest.max(net.days_until(today));
            }
        }
        if let Some(max) = risk.max_overdue_pct {
            // A credit balance counts as 0 %, a zero balance with overdue items as the maximum.
            let pct = if balance < Decimal::ZERO {
                Decimal::ZERO
            } else if balance.is_zero() {
                if overdue.is_zero() {
                    Decimal::ZERO
                } else {
                    Decimal::ONE_HUNDRED
                }
            } else {
                overdue * Decimal::ONE_HUNDRED / balance
            };
            if pct > max {
                out.push(msg("CR6", sev, format!("overdue items are {}% of the balance", pct.round_dp(1))));
            }
        }
        if let Some(max) = risk.max_oldest_item_days {
            if oldest > max {
                out.push(msg("CR6", sev, format!("oldest overdue item is {oldest} days late")));
            }
        }
    }
    if out.iter().any(|m| m.severity == Severity::Error) {
        return Err(Rejection::Validation(out));
    }
    Ok(out)
}
