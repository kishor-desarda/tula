//! Settlement of internal orders and project elements (B13-B17): the balance up to the settlement
//! period is distributed by the settlement rule (amounts first, then percentages of the rest,
//! then equivalence numbers) to ledger receivers (G/L account, material) with a ledger
//! document, and to cost-object receivers (cost centre, order, project element, profitability
//! segment) in cost accounting only. Production orders settle their variances
//! (`production::settle`).

use super::*;
use crate::engine::{account, round_to, share};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settle {
    /// Order or project element.
    pub sender: Obj,
    pub date: Date,
    /// Full (final) settlement: rules of every type apply and the rule must reach 100 %.
    #[serde(default)]
    pub full: bool,
}

fn rule_applies(d: &Distribution, fy: i32, period: u32, full: bool) -> bool {
    let at = (fy, period);
    let valid = d.from.is_none_or(|f| f <= at) && d.to.is_none_or(|t| at <= t);
    let kind = match d.kind {
        RuleKind::Periodic => true,
        RuleKind::Full => full,
        RuleKind::Annual => full || period >= 12,
        // Preliminary rules serve only the preliminary settlement (`prelim`).
        RuleKind::Preliminary => false,
    };
    valid && kind
}

/// Shares of a total (company currency, group currency) by distribution rules.
pub(crate) fn distribute<'a>(
    rules: &[&'a Distribution],
    total: Val,
    full: bool,
    sender: &Obj,
    dl: u32,
    dg: u32,
) -> R<Vec<(&'a Receiver, Decimal, Decimal)>> {
    let incomplete = || err(ControllingRejection::RuleIncomplete(sender.clone()));
    let mut out: Vec<(&Receiver, Decimal)> = Vec::new();
    let mut rest = total.local;
    for r in rules {
        if let SettleShare::Amount(a) = r.share {
            let v = if total.local < Decimal::ZERO { -a.abs() } else { a.abs() };
            if v.abs() > rest.abs() {
                return Err(incomplete());
            }
            out.push((&r.receiver, v));
            rest -= v;
        }
    }
    let base = rest;
    let pct: Decimal = rules.iter().filter_map(|r| if let SettleShare::Percent(p) = r.share { Some(p) } else { None }).sum();
    if pct > Decimal::ONE_HUNDRED {
        return Err(incomplete());
    }
    let shared_from = out.len();
    for r in rules {
        if let SettleShare::Percent(p) = r.share {
            let v = round_to(base * p / Decimal::ONE_HUNDRED, dl);
            out.push((&r.receiver, v));
            rest -= v;
        }
    }
    let eq: Decimal = rules.iter().filter_map(|r| if let SettleShare::Equivalence(e) = r.share { Some(e) } else { None }).sum();
    let after_pct = rest;
    if eq > Decimal::ZERO {
        for r in rules {
            if let SettleShare::Equivalence(e) = r.share {
                let v = round_to(after_pct * e / eq, dl);
                out.push((&r.receiver, v));
                rest -= v;
            }
        }
    }
    let complete = eq > Decimal::ZERO || pct == Decimal::ONE_HUNDRED || (out.len() == shared_from && rest.is_zero());
    if complete && !rest.is_zero() {
        // Rounding difference to the last share-based receiver.
        if let Some(last) = out.last_mut() {
            last.1 += rest;
        }
    }
    if !complete && full {
        return Err(incomplete());
    }
    let mut res = Vec::with_capacity(out.len());
    let mut group_left = total.group;
    let n = out.len();
    for (i, (r, l)) in out.into_iter().enumerate() {
        let g = if complete && i + 1 == n {
            group_left
        } else if total.local.is_zero() {
            Decimal::ZERO
        } else {
            share(total.group, l, total.local, dg)?
        };
        group_left -= g;
        res.push((r, l, g));
    }
    Ok(res)
}

/// Split an amount over the source cost types in proportion to their values (last takes
/// the rest).
pub(crate) fn split(by_el: &BTreeMap<String, Val>, l: Decimal, g: Decimal, dl: u32, dg: u32) -> R<Vec<(String, Decimal, Decimal)>> {
    let total: Decimal = by_el.values().map(|v| v.local).sum();
    let els: Vec<(&String, &Val)> = by_el.iter().filter(|(_, v)| !v.local.is_zero()).collect();
    if total.is_zero() || els.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity(els.len());
    let (mut rl, mut rg) = (l, g);
    for (i, (el, v)) in els.iter().enumerate() {
        let (a, b) = if i + 1 == els.len() { (rl, rg) } else { (share(l, v.local, total, dl)?, share(g, v.local, total, dg)?) };
        rl -= a;
        rg -= b;
        out.push(((*el).clone(), a, b));
    }
    Ok(out)
}

