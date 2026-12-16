//! Disposal groups held for sale (the property spec part H; IFRS 5 and its national equivalents).
//!
//! A disposal group is a set of assets of the asset register (non-current assets within the
//! measurement scope) together with goodwill allocated to it, other assets carried under their
//! own rules (inventories, receivables, financial assets) and the liabilities directly
//! associated with them, to be sold together in one transaction. On classification:
//!
//! * depreciation of the register assets stops (each master's held-for-sale date);
//! * every member is shown separately: assets on the held-for-sale account against the offset
//!   account, liabilities on the liabilities-held-for-sale account against its offset;
//! * the group is measured at the lower of its carrying amount (assets less liabilities) and
//!   fair value less costs to sell; the write-down is allocated to goodwill first and then to
//!   the register assets pro rata on their carrying amounts (never below zero); a write-down
//!   beyond that is not recognised (kept as `unallocated`);
//! * a later increase reverses first the part not recognised, then the write-downs of the
//!   register assets pro rata, at most down to the impairment recognised on each asset before;
//!   goodwill is never written up;
//! * a sale retires the register assets by the register, derecognises the other members against
//!   the result on disposal and releases the write-downs into it;
//! * when the group no longer qualifies, the presentation and the assets' write-downs are
//!   reversed (depreciation resumes by the register run); the goodwill write-down stays and is
//!   moved onto the goodwill account;
//! * one asset of the register can be taken out of a group that stays held for sale (IFRS
//!   5.29): its presentation and write-down are reversed in continuing operations, it is
//!   measured at the lower of its carrying amount with the depreciation it would have had (the
//!   register catches it up) and its recoverable amount (the difference an impairment of the
//!   register), and the remaining group is measured again.
//!
//! A write-down beyond goodwill and the carrying amounts of the register assets is not
//! recognised (IAS 36.105: no asset below zero; IAS 36.108: a liability only if another
//! standard requires one); it is kept as `unallocated` and a later gain reverses it first.
//!
//! A discontinued operation puts its id on every line of the group's documents as the reporting
//! attribute [`DISCONTINUED`]; [`discontinued`] reports the lines that carry it.

use super::*;
use crate::assets::Share;
use crate::treasury::math;

/// Line and header attribute naming the discontinued operation a line belongs to.
pub const DISCONTINUED: &str = "reporting.discontinued_operation";

const MAX_MEMBERS: usize = 1000;

fn active(st: &State, id: &str) -> R<HeldGroup> {
    match held_group(st, id) {
        Some(g) if g.ended.is_none() => Ok(g),
        _ => Err(invalid(format!("disposal group {id} is not held for sale"))),
    }
}

fn fvlcs(fair_value: Decimal, costs: Decimal) -> R<Decimal> {
    if costs < Decimal::ZERO || big(fair_value) || big(costs) {
        return Err(invalid("fair value or costs to sell invalid".to_string()));
    }
    math::sub(fair_value, costs)
}

struct Slot {
    weight: Decimal,
    room: Decimal,
    out: Decimal,
    open: bool,
    full: bool,
}

