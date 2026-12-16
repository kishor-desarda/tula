//! Settlement of maintenance orders (MNT-050..MNT-058, MNT-075, MNT-083): the controlling
//! settlement with the order's rule, element-group lines turned into amounts, sub-orders first,
//! capitalisation documented, and the Ind AS 16 overhaul: the replaced component derecognised
//! in the same document (MNT-053).

use super::*;
use crate::controlling::settle::Settle;
use crate::controlling::{ControllingRecord, ControllingRejection, Distribution};
use crate::engine::fiscal;

fn sum(a: &mut Draft, b: Draft) {
    a.lines.extend(b.lines);
    a.stock.extend(b.stock);
    a.material_movement |= b.material_movement;
    if let Some(v) = b.assets {
        a.assets.get_or_insert_with(Default::default).values.extend(v.values);
    }
    if let Some(r) = b.controlling {
        let rec = a.controlling.get_or_insert_with(|| ControllingRecord::new(r.kind));
        rec.entries.extend(r.entries);
        rec.events.extend(r.events);
    }
    for e in b.maint.map(|r| r.events).unwrap_or_default() {
        push(a, e);
    }
}

/// The order's rule for a period: an element-group line takes what was debited on its
/// elements up to the period minus what that line settled before (MNT-054); the plain lines
/// share the rest. Returns the rule and the amounts of the element-group lines.
fn rules_for(st: &State, o: &MaintOrder, upto: (i32, u32)) -> (Vec<Distribution>, Vec<(u32, Decimal)>) {
    let by_el = st.controlling.by_element(&Obj::order(&o.order), Some(upto));
    let total: Decimal = by_el.values().map(|v| v.local).sum();
    let mut out = Vec::new();
    let mut groups = Vec::new();
    for (i, r) in o.rules.iter().enumerate() {
        let share = if r.elements.is_empty() {
            r.share
        } else {
            let no = u32::try_from(i).unwrap_or(u32::MAX);
            let debit: Decimal = by_el.iter().filter(|(e, _)| r.elements.contains(*e)).map(|(_, v)| v.local).sum();
            let before = st.maint.rule_settled.get(&(o.order.clone(), no)).copied().unwrap_or_default();
            let v = debit - before;
            if v.is_zero() {
                continue;
            }
            // The controlling distribution gives an amount the sign of the order's balance.
            let signed = if total < Decimal::ZERO { -v.abs() } else { v.abs() };
            if signed != v {
                // Opposite to the balance (credits on the elements): a plain-rule matter.
                continue;
            }
            groups.push((no, v));
            SettleShare::Amount(v.abs())
        };
        out.push(Distribution { receiver: r.receiver.clone(), share, kind: r.kind, from: None, to: None });
    }
    (out, groups)
}

fn one(cfg: &Config, st: &State, o: &MaintOrder, date: Date, full: bool) -> R<Draft> {
    let (fy, period) = fiscal(cfg, date)?;
    // MNT-056: sub-orders are settled before their superior order.
    for (id, s) in &st.maint.orders {
        if s.superior.as_deref() == Some(o.order.as_str()) {
            let b = st.controlling.balance(&Obj::order(id), Some((fy, period)));
            if !b.local.is_zero() || !b.group.is_zero() {
                return Err(rule(id.clone(), "the sub-order is settled first"));
            }
        }
    }
    let (rules, groups) = rules_for(st, o, (fy, period));
    let mut d = crate::controlling::settle::settle_with(cfg, st, &Settle { sender: Obj::order(&o.order), date, full }, Some(&rules))?;
    for (rule, amount) in groups {
        push(&mut d, MaintEvent::RuleSettled { order: o.order.clone(), rule, amount });
    }
    // MNT-059: the capitalisation and its reason are kept with the settlement document.
    let lead = cfg.assets.leading_area.clone();
    for r in &o.rules {
        if let Receiver::Asset(a) = &r.receiver {
            let amount: Decimal = d
                .assets
                .as_ref()
                .map(|p| p.values.iter().filter(|v| v.asset == *a && v.area == lead && v.kind == crate::assets::Kind::Cost).map(|v| v.amount).sum())
                .unwrap_or_default();
            if !amount.is_zero() {
                let reason = o.capitalise_reason.clone().unwrap_or_default();
                push(&mut d, MaintEvent::Capitalised { order: o.order.clone(), asset: a.clone(), reason, amount });
            }
        }
    }
    Ok(d)
}

