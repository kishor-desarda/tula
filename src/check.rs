//! Independent auditor: re-derives everything from the documents and checks the invariants.
//! Usable in tests and, later, as a nightly production check.

use crate::engine::determine;
use crate::model::*;
use crate::state::{Balance, State, Turnover};
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

/// A single document balances in all three currencies and its hash matches its content.
pub fn document(d: &Document) -> Result<(), String> {
    let (mut a, mut b, mut c) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for l in &d.lines {
        // A line in its own currency (currency exchange, cross-currency clearing) counts with
        // its company-currency amount in the document currency balance.
        a += if l.currency.is_some() { l.local } else { l.doc };
        b += l.local;
        c += l.group;
    }
    if !a.is_zero() || !b.is_zero() || !c.is_zero() {
        return Err(format!("document {} unbalanced: doc {a} local {b} group {c}", d.number));
    }
    if !d.verify() {
        return Err(format!("document {} hash does not match content", d.number));
    }
    // Must survive being stored and read back (e.g. via a database) with the same hash.
    let text = serde_json::to_string(d).map_err(|e| e.to_string())?;
    let back: Document = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if !back.verify() {
        return Err(format!("document {} changes when stored and read back", d.number));
    }
    Ok(())
}

/// Ledger total is zero in each currency (sum of all balances).
pub fn totals(st: &State) -> Result<(), String> {
    let (mut l, mut g) = (Decimal::ZERO, Decimal::ZERO);
    for b in st.balances.values() {
        l += b.local;
        g += b.group;
    }
    if !l.is_zero() || !g.is_zero() {
        return Err(format!("ledger does not sum to zero: local {l} group {g}"));
    }
    Ok(())
}