/// Spread `total` over items (weight, cap) pro rata on the weights, each at most its cap
/// (rounded to `dp`; the rounding difference goes to the last item of a pass). Returns the
/// amounts and what could not be placed.
fn spread(total: Decimal, items: &[(Decimal, Decimal)], dp: u32) -> R<(Vec<Decimal>, Decimal)> {
    let mut sl: Vec<Slot> = items
        .iter()
        .map(|&(w, cap)| Slot {
            weight: w.max(Decimal::ZERO),
            room: cap.max(Decimal::ZERO),
            out: Decimal::ZERO,
            open: cap > Decimal::ZERO,
            full: false,
        })
        .collect();
    let mut left = total;
    while left > Decimal::ZERO {
        let open = sl.iter().filter(|s| s.open).count();
        if open == 0 {
            break;
        }
        let w = math::sum(sl.iter().filter(|s| s.open).map(|s| s.weight))?;
        // Items whose share reaches their cap take the cap; the rest share again.
        let mut any_full = false;
        for s in sl.iter_mut().filter(|s| s.open) {
            let share = if w.is_zero() { s.room } else { crate::engine::div(crate::engine::mul(left, s.weight)?, w)? };
            s.full = share >= s.room;
            any_full |= s.full;
        }
        if any_full {
            for s in sl.iter_mut().filter(|s| s.open && s.full) {
                let take = s.room.min(left);
                s.out += take;
                s.room -= take;
                left -= take;
                s.open = false;
            }
            continue;
        }
        let mut given = Decimal::ZERO;
        let mut placed_all = true;
        for (k, s) in sl.iter_mut().filter(|s| s.open).enumerate() {
            let x = if k + 1 == open { left - given } else { round_to(crate::engine::div(crate::engine::mul(left, s.weight)?, w)?, dp) };
            let x = if x > s.room { s.room } else { x };
            let x = if x < Decimal::ZERO { Decimal::ZERO } else { x };
            s.out += x;
            s.room -= x;
            given += x;
            if s.room <= Decimal::ZERO {
                s.open = false;
                placed_all = false;
            }
        }
        left -= given;
        if placed_all {
            break;
        }
    }
    Ok((sl.iter().map(|s| s.out).collect(), left.max(Decimal::ZERO)))
}

/// Bring the group's write-downs to `target` (carrying amount less fair value less costs to
/// sell): a loss to goodwill first, then the register assets pro rata on their carrying amounts;
/// a gain reverses the part not recognised first, then the assets' write-downs pro rata down to
/// `floors` (impairment recognised before, negative).
fn measure(terms: &mut GroupTerms, floors: &BTreeMap<String, Decimal>, target: Decimal, dp: u32) -> R<()> {
    let current = math::add(math::sum(terms.members.iter().map(|m| m.allowance))?, terms.unallocated)?;
    if target > current {
        let mut loss = math::sub(target, current)?;
        for kind in [MemberKind::Goodwill, MemberKind::Asset] {
            let items: Vec<(Decimal, Decimal)> =
                terms.members.iter().filter(|m| m.kind == kind).map(|m| (m.carrying - m.allowance, m.carrying - m.allowance)).collect();
            let (alloc, left) = spread(loss, &items, dp)?;
            for (m, a) in terms.members.iter_mut().filter(|m| m.kind == kind).zip(alloc) {
                m.allowance += a;
            }
            loss = left;
        }
        terms.unallocated = math::add(terms.unallocated, loss)?;
    } else if target < current {
        let mut gain = math::sub(current, target)?;
        let u = gain.min(terms.unallocated.max(Decimal::ZERO));
        terms.unallocated -= u;
        gain -= u;
        let items: Vec<(Decimal, Decimal)> = terms
            .members
            .iter()
            .filter(|m| m.kind == MemberKind::Asset)
            .map(|m| (m.carrying - m.allowance, m.allowance - floors.get(&m.id).copied().unwrap_or_default()))
            .collect();
        let (alloc, _not_recognised) = spread(gain, &items, dp)?;
        for (m, a) in terms.members.iter_mut().filter(|m| m.kind == MemberKind::Asset).zip(alloc) {
            m.allowance -= a;
        }
    }
    Ok(())
}

/// Impairment recognised on each register asset of the group before (negative or zero).
fn floors(cfg: &Config, st: &State, members: &[GroupMember]) -> BTreeMap<String, Decimal> {
    members
        .iter()
        .filter(|m| m.kind == MemberKind::Asset)
        .map(|m| (m.id.clone(), crate::assets::post::totals(st, &m.id, &cfg.assets.leading_area, &[]).unplanned.min(Decimal::ZERO)))
        .collect()
}

/// Carrying amount of the group: assets less liabilities.
fn net_carrying(members: &[GroupMember]) -> R<Decimal> {
    math::sum(members.iter().map(|m| if m.kind == MemberKind::Liability { -m.carrying } else { m.carrying }))
}