pub(super) fn settle(cfg: &Config, st: &State, x: &MaintSettle) -> R<Draft> {
    let o = order(st, &x.order)?;
    let mut d = one(cfg, st, o, x.date, x.full)?;
    if let Some(dr) = &x.derecognise {
        // MNT-053: the overhaul component replaces an earlier one; its carrying amount leaves
        // the books at the same date (retirement without proceeds).
        let receivers: Vec<&str> =
            o.rules.iter().filter_map(|r| if let Receiver::Asset(a) = &r.receiver { Some(a.as_str()) } else { None }).collect();
        if !o.activity.capitalisable() || receivers.is_empty() {
            return Err(rule(x.order.clone(), "only a capitalised overhaul derecognises a replaced component"));
        }
        if receivers.contains(&dr.asset.as_str()) {
            return Err(rule(dr.asset.clone(), "the replaced component is not the new one"));
        }
        let r = crate::assets::Retirement {
            items: vec![crate::assets::RetireItem { asset: dr.asset.clone(), share: dr.share }],
            date: x.date,
            value_date: None,
            ttype: None,
            proceeds: crate::assets::Proceeds::Scrap,
            split: crate::assets::RevenueSplit::ByCost,
            reason: None,
            text: String::new(),
            used_goods_gst: None,
            output_tax: None,
        };
        let rd = crate::assets::post(cfg, st, &crate::assets::AssetRequest::Retirement(r))?;
        sum(&mut d, Draft { lines: rd.lines, assets: rd.assets, ..Draft::default() });
    }
    d.text = format!("Maintenance settlement {}{}", x.order, if x.derecognise.is_some() { " with derecognition" } else { "" });
    Ok(d)
}

/// Depth of an order below its top order.
fn depth(st: &State, o: &MaintOrder) -> usize {
    let mut n = 0;
    let mut cur = o.superior.as_ref();
    while let Some(s) = cur {
        n += 1;
        if n > 100 {
            break;
        }
        cur = st.maint.orders.get(s).and_then(|x| x.superior.as_ref());
    }
    n
}

/// Collective periodic settlement (MNT-083): every released or technically complete
/// maintenance order with a balance up to the period, sub-orders first, in one document.
pub(super) fn run(cfg: &Config, st: &State, x: &SettleRun) -> R<Draft> {
    let (fy, period) = fiscal(cfg, x.date)?;
    let mut ids: Vec<(usize, &String)> = st
        .maint
        .orders
        .iter()
        .filter(|(id, _)| matches!(status(st, id), Status::Released | Status::TechnicallyComplete))
        .map(|(id, o)| (usize::MAX - depth(st, o), id))
        .collect();
    ids.sort();
    let mut work = st.clone();
    let mut out: Option<Draft> = None;
    for (_, id) in ids {
        let b = work.controlling.balance(&Obj::order(id), Some((fy, period)));
        if b.local.is_zero() && b.group.is_zero() {
            continue;
        }
        let o = order(&work, id)?.clone();
        let d = one(cfg, &work, &o, x.date, false)?;
        // The run works on the state as each order is settled.
        let mut rec = d.controlling.clone().unwrap_or_default();
        for l in &d.lines {
            rec.entries.extend(crate::controlling::line_entries(cfg, &work, l)?);
        }
        work.controlling.record_pending("", fy, period, &rec);
        match out.as_mut() {
            Some(a) => sum(a, d),
            None => out = Some(d),
        }
    }
    let mut d = out.ok_or(Rejection::Controlling(ControllingRejection::NothingToPost))?;
    d.text = format!("Maintenance settlement run {fy}/{period}");
    Ok(d)
}
