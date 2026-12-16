//! G/L entry with document date, typed company/group amounts per line, company-currency-only
//! lines, lines in their own currency (currency exchange), planned reversal (accruals) and
//! recurring-template runs; reversal into a special period.

use super::model::*;
use crate::engine::{account, check_scale, decimals, div, engine_message, factor, mul, new_line, round_to, rt_for, to_group, translate_rt, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;

type R<T> = Result<T, Rejection>;

/// Check a planned reversal (GL-073): on or after the posting date, with a reason that allows
/// another date. A planned date in the posting's own period gives the message the company sets
/// (`GlSettings::planned_reversal_same_period`, default a warning).
pub(crate) fn check_planned(
    cfg: &Config,
    date: Date,
    reverse_on: Option<Date>,
    reason: Option<&str>,
    required: bool,
    messages: &mut Vec<crate::rules::Message>,
) -> R<()> {
    let Some(on) = reverse_on else {
        if required || reason.is_some() {
            return Err(Rejection::HeaderFieldRequired { field: "reversal date" });
        }
        return Ok(());
    };
    if !on.valid() {
        return Err(Rejection::BadDate(on));
    }
    if on < date {
        return Err(Rejection::ReversalBeforeOriginal { original: date });
    }
    let code = reason.ok_or(Rejection::HeaderFieldRequired { field: "reversal reason" })?;
    let rr = cfg.reversal_reasons.get(code).ok_or_else(|| Rejection::ReversalReasonUnknown(code.to_string()))?;
    if !rr.alternative_date {
        return Err(Rejection::ReversalDateNotAllowed { original: date });
    }
    if crate::engine::fiscal(cfg, on)? == crate::engine::fiscal(cfg, date)? {
        let severity = cfg.gl.planned_reversal_same_period.unwrap_or(crate::rules::Severity::Warning);
        let mut m = engine_message("GL-073", format!("planned reversal date {on} is in the same period as the posting date {date}"));
        m.severity = severity;
        match severity {
            crate::rules::Severity::Error => return Err(Rejection::Validation(vec![m])),
            crate::rules::Severity::Warning => messages.push(m),
            crate::rules::Severity::Info => {}
        }
    }
    Ok(())
}

/// Typed rate per line checked against the table rate like a typed document rate (GL-023).
fn deviation(cfg: &Config, typed: Decimal, table: Decimal, messages: &mut Vec<crate::rules::Message>) -> R<()> {
    if let Some(max) = cfg.max_rate_deviation_pct {
        if table.is_zero() {
            return Ok(());
        }
        let dev = div(mul((typed - table).abs(), Decimal::ONE_HUNDRED)?, table)?;
        if dev > max {
            if cfg.rate_deviation_is_error {
                return Err(Rejection::RateDeviation { typed, table });
            }
            messages.push(engine_message(
                "GL-023",
                format!("typed amount implies rate {} which differs from table rate {} by more than {max}%", typed.round_dp(6), table.round_dp(6)),
            ));
        }
    }
    Ok(())
}

pub(crate) fn entry(cfg: &Config, st: &State, e: &Entry) -> R<Draft> {
    let j = &e.journal;
    if j.lines.len() < 2 {
        return Err(Rejection::TooFewLines);
    }
    let series = cfg.series.get(&j.doc_type).ok_or_else(|| Rejection::UnknownDocType(j.doc_type.clone()))?;
    let mut messages = Vec::new();
    check_planned(cfg, j.date, e.reverse_on, e.reverse_reason.as_deref(), series.reverse_date_required, &mut messages)?;
    if let Some(t) = &e.template {
        super::templates::check_run(st, t, j)?;
    }
    let ddate = e.document_date.unwrap_or(j.date);
    if !ddate.valid() {
        return Err(Rejection::BadDate(ddate));
    }
    let rt = rt_for(cfg, &j.doc_type);
    let tdate = j.translation_date.unwrap_or(j.date);
    let gdate = super::currency::group_date(cfg, j.date, Some(ddate), tdate);
    let grt = cfg.group_translation.rate_type.clone().unwrap_or_else(|| rt.to_string());
    let (lc, gc) = (cfg.local_currency.as_str(), cfg.group_currency.as_str());
    let dl = decimals(cfg, lc)?;
    if let Some(typed) = j.rate {
        if typed <= Decimal::ZERO {
            return Err(Rejection::NotPositive("rate"));
        }
        if j.currency == cfg.local_currency {
            return Err(Rejection::Internal("a rate cannot be typed for a company-currency document".into()));
        }
        deviation(cfg, typed, factor(cfg, rt, &j.currency, lc, tdate)?, &mut messages)?;
    }
    decimals(cfg, &j.currency)?;
    let mut lines = Vec::with_capacity(j.lines.len() + 1);
    let mut special = false;
    let mut sum = Decimal::ZERO;
    for (i, l) in j.lines.iter().enumerate() {
        let acc = account(cfg, &l.account)?;
        if acc.automatic_only {
            return Err(Rejection::AutomaticOnly(l.account.clone()));
        }
        let partner_kind = matches!(acc.kind, AccountKind::Vendor | AccountKind::Customer);
        if partner_kind && l.partner.as_deref().is_none_or(str::is_empty) {
            return Err(Rejection::PartnerRequired(l.account.clone()));
        }
        let own = l.currency.clone().filter(|c| *c != j.currency);
        if own.is_some() && j.currency != cfg.local_currency {
            return Err(Rejection::GlInvalid("a line in its own currency needs a company-currency document".into()));
        }
        let cur = own.as_deref().unwrap_or(&j.currency);
        decimals(cfg, cur)?;
        check_scale(cfg, cur, l.amount)?;
        if l.amount.is_zero() {
            // Company-currency-only line (GL-022): a G/L account without open items.
            if l.local.is_none_or(|x| x.is_zero()) || own.is_some() {
                return Err(Rejection::ZeroAmount { line: i + 1 });
            }
            if acc.kind != AccountKind::Gl || acc.open_items {
                return Err(Rejection::GlInvalid(format!("line {}: a company-currency-only line needs a G/L account without open items", i + 1)));
            }
        }
        let local = match l.local {
            Some(x) => {
                check_scale(cfg, lc, x)?;
                if !l.amount.is_zero() {
                    if (x > Decimal::ZERO) != (l.amount > Decimal::ZERO) {
                        return Err(Rejection::GlInvalid(format!("line {}: company-currency amount has the other sign", i + 1)));
                    }
                    if cur == lc {
                        if x != l.amount {
                            return Err(Rejection::GlInvalid(format!("line {}: company-currency amount differs from the amount", i + 1)));
                        }
                    } else {
                        deviation(cfg, div(x, l.amount)?, factor(cfg, rt, cur, lc, tdate)?, &mut messages)?;
                    }
                }
                special = true;
                x
            }
            None => match j.rate {
                Some(r) if own.is_none() => round_to(mul(l.amount, r)?, dl),
                _ => translate_rt(cfg, rt, l.amount, cur, lc, tdate)?,
            },
        };
        let group = match l.group {
            Some(x) => {
                check_scale(cfg, gc, x)?;
                special = true;
                x
            }
            None if l.amount.is_zero() => translate_rt(cfg, &grt, local, lc, gc, gdate)?,
            None => to_group(cfg, rt, l.amount, local, cur, gdate)?,
        };
        special |= own.is_some();
        sum = sum.checked_add(if own.is_some() { local } else { l.amount }).ok_or(Rejection::Overflow)?;
        let mut ln = new_line(LineRole::Entered, l.account.clone());
        ln.partner = l.partner.clone();
        ln.cost_center = l.cost_center.clone().filter(|x| !x.is_empty());
        ln.controlling = l.controlling.clone().filter(|a| !a.is_empty());
        ln.profit_center = l.profit_center.clone();
        ln.segment = l.segment.clone();
        ln.functional_area = l.functional_area.clone();
        ln.attrs = l.attrs.clone();
        ln.assignment = l.assignment.clone().filter(|x| !x.is_empty());
        ln.text = l.text.clone().filter(|x| !x.is_empty());
        ln.terms = l.terms.clone().filter(|x| !x.is_empty());
        ln.baseline = l.baseline;
        ln.invoice_ref = l.invoice_ref.clone();
        ln.payment_method = l.payment_method.clone().filter(|x| !x.is_empty());
        ln.category = l.category;
        ln.trading_partner = l.trading_partner.clone().filter(|x| !x.is_empty());
        ln.currency = own;
        // The value date is kept for balance interest (GL-169).
        if let Some(v) = l.ext.as_ref().and_then(|x| x.value_date) {
            ln.ext = Some(crate::items::ItemExtra { value_date: Some(v), ..Default::default() });
        }
        (ln.doc, ln.local, ln.group) = (l.amount, local, group);
        // Baseline from the document date when the payment term says so (GL-011).
        if partner_kind && ln.baseline.is_none() && e.document_date.is_some() {
            let terms = ln.terms.clone().or_else(|| l.partner.as_ref().and_then(|p| cfg.partners.get(p)).and_then(|p| p.payment_terms.clone()));
            if let Some(t) = terms {
                if crate::terms::term(cfg, &t)?.baseline == BaselineRule::DocumentDate {
                    ln.baseline = Some(ddate);
                }
            }
        }
        lines.push(ln);
    }
    if !sum.is_zero() {
        return Err(Rejection::Unbalanced { currency: j.currency.clone(), difference: sum });
    }
    // With typed amounts or several currencies, the group remainder belongs to the exchange
    // difference line (GL-022).
    if special {
        let rem = -lines.iter().map(|l| l.group).sum::<Decimal>();
        if !rem.is_zero() {
            if let Some(x) = lines.iter_mut().rev().find(|l| l.category == Some(LineCategory::ExchangeDifference)) {
                x.group += rem;
            }
        }
    }
    Ok(Draft {
        doc_type: j.doc_type.clone(),
        date: j.date,
        currency: j.currency.clone(),
        text: j.text.clone(),
        lines,
        import: j.import,
        reference: j.reference.clone(),
        special_period: j.special_period,
        number: j.number.clone(),
        messages,
        reverse_on: e.reverse_on,
        ext: DocExt {
            document_date: e.document_date,
            reverse_reason: e.reverse_on.and(e.reverse_reason.clone()),
            template: e.template.clone(),
            ..DocExt::default()
        },
        ..Draft::default()
    })
}

/// Reversal into a special period (GL-060): the posting date must lie in the year's last
/// period, like any special-period posting.
pub(crate) fn reverse_into(cfg: &Config, st: &State, r: &ReverseInto) -> R<Draft> {
    let mut d = crate::engine::reversal(cfg, st, &r.reversal)?;
    d.special_period = Some(r.period);
    Ok(d)
}