/// Presentation of every member: onto (`sign` 1) or off (-1) the held-for-sale accounts.
fn presentation(cfg: &Config, d: &mut Draft, id: &str, members: &[GroupMember], sign: Decimal, date: Date) -> R<()> {
    let cur = cfg.local_currency.clone();
    for m in members {
        let text = format!("Held for sale: {}", m.id);
        let (show, offset, amount) = if m.kind == MemberKind::Liability {
            (PRole::LiabilitiesHeldForSale, PRole::LiabilitiesHeldForSaleContra, -m.carrying)
        } else {
            (PRole::HeldForSale, PRole::HeldForSaleContra, m.carrying)
        };
        d.lines.push(line(cfg, &acct(cfg, show)?, &cur, sign * amount, date, id, &text)?);
        d.lines.push(line(cfg, &acct(cfg, offset)?, &cur, -sign * amount, date, id, &text)?);
    }
    Ok(())
}

/// Write-down lines of the members moving from `before` to their allowance now (positive delta
/// = write-down) against `result`.
fn allowance_lines(cfg: &Config, d: &mut Draft, id: &str, before: &[GroupMember], now: &[GroupMember], date: Date, result: &str) -> R<()> {
    let cur = cfg.local_currency.clone();
    let allowance = acct(cfg, PRole::HeldForSaleAllowance)?;
    for (b, n) in before.iter().zip(now.iter()) {
        let delta = n.allowance - b.allowance;
        if delta.is_zero() {
            continue;
        }
        let what = if delta > Decimal::ZERO { "Write-down to fair value less costs to sell" } else { "Reversal of write-down" };
        let text = format!("{what}: {}", n.id);
        d.lines.push(line(cfg, result, &cur, delta, date, id, &text)?);
        d.lines.push(line(cfg, &allowance, &cur, -delta, date, id, &text)?);
    }
    Ok(())
}

/// Put the discontinued operation on the document and every line.
fn tag(d: &mut Draft, op: &Option<String>) {
    if let Some(op) = op {
        d.attrs.insert(DISCONTINUED.to_string(), op.clone());
        for l in &mut d.lines {
            l.attrs.insert(DISCONTINUED.to_string(), op.clone());
        }
    }
}

pub(super) fn hold(cfg: &Config, st: &State, x: &DisposalGroup) -> R<Draft> {
    if x.id.is_empty() || held_group(st, &x.id).is_some() || st.property.known(&x.id) || cfg.assets.assets.contains_key(&x.id) {
        return Err(invalid(format!("disposal group id {} is empty or taken", x.id)));
    }
    if x.assets.is_empty() || x.assets.len() + x.items.len() > MAX_MEMBERS {
        return Err(invalid(format!("disposal group {}: needs at least one asset of the register and at most {MAX_MEMBERS} members", x.id)));
    }
    if x.discontinued.as_ref().is_some_and(|o| o.is_empty()) {
        return Err(invalid(format!("disposal group {}: discontinued operation needs an id", x.id)));
    }
    let lead = cfg.assets.leading_area.clone();
    let (fy, _) = crate::engine::fiscal(cfg, x.date)?;
    let mut members: Vec<GroupMember> = Vec::new();
    let mut seen = BTreeSet::new();
    for a in &x.assets {
        if !seen.insert(a.clone()) {
            return Err(invalid(format!("disposal group {}: member {a} given twice", x.id)));
        }
        let m = crate::assets::master(cfg, a)?;
        if m.held_for_sale != Some(x.date) {
            return Err(invalid(format!("asset {a}: set its held-for-sale date to {} first (depreciation stops after it)", x.date)));
        }
        if held_item(st, a).is_some_and(|h| h.ended.is_none()) {
            return Err(invalid(format!("asset {a} is held for sale on its own")));
        }
        if let Some(g) = group_of_asset(st, a) {
            return Err(invalid(format!("asset {a} is held for sale in disposal group {g}")));
        }
        let o = crate::assets::post::leaving(cfg, st, a, m, &lead, Decimal::ONE, true, x.date, fy)?;
        let carrying = o.nbv();
        if carrying <= Decimal::ZERO {
            return Err(invalid(format!("asset {a} has no carrying amount")));
        }
        members.push(GroupMember { id: a.clone(), kind: MemberKind::Asset, account: None, carrying, allowance: Decimal::ZERO });
    }
    for it in &x.items {
        if !seen.insert(it.id.clone()) {
            return Err(invalid(format!("disposal group {}: member {} given twice", x.id, it.id)));
        }
        if it.kind == MemberKind::Asset {
            return Err(invalid(format!("disposal group {}: {} is an account item, not an asset of the register", x.id, it.id)));
        }
        if it.amount <= Decimal::ZERO || big(it.amount) {
            return Err(invalid(format!("disposal group {}: carrying amount of {} must be positive", x.id, it.id)));
        }
        account(cfg, &it.account)?;
        members.push(GroupMember {
            id: it.id.clone(),
            kind: it.kind,
            account: Some(it.account.clone()),
            carrying: it.amount,
            allowance: Decimal::ZERO,
        });
    }
    let net = fvlcs(x.fair_value, x.costs_to_sell)?;
    let target = math::sub(net_carrying(&members)?, net)?;
    let dp = decimals(cfg, &cfg.local_currency)?;
    let before = members.clone();
    let mut terms = GroupTerms { date: x.date, members, unallocated: Decimal::ZERO, discontinued: x.discontinued.clone() };
    measure(&mut terms, &BTreeMap::new(), target.max(Decimal::ZERO), dp)?;
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Disposal group {} held for sale", x.id))?;
    presentation(cfg, &mut d, &x.id, &terms.members, Decimal::ONE, x.date)?;
    allowance_lines(cfg, &mut d, &x.id, &before, &terms.members, x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    tag(&mut d, &terms.discontinued);
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::GroupHeld(Box::new(terms)) });
    Ok(d)
}