pub(crate) fn sender_assign(o: &Obj) -> Option<ControllingAssign> {
    match o {
        Obj::Order(id) => Some(ControllingAssign::order(id)),
        Obj::Wbs(id) => Some(ControllingAssign::wbs(id)),
        Obj::Market(m) => Some(ControllingAssign { market: m.clone(), ..ControllingAssign::default() }),
        Obj::CostCenter(_) => None,
    }
}

pub(crate) fn receiver_obj(cfg: &Config, st: &State, r: &Receiver) -> R<Option<Obj>> {
    Ok(match r {
        Receiver::CostCenter(c) => {
            check_cost_center(cfg, c)?;
            Some(Obj::cc(c))
        }
        Receiver::Order(o) => {
            if !st.controlling.production.contains_key(o) {
                order_master_any(cfg, st, o)?;
            }
            Some(Obj::order(o))
        }
        Receiver::Wbs(w) => {
            wbs_master(cfg, w)?;
            Some(Obj::wbs(w))
        }
        Receiver::Market(m) => Some(Obj::Market(m.clone())),
        Receiver::SalesOrder { order, item } => Some(Obj::Market(sales_order_segment(cfg, st, order, *item)?)),
        Receiver::Network(n) => Some(prelim::network_object(cfg, n)?),
        Receiver::CostObject(c) => Some(prelim::cost_object(cfg, c)?),
        Receiver::Account(_) | Receiver::Asset(_) | Receiver::Material { .. } => None,
    })
}

/// Profitability segment of a sales-order item as a settlement receiver (AST-B16): customer
/// (the payer, or its head office), sold-to party, product and sales order, plus the
/// customer and material account groups where the sales data has them: the characteristics
/// the item's billing carries (SAL-005), so cost settled to the item and its revenue meet in
/// one segment.
pub(crate) fn sales_order_segment(cfg: &Config, st: &State, order: &str, item: u32) -> R<BTreeMap<String, String>> {
    let o = st.sales.orders.get(order).ok_or_else(|| err(ControllingRejection::Unknown { what: "sales order", id: order.to_string() }))?;
    let i = o.items.get(&item).ok_or_else(|| err(ControllingRejection::Unknown { what: "sales-order item", id: format!("{order}/{item}") }))?;
    let mut m = BTreeMap::new();
    let posted_to = crate::sales::customer_sales(cfg, &o.payer).and_then(|c| c.head_office.clone()).unwrap_or_else(|| o.payer.clone());
    m.insert("customer".to_string(), posted_to);
    m.insert("sold_to".to_string(), o.sold_to.clone());
    m.insert("product".to_string(), i.material.clone());
    m.insert("sales_order".to_string(), order.to_string());
    if let Some(g) = crate::sales::customer_sales(cfg, &o.sold_to).and_then(|c| c.account_group.clone()) {
        m.insert("customer_group".to_string(), g);
    }
    if let Some(g) = crate::sales::material_sales(cfg, &i.material).and_then(|x| x.account_group.clone()) {
        m.insert("material_group".to_string(), g);
    }
    Ok(m)
}

pub(crate) fn settle(cfg: &Config, st: &State, r: &Settle) -> R<Draft> {
    settle_with(cfg, st, r, None)
}

/// Settlement with the object's own rule, or with `default_rule` when the object has none (a
/// network settled to its project element by the project's settlement run, PROJ-066).
pub(crate) fn settle_with(cfg: &Config, st: &State, r: &Settle, default_rule: Option<&[Distribution]>) -> R<Draft> {
    settle_part(cfg, st, r, default_rule, false, &|_| true)
}

/// Settlement of the part of the sender's balance on the cost types `source` accepts, by
/// `rules` (source assignment of a project, PROJ-114).
pub(crate) fn settle_source(cfg: &Config, st: &State, r: &Settle, rules: &[Distribution], source: &dyn Fn(&str) -> bool) -> R<Draft> {
    settle_part(cfg, st, r, Some(rules), true, source)
}

