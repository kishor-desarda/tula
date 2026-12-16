//! Actual costs on maintenance orders (MNT-005, MNT-030, MNT-031, MNT-035..MNT-038, MNT-071..MNT-077,
//! MNT-086): component issues and returns, confirmations of own labour, receipts of refurbished
//! spares and warranty claims.

use super::*;
use crate::controlling::{ControllingEvent, ControllingKind, ControllingRecord};
use crate::engine::{new_line, round_to, translate};

fn movements(cfg: &Config) -> R<&MaintMovements> {
    cfg.maint.movements.as_ref().ok_or_else(|| rule("", "no maintenance movement types configured"))
}

/// Charge the offsetting (consumption) lines of a goods movement to the order.
fn charge_order(d: &mut Draft, order: &str) {
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Offsetting) {
        l.cost_center = None;
        l.controlling = Some(ControllingAssign::order(order));
    }
}

fn goods(movement_type: &str, date: Date, material: &str, plant: &str, quantity: Decimal, value: Option<Decimal>) -> GoodsMovement {
    GoodsMovement {
        movement_type: movement_type.to_string(),
        date,
        material: material.to_string(),
        plant: plant.to_string(),
        quantity,
        value,
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    }
}

/// Issue of a spare to an order or its return (MNT-030, MNT-031). A return never exceeds what
/// was issued to the order (all valuation types of the material: a worn part received back as
/// "to be repaired" is a return of the part replaced, MNT-071).
pub(super) fn movement(cfg: &Config, st: &State, x: &ComponentMove, ret: bool) -> R<Draft> {
    let o = order(st, &x.order)?;
    let mv = movements(cfg)?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if let Some(rf) = o.refurbishment.as_ref().filter(|rf| rf.material == x.material && !ret) {
        if x.plant != crate::valuation::type_key(&rf.plant, &rf.issue_type) {
            return Err(rule(x.order.clone(), "a refurbishment order issues the spare in its issue valuation type"));
        }
    }
    if ret && x.quantity > st.maint.issued_of(&x.order, &x.material) {
        return Err(rule(x.order.clone(), "more is returned than was issued to the order"));
    }
    if let Some(eq) = &x.equipment {
        let e = object(cfg, eq)?;
        if e.kind != ObjectKind::Equipment || e.material.as_deref() != Some(x.material.as_str()) {
            return Err(rule(eq.clone(), "the equipment is not a serialised spare of this material"));
        }
        if x.quantity != Decimal::ONE {
            return Err(rule(eq.clone(), "a serialised spare moves one at a time"));
        }
        match (ret, st.maint.serials.get(eq)) {
            (false, Some(_)) => return Err(rule(eq.clone(), "the serialised spare is not in stock")),
            (true, o) if o != Some(&x.order) => return Err(rule(eq.clone(), "the serialised spare was not issued to this order")),
            _ => {}
        }
    }
    let mt = if ret { &mv.ret } else { &mv.issue };
    let mut d = crate::materials::movement(cfg, st, &goods(mt, x.date, &x.material, &x.plant, x.quantity, None))?;
    charge_order(&mut d, &x.order);
    d.controlling = Some(ControllingRecord::new(ControllingKind::Movement));
    d.text = format!("{} {} {} x {} order {}", if ret { "Return" } else { "Issue" }, x.material, x.plant, x.quantity, x.order);
    let q = if ret { -x.quantity } else { x.quantity };
    push(&mut d, MaintEvent::Issued { order: x.order.clone(), material: x.material.clone(), quantity: q, equipment: x.equipment.clone() });
    Ok(d)
}

/// Confirmation of own labour (MNT-035): hours x activity price debit the order and credit the
/// performing cost centre (ledger lines only across profit centres); components used are
/// issued in the same document (MNT-038); a final confirmation sets the order technically
/// complete (MNT-037).
pub(super) fn confirm(cfg: &Config, st: &State, x: &Confirm) -> R<Draft> {
    order(st, &x.order)?;
    let a = crate::controlling::alloc::ActivityAllocation {
        date: x.date,
        cost_center: x.cost_center.clone(),
        activity: x.activity.clone(),
        receiver: Obj::order(&x.order),
        quantity: x.hours,
    };
    if x.hours > crate::engine::MAX_AMOUNT {
        return Err(Rejection::Overflow);
    }
    let mut d = crate::controlling::alloc::activity_allocation(cfg, st, &a)?;
    // One movement per material and plant: stock is checked for the document's total.
    let mut used: BTreeMap<(String, String), Decimal> = BTreeMap::new();
    for c in &x.components {
        if c.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let q = used.entry((c.material.clone(), c.plant.clone())).or_default();
        *q = q.checked_add(c.quantity).ok_or(Rejection::Overflow)?;
    }
    for ((material, plant), quantity) in used {
        let m = ComponentMove { order: x.order.clone(), date: x.date, material, plant, quantity, equipment: None };
        let g = movement(cfg, st, &m, false)?;
        d.lines.extend(g.lines);
        d.stock.extend(g.stock);
        d.material_movement = true;
        for e in g.maint.map(|r| r.events).unwrap_or_default() {
            push(&mut d, e);
        }
    }
    if x.final_confirmation {
        if let Some(rec) = d.controlling.as_mut() {
            rec.events.push(ControllingEvent::Status { object: Obj::order(&x.order), action: StatusAction::TechnicallyComplete });
        }
    }
    d.text = format!("Confirmation {} h {} {} order {}", x.hours, x.cost_center, x.activity, x.order);
    push(
        &mut d,
        MaintEvent::Confirmed {
            order: x.order.clone(),
            cost_center: x.cost_center.clone(),
            activity: x.activity.clone(),
            hours: x.hours,
            final_confirmation: x.final_confirmation,
        },
    );
    Ok(d)
}

