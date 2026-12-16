//! Service-charge settlement (the property spec part B): the operating costs of a property collected
//! on the cost pool (account role `ServiceCost`, assignment = property) for a period are
//! apportioned to its rental units by a key and, within a unit, to the lettings by the days
//! they were let in the period. A letting with service charges is charged its share: its
//! advances of the period are settled and the balance is invoiced (or credited) with the
//! letting's output tax code. The share of vacant units and of lettings without service charges
//! stays with the owner.

use super::*;

/// Documents that are settlements of `property` or reversals of one: their pool lines are not
/// costs or advances.
fn settlement_docs(st: &State, property: &str) -> BTreeSet<String> {
    let is_settlement = |d: &Document| d.property.iter().any(|r| r.id == property && matches!(r.event, PropertyEvent::Settled { .. }));
    let mut out: BTreeSet<String> = st.documents.values().filter(|d| is_settlement(d)).map(|d| d.number.clone()).collect();
    let rev: Vec<String> = st.documents.values().filter(|d| d.reverses.as_ref().is_some_and(|o| out.contains(o))).map(|d| d.number.clone()).collect();
    out.extend(rev);
    out
}

/// Company-currency total of the lines on `account` with assignment `id` posted in the period.
fn period_sum(st: &State, skip: &BTreeSet<String>, account: &str, id: &str, from: Date, to: Date) -> Decimal {
    st.documents
        .values()
        .filter(|d| d.date >= from && d.date <= to && !skip.contains(&d.number))
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.account == account && l.assignment.as_deref() == Some(id))
        .map(|l| l.local)
        .sum()
}

pub(super) fn settle(cfg: &Config, st: &State, x: &ServiceSettlement) -> R<Draft> {
    let p = pcfg(cfg)?;
    if !p.properties.contains_key(&x.property) {
        return Err(invalid(format!("unknown property {}", x.property)));
    }
    if !x.from.valid() || !x.to.valid() || x.to < x.from {
        return Err(invalid("settlement period invalid".to_string()));
    }
    if let Some(last) = property_item(st, &x.property).settled_to {
        if x.from <= last {
            return Err(invalid(format!("property {}: service charges are settled up to {last}", x.property)));
        }
    }
    let local = cfg.local_currency.clone();
    let dl = decimals(cfg, &local)?;
    let pool = acct(cfg, PRole::ServiceCost)?;
    let skip = settlement_docs(st, &x.property);
    let cost = period_sum(st, &skip, &pool, &x.property, x.from, x.to);
    if cost <= Decimal::ZERO {
        return Err(invalid(format!("property {}: no service costs from {} to {}", x.property, x.from, x.to)));
    }
    let units: Vec<(&String, &RentalUnit)> = p.units.iter().filter(|(_, u)| u.property == x.property).collect();
    let weight = |u: &RentalUnit| -> Decimal {
        match &x.key {
            Key::Area => u.area,
            Key::Units => Decimal::ONE,
            Key::Measure(m) => u.measures.get(m).copied().unwrap_or_default(),
        }
    };
    if units.iter().any(|(_, u)| weight(u) < Decimal::ZERO || big(weight(u))) {
        return Err(invalid("apportionment measures must not be negative".to_string()));
    }
    let total_weight = crate::treasury::math::sum(units.iter().map(|(_, u)| weight(u)))?;
    if total_weight <= Decimal::ZERO {
        return Err(invalid(format!("property {}: no units with a measure for the key", x.property)));
    }
    let period_days = Decimal::from(x.from.days_until(x.to) + 1);
    let all = lettings(st);
    let adv_acct = acct(cfg, PRole::ServiceAdvance)?;
    let mut d = base(cfg, x.date, &local, format!("Service charges {} {} to {}", x.property, x.from, x.to))?;
    let mut charged = Decimal::ZERO;
    for (uid, u) in &units {
        let w = weight(u);
        for (lid, l) in all.iter().filter(|(_, l)| l.terms.unit == **uid) {
            let Some(sc) = &l.terms.service_charge else { continue };
            let start = l.terms.start.max(x.from);
            let end = l.terminated.unwrap_or(l.end).min(x.to.add_days(1));
            let days = Decimal::from(start.days_until(end).max(0));
            let share = if days.is_zero() {
                Decimal::ZERO
            } else {
                round_to(
                    crate::engine::div(crate::engine::mul(crate::engine::mul(cost, w)?, days)?, crate::engine::mul(total_weight, period_days)?)?,
                    dl,
                )
            };
            let advances = -period_sum(st, &skip, &adv_acct, lid, x.from, x.to);
            if share.is_zero() && advances.is_zero() {
                continue;
            }
            let text = format!("Service charges {} to {}", x.from, x.to);
            if !advances.is_zero() {
                d.lines.push(line(cfg, &adv_acct, &local, advances, x.date, lid, &text)?);
            }
            if !share.is_zero() {
                d.lines.push(line(cfg, &pool, &local, -share, x.date, &x.property, &text)?);
            }
            let balance = share - advances;
            if !balance.is_zero() {
                d.lines.push(partner_line(cfg, &l.terms.partner_account, Some(&l.terms.partner), &local, balance, x.date, lid, &text)?);
                let pi = d.lines.len() - 1;
                if let Some(code) = &sc.tax_code {
                    output_tax(cfg, code, &local, x.date, &mut d, pi)?;
                }
            }
            charged += share;
        }
    }
    let owner = cost - charged;
    if !owner.is_zero() {
        let text = "Owner's share of service costs";
        d.lines.push(line(cfg, &acct(cfg, PRole::OwnerServiceCost)?, &local, owner, x.date, &x.property, text)?);
        d.lines.push(line(cfg, &pool, &local, -owner, x.date, &x.property, text)?);
    }
    d.property.push(PropertyRecord { id: x.property.clone(), event: PropertyEvent::Settled { from: x.from, to: x.to } });
    Ok(d)
}
