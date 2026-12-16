//! Investment property (the property spec part C). Cost model: the property is an asset of the asset
//! register (its class carries the investment-property accounts; the depreciation run
//! depreciates it); transfers to and from owner-occupied property and inventory are at carrying
//! amount and fair values are recorded for the disclosure. Fair value model (company option):
//! the property is carried here on one account, remeasured through profit or loss and not
//! depreciated; transfers in from owner-occupied property are revaluations (increase to the
//! revaluation surplus, decrease to profit or loss), from inventory the difference goes to
//! profit or loss, and transfers out are at fair value (deemed cost).

use super::*;
use crate::assets::{Acquisition, AssetKey, Offset, Proceeds, RetireItem, Retirement, RevenueSplit, Share};

fn investment<'a>(cfg: &'a Config, id: &str) -> R<&'a Property> {
    let p = pcfg(cfg)?.properties.get(id).ok_or_else(|| invalid(format!("unknown property {id}")))?;
    if !p.investment {
        return Err(invalid(format!("property {id} is not an investment property")));
    }
    Ok(p)
}

fn cost_asset<'a>(p: &'a Property, id: &str) -> R<&'a str> {
    p.asset.as_deref().ok_or_else(|| invalid(format!("property {id}: the cost model needs the property's asset of the asset register")))
}

fn amount_ok(x: Decimal, what: &str) -> R<()> {
    if x < Decimal::ZERO || big(x) {
        return Err(invalid(format!("{what} must not be negative")));
    }
    Ok(())
}

/// Fair value model: lines remeasuring the carrying amount to `fv` (difference to profit or
/// loss).
fn remeasure_lines(cfg: &Config, st: &State, d: &mut Draft, id: &str, fv: Decimal, date: Date) -> R<()> {
    let ip = acct(cfg, PRole::InvestmentProperty)?;
    let carrying = balance3(st, &d.lines, &ip, id).0;
    let delta = fv - carrying;
    if !delta.is_zero() {
        let cur = cfg.local_currency.clone();
        d.lines.push(line(cfg, &ip, &cur, delta, date, id, "Fair value change of investment property")?);
        d.lines.push(line(cfg, &acct(cfg, PRole::FairValueResult)?, &cur, -delta, date, id, "Fair value change of investment property")?);
    }
    Ok(())
}

fn record(d: &mut Draft, id: &str, event: PropertyEvent) {
    d.property.push(PropertyRecord { id: id.to_string(), event });
}

pub(super) fn fair_value(cfg: &Config, st: &State, x: &FairValue) -> R<Draft> {
    let p = investment(cfg, &x.property)?;
    amount_ok(x.fair_value, "fair value")?;
    if x.level.is_some_and(|l| !(1..=3).contains(&l)) {
        return Err(invalid("fair value level is 1, 2 or 3".to_string()));
    }
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Fair value of {}", x.property))?;
    if p.model == Model::FairValue {
        if !property_item(st, &x.property).carried() {
            return Err(invalid(format!("investment property {} is not recognised", x.property)));
        }
        remeasure_lines(cfg, st, &mut d, &x.property, x.fair_value, x.date)?;
    }
    record(&mut d, &x.property, PropertyEvent::FairValue { date: x.date, value: x.fair_value, level: x.level });
    d.event = d.lines.is_empty();
    Ok(d)
}

pub(super) fn acquire(cfg: &Config, st: &State, x: &Acquire) -> R<Draft> {
    let p = investment(cfg, &x.property)?;
    if p.model != Model::FairValue {
        return Err(invalid(format!("property {}: under the cost model acquire its asset in the asset register", x.property)));
    }
    if property_item(st, &x.property).carried() {
        return Err(invalid(format!("investment property {} is recognised already", x.property)));
    }
    if x.amount <= Decimal::ZERO || big(x.amount) {
        return Err(invalid("cost must be positive".to_string()));
    }
    let cur = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Investment property {} acquired", x.property))?;
    let text = "Investment property acquired";
    d.lines.push(line(cfg, &acct(cfg, PRole::InvestmentProperty)?, &cur, x.amount, x.date, &x.property, text)?);
    d.lines.push(partner_line(cfg, &x.offset.account, x.offset.partner.as_deref(), &cur, -x.amount, x.date, &x.property, text)?);
    record(&mut d, &x.property, PropertyEvent::Recognised { date: x.date, amount: x.amount });
    Ok(d)
}