pub(super) fn remeasure(cfg: &Config, st: &State, x: &GroupMeasure) -> R<Draft> {
    let g = active(st, &x.id)?;
    if x.date < g.terms.date {
        return Err(invalid(format!("disposal group {} is held for sale from {}", x.id, g.terms.date)));
    }
    let net = fvlcs(x.fair_value, x.costs_to_sell)?;
    let mut terms = g.terms.clone();
    let target = math::sub(net_carrying(&terms.members)?, net)?;
    let dp = decimals(cfg, &cfg.local_currency)?;
    let fl = floors(cfg, st, &terms.members);
    measure(&mut terms, &fl, target, dp)?;
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Disposal group {} remeasured", x.id))?;
    allowance_lines(cfg, &mut d, &x.id, &g.terms.members, &terms.members, x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    tag(&mut d, &terms.discontinued);
    let allowances =
        terms.members.iter().filter(|m| !m.allowance.is_zero() || g.terms.members.iter().any(|b| b.id == m.id && !b.allowance.is_zero()));
    let allowances: Vec<(String, Decimal)> = allowances.map(|m| (m.id.clone(), m.allowance)).collect();
    d.property.push(PropertyRecord {
        id: x.id.clone(),
        event: PropertyEvent::GroupRemeasured { date: x.date, allowances, unallocated: terms.unallocated },
    });
    d.event = d.lines.is_empty();
    Ok(d)
}

/// The members with no write-down (the state after a release).
fn released(members: &[GroupMember]) -> Vec<GroupMember> {
    members.iter().map(|m| GroupMember { allowance: Decimal::ZERO, ..m.clone() }).collect()
}

pub(super) fn sell(cfg: &Config, st: &State, x: &SellGroup) -> R<Draft> {
    let g = active(st, &x.id)?;
    let r = &x.retirement;
    if r.date < g.terms.date {
        return Err(invalid(format!("disposal group {} is held for sale from {}", x.id, g.terms.date)));
    }
    let want: BTreeSet<&str> = g.terms.members.iter().filter(|m| m.kind == MemberKind::Asset).map(|m| m.id.as_str()).collect();
    let got: BTreeSet<&str> = r.items.iter().map(|i| i.asset.as_str()).collect();
    if want != got || got.len() != r.items.len() || r.items.iter().any(|i| i.share != Share::Full) {
        return Err(invalid(format!("disposal group {}: the sale retires every asset of the group, whole, once", x.id)));
    }
    let mut d = crate::assets::post::retirement(cfg, st, r)?;
    let cur = cfg.local_currency.clone();
    presentation(cfg, &mut d, &x.id, &g.terms.members, -Decimal::ONE, r.date)?;
    let result = acct(cfg, PRole::DisposalResult).or_else(|_| acct(cfg, PRole::HeldForSaleResult))?;
    for m in &g.terms.members {
        let Some(a) = &m.account else { continue };
        let amount = if m.kind == MemberKind::Liability { m.carrying } else { -m.carrying };
        let text = format!("Sold with disposal group {}: {}", x.id, m.id);
        d.lines.push(line(cfg, a, &cur, amount, r.date, &x.id, &text)?);
        d.lines.push(line(cfg, &result, &cur, -amount, r.date, &x.id, &text)?);
    }
    allowance_lines(cfg, &mut d, &x.id, &g.terms.members, &released(&g.terms.members), r.date, &result)?;
    tag(&mut d, &g.terms.discontinued);
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::GroupEnded { date: r.date, sold: true } });
    Ok(d)
}

