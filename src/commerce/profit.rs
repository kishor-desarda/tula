//! Periodic transfer of the variance categories of production orders to profitability
//! (account-based).
//!
//! The settlement of a production order posts its whole variance to price differences and
//! records the variance by category (`controlling::production`). The transfer takes, for the
//! settlements dated up to a key date that it has not taken yet, each category with an account
//! of its own and moves it there: Dr category account / Cr the settlement's price-difference
//! account, both with the product of the order as profitability characteristic (and, by
//! setting, the plant; the category itself on the debit). The profit and loss is unchanged;
//! profitability then shows the variance by category per product. Categories without an
//! account stay on price differences. A transferred settlement is reversed only after the
//! transfer.

use super::*;
use crate::controlling::{ControllingAssign, ControllingEvent, ControllingKind, VarianceCategory};
use crate::engine::determine;
use std::collections::{BTreeMap, BTreeSet};

/// Accounts and characteristics of the transfer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProfitConfig {
    /// Account per variance category; a category not listed is not transferred.
    pub accounts: BTreeMap<VarianceCategory, String>,
    /// Characteristic carrying the order's material; none = "product".
    pub product_characteristic: Option<String>,
    /// Characteristic carrying the order's plant; none = not carried.
    pub plant_characteristic: Option<String>,
    /// Characteristic carrying the category on the category account; none = not carried.
    pub category_characteristic: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VarianceTransfer {
    pub doc_type: String,
    pub date: Date,
    /// Settlements dated up to here are transferred (not after the posting date).
    pub through: Date,
    /// Orders to transfer; empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orders: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferItem {
    /// Settlement document the variance was recorded on.
    pub settlement: String,
    pub order: String,
    pub category: VarianceCategory,
    /// Company currency.
    pub local: Decimal,
    pub account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRecord {
    pub through: Date,
    pub items: Vec<TransferItem>,
}

/// (settlement document, order, category) already transferred by a transfer that counts.
pub fn transferred(st: &State) -> Vec<(String, String, VarianceCategory)> {
    let mut out = Vec::new();
    for d in live(st) {
        if let Some(CommerceRecord::VarianceTransfer(t)) = d.commerce.as_deref() {
            out.extend(t.items.iter().map(|i| (i.settlement.clone(), i.order.clone(), i.category)));
        }
    }
    out
}

/// Variance recorded per (settlement document, order, category) on the settlements that count.
fn recorded(st: &State, through: Date) -> BTreeMap<(String, String, VarianceCategory), Decimal> {
    let mut out: BTreeMap<(String, String, VarianceCategory), Decimal> = BTreeMap::new();
    for d in live(st).filter(|d| d.date <= through) {
        let Some(rec) = d.controlling.as_deref() else { continue };
        if rec.kind != ControllingKind::Settlement {
            continue;
        }
        for e in &rec.events {
            if let ControllingEvent::Variance { order, category, local } = e {
                let v = out.entry((d.number.clone(), order.clone(), *category)).or_default();
                *v = v.saturating_add(*local);
            }
        }
    }
    out
}

/// Variance by product and category transferred to profitability (company currency).
pub fn by_product(st: &State) -> BTreeMap<(String, VarianceCategory), Decimal> {
    let mut out: BTreeMap<(String, VarianceCategory), Decimal> = BTreeMap::new();
    for d in live(st) {
        if let Some(CommerceRecord::VarianceTransfer(t)) = d.commerce.as_deref() {
            for i in &t.items {
                let product = st.controlling.production.get(&i.order).map(|p| p.order.material.clone()).unwrap_or_default();
                let v = out.entry((product, i.category)).or_default();
                *v = v.saturating_add(i.local);
            }
        }
    }
    out
}

fn settings(c: &CommerceConfig) -> R<&ProfitConfig> {
    c.profit.as_ref().ok_or_else(|| Rejection::CommerceInvalid("variance transfer is not configured (setting commerce.profit)".into()))
}

pub(crate) fn transfer(cfg: &Config, c: &CommerceConfig, st: &State, r: &VarianceTransfer) -> R<Draft> {
    let pc = settings(c)?;
    if r.through > r.date {
        return invalid("the key date of a variance transfer is after its posting date");
    }
    for a in pc.accounts.values() {
        crate::engine::account(cfg, a)?;
    }
    let done: BTreeSet<(String, String, VarianceCategory)> = transferred(st).into_iter().collect();
    let wanted: BTreeSet<&str> = r.orders.iter().map(String::as_str).collect();
    let product_key = pc.product_characteristic.clone().unwrap_or_else(|| "product".to_string());
    let cur = cfg.local_currency.clone();
    let mut lines = Vec::new();
    let mut items = Vec::new();
    for ((doc, order, category), local) in recorded(st, r.through) {
        if local.is_zero() || (!wanted.is_empty() && !wanted.contains(order.as_str())) {
            continue;
        }
        let Some(account) = pc.accounts.get(&category) else { continue };
        if done.contains(&(doc.clone(), order.clone(), category)) {
            continue;
        }
        let p = st.controlling.production.get(&order).ok_or_else(|| Rejection::CommerceInvalid(format!("production order {order} not found")))?;
        let (material, plant) = (&p.order.material, &p.order.plant);
        // The price-difference account the settlement debited.
        let pd = match st.documents.get(&doc).and_then(|d| d.lines.iter().find(|l| l.role == LineRole::PriceDifference)) {
            Some(l) => l.account.clone(),
            None => determine(cfg, AutoKey::PriceDifference, Some(&crate::valuation::class_for(cfg, material, Some(plant))?))?,
        };
        let mut market: BTreeMap<String, String> = [(product_key.clone(), material.clone())].into_iter().collect();
        if let Some(k) = &pc.plant_characteristic {
            market.insert(k.clone(), plant.clone());
        }
        let mut credit = line(cfg, &r.doc_type, &cur, r.date, LineRole::Entered, &pd, -local)?;
        credit.controlling = Some(ControllingAssign { market: market.clone(), ..ControllingAssign::default() });
        credit.text = Some(format!("Variance {category:?} of order {order} to profitability"));
        if let Some(k) = &pc.category_characteristic {
            market.insert(k.clone(), format!("{category:?}"));
        }
        let mut debit = line(cfg, &r.doc_type, &cur, r.date, LineRole::Entered, account, local)?;
        debit.controlling = Some(ControllingAssign { market, ..ControllingAssign::default() });
        debit.text = credit.text.clone();
        lines.push(debit);
        lines.push(credit);
        items.push(TransferItem { settlement: doc, order, category, local, account: account.clone() });
    }
    if items.is_empty() {
        return invalid(format!("no variances to transfer through {}", r.through));
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cur,
        text: format!("Variance categories to profitability through {}", r.through),
        lines,
        commerce: Some(CommerceRecord::VarianceTransfer(TransferRecord { through: r.through, items })),
        ..Draft::default()
    })
}

