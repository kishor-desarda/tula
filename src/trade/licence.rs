//! Licence status, import validity and item balances (TRD-030, TRD-032).
//!
//! An import under a licence is refused when the licence is suspended, cancelled or closed,
//! when the bill-of-entry date is after the import validity (issue date + 12 months for an
//! advance authorisation, Handbook of Procedures 2023 para 4.41; + 24 months for capital goods,
//! para 5.17; both settings; or the validity stated on the licence, or its extension), and
//! when the licence's value entitlement or an item's quantity or value entitlement would be
//! exceeded.

use super::report::TradeRegister;
use super::*;

/// Last day imports may be made under a licence.
pub fn import_valid_until(cfg: &Config, lic: &Licence) -> Date {
    let base = lic.valid_until.unwrap_or_else(|| {
        let months = match lic.scheme {
            Scheme::AdvanceAuthorisation => cfg.trade.aa_validity_months.unwrap_or(12),
            Scheme::CapitalGoods => cfg.trade.epcg_validity_months.unwrap_or(24),
        };
        lic.issued.add_months(months, None)
    });
    match lic.extended_until {
        Some(e) if e > base => e,
        _ => base,
    }
}

/// Use of a licence item by the live bills of entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemUse {
    pub quantity: Decimal,
    pub value: Decimal,
    /// Duties foregone (cost duties, IGST, cess).
    pub duty: Decimal,
}

fn add(a: Decimal, b: Decimal) -> R<Decimal> {
    a.checked_add(b).ok_or(Rejection::Overflow)
}

/// Use per item of a licence (item number -> use); the goods of a warehousing bill count once,
/// by their ex-bond bill once it is posted.
pub fn item_use(reg: &TradeRegister, licence: &str) -> R<BTreeMap<u32, ItemUse>> {
    item_use_clearing(reg, licence, None)
}

/// Use per item of a licence, leaving out the warehousing bill `clearing` names (the bill
/// being cleared ex-bond counts instead).
fn item_use_clearing(reg: &TradeRegister, licence: &str, clearing: Option<&str>) -> R<BTreeMap<u32, ItemUse>> {
    let mut m: BTreeMap<u32, ItemUse> = BTreeMap::new();
    for b in super::report::licence_bills(reg, clearing) {
        for i in b.items.iter().filter(|i| i.licence.as_deref() == Some(licence)) {
            let Some(no) = i.licence_item else { continue };
            let e = m.entry(no).or_default();
            e.quantity = add(e.quantity, i.quantity.unwrap_or_default())?;
            e.value = add(e.value, i.value)?;
            e.duty = add(e.duty, i.total())?;
        }
    }
    Ok(m)
}

/// Quantity an import item counts against its licence item: the typed quantity, else the
/// quantity of a material target.
pub(crate) fn import_quantity(it: &BoeItem) -> Option<Decimal> {
    it.quantity.or(match &it.target {
        DutyTarget::Material { quantity, .. } => Some(*quantity),
        DutyTarget::Account { .. } => None,
    })
}