/// Receipt of refurbished spares from a refurbishment order into the receipt valuation type
/// (MNT-074): no value passes from the order. The receipt is valued at the receiving type's own
/// current price (its standard price, else its moving price, else its last price) and credits
/// the order with that value; what is left on the order settles to the material later
/// (MNT-075, stock by coverage, the rest to price differences). The quantity not received stays
/// scrapped on the order (MNT-076).
pub(super) fn refurb_receipt(cfg: &Config, st: &State, x: &RefurbReceipt) -> R<Draft> {
    let o = order(st, &x.order)?;
    let rf = o.refurbishment.as_ref().ok_or_else(|| rule(x.order.clone(), "not a refurbishment order"))?;
    let mt = movements(cfg)?.receipt.clone().ok_or_else(|| rule(x.order.clone(), "no receipt movement for refurbishment configured"))?;
    if x.quantity <= Decimal::ZERO {
        return Err(Rejection::NotPositive("quantity"));
    }
    if st.maint.last_received.contains_key(&x.order) {
        return Err(rule(x.order.clone(), "the last receipt of the order was posted"));
    }
    let issued = st.maint.issued_of(&x.order, &rf.material);
    let received = st.maint.received.get(&x.order).map(|r| r.0).unwrap_or_default();
    let open = issued.checked_sub(received).ok_or(Rejection::Overflow)?;
    if x.quantity > open {
        return Err(rule(x.order.clone(), "more is received than was issued for refurbishment"));
    }
    let key = crate::valuation::type_key(&rf.plant, &rf.receipt_type);
    let dl = crate::controlling::dl(cfg)?;
    let value = if crate::engine::standard_price(cfg, st, &rf.material, &key)?.is_some() {
        None
    } else {
        let have = st.stock_of(&rf.material, &key);
        let price = crate::valuation::unit_price(cfg, st, &rf.material, &key, &have)?
            .filter(|p| *p > Decimal::ZERO)
            .ok_or_else(|| rule(x.order.clone(), "the refurbished valuation type has no price to value the receipt"))?;
        Some(round_to(crate::engine::mul(price, x.quantity)?, dl))
    };
    let mut d = crate::materials::movement(cfg, st, &goods(&mt, x.date, &rf.material, &key, x.quantity, value))?;
    charge_order(&mut d, &x.order);
    d.controlling = Some(ControllingRecord::new(ControllingKind::Movement));
    let local: Decimal = d.lines.iter().filter(|l| l.role == LineRole::Stock).map(|l| l.local).sum();
    d.text = format!("Receipt of refurbished {} x {} from order {}", rf.material, x.quantity, x.order);
    push(&mut d, MaintEvent::Received { order: x.order.clone(), quantity: x.quantity, local, last: x.last });
    Ok(d)
}

/// Warranty claim on the vendor of the order's equipment (MNT-086): debit the vendor, credit
/// the order.
pub(super) fn warranty_claim(cfg: &Config, st: &State, x: &WarrantyClaim) -> R<Draft> {
    let o = order(st, &x.order)?;
    if x.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    crate::engine::check_scale(cfg, &cfg.local_currency, x.amount)?;
    let obj = o.object.as_deref().ok_or_else(|| rule(x.order.clone(), "the order has no technical object"))?;
    let w = object(cfg, obj)?.warranty.as_ref().ok_or_else(|| rule(obj, "the technical object has no vendor warranty"))?;
    if x.date > w.until {
        return Err(rule(obj, "the vendor warranty has expired"));
    }
    let vacc = cfg.partners.get(&w.vendor).and_then(|p| p.account.clone()).ok_or_else(|| Rejection::PartnerRequired(w.vendor.clone()))?;
    crate::engine::account(cfg, &x.account)?;
    let g = translate(cfg, x.amount, &cfg.local_currency, &cfg.group_currency, x.date)?;
    let mut v = new_line(LineRole::Vendor, vacc);
    v.partner = Some(w.vendor.clone());
    (v.doc, v.local, v.group) = (x.amount, x.amount, g);
    v.text = Some(format!("Warranty claim order {}", x.order));
    let mut c = new_line(LineRole::Entered, x.account.clone());
    c.controlling = Some(ControllingAssign::order(&x.order));
    (c.doc, c.local, c.group) = (-x.amount, -x.amount, -g);
    let mut d = Draft {
        doc_type: cfg.maint.claim_doc_type.clone().unwrap_or_else(|| "JE".to_string()),
        date: x.date,
        currency: cfg.local_currency.clone(),
        text: format!("Warranty claim on {} for order {}", w.vendor, x.order),
        lines: vec![v, c],
        ..Draft::default()
    };
    push(&mut d, MaintEvent::Claimed { order: x.order.clone(), vendor: w.vendor.clone(), amount: x.amount });
    Ok(d)
}