pub(super) fn dispose(cfg: &Config, st: &State, x: &Dispose) -> R<Draft> {
    let p = investment(cfg, &x.property)?;
    if p.model != Model::FairValue {
        return Err(invalid(format!("property {}: under the cost model sell its asset by the asset register", x.property)));
    }
    if !property_item(st, &x.property).carried() {
        return Err(invalid(format!("investment property {} is not recognised", x.property)));
    }
    amount_ok(x.proceeds, "proceeds")?;
    let cur = cfg.local_currency.clone();
    let mut d = base(cfg, x.date, &cur, format!("Investment property {} sold", x.property))?;
    let ip = acct(cfg, PRole::InvestmentProperty)?;
    let carrying = balance3(st, &d.lines, &ip, &x.property).0;
    let text = "Investment property sold";
    if !x.proceeds.is_zero() {
        d.lines.push(partner_line(cfg, &x.offset.account, x.offset.partner.as_deref(), &cur, x.proceeds, x.date, &x.property, text)?);
    }
    d.lines.push(line(cfg, &ip, &cur, -carrying, x.date, &x.property, text)?);
    let result = x.proceeds - carrying;
    if !result.is_zero() {
        d.lines.push(line(cfg, &acct(cfg, PRole::DisposalResult)?, &cur, -result, x.date, &x.property, "Gain or loss on disposal")?);
    }
    record(&mut d, &x.property, PropertyEvent::Derecognised { date: x.date });
    Ok(d)
}

/// Retirement of a whole asset of the register without proceeds; the lines the register posts
/// to profit or loss (loss, gain, net book value retired) are taken out and their total (the
/// carrying amount retired, a debit) returned, for the caller to post elsewhere.
fn retire_out(cfg: &Config, st: &State, asset: &str, date: Date, text: String) -> R<(Draft, Decimal)> {
    let r = Retirement {
        items: vec![RetireItem { asset: asset.to_string(), share: Share::Full }],
        date,
        value_date: None,
        ttype: None,
        proceeds: Proceeds::Scrap,
        split: RevenueSplit::ByCost,
        reason: None,
        text,
        used_goods_gst: None,
        output_tax: None,
    };
    let mut d = crate::assets::post::retirement(cfg, st, &r)?;
    let m = crate::assets::master(cfg, asset)?;
    let lead = &cfg.assets.leading_area;
    let pl: BTreeSet<String> = [AssetKey::Gain, AssetKey::Loss, AssetKey::SaleRevenue, AssetKey::NbvRetired]
        .into_iter()
        .filter_map(|k| crate::assets::account(cfg, m, lead, k).ok())
        .collect();
    let mut nbv = Decimal::ZERO;
    d.lines.retain(|l| {
        if pl.contains(&l.account) {
            nbv += l.local;
            false
        } else {
            true
        }
    });
    Ok((d, nbv))
}

fn acquisition(asset: &str, date: Date, cur: &str, amount: Decimal, account: &str, text: String) -> Acquisition {
    Acquisition {
        asset: asset.to_string(),
        date,
        value_date: None,
        ttype: None,
        currency: cur.to_string(),
        amount,
        offset: Offset::Account(account.to_string()),
        quantity: None,
        area_amounts: BTreeMap::new(),
        accumulated: None,
        orig_date: None,
        tax: Vec::new(),
        reason: None,
        reference: None,
        text,
    }
}

fn asset_transfer(cfg: &Config, st: &State, from: &str, to: &str, date: Date, text: String) -> R<Draft> {
    let t = crate::assets::Transfer {
        from: from.to_string(),
        to: to.to_string(),
        share: Share::Full,
        date,
        value_date: None,
        ttype: None,
        area: None,
        reason: None,
        text,
    };
    crate::assets::post::transfer(cfg, st, &t)
}