/// Check the items of a bill of entry dated `be_date` against their licences; `clearing` names
/// the warehousing bill an ex-bond bill clears (its goods are counted once, by the ex-bond bill).
pub(crate) fn check_imports(
    cfg: &Config,
    reg: &TradeRegister,
    be_date: Date,
    clearing: Option<&str>,
    req: &[BoeItem],
    recs: &[BoeItemRecord],
) -> R<()> {
    let mut value_used: BTreeMap<String, Decimal> = BTreeMap::new();
    let mut item_used: BTreeMap<(String, u32), ItemUse> = BTreeMap::new();
    for (it, rec) in req.iter().zip(recs) {
        let Some(l) = &it.licence else {
            if it.licence_item.is_some() {
                return invalid(format!("{}: a licence item needs a licence", it.description));
            }
            continue;
        };
        let lic = cfg.trade.licences.get(l).ok_or_else(|| Rejection::TradeInvalid(format!("licence {l} not found")))?;
        if reg.licence_events.contains_key(l) {
            return invalid(format!("licence {l} is closed"));
        }
        match lic.status {
            LicenceState::Active => {}
            LicenceState::Suspended => return invalid(format!("licence {l} is suspended")),
            LicenceState::Cancelled => return invalid(format!("licence {l} is cancelled")),
        }
        let valid = import_valid_until(cfg, lic);
        if be_date > valid {
            return invalid(format!("licence {l} expired: imports allowed until {valid}"));
        }
        if be_date < lic.issued {
            return invalid(format!("licence {l} is not issued yet"));
        }
        let used = match value_used.get(l) {
            Some(v) => *v,
            None => licence_value(reg, l, clearing)?,
        };
        let used = add(used, rec.value)?;
        value_used.insert(l.clone(), used);
        if lic.import_limit.is_some_and(|lim| used > lim) {
            return invalid(format!("import entitlement of licence {l} exceeded"));
        }
        if lic.items.is_empty() {
            if it.licence_item.is_some() {
                return invalid(format!("licence {l} has no items"));
            }
            continue;
        }
        let no = it.licence_item.ok_or_else(|| Rejection::TradeInvalid(format!("{}: name the item of licence {l}", it.description)))?;
        let li = lic.items.iter().find(|x| x.no == no).ok_or_else(|| Rejection::TradeInvalid(format!("licence {l} has no item {no}")))?;
        if let (Some(m), DutyTarget::Material { material, .. }) = (&li.material, &it.target) {
            if m != material {
                return invalid(format!("item {no} of licence {l} is for material {m}, not {material}"));
            }
        }
        if let (Some(a), Some(b)) = (&li.unit, &it.unit) {
            if a != b {
                return invalid(format!("item {no} of licence {l} is in {a}, not {b}"));
            }
        }
        let key = (l.clone(), no);
        let mut u = match item_used.get(&key) {
            Some(u) => *u,
            None => item_use_clearing(reg, l, clearing)?.get(&no).copied().unwrap_or_default(),
        };
        let q = import_quantity(it);
        if let Some(limit) = li.quantity {
            let q = q.ok_or_else(|| Rejection::TradeInvalid(format!("item {no} of licence {l} is quantity based: state the quantity")))?;
            if q <= Decimal::ZERO {
                return Err(Rejection::NotPositive("quantity"));
            }
            u.quantity = add(u.quantity, q)?;
            if u.quantity > limit {
                return invalid(format!("quantity entitlement of item {no} of licence {l} exceeded"));
            }
        }
        u.value = add(u.value, rec.value)?;
        if li.value.is_some_and(|lim| u.value > lim) {
            return invalid(format!("value entitlement of item {no} of licence {l} exceeded"));
        }
        item_used.insert(key, u);
    }
    Ok(())
}

/// Assessable value imported so far under a licence (live bills of entry, the goods of a
/// warehousing bill counted once: by the bill being cleared ex-bond when `clearing` names it).
fn licence_value(reg: &TradeRegister, licence: &str, clearing: Option<&str>) -> R<Decimal> {
    let mut v = Decimal::ZERO;
    for b in super::report::licence_bills(reg, clearing) {
        for i in b.items.iter().filter(|i| i.licence.as_deref() == Some(licence)) {
            v = add(v, i.value)?;
        }
    }
    Ok(v)
}

/// Balance of one licence item at a key date (report).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemBalance {
    pub no: u32,
    pub description: String,
    pub material: Option<String>,
    pub unit: Option<String>,
    /// Quantity entitlement, used and remaining (quantity-based items).
    pub quantity: Option<Decimal>,
    pub quantity_used: Decimal,
    pub quantity_remaining: Option<Decimal>,
    /// Value entitlement, used and remaining (value-based items).
    pub value: Option<Decimal>,
    pub value_used: Decimal,
    pub value_remaining: Option<Decimal>,
    /// Duty foregone on the imports against the item.
    pub duty_saved: Decimal,
}

/// Balances of the items of a licence.
pub fn item_balances(reg: &TradeRegister, licence: &str, lic: &Licence) -> R<Vec<ItemBalance>> {
    let used = item_use(reg, licence)?;
    Ok(lic
        .items
        .iter()
        .map(|li| {
            let u = used.get(&li.no).copied().unwrap_or_default();
            ItemBalance {
                no: li.no,
                description: li.description.clone(),
                material: li.material.clone(),
                unit: li.unit.clone(),
                quantity: li.quantity,
                quantity_used: u.quantity,
                quantity_remaining: li.quantity.and_then(|q| q.checked_sub(u.quantity)),
                value: li.value,
                value_used: u.value,
                value_remaining: li.value.and_then(|v| v.checked_sub(u.value)),
                duty_saved: u.duty,
            }
        })
        .collect())
}