/// Each variance is transferred at most once, from a settlement that counts, at its recorded
/// amount; the category accounts' lines equal the items.
pub(crate) fn audit(st: &State) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let all = recorded(st, Date::new(9999, 12, 31));
    for d in live(st) {
        let Some(CommerceRecord::VarianceTransfer(t)) = d.commerce.as_deref() else { continue };
        let mut on_accounts = Decimal::ZERO;
        for i in &t.items {
            let key = (i.settlement.clone(), i.order.clone(), i.category);
            if !seen.insert(key.clone()) {
                return Err(format!("{}: variance {:?} of {} on {} transferred twice", d.number, i.category, i.order, i.settlement));
            }
            if all.get(&key) != Some(&i.local) {
                return Err(format!("{}: variance {:?} of {} differs from settlement {}", d.number, i.category, i.order, i.settlement));
            }
            on_accounts = on_accounts.saturating_add(i.local);
        }
        let accounts: BTreeSet<&str> = t.items.iter().map(|i| i.account.as_str()).collect();
        let debits: Decimal = d.lines.iter().filter(|l| accounts.contains(l.account.as_str())).map(|l| l.local).sum();
        if debits != on_accounts {
            return Err(format!("{}: transfer lines do not match its items", d.number));
        }
    }
    Ok(())
}
