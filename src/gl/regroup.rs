//! Regrouping of receivables and payables for the balance sheet at a key date, reversed on
//! the next day: customers with credit balances and vendors with debit balances (GL-152),
//! remaining term over N months (GL-153), affiliated companies (GL-154).

use super::model::*;
use crate::engine::{account, new_line, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Balance per partner of an account at the end of a date (company and group currency).
pub fn partner_balances(st: &State, acc: &str, key: Date) -> BTreeMap<String, (Decimal, Decimal)> {
    let mut out: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for d in st.documents.values().filter(|d| d.date <= key) {
        for l in d.lines.iter().filter(|l| l.account == acc) {
            let e = out.entry(l.partner.clone().unwrap_or_default()).or_default();
            e.0 += l.local;
            e.1 += l.group;
        }
    }
    out
}

pub(crate) fn regroup(cfg: &Config, st: &State, r: &Regroup) -> R<Draft> {
    let s = cfg.gl.regroup.as_ref().ok_or_else(|| Rejection::GlInvalid("no regrouping settings".into()))?;
    let key = r.key_date;
    if !key.valid() {
        return Err(Rejection::BadDate(key));
    }
    let mut lines = Vec::new();
    let mut push = |rule: &RegroupRule, partner: &str, local: Decimal, group: Decimal, what: &str| {
        if local.is_zero() && group.is_zero() {
            return;
        }
        // The amount leaves the reconciliation account's presentation (adjustment) and goes
        // to the target: the target takes the balance's sign.
        let mut t = new_line(LineRole::Entered, rule.target.clone());
        (t.doc, t.local, t.group) = (local, local, group);
        t.assignment = Some(partner.to_string()).filter(|p| !p.is_empty());
        t.text = Some(format!("{what} {} {partner} at {key}", rule.account));
        let mut a = t.clone();
        a.account = rule.adjustment.clone();
        (a.doc, a.local, a.group) = (-local, -local, -group);
        lines.push(t);
        lines.push(a);
    };
    for rule in &s.rules {
        let acc = account(cfg, &rule.account)?;
        account(cfg, &rule.adjustment)?;
        account(cfg, &rule.target)?;
        match rule.scope {
            RegroupScope::CreditBalances | RegroupScope::DebitBalances | RegroupScope::Affiliated => {
                for (p, (l, g)) in partner_balances(st, &rule.account, key) {
                    let take = match rule.scope {
                        RegroupScope::CreditBalances => l < Decimal::ZERO,
                        RegroupScope::DebitBalances => l > Decimal::ZERO,
                        _ => cfg.gl.trading_partners.contains_key(&p),
                    };
                    if take {
                        let what = match rule.scope {
                            RegroupScope::Affiliated => "Affiliated",
                            _ => "Regrouping",
                        };
                        push(rule, &p, l, g, what);
                    }
                }
            }
            RegroupScope::DueAfterMonths(months) => {
                if !matches!(acc.kind, AccountKind::Customer | AccountKind::Vendor) && !acc.open_items {
                    return Err(Rejection::NotOpenItemAccount(rule.account.clone()));
                }
                let limit = key.add_months(months, None);
                let mut per: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
                let mut items: Vec<&ItemRef> = st.open.iter().collect();
                items.extend(st.cleared.keys());
                for it in items {
                    let Some(d) = st.documents.get(&it.document) else { continue };
                    let Some(l) = d.lines.iter().find(|l| l.no == it.line) else { continue };
                    if l.account != rule.account || !crate::closing::open_at(st, it, key) {
                        continue;
                    }
                    let due = crate::terms::item_due(cfg, st, it)?.net;
                    if due > limit {
                        let e = per.entry(l.partner.clone().unwrap_or_default()).or_default();
                        e.0 += l.local;
                        e.1 += l.group;
                    }
                }
                for (p, (l, g)) in per {
                    push(rule, &p, l, g, &format!("Due after {months} months:"));
                }
            }
        }
    }
    if lines.is_empty() {
        return Err(Rejection::NothingToValue);
    }
    Ok(Draft {
        doc_type: s.doc_type.clone(),
        date: key,
        currency: cfg.local_currency.clone(),
        text: format!("Regrouping of receivables and payables at {key}"),
        lines,
        reverse_on: Some(r.reversal_date.unwrap_or(key.add_days(1))),
        ..Draft::default()
    })
}