pub(super) fn transfer(cfg: &Config, st: &State, x: &Transfer) -> R<Draft> {
    let p = investment(cfg, &x.property)?;
    let id = x.property.as_str();
    let cur = cfg.local_currency.clone();
    let date = x.date;
    let item = property_item(st, id);
    match p.model {
        Model::Cost => {
            let a = cost_asset(p, id)?;
            let (mut d, kind) = match &x.kind {
                TransferKind::FromOwnerOccupied { asset, fair_value: None } => {
                    (asset_transfer(cfg, st, asset, a, date, format!("{asset} to investment property {id}"))?, "from owner-occupied")
                }
                TransferKind::ToOwnerOccupied { asset, fair_value: None } => {
                    (asset_transfer(cfg, st, a, asset, date, format!("Investment property {id} to owner-occupied {asset}"))?, "to owner-occupied")
                }
                TransferKind::FromInventory { account: inv, carrying, fair_value: None } => {
                    if *carrying <= Decimal::ZERO || big(*carrying) {
                        return Err(invalid("carrying amount must be positive".to_string()));
                    }
                    let acq = acquisition(a, date, &cur, *carrying, inv, format!("Inventory to investment property {id}"));
                    (crate::assets::post::acquisition(cfg, st, &acq)?, "from inventory")
                }
                TransferKind::ToInventory { account: inv, fair_value: None } => {
                    crate::engine::account(cfg, inv)?;
                    let (mut d, nbv) = retire_out(cfg, st, a, date, format!("Investment property {id} to inventory"))?;
                    if !nbv.is_zero() {
                        d.lines.push(line(cfg, inv, &cur, nbv, date, id, "Investment property transferred to inventory")?);
                    }
                    (d, "to inventory")
                }
                _ => return Err(invalid(format!("property {id}: under the cost model transfers are at carrying amount (no fair value)"))),
            };
            record(&mut d, id, PropertyEvent::Transferred { date, kind: kind.to_string() });
            Ok(d)
        }
        Model::FairValue => {
            let ip = acct(cfg, PRole::InvestmentProperty)?;
            let fv = match &x.kind {
                TransferKind::FromOwnerOccupied { fair_value: Some(v), .. }
                | TransferKind::ToOwnerOccupied { fair_value: Some(v), .. }
                | TransferKind::FromInventory { fair_value: Some(v), .. }
                | TransferKind::ToInventory { fair_value: Some(v), .. } => *v,
                _ => return Err(invalid(format!("property {id}: under the fair value model a transfer needs the fair value at its date"))),
            };
            amount_ok(fv, "fair value")?;
            let inward = matches!(x.kind, TransferKind::FromOwnerOccupied { .. } | TransferKind::FromInventory { .. });
            if inward == item.carried() {
                return Err(invalid(format!("investment property {id} is {}recognised", if inward { "already " } else { "not " })));
            }
            let mut d = match &x.kind {
                TransferKind::FromOwnerOccupied { asset, .. } => {
                    // Ind AS 16 / IAS 16 revaluation at the transfer date (IAS 40.61-62).
                    let (mut d, nbv) = retire_out(cfg, st, asset, date, format!("{asset} to investment property {id}"))?;
                    d.lines.push(line(cfg, &ip, &cur, fv, date, id, "Investment property at fair value")?);
                    let diff = fv - nbv;
                    if diff > Decimal::ZERO {
                        d.lines.push(line(cfg, &acct(cfg, PRole::RevaluationSurplus)?, &cur, -diff, date, id, "Revaluation on transfer")?);
                    } else if diff < Decimal::ZERO {
                        d.lines.push(line(cfg, &acct(cfg, PRole::FairValueResult)?, &cur, -diff, date, id, "Revaluation loss on transfer")?);
                    }
                    d
                }
                TransferKind::FromInventory { account: inv, carrying, .. } => {
                    // IAS 40.63: difference to profit or loss.
                    amount_ok(*carrying, "carrying amount")?;
                    let mut d = base(cfg, date, &cur, format!("Inventory to investment property {id}"))?;
                    d.lines.push(line(cfg, &ip, &cur, fv, date, id, "Investment property at fair value")?);
                    d.lines.push(line(cfg, inv, &cur, -*carrying, date, id, "Inventory transferred to investment property")?);
                    let diff = fv - *carrying;
                    if !diff.is_zero() {
                        d.lines.push(line(cfg, &acct(cfg, PRole::FairValueResult)?, &cur, -diff, date, id, "Fair value on transfer from inventory")?);
                    }
                    d
                }
                TransferKind::ToOwnerOccupied { asset, .. } => {
                    // IAS 40.60: deemed cost = fair value at the transfer date.
                    let mut r = base(cfg, date, &cur, String::new())?;
                    remeasure_lines(cfg, st, &mut r, id, fv, date)?;
                    let acq = acquisition(asset, date, &cur, fv, &ip, format!("Investment property {id} to owner-occupied {asset}"));
                    let mut d = crate::assets::post::acquisition(cfg, st, &acq)?;
                    for l in d.lines.iter_mut().filter(|l| l.account == ip && l.assignment.is_none()) {
                        l.assignment = Some(id.to_string());
                    }
                    d.lines.extend(r.lines);
                    d
                }
                TransferKind::ToInventory { account: inv, .. } => {
                    crate::engine::account(cfg, inv)?;
                    let mut d = base(cfg, date, &cur, format!("Investment property {id} to inventory"))?;
                    remeasure_lines(cfg, st, &mut d, id, fv, date)?;
                    d.lines.push(line(cfg, inv, &cur, fv, date, id, "Investment property transferred to inventory")?);
                    d.lines.push(line(cfg, &ip, &cur, -fv, date, id, "Investment property transferred to inventory")?);
                    d
                }
            };
            let kind = match &x.kind {
                TransferKind::FromOwnerOccupied { .. } => "from owner-occupied",
                TransferKind::ToOwnerOccupied { .. } => "to owner-occupied",
                TransferKind::FromInventory { .. } => "from inventory",
                TransferKind::ToInventory { .. } => "to inventory",
            };
            record(&mut d, id, PropertyEvent::Transferred { date, kind: kind.to_string() });
            if inward {
                record(&mut d, id, PropertyEvent::Recognised { date, amount: fv });
            } else {
                record(&mut d, id, PropertyEvent::FairValue { date, value: fv, level: None });
                record(&mut d, id, PropertyEvent::Derecognised { date });
            }
            Ok(d)
        }
    }
}

