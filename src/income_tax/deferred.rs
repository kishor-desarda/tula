//! Deferred tax (the income-tax spec, ITX-010..ITX-016).
//!
//! A run measures, for one authority at a date, the deferred tax of every item: a temporary
//! difference between a carrying amount and a tax base (given, read from an account balance,
//! or taken per asset from the asset module's book and tax depreciation areas), or an unused
//! tax credit. Deferred tax (debit positive, an asset) = (tax base - carrying amount) x rate,
//! both signed debit positive: an asset carried above its tax base gives a liability, a
//! liability (credit carrying amount) with no tax base gives an asset, a tax loss carried
//! forward (carrying amount nil, tax base the loss) gives an asset.
//!
//! The run posts, per item, the movement from the deferred tax already posted for it
//! (assignment [`deferred_key`]) to the new amount:
//! * remeasurement of the opening amount when the rate valid at the run differs from the rate
//!   valid at the item's last posting (text [`RATE_CHANGE_TEXT`]);
//! * the rest (origination and reversal);
//!
//! both to the item's channel: profit or loss, other comprehensive income or equity (where the
//! underlying item went; the rate change follows the item, so a reserve item is remeasured in
//! that reserve). Items posted before but missing from the run are reversed through the channel
//! of their last posting.
//!
//! Deferred tax assets are recognised only to the extent of the authority's deferred tax
//! liabilities plus the probable taxable profit given on the run x rate; the part above is the
//! item [`LIMIT_ITEM`] (in profit or loss). With offset, all items of the authority sit on the
//! deferred tax asset or liability account by the sign of the net amount; without, each item
//! sits on its own side. Lines move between the two accounts when the side changes.

use super::*;
use crate::engine::{check_scale, div, fiscal, mul};

/// Reserved item of the deferred tax assets not recognised (recognition limit).
pub const LIMIT_ITEM: &str = "~limit";
/// Text of the lines that remeasure opening deferred tax at a new rate.
pub const RATE_CHANGE_TEXT: &str = "Deferred tax: change in tax rate";
const MOVE_TEXT: &str = "Deferred tax: origination and reversal";
const BALANCE_TEXT: &str = "Deferred tax";

/// Where the underlying item and therefore its deferred tax is recognised.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Channel {
    #[default]
    ProfitOrLoss,
    Oci,
    Equity,
}

/// Carrying amount of an item: given, or the balance of an account at the run date (company
/// currency, debit positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Carrying {
    Amount(Decimal),
    Account(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Basis {
    /// Temporary difference: carrying amount and tax base, both debit positive.
    Difference { carrying: Carrying, tax_base: Decimal },
    /// Unused tax credit carried forward: the deferred tax asset itself (not remeasured on a
    /// rate change).
    Credit(Decimal),
}

/// One item of a run, identified by a key unique within the authority (e.g. an account, a
/// provision, a tax loss of a year).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TempItem {
    pub key: String,
    pub basis: Basis,
    #[serde(default)]
    pub channel: Channel,
}

/// Temporary differences of all assets between a book area and a tax area of the asset
/// module (one item `asset:<id>` per asset).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetBases {
    pub book_area: String,
    pub tax_area: String,
    #[serde(default)]
    pub channel: Channel,
}

/// A deferred tax run of one authority.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredRun {
    pub authority: String,
    pub date: Date,
    #[serde(default)]
    pub items: Vec<TempItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assets: Option<AssetBases>,
    /// Probable future taxable profit against which deductible differences can be used; none
    /// = all deferred tax assets are recognised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probable_profit: Option<Decimal>,
}

/// Measurement of one item (company currency, debit positive).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemResult {
    pub key: String,
    pub carrying: Decimal,
    pub tax_base: Decimal,
    pub opening: Decimal,
    pub closing: Decimal,
    pub rate_change: Decimal,
    pub movement: Decimal,
    pub channel: Channel,
}

/// Result of a run: the measurement and the journal to post (none when nothing changes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeferredResult {
    pub rate: Decimal,
    pub items: Vec<ItemResult>,
    pub gross_asset: Decimal,
    pub gross_liability: Decimal,
    pub unrecognised: Decimal,
    /// Net deferred tax of the authority after the run (positive: asset).
    pub net: Decimal,
    pub request: Option<Request>,
}

