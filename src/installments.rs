//! Installment payment terms (APAR-017): an invoice whose partner line carries an
//! installment term is posted as several open items, one per installment, each with its
//! share of the amount and its own payment term (so its own due date and discount). The
//! shares are rounded per currency; the last installment takes the remainder, so the items
//! add up to the invoice exactly.

use crate::engine::{decimals, mul, round_to, Draft};
use crate::model::*;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

/// One installment: a percentage of the invoice and the payment term that dates it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installment {
    pub percent: Decimal,
    pub terms: String,
}

/// Split the partner lines of an invoice that carry an installment term (customers and
/// vendors; not payments, clearings, reversals, special-ledger or noted items).
pub(crate) fn split(cfg: &Config, d: &mut Draft) -> R<()> {
    if cfg.apar.installment_terms.is_empty() || d.reverses.is_some() || d.payment || !d.clears_own.is_empty() {
        return Ok(());
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut out: Vec<Line> = Vec::with_capacity(d.lines.len());
    for l in std::mem::take(&mut d.lines) {
        let plan = match (&l.terms, l.role, &l.special, &l.noted) {
            (Some(t), r, None, None) if r != LineRole::Clearing => cfg.apar.installment_terms.get(t),
            _ => None,
        };
        let Some(plan) = plan.filter(|p| !p.is_empty()) else {
            out.push(l);
            continue;
        };
        let mut total = Decimal::ZERO;
        for i in plan {
            total = total.checked_add(i.percent).ok_or(Rejection::Overflow)?;
        }
        // Each share is at least 1% and carries at most three decimals; the shares add up to 100%.
        let bad_share = |p: Decimal| p < Decimal::ONE || p.normalize().scale() > 3;
        if total != Decimal::ONE_HUNDRED || plan.iter().any(|i| bad_share(i.percent)) {
            return Err(Rejection::UnknownTerms(format!(
                "{}: each installment must be at least 1% with at most three decimals, and the shares must add up to 100%",
                l.terms.clone().unwrap_or_default()
            )));
        }
        for i in plan {
            crate::terms::term(cfg, &i.terms)?;
        }
        let dd = decimals(cfg, l.currency.as_deref().unwrap_or(d.currency.as_str()))?;
        let (mut rest_d, mut rest_l, mut rest_g) = (l.doc, l.local, l.group);
        let mut rest_base = l.discount_base;
        // Item data with amounts (fixed discount, discount base) is split once, like the
        // amount: shares rounded, the last installment takes the rest.
        let ext_base = l.ext.as_ref().and_then(|e| e.discount_base);
        let ext_amount = l.ext.as_ref().and_then(|e| e.discount_amount);
        let (mut rest_ext_base, mut rest_ext_amount) = (ext_base, ext_amount);
        let last = plan.len().saturating_sub(1);
        for (n, i) in plan.iter().enumerate() {
            let share = i.percent / Decimal::ONE_HUNDRED;
            let mut part = l.clone();
            part.terms = Some(i.terms.clone());
            if n == last {
                (part.doc, part.local, part.group, part.discount_base) = (rest_d, rest_l, rest_g, rest_base);
                if let Some(e) = part.ext.as_mut() {
                    (e.discount_base, e.discount_amount) = (rest_ext_base, rest_ext_amount);
                }
            } else {
                let piece = |x: Option<Decimal>| -> R<Option<Decimal>> { x.map(|v| mul(v, share).map(|y| round_to(y, dd))).transpose() };
                let (pb, pa) = (piece(ext_base)?, piece(ext_amount)?);
                if let Some(e) = part.ext.as_mut() {
                    (e.discount_base, e.discount_amount) = (pb, pa);
                }
                for (rest, p) in [(&mut rest_ext_base, pb), (&mut rest_ext_amount, pa)] {
                    if let (Some(r), Some(p)) = (rest.as_mut(), p) {
                        *r = r.checked_sub(p).ok_or(Rejection::Overflow)?;
                    }
                }
                part.doc = round_to(mul(l.doc, share)?, dd);
                part.local = round_to(mul(l.local, share)?, dl);
                part.group = round_to(mul(l.group, share)?, dg);
                rest_d = rest_d.checked_sub(part.doc).ok_or(Rejection::Overflow)?;
                rest_l = rest_l.checked_sub(part.local).ok_or(Rejection::Overflow)?;
                rest_g = rest_g.checked_sub(part.group).ok_or(Rejection::Overflow)?;
                if let (Some(b), Some(r)) = (l.discount_base, rest_base.as_mut()) {
                    let pb = round_to(mul(b, share)?, dd);
                    part.discount_base = Some(pb);
                    *r = r.checked_sub(pb).ok_or(Rejection::Overflow)?;
                }
            }
            part.text = Some(match &l.text {
                Some(t) => format!("{t} (installment {} of {})", n + 1, plan.len()),
                None => format!("Installment {} of {}", n + 1, plan.len()),
            });
            out.push(part);
        }
    }
    d.lines = out;
    Ok(())
}
