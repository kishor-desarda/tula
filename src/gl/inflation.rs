//! Inflation adjustment of G/L account balances by a price index (GL-170), for companies in
//! hyperinflationary economies (restatement of non-monetary items). Each posting on a
//! configured account is restated by index(key-date month) / index(posting month); the run
//! posts the change since the adjustments already posted (cumulative, never reversed),
//! against the account's inflation result account. Off unless configured.

use crate::engine::{account, decimals, div, mul, new_line, round_to, Draft};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// One adjusted account and where its result goes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InflationAccount {
    pub account: String,
    /// Account that takes the adjustment (default: the account itself).
    #[serde(default)]
    pub adjustment: Option<String>,
    /// Inflation result (profit and loss).
    pub result: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InflationSettings {
    pub doc_type: String,
    /// Index value per month, key "YYYY-materials".
    pub index: BTreeMap<String, Decimal>,
    pub accounts: Vec<InflationAccount>,
}

/// Run the adjustment at a key date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InflationRun {
    pub key_date: Date,
}

fn month(d: Date) -> String {
    format!("{:04}-{:02}", d.y, d.m)
}

fn index(s: &InflationSettings, d: Date) -> R<Decimal> {
    s.index.get(&month(d)).copied().filter(|x| *x > Decimal::ZERO).ok_or_else(|| Rejection::GlInvalid(format!("no price index for {}", month(d))))
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

fn tag(account: &str) -> String {
    format!("Inflation {account}")
}

pub(crate) fn inflation(cfg: &Config, st: &State, r: &InflationRun) -> R<Draft> {
    let s = cfg.gl.inflation.as_ref().ok_or_else(|| Rejection::GlInvalid("no inflation settings".into()))?;
    let key = r.key_date;
    if !key.valid() {
        return Err(Rejection::BadDate(key));
    }
    let at_key = index(s, key)?;
    let dl = decimals(cfg, &cfg.local_currency)?;
    let mut lines = Vec::new();
    for a in &s.accounts {
        account(cfg, &a.account)?;
        account(cfg, &a.result)?;
        let adj = a.adjustment.clone().unwrap_or_else(|| a.account.clone());
        account(cfg, &adj)?;
        let t = tag(&a.account);
        let (mut restated, mut base, mut done) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for d in st.documents.values().filter(|d| d.date <= key) {
            for l in &d.lines {
                let earlier = d.doc_type == s.doc_type && l.assignment.as_deref() == Some(t.as_str());
                if earlier && l.account == adj {
                    done = add(done, l.local)?;
                } else if l.account == a.account && !earlier {
                    base = add(base, l.local)?;
                    restated = add(restated, div(mul(l.local, at_key)?, index(s, d.date)?)?)?;
                }
            }
        }
        let change = round_to(restated, dl).checked_sub(base).and_then(|x| x.checked_sub(done)).ok_or(Rejection::Overflow)?;
        if change.is_zero() {
            continue;
        }
        let mut x = new_line(LineRole::Entered, adj.clone());
        (x.doc, x.local) = (change, change);
        x.assignment = Some(t.clone());
        x.text = Some(format!("Inflation adjustment {} at {key}", a.account));
        let mut o = x.clone();
        o.account = a.result.clone();
        (o.doc, o.local) = (-change, -change);
        lines.push(x);
        lines.push(o);
    }
    if lines.is_empty() {
        return Err(Rejection::NothingToChange);
    }
    Ok(Draft {
        doc_type: s.doc_type.clone(),
        date: key,
        currency: cfg.local_currency.clone(),
        text: format!("Inflation adjustment at {key}"),
        lines,
        ..Draft::default()
    })
}