fn put(items: &mut BTreeMap<String, ItemResult>, it: ItemResult) -> R<()> {
    if it.key.is_empty() || it.key.starts_with('~') {
        return Err(invalid(format!("item key {:?} is empty or reserved", it.key)));
    }
    if items.contains_key(&it.key) {
        return Err(invalid(format!("item {} given twice", it.key)));
    }
    items.insert(it.key.clone(), it);
    Ok(())
}

#[derive(Default)]
struct Hist {
    opening: Decimal,
    last: Option<Date>,
    channel: Option<(Date, String, Channel)>,
}

/// Measure the deferred tax of an authority at a date and plan its posting.
pub fn deferred(cfg: &Config, st: &State, r: &DeferredRun) -> R<DeferredResult> {
    check_id(&r.authority)?;
    let (it, a) = authority(cfg, &r.authority)?;
    let x = &a.accounts;
    let new_rate = rate(a, &r.authority, r.date)?;
    let dp = decimals(cfg, &cfg.local_currency)?;
    let prefix = deferred_key(&r.authority, "");
    let on_balance = |acc: &str| acc == x.deferred_asset || acc == x.deferred_liability;

    // What was posted before, per item and per (account, item).
    let mut hist: BTreeMap<String, Hist> = BTreeMap::new();
    let mut current: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for (d, l) in lines_upto(st, r.date) {
        let Some(item) = l.assignment.as_deref().and_then(|k| k.strip_prefix(prefix.as_str())) else { continue };
        let h = hist.entry(item.to_string()).or_default();
        if on_balance(&l.account) {
            h.opening = add(h.opening, l.local)?;
            h.last = h.last.max(Some(d.date));
            let c = current.entry((l.account.clone(), item.to_string())).or_default();
            *c = add(*c, l.local)?;
        } else {
            let ch = if l.account == x.deferred_oci {
                Channel::Oci
            } else if l.account == x.deferred_equity {
                Channel::Equity
            } else {
                Channel::ProfitOrLoss
            };
            let cand = (d.date, d.number.clone(), ch);
            if h.channel.as_ref().is_none_or(|c| (c.0, &c.1) <= (cand.0, &cand.1)) {
                h.channel = Some(cand);
            }
        }
    }

    // Closing amounts of this run.
    let mut items: BTreeMap<String, ItemResult> = BTreeMap::new();
    let mut credits: Vec<String> = Vec::new();
    for i in &r.items {
        let res = match &i.basis {
            Basis::Difference { carrying, tax_base } => {
                let carrying = match carrying {
                    Carrying::Amount(v) => *v,
                    Carrying::Account(acc) => balance_at(st, acc, r.date)?,
                };
                let closing = pct(cfg, sub(*tax_base, carrying)?, new_rate)?;
                ItemResult { key: i.key.clone(), carrying, tax_base: *tax_base, closing, channel: i.channel, ..ItemResult::default() }
            }
            Basis::Credit(v) => {
                check_scale(cfg, &cfg.local_currency, *v)?;
                credits.push(i.key.clone());
                ItemResult { key: i.key.clone(), closing: *v, channel: i.channel, ..ItemResult::default() }
            }
        };
        put(&mut items, res)?;
    }
    if let Some(ab) = &r.assets {
        let (fy, p) = fiscal(cfg, r.date)?;
        let diffs = crate::assets::report::temporary_differences(cfg, st, &ab.book_area, &ab.tax_area, fy, p)?;
        for asset in diffs.keys() {
            let book = crate::assets::report::values(cfg, st, asset, &ab.book_area, fy, p)?.nbv;
            let tax = crate::assets::report::values(cfg, st, asset, &ab.tax_area, fy, p)?.nbv;
            let closing = pct(cfg, sub(tax, book)?, new_rate)?;
            put(
                &mut items,
                ItemResult { key: format!("asset:{asset}"), carrying: book, tax_base: tax, closing, channel: ab.channel, ..ItemResult::default() },
            )?;
        }
    }
    // Items posted before and not in this run are reversed.
    for (k, h) in &hist {
        if k != LIMIT_ITEM && !items.contains_key(k) {
            let channel = h.channel.as_ref().map_or(Channel::ProfitOrLoss, |c| c.2);
            items.insert(k.clone(), ItemResult { key: k.clone(), channel, ..ItemResult::default() });
        }
    }

    // Recognition limit on deferred tax assets.
    let (mut gross_asset, mut gross_liability) = (Decimal::ZERO, Decimal::ZERO);
    for i in items.values() {
        if i.closing > Decimal::ZERO {
            gross_asset = add(gross_asset, i.closing)?;
        } else {
            gross_liability = sub(gross_liability, i.closing)?;
        }
    }
    let unrecognised = match r.probable_profit {
        Some(p) if p < Decimal::ZERO => return Err(Rejection::NotPositive("probable taxable profit")),
        Some(p) => sub(gross_asset, add(gross_liability, pct(cfg, p, new_rate)?)?)?.max(Decimal::ZERO),
        None => Decimal::ZERO,
    };
    if !unrecognised.is_zero() || hist.contains_key(LIMIT_ITEM) {
        items.insert(LIMIT_ITEM.to_string(), ItemResult { key: LIMIT_ITEM.to_string(), closing: -unrecognised, ..ItemResult::default() });
    }

    // Opening, remeasurement and movement.
    let mut net = Decimal::ZERO;
    for i in items.values_mut() {
        let h = hist.get(&i.key);
        i.opening = h.map_or(Decimal::ZERO, |h| h.opening);
        let old = h.and_then(|h| h.last).and_then(|d| rate_at(a, d));
        if let Some(old) = old {
            if !i.opening.is_zero() && !old.is_zero() && old != new_rate && !credits.contains(&i.key) {
                i.rate_change = sub(round_to(div(mul(i.opening, new_rate)?, old)?, dp), i.opening)?;
            }
        }
        i.movement = sub(sub(i.closing, i.opening)?, i.rate_change)?;
        net = add(net, i.closing)?;
    }

    // Lines: balance-sheet side per (account, item), counter lines per channel.
    let side = |closing: Decimal, key: &str| -> String {
        let asset = if a.offset { net >= Decimal::ZERO } else { closing > Decimal::ZERO || key == LIMIT_ITEM };
        if asset {
            x.deferred_asset.clone()
        } else {
            x.deferred_liability.clone()
        }
    };
    let mut target: BTreeMap<(String, String), Decimal> = current.keys().map(|k| (k.clone(), Decimal::ZERO)).collect();
    for i in items.values() {
        let t = target.entry((side(i.closing, &i.key), i.key.clone())).or_default();
        *t = add(*t, i.closing)?;
    }
    let mut lines = Vec::new();
    for ((acc, item), t) in &target {
        let diff = sub(*t, current.get(&(acc.clone(), item.clone())).copied().unwrap_or_default())?;
        lines.push(line(acc, diff, &deferred_key(&r.authority, item), BALANCE_TEXT));
    }
    for i in items.values() {
        let key = deferred_key(&r.authority, &i.key);
        let (acc, rc_acc) = match i.channel {
            Channel::ProfitOrLoss => (x.deferred_expense.as_str(), x.rate_change.as_deref().unwrap_or(&x.deferred_expense)),
            Channel::Oci => (x.deferred_oci.as_str(), x.deferred_oci.as_str()),
            Channel::Equity => (x.deferred_equity.as_str(), x.deferred_equity.as_str()),
        };
        lines.push(line(acc, -i.movement, &key, MOVE_TEXT));
        lines.push(line(rc_acc, -i.rate_change, &key, RATE_CHANGE_TEXT));
    }
    let request = match journal(cfg, it, r.date, BALANCE_TEXT, lines) {
        Ok(q) => Some(q),
        Err(Rejection::NothingToPost) => None,
        Err(e) => return Err(e),
    };
    Ok(DeferredResult { rate: new_rate, items: items.into_values().collect(), gross_asset, gross_liability, unrecognised, net, request })
}