fn settle_part(
    cfg: &Config,
    st: &State,
    r: &Settle,
    default_rule: Option<&[Distribution]>,
    replace: bool,
    source: &dyn Fn(&str) -> bool,
) -> R<Draft> {
    // Preliminary settlements still standing are reversed by this settlement and their
    // amounts settled again by its own rules (AST-B66).
    let (fy, period) = fiscal(cfg, r.date)?;
    let open = prelim::open(cfg, st, &r.sender, (fy, period))?;
    let extra = prelim::addback(&open, &r.sender);
    let mut d = settle_inner(cfg, st, r, default_rule, replace, source, &extra)?;
    prelim::replace(&mut d, &open, &r.sender);
    Ok(d)
}

#[allow(clippy::too_many_arguments)]
fn settle_inner(
    cfg: &Config,
    st: &State,
    r: &Settle,
    default_rule: Option<&[Distribution]>,
    replace: bool,
    source: &dyn Fn(&str) -> bool,
    extra: &BTreeMap<String, Val>,
) -> R<Draft> {
    if let Obj::Order(o) = &r.sender {
        if st.controlling.production.contains_key(o) {
            return production::settle(cfg, st, o, r, prelim::total(extra));
        }
    }
    let (own, profile_id) = match &r.sender {
        Obj::Order(o) => {
            let m = order_master_any(cfg, st, o)?;
            if m.statistical {
                return Err(err(ControllingRejection::Invalid("a statistical order is not settled")));
            }
            (&m.settlement, m.settlement_profile.as_ref())
        }
        Obj::Wbs(w) => {
            let m = wbs_master(cfg, w)?;
            (&m.settlement, m.settlement_profile.as_ref())
        }
        _ => return Err(err(ControllingRejection::Invalid("only orders and project elements are settled"))),
    };
    let rules: &[Distribution] = match default_rule {
        Some(d) if own.is_empty() || replace => d,
        _ => own,
    };
    let profile = profile_id
        .and_then(|p| cfg.controlling.settlement_profiles.get(p))
        .ok_or_else(|| err(ControllingRejection::NotConfigured("settlement profile")))?;
    let (fy, period) = fiscal(cfg, r.date)?;
    if let Some(last) = st.controlling.last_settlement(&r.sender) {
        if (fy, period) < last {
            return Err(err(ControllingRejection::SettlementSequence { object: r.sender.clone(), last }));
        }
    }
    let mut by_el = st.controlling.by_element(&r.sender, Some((fy, period)));
    for (el, v) in extra {
        let e = by_el.entry(el.clone()).or_default();
        e.local += v.local;
        e.group += v.group;
        e.quantity += v.quantity;
    }
    by_el.retain(|el, _| source(el));
    let total = by_el.values().fold(Val::default(), |mut a, v| {
        a.local += v.local;
        a.group += v.group;
        a
    });
    if total.local.is_zero() && total.group.is_zero() {
        return Err(err(ControllingRejection::NothingToSettle(r.sender.clone())));
    }
    let active: Vec<&Distribution> = rules.iter().filter(|d| rule_applies(d, fy, period, r.full)).collect();
    if active.is_empty() {
        return Err(err(ControllingRejection::NoSettlementRule(r.sender.clone())));
    }
    let (dl, dg) = (dl(cfg)?, decimals(cfg, &cfg.group_currency)?);
    let parts = distribute(&active, total, r.full, &r.sender, dl, dg)?;
    let assign = sender_assign(&r.sender);
    let mut rec = ControllingRecord::new(ControllingKind::Settlement);
    let mut lines: Vec<Line> = Vec::new();
    let mut stock = Vec::new();
    let mut material_movement = false;
    let mut values = Vec::new();
    let (mut sl, mut sg) = (Decimal::ZERO, Decimal::ZERO);
    // Credit of the sender for a ledger receiver: settlement account, or the original
    // primary accounts when the profile settles by cost type.
    let credit = |lines: &mut Vec<Line>, l: Decimal, g: Decimal| -> R<()> {
        if profile.by_cost_element {
            let parts = split(&by_el, l, g, dl, dg)?;
            if !parts.is_empty() {
                for (el, a, b) in parts {
                    let primary = cfg.controlling.cost_elements.get(&el).is_none_or(|e| !e.category.secondary());
                    let acc = if primary { el } else { profile.external_account.clone() };
                    lines.push(ledger_line(&acc, -a, -b, assign.clone()));
                }
                return Ok(());
            }
        }
        lines.push(ledger_line(&profile.external_account, -l, -g, assign.clone()));
        Ok(())
    };
    for (recv, l, g) in parts {
        if l.is_zero() && g.is_zero() {
            continue;
        }
        sl += l;
        sg += g;
        match recv {
            Receiver::Account(a) => {
                account(cfg, a)?;
                if cfg.controlling.cost_elements.contains_key(a) {
                    return Err(err(ControllingRejection::ReceiverIsCostElement(a.clone())));
                }
                lines.push(ledger_line(a, l, g, None));
                credit(&mut lines, l, g)?;
            }
            Receiver::Material { material, plant } => {
                // Stock takes what its coverage allows, the rest is a price difference (as a
                // material debit / credit); the group value follows the order's.
                let have = st.stock_of(material, plant);
                let q = if have.quantity > Decimal::ZERO { have.quantity } else { Decimal::ONE };
                let mv = MaterialValue {
                    date: r.date,
                    material: material.clone(),
                    plant: plant.clone(),
                    quantity: q,
                    amount: l,
                    offset_account: profile.external_account.clone(),
                };
                let md = crate::materials::material_value(cfg, st, &mv)?;
                let mut left = g;
                let mut stock_group = None;
                let kept: Vec<Line> = md.lines.into_iter().filter(|x| x.role != LineRole::Entered).collect();
                let n = kept.len();
                for (i, mut x) in kept.into_iter().enumerate() {
                    x.group = if i + 1 == n { left } else { share(g, x.local, l, dg)? };
                    left -= x.group;
                    if x.role == LineRole::Stock {
                        stock_group = Some(x.group);
                    }
                    lines.push(x);
                }
                for s in md.stock {
                    stock.push(StockDelta { group: stock_group.unwrap_or(s.group), ..s });
                }
                material_movement = true;
                credit(&mut lines, l, g)?;
            }
            Receiver::Asset(a) => {
                // Only an element of a capital project splits off its prior-year costs (PROJ-117);
                // every other sender capitalises once at the settlement date (`to_asset`).
                let (x, v) = if crate::projects::invest::capital_sender(cfg, &r.sender) {
                    asset_receiver(cfg, st, r, fy, profile, &by_el, a, (l, g))?
                } else {
                    to_asset::receiver(cfg, st, r.date, &r.sender, a, &by_el, profile, (l, g))?
                };
                lines.extend(x);
                values.extend(v);
                credit(&mut lines, l, g)?;
            }
            other => {
                let Some(to) = receiver_obj(cfg, st, other)? else { continue };
                let parts = if profile.by_cost_element { split(&by_el, l, g, dl, dg)? } else { Vec::new() };
                let parts = if parts.is_empty() { vec![(profile.internal_element.clone(), l, g)] } else { parts };
                for (el, a, b) in parts {
                    let mut dr = ControllingEntry::new(to.clone(), &el, a, b);
                    dr.partner = Some(r.sender.clone());
                    let mut cr = ControllingEntry::new(r.sender.clone(), &el, -a, -b);
                    cr.partner = Some(to.clone());
                    cr.settled = true;
                    rec.entries.push(dr);
                    rec.entries.push(cr);
                }
                lines.extend(alloc::crossing(cfg, st, r.date, ControllingKind::Settlement, &r.sender, &to, &profile.internal_element, (l, g))?);
            }
        }
    }
    rec.events.push(ControllingEvent::Settled { object: r.sender.clone(), full: r.full, local: sl, group: sg });
    let mut d = draft(cfg, r.date, format!("Settlement {:?} {fy}/{period}", r.sender), rec)?;
    d.lines = lines;
    d.stock = stock;
    d.material_movement = material_movement;
    if !values.is_empty() {
        d.assets = Some(crate::assets::AssetPosting { values, run: None, grir: Vec::new() });
    }
    Ok(d)
}