pub fn audit(cfg: &Config, st: &State) -> Result<(), String> {
    // 1. Every document balances and is untampered; balances re-derived from documents match.
    let mut derived: BTreeMap<String, Balance> = BTreeMap::new();
    let mut turnover: BTreeMap<String, Turnover> = BTreeMap::new();
    let mut per_series: BTreeMap<(String, i32), u64> = BTreeMap::new();
    // Each document is applied once: a number twice in the posting order would count it twice.
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for n in &st.order {
        if !seen.insert(n.as_str()) {
            return Err(format!("document {n} applied more than once"));
        }
    }
    if seen.len() != st.documents.len() {
        return Err(format!("{} documents stored but {} in the posting order", st.documents.len(), seen.len()));
    }
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        if &d.number != n || d.company != cfg.company {
            return Err(format!("document {n} does not match its number or company"));
        }
        document(d)?;
        for l in &d.lines {
            let b = derived.entry(l.account.clone()).or_default();
            b.local += l.local;
            b.group += l.group;
            turnover.entry(l.account.clone()).or_default().add(l);
        }
        if let Some(k) = d.counter_key() {
            let c = per_series.entry(k).or_default();
            *c = c.saturating_add(d.counter_step());
        }
        // A valuation document posts exactly the differences it records, against P&L.
        if !d.fx_values.is_empty() {
            let pl = |l: &&Line| l.role == LineRole::FxValuation && cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some());
            let (pl_l, pl_g): (Decimal, Decimal) =
                d.lines.iter().filter(pl).fold((Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.local, a.1 + l.group));
            let (vl, vg): (Decimal, Decimal) =
                d.fx_values.iter().fold((Decimal::ZERO, Decimal::ZERO), |a, v| (a.0 + v.diff_local, a.1 + v.diff_group));
            if pl_l != -vl || pl_g != -vg {
                return Err(format!("document {n}: valuation lines differ from the recorded differences"));
            }
        }
    }
    // Indexes kept by the state agree with the documents.
    let mut daily: crate::state::DailyTotals = BTreeMap::new();
    let mut fx_runs: BTreeMap<crate::state::FxRunKey, String> = BTreeMap::new();
    let mut fx_overlapping_runs: BTreeMap<crate::state::FxRunKey, Vec<String>> = BTreeMap::new();
    let mut fx_items: BTreeMap<ItemRef, Vec<(Date, Decimal, Decimal)>> = BTreeMap::new();
    let mut reversed = BTreeSet::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in &d.lines {
            let t = daily.entry((l.account.clone(), d.line_currency(l).to_string())).or_default().entry(d.date).or_default();
            t.0 += l.doc;
            t.1 += l.local;
            t.2 += l.group;
        }
        for v in &d.fx_values {
            if d.reverses.is_none() {
                let key = (v.method.clone(), v.account.clone(), v.currency.clone(), v.key_date);
                if let Some(previous) = fx_runs.insert(key.clone(), d.number.clone()).filter(|n| n != &d.number && !reversed.contains(n)) {
                    fx_overlapping_runs.entry(key).or_default().push(previous);
                }
            }
            if let Some(i) = &v.item {
                fx_items.entry(i.clone()).or_default().push((d.date, v.diff_local, v.diff_group));
            }
        }
        if let Some(original) = &d.reverses {
            reversed.insert(original.clone());
        }
    }
    if reversed != st.reversed {
        return Err("reversal index differs from the documents".into());
    }
    if daily != st.daily || fx_runs != st.fx_runs || fx_overlapping_runs != st.fx_overlapping_runs || fx_items != st.fx_items {
        return Err("daily totals or valuation indexes differ from the documents".into());
    }
    let mut cleared_on: BTreeMap<crate::state::ClearedKey, BTreeSet<ItemRef>> = BTreeMap::new();
    let mut open_by_account: BTreeMap<(String, String), BTreeSet<ItemRef>> = BTreeMap::new();
    let where_of = |r: &ItemRef| -> Result<(String, String), String> {
        let d = st.documents.get(&r.document).ok_or_else(|| format!("item {r:?} has no document"))?;
        let l = d.lines.iter().find(|l| l.no == r.line).ok_or_else(|| format!("item {r:?} has no line"))?;
        Ok((l.account.clone(), d.line_currency(l).to_string()))
    };
    for (r, (_, on)) in &st.cleared {
        let (a, c) = where_of(r)?;
        cleared_on.entry((a, c, *on)).or_default().insert(r.clone());
    }
    for r in &st.open {
        open_by_account.entry(where_of(r)?).or_default().insert(r.clone());
    }
    if cleared_on != st.cleared_on || open_by_account != st.open_by_account {
        return Err("open or cleared item index differs from the items".into());
    }
    if derived != st.balances {
        return Err("account balances differ from the documents".into());
    }
    if turnover != st.turnover {
        return Err("account turnover differs from the documents".into());
    }
    for (acc, t) in &turnover {
        if t.debit - t.credit != st.balance(acc).local {
            return Err(format!("account {acc}: debit {} - credit {} is not the balance", t.debit, t.credit));
        }
    }
    totals(st)?;

    // 2. Numbering: each series/year has exactly 1..=counter documents (no gaps, no repeats).
    // Every internal series holds exactly the numbers 1..n: a document missing from the
    // middle is a gap even when the count is right.
    let mut numbers: BTreeMap<(String, i32), BTreeSet<String>> = BTreeMap::new();
    // Buffered numbers lost before documents (GL-105), per series.
    let mut lost: BTreeMap<(String, i32), u64> = BTreeMap::new();
    // Documents of other ledgers only share the number ranges (ledger dimensions).
    for d in st.documents.values().chain(st.dims.ledger_docs.values()) {
        if let Some(k) = d.counter_key() {
            if let Some(n) = d.numbers_skipped {
                let c = lost.entry(k.clone()).or_default();
                *c = c.saturating_add(n);
            }
            numbers.entry(k).or_default().insert(d.number.clone());
        }
    }
    for (k, set) in &numbers {
        let Some(range) = cfg.series.get(&k.0) else { continue };
        // A width the engine refuses is reported, not handed to the formatter (it panics on
        // very large widths).
        if range.digits > crate::engine::MAX_NUMBER_DIGITS {
            return Err(format!("series {} has {} digits, more than {}", k.0, range.digits, crate::engine::MAX_NUMBER_DIGITS));
        }
        let year = if range.continuous { String::new() } else { format!("{:02}", k.1.rem_euclid(100)) };
        if let Some(skipped) = lost.get(k) {
            // A buffered range with lost numbers: every number lies within 1..=documents +
            // lost, so exactly the reported numbers are missing (GL-105).
            if !range.buffered || range.legal {
                return Err(format!("series {} {} skips numbers but is not buffered", k.0, k.1));
            }
            let top = (set.len() as u64).saturating_add(*skipped);
            let head = format!("{}{}", range.prefix, year);
            for n in set {
                let seq = n.strip_prefix(&head).and_then(|x| x.parse::<u64>().ok()).filter(|i| (1..=top).contains(i));
                if seq.is_none_or(|i| format!("{head}{i:0width$}", width = range.digits as usize) != *n) {
                    return Err(format!("numbering gap: {n} lies outside series {} {}", k.0, k.1));
                }
            }
            continue;
        }
        for i in 1..=set.len() {
            let n = format!("{}{}{:0width$}", range.prefix, year, i, width = range.digits as usize);
            if !set.contains(&n) {
                return Err(format!("numbering gap: {n} is missing in series {} {}", k.0, k.1));
            }
        }
    }
    // Documents of other ledgers only count in their number ranges too.
    for (n, d) in &st.dims.ledger_docs {
        if &d.number != n || d.company != cfg.company || st.documents.contains_key(n) {
            return Err(format!("parallel document {n} has an inconsistent number or company"));
        }
        if let Some(k) = d.counter_key() {
            let c = per_series.entry(k).or_default();
            *c = c.saturating_add(d.counter_step());
        }
    }
    if per_series != st.counters {
        return Err(format!("numbering gap: documents {per_series:?} vs counters {:?}", st.counters));
    }

    // 2b. Open items: re-derived from the documents; per open-item account the open items
    // add up to the balance (cleared items net to zero), and every cleared group nets to zero.
    let mut open: BTreeSet<ItemRef> = BTreeSet::new();
    let mut cleared: BTreeMap<ItemRef, (String, Date)> = BTreeMap::new();
    let mut history = crate::state::ClearingHistory::new();
    let mut item_accounts: BTreeSet<String> = BTreeSet::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in d.lines.iter().filter(|l| l.open_item) {
            item_accounts.insert(l.account.clone());
            open.insert(ItemRef { document: d.number.clone(), line: l.no });
        }
        for r in &d.reopens {
            let Some(previous) = cleared.remove(r) else {
                return Err(format!("document {n} re-opens {r:?}, which was not cleared"));
            };
            if previous.1 < d.date {
                history.entry(r.clone()).or_default().push((previous, d.date));
            }
            open.insert(r.clone());
        }
        for r in &d.clears {
            if !open.remove(r) {
                return Err(format!("document {n} clears {r:?}, which was not open"));
            }
            cleared.insert(r.clone(), (d.number.clone(), d.clearing_date.unwrap_or(d.date)));
        }
    }
    if open != st.open || cleared != st.cleared || history != st.clearing_history {
        return Err("open/cleared items differ from the documents".into());
    }
    let mut open_sum: BTreeMap<String, Balance> = BTreeMap::new();
    for r in &open {
        let l =
            st.documents.get(&r.document).and_then(|d| d.lines.iter().find(|l| l.no == r.line)).ok_or_else(|| format!("open item {r:?} missing"))?;
        let b = open_sum.entry(l.account.clone()).or_default();
        b.local += l.local;
        b.group += l.group;
    }
    for acc in &item_accounts {
        let lines_all_items = st.order.iter().filter_map(|n| st.documents.get(n)).all(|d| {
            d.lines.iter().filter(|l| &l.account == acc).all(|l| l.open_item || (l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()))
        });
        if !lines_all_items {
            continue; // account managed with open items only from some point on
        }
        let got = st.balance(acc);
        let want = open_sum.get(acc).copied().unwrap_or_default();
        if got != want {
            return Err(format!("account {acc}: balance {got:?} but open items {want:?}"));
        }
    }
    let mut groups: BTreeMap<String, Decimal> = BTreeMap::new();
    // Clearing in another currency (the payables and receivables spec WP3): the group nets in company currency.
    let mut group_local: BTreeMap<String, (Decimal, BTreeSet<String>)> = BTreeMap::new();
    for (r, (by, _)) in &cleared {
        let d = st.documents.get(&r.document).ok_or_else(|| format!("{r:?} missing"))?;
        let l = d.lines.iter().find(|l| l.no == r.line).ok_or_else(|| format!("{r:?} missing"))?;
        *groups.entry(format!("{by}/{}", l.account)).or_default() += l.doc;
        let gl = group_local.entry(format!("{by}/{}", l.account)).or_default();
        gl.0 += l.local;
        gl.1.insert(d.line_currency(l).to_string());
    }
    for (g, sum) in &groups {
        let mixed = group_local.get(g).is_some_and(|x| x.1.len() > 1 && x.0.is_zero());
        if !sum.is_zero() && !mixed {
            return Err(format!("clearing {g} does not net to zero: {sum}"));
        }
    }
    // Payables/receivables records (dunning levels, interest dates, item data, bills) are
    // re-derived from the documents; noted items never carry a balance.
    if crate::items::rebuild(st) != st.apar {
        return Err("payables/receivables records differ from the documents".into());
    }
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for l in d.lines.iter().filter(|l| l.noted.is_some()) {
            if !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) || l.special.is_none() {
                return Err(format!("document {n}: noted line {} carries a balance or no indicator", l.no));
            }
        }
    }

    // 2c. General-ledger records (parked documents, templates, field changes, hash chain).
    crate::gl::audit::audit(cfg, st)?;
    crate::gl::extra_currency::audit(st)?;
    // 2d. Ledger dimensions: split parts, balance per characteristic, balance index.
    crate::dims::audit(cfg, st)?;

    // 3. Stock value per stock account equals the GL balance of that account.
    let mut stock_expected: BTreeMap<String, Balance> = BTreeMap::new();
    let mut grir_expected: BTreeMap<String, Balance> = BTreeMap::new();
    for r in &cfg.account_determination {
        match r.key {
            AutoKey::Stock => {
                stock_expected.entry(r.account.clone()).or_default();
            }
            AutoKey::GrIr => {
                grir_expected.entry(r.account.clone()).or_default();
            }
            _ => {}
        }
    }
    for ((mat, plant), s) in &st.stock {
        let negative = crate::valuation::negative_allowed(cfg, mat, plant) && s.quantity < Decimal::ZERO;
        if !negative && (s.quantity < Decimal::ZERO || s.local < Decimal::ZERO || s.group < Decimal::ZERO) {
            return Err(format!("negative stock {mat}/{plant}: {s:?}"));
        }
        if s.quantity.is_zero() && (!s.local.is_zero() || !s.group.is_zero()) {
            return Err(format!("value left with zero quantity {mat}/{plant}: {s:?}"));
        }
        // Non-valuated materials carry quantity only (MAT-008): no stock account.
        if crate::materials_nonval::is_non_valuated(cfg, mat) && s.local.is_zero() && s.group.is_zero() {
            continue;
        }
        let class = crate::valuation::class_for(cfg, mat, Some(plant)).map_err(|e| e.to_string())?;
        let acc = determine(cfg, AutoKey::Stock, Some(class.as_str())).map_err(|e| e.to_string())?;
        let b = stock_expected.entry(acc).or_default();
        b.local += s.local;
        b.group += s.group;
    }
    for (acc, e) in &stock_expected {
        let got = st.balance(acc);
        if got != *e {
            return Err(format!("stock account {acc}: ledger {got:?} but stock {e:?}"));
        }
    }

    // 4. GR/IR account equals goods received not yet invoiced.
    for (po, o) in &st.open_receipts {
        let z = Decimal::ZERO;
        let consistent = (o.quantity > z && o.doc >= z && o.local >= z && o.group >= z)
            || (o.quantity < z && o.doc <= z && o.local <= z && o.group <= z)
            || (o.quantity.is_zero() && o.doc.is_zero() && o.local.is_zero() && o.group.is_zero());
        if !consistent {
            return Err(format!("open receipt {po} quantity and value disagree: {o:?}"));
        }
        // Order lines without material (account-assigned services) have no valuation category.
        let class = if o.material.is_empty() {
            None
        } else {
            Some(crate::valuation::class_for(cfg, &o.material, Some(&o.plant)).map_err(|e| e.to_string())?)
        };
        let acc = determine(cfg, AutoKey::GrIr, class.as_deref()).map_err(|e| e.to_string())?;
        let b = grir_expected.entry(acc).or_default();
        b.local -= o.local;
        b.group -= o.group;
    }
    for (acc, e) in &grir_expected {
        let got = st.balance(acc);
        if got != *e {
            return Err(format!("GR/IR account {acc}: ledger {got:?} but open receipts {e:?}"));
        }
    }
    crate::cheques::audit(st)?;

    // 5. Tax: tax accounts agree with tax items; tax indexes re-derived from the documents.
    crate::tax::audit(cfg, st)?;

    // 5. Sales state and revenue schedules re-derived from the documents.
    crate::sales::audit(cfg, st)?;

    // 6. Revenue contracts re-derived; contract balances agree with the ledger.
    crate::revenue::audit(cfg, st)?;
    crate::service::audit(cfg, st)?;

    // 7. Logistics: orders, receipts, stock types and invoice controls re-derived.
    crate::trade::audit(cfg, st)?;
    crate::commerce::audit(cfg, st)?;
    crate::logistics::audit(cfg, st)?;
    crate::assets::audit(cfg, st)?;

    // 8. Quality: inspection lots re-derived; quality stock equals open lots.
    crate::quality::audit(cfg, st)?;

    // 9. Planning: planned orders, requisitions, requirements and production orders re-derived.
    crate::planning::audit(st)?;
    // 10. Controlling: cost-object values and records re-derived from the documents.
    crate::controlling::audit(cfg, st)?;

    // 10a. Plant maintenance: orders, installations and totals re-derived; closed orders empty.
    crate::maint::audit(cfg, st)?;
    // 10b. Materials: parallel valuation views add up to the posted stock (MAT-099).
    crate::materials_ext::audit(cfg, st)?;

    // 11. Project system: budgets, requisitions, confirmations re-derived from the documents.
    crate::projects::audit(cfg, st)?;

    // 12. Treasury instruments and leases re-derived; their ledger balances agree.
    crate::treasury::audit(cfg, st)?;
    crate::lease::audit(cfg, st)?;
    // 12b. Real estate: lettings, investment property and assets held for sale re-derived.
    crate::property::audit(cfg, st)?;
    // 12a. Payroll register and benefit grants re-derived; reserves and liabilities agree.
    crate::payroll::audit(st)?;
    crate::benefits::audit(cfg, st)?;
    // 12a. Grants: awards re-derived; unbilled income and deferred income agree.
    crate::grants::audit(cfg, st)?;
    // 12a. Employee expenses: claims and card transactions re-derived from the documents.
    crate::expenses::audit(cfg, st)?;
    // 12b. Budgets and encumbrances re-derived from the documents.
    crate::encumbrance::audit(cfg, st)?;

    // 13. Controls: approvals and confirmations re-derived; the audit trail never stops.
    crate::controls::audit(cfg, st)
}

/// Options of `audit_with`: proofs that cost more than `audit` and are switched on per run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuditOptions {
    /// Quantity-level proofs: stock value = quantity x price per valuation record, GR/IR per
    /// order line, work in process = order debits - credits (`assurance::quantity`).
    pub quantities: bool,
}

/// `audit`, plus the proofs the options switch on.
pub fn audit_with(cfg: &Config, st: &State, opts: &AuditOptions) -> Result<(), String> {
    audit(cfg, st)?;
    if opts.quantities {
        crate::assurance::quantity::prove(cfg, st)?;
    }
    Ok(())
}
