//! Group audit: every company passes its own audit, and every inter-company transaction is
//! complete and consistent across its companies (re-derived from the documents alone).

use super::model::*;
use super::{Group, GroupIndex};
use rust_decimal::Decimal;
use std::collections::BTreeSet;

pub fn audit(g: &Group) -> Result<(), String> {
    for (c, k) in &g.companies {
        if &k.config.company != c {
            return Err(format!("company {c} holds the kernel of {}", k.config.company));
        }
        crate::check::audit(&k.config, &k.state).map_err(|e| format!("{c}: {e}"))?;
    }
    let derived = GroupIndex::derive(&g.companies);
    if derived != g.index {
        return Err("group transaction index differs from the documents".into());
    }
    let tps: BTreeSet<String> = g.companies.keys().map(|c| g.config.trading_partner(c)).collect();
    let doc = |c: &str, n: &str| g.companies.get(c).and_then(|k| k.state.documents.get(n));
    for (t, info) in &derived.txns {
        // Every part present, in the companies the transaction names, with one shape.
        let n = u32::try_from(info.parts.len()).map_err(|_| format!("{t}: too many parts"))?;
        let mut companies = BTreeSet::new();
        let mut currencies = BTreeSet::new();
        let mut net = Decimal::ZERO;
        for (i, (c, number)) in info.parts.iter().enumerate() {
            let d = doc(c, number).ok_or_else(|| format!("{t}: document {number} missing in {c}"))?;
            let l = d.group.as_ref().ok_or_else(|| format!("{t}: document {number} lost its link"))?;
            let ok = l.transaction == *t
                && usize::try_from(l.part).ok() == Some(i + 1)
                && l.parts == n
                && l.kind == info.kind
                && l.companies == info.companies
                && l.reverses == info.reverses
                && l.refers == info.refers
                && l.companies.contains(c);
            if !ok {
                return Err(format!("{t}: document {number} in {c} does not fit the transaction (part {} of {})", l.part, l.parts));
            }
            companies.insert(c.clone());
            currencies.insert(d.currency.clone());
            let pl = |a: &str| g.companies.get(c).and_then(|k| k.config.accounts.get(a)).is_some_and(|a| a.pl_type.is_some());
            net += d
                .lines
                .iter()
                .filter(|l| l.trading_partner.as_ref().is_some_and(|x| tps.contains(x)) && !pl(&l.account))
                .map(|l| l.doc)
                .sum::<Decimal>();
        }
        if companies != info.companies.iter().cloned().collect::<BTreeSet<_>>() {
            return Err(format!("{t}: a company of the transaction has no document"));
        }
        // Inter-company receivables and payables of a one-currency transaction net to zero.
        if currencies.len() == 1 && !matches!(info.kind, GroupKind::Change | GroupKind::TransitReceipt) && !net.is_zero() {
            return Err(format!("{t}: inter-company lines do not net to zero ({net})"));
        }
        // A group reversal reverses every document of its original, and only those.
        if let Some(o) = &info.reverses {
            let orig = derived.txns.get(o).ok_or_else(|| format!("{t}: reverses unknown transaction {o}"))?;
            if orig.reversed_by.as_deref() != Some(t.as_str()) || orig.parts.len() != info.parts.len() {
                return Err(format!("{t}: does not reverse all of {o}"));
            }
            let mut reversed = BTreeSet::new();
            for (c, number) in &info.parts {
                let r = doc(c, number).and_then(|d| d.reverses.clone()).ok_or_else(|| format!("{t}: {number} is not a reversal"))?;
                if !orig.parts.contains(&(c.clone(), r.clone())) || !reversed.insert((c.clone(), r)) {
                    return Err(format!("{t}: {number} reverses a document outside {o}"));
                }
            }
        }
    }
    // No document of a transaction is reversed on its own.
    for (c, k) in &g.companies {
        for d in k.state.documents.values() {
            let Some(r) = &d.reverses else { continue };
            let linked = k.state.documents.get(r).and_then(|o| o.group.as_ref()).is_some_and(|l| l.kind != GroupKind::Change);
            let by_group = d.group.as_ref().is_some_and(|l| l.kind == GroupKind::Reversal);
            if linked && !by_group {
                return Err(format!("{c}: {} reverses a part of an inter-company transaction alone", d.number));
            }
        }
    }
    Ok(())
}
