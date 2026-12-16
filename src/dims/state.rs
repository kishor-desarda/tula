//! Balances per account and characteristic (general-ledger view), re-derived from the
//! documents, and the audit of the dimension data.

use super::{gl_view, Dims};
use crate::model::*;
use crate::state::{Balance, State};
use rust_decimal::Decimal;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DimState {
    /// (account, (profit centre, segment)) -> balance, general-ledger view.
    pub balances: BTreeMap<(String, Dims), Balance>,
    /// Documents outside the main ledger (parallel ledgers), with their position in the
    /// posting order (the number of leading documents before them).
    pub ledger_docs: BTreeMap<String, Document>,
    pub ledger_order: Vec<(usize, String)>,
}

impl DimState {
    pub fn apply(&mut self, d: &Document) {
        for l in &d.lines {
            for p in gl_view(l) {
                let b = self.balances.entry((l.account.clone(), p.dims())).or_default();
                b.local += p.local;
                b.group += p.group;
            }
        }
    }

    /// Keep a document outside the main ledger.
    pub fn keep(&mut self, position: usize, d: Document) {
        self.ledger_order.push((position, d.number.clone()));
        self.ledger_docs.insert(d.number.clone(), d);
    }

    /// Balance of an account per characteristic.
    pub fn of_account(&self, account: &str) -> BTreeMap<Dims, Balance> {
        self.balances.iter().filter(|((a, _), _)| a == account).map(|((_, k), b)| (k.clone(), *b)).collect()
    }
}

/// Every split line sums to its parts; a document with split or zero-balance lines balances
/// per characteristic; the balance index agrees with the documents.
pub fn audit(_cfg: &Config, st: &State) -> Result<(), String> {
    let mut derived = DimState::default();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        let mut split = false;
        for l in &d.lines {
            if l.split.is_empty() {
                continue;
            }
            split = true;
            let s = l.split.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, p| (a.0 + p.doc, a.1 + p.local, a.2 + p.group));
            if s != (l.doc, l.local, l.group) {
                return Err(format!("document {n} line {}: split parts do not sum to the line", l.no));
            }
        }
        if split || d.lines.iter().any(super::split::is_zero_balance) {
            let mut per: BTreeMap<Dims, (Decimal, Decimal, Decimal)> = BTreeMap::new();
            for l in &d.lines {
                for p in gl_view(l) {
                    let e = per.entry(p.dims()).or_default();
                    // A line in its own currency counts with its company-currency amount.
                    let doc = if l.currency.is_some() { p.local } else { p.doc };
                    (e.0, e.1, e.2) = (e.0 + doc, e.1 + p.local, e.2 + p.group);
                }
            }
            if let Some((k, v)) = per.iter().find(|(_, v)| !(v.0.is_zero() && v.1.is_zero() && v.2.is_zero())) {
                return Err(format!("document {n} does not balance for {k:?}: {v:?}"));
            }
        }
        if !super::in_leading(d) {
            return Err(format!("document {n} is outside the main ledger but in its state"));
        }
        derived.apply(d);
    }
    derived.balances.retain(|_, b| !(b.local.is_zero() && b.group.is_zero()));
    for d in st.dims.ledger_docs.values() {
        crate::check::document(d)?;
        if super::in_leading(d) || st.documents.contains_key(&d.number) {
            return Err(format!("document {} is kept outside the main ledger but belongs to it", d.number));
        }
    }
    if st.dims.ledger_order.len() != st.dims.ledger_docs.len() {
        return Err("ledger documents and their order differ".into());
    }
    let mut kept = st.dims.balances.clone();
    kept.retain(|_, b| !(b.local.is_zero() && b.group.is_zero()));
    if derived.balances != kept {
        return Err("balances per profit centre and segment differ from the documents".into());
    }
    Ok(())
}
