//! Current tax (the income-tax spec, ITX-001..ITX-004): the provision for the year, the
//! true-up of a prior year's provision, and the set-off of tax withheld at source and advance
//! tax against the provision.
//!
//! Attribution to a fiscal year uses the assignment key [`current_key`]: the provision and
//! charge lines always carry it; prepayment lines either carry it or, without an assignment,
//! belong to the fiscal year of their document. Lines with the key on any account other than
//! the authority's provision, advance, withheld and refund accounts count as tax charged for
//! the year (the expense accounts, or e.g. retained earnings in an opening-balance transfer).

use super::*;
use crate::engine::fiscal;

/// Tax of a year: computed from taxable income at the authority's rate valid at the request
/// date, or given as an amount (e.g. from a return or an assessment order).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaxAmount {
    Income(Decimal),
    Tax(Decimal),
}

/// Provision for a year (to date), or the final tax of a prior year.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentTax {
    pub authority: String,
    pub fiscal_year: i32,
    pub date: Date,
    pub amount: TaxAmount,
}

/// Set off the prepayments of a year against its provision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOff {
    pub authority: String,
    pub fiscal_year: i32,
    pub date: Date,
}

fn tax_of(cfg: &Config, a: &Authority, id: &str, r: &CurrentTax) -> R<Decimal> {
    match r.amount {
        TaxAmount::Tax(t) => {
            crate::engine::check_scale(cfg, &cfg.local_currency, t)?;
            Ok(t)
        }
        TaxAmount::Income(i) => pct(cfg, i, rate(a, id, r.date)?),
    }
}

fn balance_sheet_accounts(a: &Authority) -> Vec<&str> {
    let x = &a.accounts;
    let mut v = vec![x.provision.as_str(), x.advance.as_str(), x.withheld.as_str()];
    if let Some(r) = &x.refund {
        v.push(r.as_str());
    }
    v
}

/// Tax charged so far for the year (debit positive).
fn charged(st: &State, a: &Authority, key: &str, date: Date) -> R<Decimal> {
    let bs = balance_sheet_accounts(a);
    let mut t = Decimal::ZERO;
    for (_, l) in lines_upto(st, date).filter(|(_, l)| l.assignment.as_deref() == Some(key) && !bs.contains(&l.account.as_str())) {
        t = add(t, l.local)?;
    }
    Ok(t)
}

/// Charge the difference between the tax of the year and what was charged before to `expense`
/// against the provision.
fn charge(cfg: &Config, st: &State, r: &CurrentTax, prior: bool) -> R<Request> {
    check_id(&r.authority)?;
    let (it, a) = authority(cfg, &r.authority)?;
    let (fy, _) = fiscal(cfg, r.date)?;
    if prior && r.fiscal_year >= fy {
        return Err(invalid(format!("a true-up is for a year before {fy}, not {}", r.fiscal_year)));
    }
    if !prior && r.fiscal_year != fy {
        return Err(invalid(format!("the provision of {} is posted in that year, not in {fy}", r.fiscal_year)));
    }
    let tax = tax_of(cfg, a, &r.authority, r)?;
    let key = current_key(&r.authority, r.fiscal_year);
    let diff = sub(tax, charged(st, a, &key, r.date)?)?;
    let x = &a.accounts;
    let (expense, text) = if prior {
        (x.prior_years.as_deref().unwrap_or(&x.current_expense), "Current tax: adjustment of a prior year")
    } else {
        (x.current_expense.as_str(), "Current tax: provision")
    };
    journal(cfg, it, r.date, text, vec![line(expense, diff, &key, text), line(&x.provision, -diff, &key, text)])
}

/// Provision for current tax of the year of the request date (ITX-001): posts the tax of the
/// year less what was charged before (interim provisions top up; a lower estimate releases).
pub fn provision(cfg: &Config, st: &State, r: &CurrentTax) -> R<Request> {
    charge(cfg, st, r, false)
}

/// True-up of a prior year's provision to its final tax (return or assessment, ITX-003): the
/// difference goes to the prior-year adjustment account.
pub fn true_up(cfg: &Config, st: &State, r: &CurrentTax) -> R<Request> {
    charge(cfg, st, r, true)
}

/// Prepayment of the year on an account: lines with the year's key, and lines without an
/// assignment in documents of that fiscal year. A credit balance counts as none.
fn prepaid(st: &State, account: &str, key: &str, fy: i32, date: Date) -> R<Decimal> {
    let mut t = Decimal::ZERO;
    for (d, l) in lines_upto(st, date).filter(|(_, l)| l.account == account) {
        let mine = match l.assignment.as_deref() {
            Some(k) => k == key,
            None => d.fiscal_year == fy,
        };
        if mine {
            t = add(t, l.local)?;
        }
    }
    Ok(t.max(Decimal::ZERO))
}

/// Set off tax withheld at source and advance tax of a year against its provision (ITX-002),
/// withheld tax first. When prepayments exceed the provision and a refund account is set, the
/// excess moves to it; a provision above the prepayments stays as tax payable.
pub fn set_off(cfg: &Config, st: &State, r: &SetOff) -> R<Request> {
    check_id(&r.authority)?;
    let (it, a) = authority(cfg, &r.authority)?;
    let x = &a.accounts;
    let key = current_key(&r.authority, r.fiscal_year);
    let mut due = Decimal::ZERO;
    for (_, l) in lines_upto(st, r.date).filter(|(_, l)| l.account == x.provision && l.assignment.as_deref() == Some(key.as_str())) {
        due = sub(due, l.local)?;
    }
    let due = due.max(Decimal::ZERO);
    let withheld = prepaid(st, &x.withheld, &key, r.fiscal_year, r.date)?;
    let advance = prepaid(st, &x.advance, &key, r.fiscal_year, r.date)?;
    let w = withheld.min(due);
    let adv = advance.min(sub(due, w)?);
    let text = "Current tax: set-off of prepayments";
    let mut lines = vec![line(&x.provision, add(w, adv)?, &key, text), line(&x.withheld, -w, &key, text), line(&x.advance, -adv, &key, text)];
    if let Some(refund) = &x.refund {
        let (rw, ra) = (sub(withheld, w)?, sub(advance, adv)?);
        let t = "Current tax: refund due";
        lines.push(line(refund, add(rw, ra)?, &key, t));
        lines.push(line(&x.withheld, -rw, &key, t));
        lines.push(line(&x.advance, -ra, &key, t));
    }
    journal(cfg, it, r.date, text, lines)
}