pub(super) fn unhold(cfg: &Config, st: &State, x: &PropertyDate) -> R<Draft> {
    let g = active(st, &x.id)?;
    if x.date < g.terms.date {
        return Err(invalid(format!("disposal group {} is held for sale from {}", x.id, g.terms.date)));
    }
    for m in g.terms.members.iter().filter(|m| m.kind == MemberKind::Asset) {
        if crate::assets::master(cfg, &m.id)?.held_for_sale.is_some() {
            return Err(invalid(format!("asset {}: remove its held-for-sale date first (depreciation resumes)", m.id)));
        }
    }
    let mut d = base(cfg, x.date, &cfg.local_currency, format!("Disposal group {} no longer held for sale", x.id))?;
    presentation(cfg, &mut d, &x.id, &g.terms.members, -Decimal::ONE, x.date)?;
    // The assets' write-downs are reversed; goodwill's stays and moves onto its account.
    let goodwill: Vec<GroupMember> = g.terms.members.iter().filter(|m| m.kind == MemberKind::Goodwill).cloned().collect();
    let others: Vec<GroupMember> = g.terms.members.iter().filter(|m| m.kind != MemberKind::Goodwill).cloned().collect();
    allowance_lines(cfg, &mut d, &x.id, &others, &released(&others), x.date, &acct(cfg, PRole::HeldForSaleResult)?)?;
    let cur = cfg.local_currency.clone();
    let allowance = acct(cfg, PRole::HeldForSaleAllowance)?;
    for m in goodwill.iter().filter(|m| !m.allowance.is_zero()) {
        let Some(a) = &m.account else { continue };
        let text = format!("Goodwill impairment kept: {}", m.id);
        d.lines.push(line(cfg, &allowance, &cur, m.allowance, x.date, &x.id, &text)?);
        d.lines.push(line(cfg, a, &cur, -m.allowance, x.date, &x.id, &text)?);
    }
    tag(&mut d, &g.terms.discontinued);
    d.property.push(PropertyRecord { id: x.id.clone(), event: PropertyEvent::GroupEnded { date: x.date, sold: false } });
    Ok(d)
}

/// Lines of a discontinued operation (attribute [`DISCONTINUED`]) dated from `from` to `to`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DiscontinuedResult {
    /// Company-currency net amount per account (debit positive).
    pub accounts: BTreeMap<String, Decimal>,
    /// The result: the net of the profit-and-loss accounts (debit positive = loss).
    pub result: Decimal,
}

/// The discontinued operation `op` for its separate presentation: every line carrying its
/// attribute (the group's documents and any other line tagged with it) from `from` to `to`.
pub fn discontinued(cfg: &Config, st: &State, op: &str, from: Date, to: Date) -> DiscontinuedResult {
    let mut r = DiscontinuedResult::default();
    for d in st.documents.values().filter(|d| d.date >= from && d.date <= to) {
        for l in d.lines.iter().filter(|l| l.attrs.get(DISCONTINUED).map(String::as_str) == Some(op)) {
            *r.accounts.entry(l.account.clone()).or_default() += l.local;
            if cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some()) {
                r.result += l.local;
            }
        }
    }
    r.accounts.retain(|_, v| !v.is_zero());
    r
}

