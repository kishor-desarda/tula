//! Quantity-level proofs (docs/assurance.md), run by `check::audit_with` when
//! `AuditOptions::quantities` is set. Each proof holds wherever the documents carry the data
//! it needs; a mismatch is an audit error.
//!
//! * Stock, per valuation record: the record re-derived from the documents' stock movements
//!   equals the state; a standard-price record is worth quantity x standard price (within one
//!   smallest currency unit per movement since the last price change, the rounding of
//!   proportional issues; not while actual costing holds revalued closing stock or a
//!   previous-period price change waits for its carry-forward); and per stock account,
//!   material and plant the ledger's stock lines add up to the records' values (accounts
//!   whose every line names material and plant).
//! * GR/IR, per order line: open quantity = received - invoiced and open value = received
//!   value - invoiced value, re-derived from the documents and equal to the state; and the
//!   ledger's GR/IR lines of the order line add up to the open value (when every GR/IR line
//!   names its order line).
//! * Work in process, per object: after every run the work in process equals the object's
//!   debits - credits up to the run's period (or nothing, once delivered or without a debit
//!   balance); the state's work in process is what the runs posted.

use crate::controlling::{ControllingEvent, Obj};
use crate::engine::{decimals, determine, round_to};
use crate::model::*;
use crate::state::{State, StockBalance};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockProof {
    pub material: String,
    /// Valuation record key (plant, or plant with valuation type / special stock).
    pub key: String,
    pub quantity: Decimal,
    pub value: Decimal,
    /// Standard price of the record (none: moving price).
    pub price: Option<Decimal>,
    /// Quantity x standard price, rounded to the company currency.
    pub expected: Option<Decimal>,
    pub tolerance: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLedgerProof {
    pub account: String,
    pub material: String,
    pub plant: String,
    pub ledger: Decimal,
    pub records: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrirProof {
    pub key: String,
    pub received_quantity: Decimal,
    pub invoiced_quantity: Decimal,
    pub open_quantity: Decimal,
    pub received_value: Decimal,
    pub invoiced_value: Decimal,
    pub open_value: Decimal,
    /// The ledger's GR/IR lines of the order line (credit negative); none when not every
    /// GR/IR line names its order line.
    pub ledger: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WipProof {
    pub object: Obj,
    /// The run document.
    pub document: String,
    pub debits: Decimal,
    pub credits: Decimal,
    /// Work in process after the run.
    pub wip: Decimal,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuantityReport {
    pub stock: Vec<StockProof>,
    pub stock_ledger: Vec<StockLedgerProof>,
    pub orders: Vec<GrirProof>,
    pub wip: Vec<WipProof>,
}

/// Run every quantity-level proof; the first mismatch is the error.
pub fn prove(cfg: &Config, st: &State) -> Result<QuantityReport, String> {
    let docs: Vec<&Document> = st.order.iter().filter_map(|n| st.documents.get(n)).collect();
    let (stock, stock_ledger) = stock(cfg, st, &docs)?;
    Ok(QuantityReport { stock, stock_ledger, orders: grir(cfg, st, &docs)?, wip: wip(st, &docs)? })
}

fn accounts_of(cfg: &Config, key: AutoKey) -> BTreeSet<String> {
    cfg.account_determination.iter().filter(|r| r.key == key).map(|r| r.account.clone()).collect()
}

fn stock(cfg: &Config, st: &State, docs: &[&Document]) -> Result<(Vec<StockProof>, Vec<StockLedgerProof>), String> {
    let mut derived: BTreeMap<(String, String), StockBalance> = BTreeMap::new();
    let mut since_price: BTreeMap<(String, String), u64> = BTreeMap::new();
    for d in docs {
        for s in &d.stock {
            let k = (s.material.clone(), s.plant.clone());
            let e = derived.entry(k.clone()).or_default();
            e.quantity += s.quantity;
            e.local += s.local;
            e.group += s.group;
            let c = since_price.entry(k).or_default();
            *c = c.saturating_add(1);
        }
        for p in &d.price_changes {
            since_price.insert((p.material.clone(), p.plant.clone()), 0);
        }
    }
    if derived != st.stock {
        return Err("stock valuation records differ from the documents' movements".into());
    }
    let dl = decimals(cfg, &cfg.local_currency).map_err(|e| format!("{e:?}"))?;
    let minor = Decimal::new(1, dl);
    let mut proofs = Vec::new();
    // Records whose value is off quantity x standard by design (revalued closing stock of
    // actual costing, a previous-period price change not carried forward yet).
    let off_standard = crate::materials_ext::off_standard(st);
    for ((mat, key), s) in &st.stock {
        let price = crate::engine::standard_price(cfg, st, mat, key).map_err(|e| format!("stock {mat}/{key}: {e:?}"))?;
        let moves = since_price.get(&(mat.clone(), key.clone())).copied().unwrap_or(0);
        let tolerance = minor.checked_mul(Decimal::from(moves)).ok_or("stock tolerance overflows")?;
        let expected = match price {
            Some(p) => Some(round_to(s.quantity.checked_mul(p).ok_or_else(|| format!("stock {mat}/{key}: quantity x price overflows"))?, dl)),
            None => None,
        };
        if let Some(x) = expected.filter(|_| !off_standard.contains(&(mat.clone(), key.clone()))) {
            if (s.local - x).abs() > tolerance {
                return Err(format!(
                    "stock {mat}/{key}: value {} but quantity {} x standard price {} = {x}",
                    s.local,
                    s.quantity,
                    price.unwrap_or_default()
                ));
            }
        }
        proofs.push(StockProof { material: mat.clone(), key: key.clone(), quantity: s.quantity, value: s.local, price, expected, tolerance });
    }

    // Ledger lines per stock account, material and plant against the records.
    let stock_accounts = accounts_of(cfg, AutoKey::Stock);
    let mut ledger: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    let mut unattributed: BTreeSet<String> = BTreeSet::new();
    for d in docs {
        for l in d.lines.iter().filter(|l| stock_accounts.contains(&l.account)) {
            match (&l.material, &l.plant) {
                (Some(m), Some(p)) => {
                    *ledger.entry((l.account.clone(), m.clone(), crate::valuation::real_plant(p).to_string())).or_default() += l.local;
                }
                _ if !l.local.is_zero() => {
                    unattributed.insert(l.account.clone());
                }
                _ => {}
            }
        }
    }
    let mut records: BTreeMap<(String, String, String), Decimal> = BTreeMap::new();
    for ((mat, key), s) in &st.stock {
        let class = crate::valuation::class_for(cfg, mat, Some(key)).map_err(|e| format!("{e:?}"))?;
        let acc = determine(cfg, AutoKey::Stock, Some(&class)).map_err(|e| format!("{e:?}"))?;
        *records.entry((acc, mat.clone(), crate::valuation::real_plant(key).to_string())).or_default() += s.local;
    }
    let keys: BTreeSet<&(String, String, String)> = ledger.keys().chain(records.keys()).collect();
    let mut ledger_proofs = Vec::new();
    for k in keys.into_iter().filter(|k| !unattributed.contains(&k.0)) {
        let (l, r) = (ledger.get(k).copied().unwrap_or_default(), records.get(k).copied().unwrap_or_default());
        if l != r {
            return Err(format!("stock account {} material {} plant {}: ledger {l} but valuation records {r}", k.0, k.1, k.2));
        }
        ledger_proofs.push(StockLedgerProof { account: k.0.clone(), material: k.1.clone(), plant: k.2.clone(), ledger: l, records: r });
    }
    Ok((proofs, ledger_proofs))
}

fn grir(cfg: &Config, st: &State, docs: &[&Document]) -> Result<Vec<GrirProof>, String> {
    let mut derived: BTreeMap<String, (GrirProof, Decimal, Decimal)> = BTreeMap::new();
    for d in docs {
        for g in &d.grir {
            let (p, open_group, received_group) = derived
                .entry(g.po.clone())
                .or_insert_with(|| (GrirProof { key: g.po.clone(), ..GrirProof::default() }, Decimal::ZERO, Decimal::ZERO));
            if g.receipt {
                p.received_quantity += g.quantity;
                p.received_value += g.local;
                *received_group += g.group;
            } else {
                p.invoiced_quantity -= g.quantity;
                p.invoiced_value -= g.local;
            }
            *open_group += g.group;
        }
    }
    for (p, _, _) in derived.values_mut() {
        p.open_quantity = p.received_quantity - p.invoiced_quantity;
        p.open_value = p.received_value - p.invoiced_value;
    }
    let keys: BTreeSet<&String> = derived.keys().chain(st.open_receipts.keys()).collect();
    for k in keys {
        let (Some((p, og, rg)), Some(o)) = (derived.get(k), st.open_receipts.get(k)) else {
            return Err(format!("order line {k}: GR/IR in the state but not in the documents, or the other way round"));
        };
        if o.quantity != p.open_quantity
            || o.local != p.open_value
            || o.group != *og
            || o.received_quantity != p.received_quantity
            || o.received_local != p.received_value
            || o.received_group != *rg
        {
            return Err(format!(
                "order line {k}: open GR/IR {} / {} but received {} - invoiced {} = {} / {}",
                o.quantity, o.local, p.received_quantity, p.invoiced_quantity, p.open_quantity, p.open_value
            ));
        }
    }

    // The ledger's GR/IR lines per order line.
    let grir_accounts = accounts_of(cfg, AutoKey::GrIr);
    let mut ledger: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut complete = true;
    for d in docs {
        for l in d.lines.iter().filter(|l| grir_accounts.contains(&l.account)) {
            match &l.po {
                Some(po) => *ledger.entry(po.clone()).or_default() += l.local,
                None if !l.local.is_zero() => complete = false,
                None => {}
            }
        }
    }
    let mut out: Vec<GrirProof> = derived.into_values().map(|(p, _, _)| p).collect();
    if complete {
        if let Some(k) = ledger.iter().find(|(k, v)| !v.is_zero() && !out.iter().any(|p| &p.key == *k)).map(|(k, _)| k) {
            return Err(format!("order line {k}: GR/IR lines in the ledger but no goods received or invoiced"));
        }
        for p in &mut out {
            let l = ledger.get(&p.key).copied().unwrap_or_default();
            if -l != p.open_value {
                return Err(format!("order line {}: GR/IR ledger lines {} but received - invoiced value {}", p.key, -l, p.open_value));
            }
            p.ledger = Some(l);
        }
    }
    Ok(out)
}

/// Signed (debit, credit) entries of objects by fiscal year and period.
type Values = BTreeMap<Obj, Vec<(i32, u32, Decimal, Decimal)>>;

fn wip(st: &State, docs: &[&Document]) -> Result<Vec<WipProof>, String> {
    let mut values: Values = BTreeMap::new();
    let mut wip: BTreeMap<Obj, (Decimal, Decimal)> = BTreeMap::new();
    let mut proofs = Vec::new();
    let add_entries = |values: &mut Values, rec: &crate::controlling::ControllingRecord, fy: i32, p: u32, s: Decimal| {
        for e in rec.entries.iter().filter(|e| !e.statistical) {
            values.entry(e.object.clone()).or_default().push((fy, p, e.local * s, e.group * s));
        }
    };
    let add_wip = |wip: &mut BTreeMap<Obj, (Decimal, Decimal)>, rec: &crate::controlling::ControllingRecord, s: Decimal| {
        for ev in &rec.events {
            if let ControllingEvent::Wip { object, local, group, .. } = ev {
                let w = wip.entry(object.clone()).or_default();
                w.0 += *local * s;
                w.1 += *group * s;
            }
        }
    };
    for d in docs {
        if let Some(rec) = d.controlling.as_deref().filter(|_| d.reverses.is_none()) {
            for ev in &rec.events {
                let ControllingEvent::Wip { object, local, group, .. } = ev else { continue };
                let (debits, credits, bal_group) = values.get(object).map_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |v| {
                    v.iter().filter(|(fy, p, _, _)| (*fy, *p) <= (d.fiscal_year, d.period)).fold(
                        (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO),
                        |a, (_, _, l, g)| {
                            if *l > Decimal::ZERO {
                                (a.0 + *l, a.1, a.2 + *g)
                            } else {
                                (a.0, a.1 - *l, a.2 + *g)
                            }
                        },
                    )
                });
                let before = wip.get(object).copied().unwrap_or_default();
                let after = (before.0 + *local, before.1 + *group);
                let balance = debits - credits;
                let cancelled = after.0.is_zero() && after.1.is_zero();
                let at_balance = balance > Decimal::ZERO && after == (balance, bal_group);
                if !cancelled && !at_balance {
                    return Err(format!(
                        "document {}: work in process of {object:?} is {} but its debits {debits} - credits {credits} = {balance}",
                        d.number, after.0
                    ));
                }
                proofs.push(WipProof { object: object.clone(), document: d.number.clone(), debits, credits, wip: after.0 });
            }
        }
        if let Some(rec) = d.reverses.as_ref().and_then(|o| st.documents.get(o)).and_then(|x| x.controlling.as_deref()) {
            add_entries(&mut values, rec, d.fiscal_year, d.period, Decimal::NEGATIVE_ONE);
            add_wip(&mut wip, rec, Decimal::NEGATIVE_ONE);
        }
        if let Some(rec) = d.controlling.as_deref() {
            add_entries(&mut values, rec, d.fiscal_year, d.period, Decimal::ONE);
            add_wip(&mut wip, rec, Decimal::ONE);
        }
    }
    let objects: BTreeSet<&Obj> = wip.keys().chain(st.controlling.wip.keys()).collect();
    for o in objects {
        let mine = wip.get(o).copied().unwrap_or_default();
        let theirs = st.controlling.wip.get(o).map(|v| (v.local, v.group)).unwrap_or_default();
        if mine != theirs {
            return Err(format!("work in process of {o:?}: state {} but the runs posted {}", theirs.0, mine.0));
        }
    }
    Ok(proofs)
}
