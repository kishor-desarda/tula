//! Tax on down-payment requests (TAX-082): where tax is due when the request is issued, a
//! request (noted item) carries the tax of the advance asked for, posted against the
//! down-payment tax clearing account as for a down payment. When the request is paid, the
//! down payment takes that tax over: the request's tax lines are reversed and the same amounts
//! posted again as the down payment's own tax (so the clearing against the final invoice finds
//! it on the advance). A partial payment moves the paid share; the rest stays with the request
//! until its rest is paid. A request without tax posts nothing, as before.

use crate::engine::{decimals, div, mul, new_line, round_to};
use crate::model::*;
use crate::special::{amounts, down_payment_tax_amount, dp_tax_items, DownPaymentTax};
use crate::state::State;
use crate::tax::{ItemKind, TaxItem, TaxRef};
use crate::terms::item_line;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Tax lines and items of a request (customer: output tax, vendor: input tax). `gross` is the
/// signed requested amount (customer positive).
pub(crate) fn on_request(
    cfg: &Config,
    doc_type: &str,
    currency: &str,
    date: Date,
    gross: Decimal,
    taxes: &[DownPaymentTax],
) -> R<(Vec<Line>, Vec<TaxItem>)> {
    let inflow = gross > Decimal::ZERO;
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for t in taxes {
        let amt = match t.amount {
            Some(a) => a,
            None => down_payment_tax_amount(cfg, &t.code, gross.abs(), currency, date)?,
        };
        if amt <= Decimal::ZERO {
            return Err(Rejection::NotPositive("tax"));
        }
        let signed = if inflow { amt } else { -amt };
        let (td, tl, tg) = amounts(cfg, doc_type, currency, date, None, signed)?;
        let mut c = new_line(LineRole::DownPaymentTax, t.clearing_account.clone());
        (c.doc, c.local, c.group) = (td, tl, tg);
        c.assignment = Some(t.code.clone());
        let mut x = new_line(LineRole::DownPaymentTax, t.tax_account.clone());
        (x.doc, x.local, x.group) = (-td, -tl, -tg);
        x.assignment = Some(t.code.clone());
        lines.push(c);
        lines.push(x);
        if cfg.tax.codes.contains_key(&t.code) {
            let g = amounts(cfg, doc_type, currency, date, None, gross)?;
            items.extend(dp_tax_items(cfg, t, date, (-g.0 + td, -g.1 + tl, -g.2 + tg), (-td, -tl, -tg), currency)?);
        }
    }
    Ok((lines, items))
}

/// The request document an open request item belongs to (the rest of a partly paid request
/// refers back to the request it rests from).
fn origin(st: &State, it: &ItemRef) -> ItemRef {
    let mut cur = it.clone();
    for _ in 0..64 {
        let Ok((_, l)) = item_line(st, &cur) else { break };
        match &l.invoice_ref {
            Some(r) if l.noted.is_some() && item_line(st, r).is_ok_and(|(_, x)| x.noted.is_some()) => cur = r.clone(),
            _ => break,
        }
    }
    cur
}

fn live(st: &State) -> impl Iterator<Item = &Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
}

/// Whether the request an item belongs to carries tax.
pub(crate) fn request_has_tax(st: &State, req: &ItemRef) -> bool {
    let o = origin(st, req);
    st.documents.get(&o.document).is_some_and(|d| d.tax_items.iter().any(|t| t.item == ItemKind::DownPayment))
}

/// Lines and items that move the request's tax to the down payment paying `paid` of
/// `requested` (document currency, positive). Empty when the request carries no tax.
pub(crate) fn move_to_payment(
    cfg: &Config,
    st: &State,
    req: &ItemRef,
    paid: Decimal,
    requested: Decimal,
    date: Date,
) -> R<(Vec<Line>, Vec<TaxItem>)> {
    let o = origin(st, req);
    let Some(rd) = st.documents.get(&o.document) else { return Ok((Vec::new(), Vec::new())) };
    let full = paid >= requested;
    let (dd, dl, dg) = (decimals(cfg, &rd.currency)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for (i, t) in rd.tax_items.iter().enumerate().filter(|(_, t)| t.item == ItemKind::DownPayment) {
        let me = TaxRef { document: rd.number.clone(), index: u32::try_from(i).map_err(|_| Rejection::Overflow)? };
        let moved = live(st)
            .flat_map(|d| d.tax_items.iter())
            .filter(|x| x.source.as_ref() == Some(&me))
            .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, x| (a.0 + x.tax_doc, a.1 + x.tax_local, a.2 + x.tax_group));
        let left = (t.tax_doc + moved.0, t.tax_local + moved.1, t.tax_group + moved.2);
        let m = if full || requested.is_zero() {
            left
        } else {
            let p = |v: Decimal, dp: u32| -> R<Decimal> { Ok(round_to(div(mul(v, paid)?, requested)?, dp)) };
            (p(left.0, dd)?, p(left.1, dl)?, p(left.2, dg)?)
        };
        if m.0.is_zero() && m.1.is_zero() && m.2.is_zero() {
            continue;
        }
        let (Some(acc), Some(clr)) = (t.account.clone(), t.offset_account.clone()) else { continue };
        let scale = |v: Decimal, dp: u32| -> R<Decimal> {
            if t.tax_doc.is_zero() {
                Ok(Decimal::ZERO)
            } else {
                Ok(round_to(div(mul(v, m.0)?, t.tax_doc)?, dp))
            }
        };
        let base = (scale(t.base_doc, dd)?, scale(t.base_local, dl)?, scale(t.base_group, dg)?);
        // The request's tax reversed ...
        for (account, sign) in [(acc.clone(), Decimal::NEGATIVE_ONE), (clr.clone(), Decimal::ONE)] {
            let mut l = new_line(LineRole::Tax, account);
            (l.doc, l.local, l.group) = (sign * m.0, sign * m.1, sign * m.2);
            l.text = Some(format!("Tax of request {} taken over", rd.number));
            lines.push(l);
        }
        // ... and posted as the down payment's own tax.
        for (account, sign) in [(acc.clone(), Decimal::ONE), (clr.clone(), Decimal::NEGATIVE_ONE)] {
            let mut l = new_line(LineRole::DownPaymentTax, account);
            (l.doc, l.local, l.group) = (sign * m.0, sign * m.1, sign * m.2);
            l.assignment = Some(t.code.clone());
            lines.push(l);
        }
        items.push(TaxItem {
            base_doc: -base.0,
            base_local: -base.1,
            base_group: -base.2,
            tax_doc: -m.0,
            tax_local: -m.1,
            tax_group: -m.2,
            item: ItemKind::AdvanceReversal,
            source: Some(me),
            advance: Some(rd.number.clone()),
            tax_date: date,
            manual: false,
            ..t.clone()
        });
        items.push(TaxItem {
            base_doc: base.0,
            base_local: base.1,
            base_group: base.2,
            tax_doc: m.0,
            tax_local: m.1,
            tax_group: m.2,
            tax_date: date,
            source: None,
            advance: None,
            ..t.clone()
        });
    }
    Ok((lines, items))
}