/// Disclosure line of an investment property for a period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropertyDisclosure {
    pub property: String,
    pub model: Model,
    /// Carrying amount at the end of the period (cost model: net book value of the register's
    /// leading area as posted; fair value model: the register's fair value).
    pub carrying: Decimal,
    /// Latest fair value at or before the end of the period: date, value, level.
    pub fair_value: Option<(Date, Decimal, Option<u8>)>,
    /// Rental income of the period from lettings of the property's units (company currency).
    pub rental_income: Decimal,
    /// Transfers into and out of investment property in the period.
    pub transfers: Vec<(Date, String)>,
}

/// Investment property disclosure (IAS 40.75-79): carrying amount, fair value, rental income
/// and transfers per property for the period `from` to `to`.
pub fn disclosure(cfg: &Config, st: &State, from: Date, to: Date) -> R<Vec<PropertyDisclosure>> {
    let pc = pcfg(cfg)?;
    let all = lettings(st);
    let mut out = Vec::new();
    for (id, p) in pc.properties.iter().filter(|(_, p)| p.investment) {
        let item = property_item(st, id);
        let carrying = match (p.model, &p.asset) {
            (Model::Cost, Some(a)) => crate::assets::post::totals(st, a, &cfg.assets.leading_area, &[]).nbv(),
            (Model::Cost, None) => Decimal::ZERO,
            (Model::FairValue, _) => item.carrying,
        };
        let fair_value = item.fair_values.iter().filter(|f| f.0 <= to).max_by_key(|f| f.0).copied();
        let mut income = Decimal::ZERO;
        for (lid, l) in &all {
            if pc.units.get(&l.terms.unit).is_none_or(|u| &u.property != id) {
                continue;
            }
            let Some(li) = st.lease.items.get(lid) else { continue };
            let Ok(acc) = lease_acct(cfg, &li.contract, LRole::LeaseIncome) else { continue };
            income -= st
                .documents
                .values()
                .filter(|d| d.date >= from && d.date <= to)
                .flat_map(|d| d.lines.iter())
                .filter(|x| x.account == acc && x.assignment.as_deref() == Some(lid.as_str()))
                .map(|x| x.local)
                .sum::<Decimal>();
        }
        let transfers = item.transfers.iter().filter(|t| t.0 >= from && t.0 <= to).cloned().collect();
        out.push(PropertyDisclosure { property: id.clone(), model: p.model, carrying, fair_value, rental_income: income, transfers });
    }
    Ok(out)
}