/// Lines and register values debiting an asset (or a CWIP asset) as a settlement receiver (B15,
/// PROJ-117, PROJ-120). The part of the amount that stems from costs of earlier fiscal years not yet
/// settled is capitalised with the last day of the prior year as value date (so the asset
/// register books it as a prior-year acquisition); the rest at the settlement date. Areas that
/// leave out some cost types of the sender (book-only interest, PROJ-120) get the amount
/// without their share.
#[allow(clippy::too_many_arguments)]
fn asset_receiver(
    cfg: &Config,
    st: &State,
    r: &Settle,
    fy: i32,
    profile: &SettlementProfile,
    by_el: &BTreeMap<String, Val>,
    asset: &str,
    (l, g): (Decimal, Decimal),
) -> R<(Vec<Line>, Vec<crate::assets::AssetValue>)> {
    let dl = dl(cfg)?;
    let dg = decimals(cfg, &cfg.group_currency)?;
    let total: Decimal = by_el.values().map(|v| v.local).sum();
    // Unsettled costs of earlier years on the elements being settled: their balance at the end
    // of the prior year less what this year's settlements already took from them (settlements
    // take the oldest costs first). Settlement credits are read from the controlling state's
    // record of them, so it does not matter which element the profile credits.
    let in_scope = |el: &str| by_el.contains_key(el);
    let prior_balance: Decimal =
        st.controlling.values.iter().filter(|((o, y, _, el), _)| o == &r.sender && *y < fy && in_scope(el.as_str())).map(|(_, v)| v.local).sum();
    let settled_this_year: Decimal = st
        .controlling
        .settled_credits
        .iter()
        .filter(|((o, y, _, el), _)| o == &r.sender && *y == fy && in_scope(el.as_str()))
        .map(|(_, v)| v.local)
        .sum();
    let prior_open = prior_balance + settled_this_year;
    let prior = if total.is_zero() || prior_open <= Decimal::ZERO || total <= Decimal::ZERO {
        Decimal::ZERO
    } else {
        share(l, prior_open.min(total), total, dl)?
    };
    let excluded = crate::projects::invest::area_exclusions(cfg, &r.sender);
    // The acquisition's offsetting line is dropped below; an automatic-only settlement account
    // cannot be entered as an offset, so the register's clearing account stands in for it.
    let offset = if crate::engine::account(cfg, &profile.external_account)?.automatic_only {
        crate::assets::Offset::Clearing
    } else {
        crate::assets::Offset::Account(profile.external_account.clone())
    };
    let mut lines = Vec::new();
    let mut values = Vec::new();
    let mut group_left = g;
    let portions = [(prior, Some(crate::assets::calc::period_end(cfg, fy - 1, 12))), (l - prior, None)];
    let n = portions.iter().filter(|(a, _)| !a.is_zero()).count();
    let mut done = 0;
    for (amount, value_date) in portions {
        if amount.is_zero() {
            continue;
        }
        let mut area_amounts = BTreeMap::new();
        if let Some((elements, areas)) = &excluded {
            let (left_out, open) = crate::projects::invest::open_share(st, &r.sender, profile, elements, &in_scope)?;
            let part = if open.is_zero() { Decimal::ZERO } else { share(amount, left_out.min(open), open, dl)? };
            for a in areas {
                area_amounts.insert(a.clone(), amount - part);
            }
        }
        let acq = crate::assets::Acquisition {
            asset: asset.to_string(),
            date: r.date,
            value_date,
            ttype: None,
            currency: cfg.local_currency.clone(),
            amount,
            offset: offset.clone(),
            quantity: None,
            area_amounts,
            accumulated: None,
            orig_date: None,
            tax: Vec::new(),
            reason: None,
            reference: None,
            text: String::new(),
        };
        let d = crate::assets::post::acquisition(cfg, st, &acq)?;
        done += 1;
        let portion_group = if done == n { group_left } else { share(g, amount, l, dg)? };
        group_left -= portion_group;
        // The asset side only: the sender is credited by the settlement itself.
        let kept: Vec<Line> = d.lines.into_iter().filter(|x| x.role == LineRole::Asset && x.asset.is_some()).collect();
        let k = kept.len();
        let mut left = portion_group;
        for (i, mut x) in kept.into_iter().enumerate() {
            x.group = if i + 1 == k { left } else { share(portion_group, x.local, amount, dg)? };
            left -= x.group;
            lines.push(x);
        }
        values.extend(d.assets.map(|a| a.values).unwrap_or_default());
    }
    Ok((lines, values))
}