pub(super) fn remove(cfg: &Config, st: &State, x: &GroupRemoval) -> R<Draft> {
    let g = active(st, &x.id)?;
    if x.date < g.terms.date {
        return Err(invalid(format!("disposal group {} is held for sale from {}", x.id, g.terms.date)));
    }
    let Some(member) = g.terms.members.iter().find(|m| m.kind == MemberKind::Asset && m.id == x.asset).cloned() else {
        return Err(invalid(format!("asset {} is not in disposal group {}", x.asset, x.id)));
    };
    if g.terms.members.iter().filter(|m| m.kind == MemberKind::Asset).count() < 2 {
        return Err(invalid(format!("disposal group {}: {} is its last asset of the register; end the classification instead", x.id, x.asset)));
    }
    let m = crate::assets::master(cfg, &x.asset)?;
    if m.held_for_sale.is_some() {
        return Err(invalid(format!("asset {}: remove its held-for-sale date first (depreciation resumes)", x.asset)));
    }
    if x.recoverable.is_some_and(|r| r < Decimal::ZERO || big(r)) {
        return Err(invalid(format!("asset {}: recoverable amount invalid", x.asset)));
    }
    let net = fvlcs(x.fair_value, x.costs_to_sell)?;
    let lead = cfg.assets.leading_area.clone();
    let (fy, _) = crate::engine::fiscal(cfg, x.date)?;
    // The carrying amount the asset would have had: depreciation resumed up to the date.
    let adjusted = crate::assets::post::leaving(cfg, st, &x.asset, m, &lead, Decimal::ONE, true, x.date, fy)?.nbv();
    let impairment = match x.recoverable {
        Some(r) if r < adjusted => math::sub(adjusted, r)?,
        _ => Decimal::ZERO,
    };
    let text = format!("Asset {} taken out of disposal group {}", x.asset, x.id);
    let mut d = if impairment > Decimal::ZERO {
        let vc = crate::assets::ValueChange {
            asset: x.asset.clone(),
            date: x.date,
            value_date: None,
            ttype: None,
            kind: crate::assets::ChangeKind::Unplanned,
            amount: impairment,
            areas: vec![lead],
            offset_account: None,
            reason: None,
            text: text.clone(),
        };
        crate::assets::post::value_change(cfg, st, &vc)?
    } else {
        base(cfg, x.date, &cfg.local_currency, text)?
    };
    // The asset leaves the presentation and its write-down is reversed (continuing operations).
    let one = std::slice::from_ref(&member);
    presentation(cfg, &mut d, &x.id, one, -Decimal::ONE, x.date)?;
    let result = acct(cfg, PRole::HeldForSaleResult)?;
    allowance_lines(cfg, &mut d, &x.id, one, &released(one), x.date, &result)?;
    let own = d.lines.len();
    // The remaining group measured again.
    let mut terms = g.terms.clone();
    terms.members.retain(|m| m.id != x.asset);
    let before = terms.members.clone();
    let target = math::sub(net_carrying(&terms.members)?, net)?;
    let dp = decimals(cfg, &cfg.local_currency)?;
    let fl = floors(cfg, st, &terms.members);
    measure(&mut terms, &fl, target, dp)?;
    allowance_lines(cfg, &mut d, &x.id, &before, &terms.members, x.date, &result)?;
    if let Some(op) = &terms.discontinued {
        for l in d.lines.iter_mut().skip(own) {
            l.attrs.insert(DISCONTINUED.to_string(), op.clone());
        }
    }
    d.property.push(PropertyRecord {
        id: x.id.clone(),
        event: PropertyEvent::GroupMemberRemoved {
            date: x.date,
            member: x.asset.clone(),
            allowances: terms.members.iter().map(|m| (m.id.clone(), m.allowance)).collect(),
            unallocated: terms.unallocated,
        },
    });
    Ok(d)
}
