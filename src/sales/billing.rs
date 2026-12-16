//! Sales orders, deliveries and billing (SAL-006 to SAL-015, SAL-029, SAL-034 to SAL-059): the
//! billing request prices the order (WP1), determines the sales accounts, posts one ledger
//! document with the customer line (payer, head office, terms, installments, value date,
//! payment method, cash-discount base), records billed quantities so nothing is billed twice,
//! and keeps a billing whose accounting fails with a status until it is released.

use super::plans;
use super::pricing::{price_order, sales_account, ConditionValue, Pricing};
use super::*;
use crate::engine::{account, fiscal, material, new_line, reversal_ext};
use std::collections::{BTreeMap, BTreeSet};

/// One order item (or part of it) to bill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pending {
    pub order: String,
    pub item: u32,
    pub delivery: Option<String>,
    pub quantity: Decimal,
    pub plan_index: Option<usize>,
    /// Share of the item value billed by a plan date (state).
    pub fraction: Decimal,
    /// Share of the order item's pricing billed here.
    pub scale: Decimal,
    /// Service period of the billed part (billing-related time-based recognition).
    pub service: Option<(Date, u32)>,
}

fn pending_of(b: &BilledItem) -> Pending {
    Pending {
        order: b.order.clone(),
        item: b.item,
        delivery: b.delivery.clone(),
        quantity: b.quantity,
        plan_index: b.plan_index,
        fraction: b.fraction,
        scale: b.scale,
        service: b.service,
    }
}

fn billed_of(p: &Pending, material: &str) -> BilledItem {
    BilledItem {
        order: p.order.clone(),
        item: p.item,
        material: material.to_string(),
        delivery: p.delivery.clone(),
        quantity: p.quantity,
        plan_index: p.plan_index,
        fraction: p.fraction,
        scale: p.scale,
        service: p.service,
        ..BilledItem::default()
    }
}

/// Errors after which a billing is kept with a status instead of being refused.
pub(crate) fn hold_reason(e: &Rejection) -> Option<HoldReason> {
    match e {
        Rejection::Sales(SalesRejection::NoSalesAccount { .. } | SalesRejection::NoAccrualAccount(_)) => Some(HoldReason::AccountError),
        Rejection::Sales(SalesRejection::NoPrice { .. }) => Some(HoldReason::PricingError),
        Rejection::Sales(SalesRejection::ExportDataMissing(_)) => Some(HoldReason::ExportData),
        Rejection::Sales(SalesRejection::PostingBlocked) => Some(HoldReason::Blocked),
        Rejection::Sales(SalesRejection::NoAuthority(_)) => Some(HoldReason::Authority),
        _ => None,
    }
}

fn billing_type<'a>(cfg: &'a Config, t: &str) -> R<&'a BillingType> {
    cfg.sales.billing_types.get(t).ok_or_else(|| unknown("billing type", t))
}

fn customer_partner<'a>(cfg: &'a Config, c: &str) -> R<&'a Partner> {
    match cfg.partners.get(c) {
        Some(p) if p.kind == AccountKind::Customer => Ok(p),
        _ => Err(unknown("customer", c)),
    }
}

fn record_doc_type(cfg: &Config) -> R<String> {
    if cfg.sales.record_doc_type.is_empty() {
        return Err(sales_err(SalesRejection::NotConfigured("record document type")));
    }
    Ok(cfg.sales.record_doc_type.clone())
}

fn order_items(o: &SalesOrder, item: u32) -> R<&OrderItem> {
    o.items.iter().find(|i| i.item == item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: String::new(), item }))
}

fn tax_of(cfg: &Config, code: Option<&str>, net: Decimal, dp: u32, date: Date) -> R<Vec<TaxPart>> {
    match code {
        // Zero-rated and exempt codes keep their (zero) tax items for the return.
        Some(c) if !net.is_zero() => super::taxes::parts(cfg, c, net, dp, date),
        _ => Ok(Vec::new()),
    }
}

/// GST document kind of a billing category (credit and debit notes; invoices by the codes).
fn doc_kind_of(c: Category) -> Option<crate::tax::GstDocKind> {
    match c {
        Category::CreditMemo | Category::Returns => Some(crate::tax::GstDocKind::CreditNote),
        Category::DebitMemo => Some(crate::tax::GstDocKind::DebitNote),
        _ => None,
    }
}

// ---------------------------------------------------------------- orders

/// Sales order (also credit / debit memo request and returns order): priced at the order
/// date, credit checked (SAL-118), recorded without ledger lines.
pub(crate) fn order(cfg: &Config, st: &State, o: &SalesOrder) -> R<Draft> {
    // Structure headers exploded from their master bills of material (SAL-128).
    let exploded = super::bom::explode(cfg, o)?;
    let o = &exploded;
    if cfg.sales.order_doc_type.is_empty() {
        return Err(sales_err(SalesRejection::NotConfigured("order document type")));
    }
    customer_partner(cfg, &o.sold_to)?;
    let payer = o.payer.clone().unwrap_or_else(|| o.sold_to.clone());
    customer_partner(cfg, &payer)?;
    let one_time = crate::items::control(cfg, Some(&payer)).is_some_and(|c| c.one_time);
    match &o.one_time {
        None if one_time => {
            return Err(Rejection::OneTimeData { partner: payer, reason: "a one-time account needs the partner's name and address on the item" })
        }
        Some(ot) if !one_time || ot.name.trim().is_empty() => {
            let reason = if one_time { "name missing" } else { "not a one-time account" };
            return Err(Rejection::OneTimeData { partner: payer, reason });
        }
        _ => {}
    }
    if o.items.is_empty() {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    let mut seen = BTreeSet::new();
    for i in &o.items {
        if !seen.insert(i.item) {
            return Err(sales_err(SalesRejection::UnknownItem { order: String::new(), item: i.item }));
        }
        if i.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        item_category(cfg, &i.category)?;
        material(cfg, &i.material)?;
    }
    // Sales bill of material: components belong to a header item (SAL-123).
    super::bom::check_order(cfg, o)?;
    if let Some(r) = &o.reference_invoice {
        billing_record(st, r)?;
    }
    let dd = decimals(cfg, &o.currency)?;
    let fx = Fx::new(cfg, &cfg.sales.order_doc_type, &o.currency, o.date, o.fixed_rate)?;
    let (pricing, incomplete) = match price_order(cfg, st, o, o.date, &[]) {
        Ok(p) => (Some(p), false),
        Err(e) if hold_reason(&e).is_some() => (None, true),
        Err(e) => return Err(e),
    };
    let mut values = Vec::with_capacity(o.items.len());
    let mut total = Decimal::ZERO;
    for i in &o.items {
        let Some(pi) = pricing.as_ref().and_then(|p| p.item(i.item)) else {
            values.push(ItemValue {
                item: i.item,
                gross_local: Decimal::ZERO,
                net_doc: Decimal::ZERO,
                net_local: Decimal::ZERO,
                accounts: Vec::new(),
            });
            continue;
        };
        let net = pi.net();
        let code = super::taxes::item_code(cfg, o, i)?;
        let tax: Decimal = super::taxes::charged(&tax_of(cfg, code.as_deref(), net, dd, o.date)?);
        let gross_local = fx.local(net + tax)?;
        let net_local = fx.local(net)?;
        let mut accounts = Vec::new();
        if item_category(cfg, &i.category)?.recognition == Recognition::Progress {
            for c in pi.conditions.iter().filter(|c| !c.statistical && !c.value.is_zero()) {
                let key = c.account_key.as_deref().unwrap_or("-");
                let acc = sales_account(cfg, key, &payer, &i.material, o.sales_org.as_deref())?.account.clone();
                accounts.push((acc, fx.local(c.value)?));
            }
        }
        total += gross_local;
        values.push(ItemValue { item: i.item, gross_local, net_doc: net, net_local, accounts });
    }
    let mut messages = Vec::new();
    let mut credit_block = false;
    if o.kind == OrderKind::Standard {
        if let Some((exposure, limit)) = credit::blocked(cfg, st, &payer, total)? {
            credit_block = true;
            messages.push(crate::engine::engine_message(
                "SAL-118",
                format!("order blocked by credit management: exposure {exposure} over limit {limit}"),
            ));
        }
    }
    if incomplete {
        messages.push(crate::engine::engine_message("SAL-008", "pricing incomplete".to_string()));
    }
    Ok(Draft {
        doc_type: cfg.sales.order_doc_type.clone(),
        date: o.date,
        currency: o.currency.clone(),
        text: format!("{:?} for {}", o.kind, o.sold_to),
        reference: o.customer_reference.clone(),
        messages,
        sales: Some(SalesRecord::Order(Box::new(OrderRecord { order: o.clone(), values, credit_block, incomplete }))),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- deliveries

/// Delivery (and returns delivery): goods movement per item by its item type's movement
/// type, delivered quantities recorded; credit-blocked orders are not delivered.
pub(crate) fn delivery(cfg: &Config, st: &State, d: &Delivery) -> R<Draft> {
    let os = st.sales.orders.get(&d.order).ok_or_else(|| unknown("order", &d.order))?;
    let orec = order_record(st, &d.order)?;
    if os.kind == OrderKind::Standard {
        credit::check_delivery(cfg, st, &d.order)?;
        // Letter of credit / payment guarantee (SAL-120).
        super::guarantee::check_delivery(cfg, st, d)?;
    }
    if d.items.is_empty() {
        return Err(Rejection::NotPositive("quantity"));
    }
    // A structure is delivered whole, in proportion (SAL-123).
    super::bom::check_delivery(cfg, st, d)?;
    let deferred_acc = cfg.sales.revenue.as_ref().and_then(|r| r.deferred_cost_account.clone());
    let mut lines = Vec::new();
    let mut stock = Vec::new();
    let mut doc_type: Option<String> = None;
    let mut items = Vec::with_capacity(d.items.len());
    let mut seen = BTreeSet::new();
    let mut seen_items = BTreeSet::new();
    let mut buckets = crate::logistics::LogisticsRecord::default();
    // Returns of periodic-average materials valued by reference to their issue (MAT-200).
    let mut returned: Vec<crate::materials_ext::wavg::ReturnRef> = Vec::new();
    for di in &d.items {
        let it = os.items.get(&di.item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: d.order.clone(), item: di.item }))?;
        // The open quantity is checked per line against the state: an item listed twice would
        // pass each check on its own and deliver past the ordered quantity.
        if !seen_items.insert(di.item) {
            return Err(sales_err(SalesRejection::DuplicateItem { order: d.order.clone(), item: di.item }));
        }
        if di.quantity <= Decimal::ZERO {
            return Err(Rejection::NotPositive("quantity"));
        }
        let open = it.ordered.checked_sub(it.delivered).ok_or(Rejection::Overflow)?;
        if di.quantity > open {
            return Err(sales_err(SalesRejection::OverDelivery { order: d.order.clone(), item: di.item, open }));
        }
        let oi = order_items(&orec.order, di.item)?;
        let cat = item_category(cfg, &it.category)?;
        let mut cost = (Decimal::ZERO, Decimal::ZERO);
        if cat.movement_type.is_some() || cat.special.is_some() {
            let plant = oi.plant.clone().or_else(|| d.plant.clone()).ok_or(Rejection::HeaderFieldRequired { field: "plant" })?;
            if !seen.insert((it.material.clone(), plant.clone())) {
                return Err(sales_err(SalesRejection::SameMaterialTwice(it.material.clone())));
            }
            // Returns valued at the original issue (SAL-097): the referenced invoice's delivery.
            let reference = if cat.value_by_reference {
                crate::special_stock::reference_issue(st, orec.order.reference_invoice.as_deref(), &it.material)
            } else {
                None
            };
            let referenced = reference.clone();
            let md = match cat.special {
                Some(sp) => {
                    let owner = format!("{}/{}", d.order, di.item);
                    crate::special_stock::sales_item(
                        cfg,
                        st,
                        sp,
                        &os.sold_to,
                        &owner,
                        &it.material,
                        &plant,
                        di.quantity,
                        d.date,
                        cat.movement_type.clone(),
                        reference,
                    )?
                }
                None => {
                    let value = match &reference {
                        Some(doc) => Some(crate::valuation::returned_value(cfg, st, doc, &it.material, &plant, di.quantity)?.0),
                        None => None,
                    };
                    let gm = GoodsMovement {
                        movement_type: cat.movement_type.clone().unwrap_or_default(),
                        date: d.date,
                        material: it.material.clone(),
                        plant: plant.clone(),
                        quantity: di.quantity,
                        value,
                        cost_center: None,
                        account: None,
                        to_plant: None,
                        reason: None,
                    };
                    crate::materials::movement(cfg, st, &gm)?
                }
            };
            if let Some(doc) = referenced.as_deref() {
                returned.extend(crate::materials_ext::wavg::returns_of(cfg, &md.stock, doc, &it.material));
            }
            // Returns into a stock type of their own (blocked returns stock, SAL-098).
            if let Some(t) = cat.stock_type {
                let q: Decimal = md.stock.iter().filter(|x| x.material == it.material).map(|x| x.quantity).sum();
                buckets.bucket(crate::logistics::StockKey::new(&it.material, &plant, "", t), q);
            }
            if let Some(r) = &md.logistics {
                for b in &r.stock {
                    buckets.bucket(b.key.clone(), b.quantity);
                }
            }
            if doc_type.as_ref().is_some_and(|t| *t != md.doc_type) {
                return Err(sales_err(SalesRejection::WrongCategory("issues and receipts in one delivery")));
            }
            doc_type = Some(md.doc_type.clone());
            for mut l in md.lines {
                if l.role == LineRole::Offsetting && deferred_acc.as_deref() == Some(l.account.as_str()) {
                    cost = (cost.0 + l.local, cost.1 + l.group);
                }
                l.assignment = Some(d.order.clone());
                super::segment::delivery_line(cfg, &mut l, &d.order, &orec.order, oi);
                lines.push(l);
            }
            stock.extend(md.stock);
        }
        items.push(DeliveredItem { item: di.item, quantity: di.quantity, deferred_cost: cost });
    }
    let material_movement = !stock.is_empty() || !buckets.is_empty();
    let doc_type = match doc_type {
        Some(t) => t,
        None => record_doc_type(cfg)?,
    };
    Ok(Draft {
        doc_type,
        date: d.date,
        currency: cfg.local_currency.clone(),
        text: format!("Delivery for {}", d.order),
        reference: Some(d.order.clone()),
        lines,
        stock,
        material_movement,
        sales: Some(SalesRecord::Delivery(DeliveryRecord { order: d.order.clone(), items })),
        logistics: if buckets.is_empty() { None } else { Some(Box::new(buckets)) },
        materials: if returned.is_empty() {
            None
        } else {
            Some(Box::new(crate::materials_ext::MaterialsRecord { returned_from: returned, ..crate::materials_ext::MaterialsRecord::default() }))
        },
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- billing requests

fn kind_fits(cat: Category, kind: OrderKind) -> bool {
    match cat {
        Category::Invoice | Category::ProForma | Category::DownPaymentRequest => kind == OrderKind::Standard,
        Category::CreditMemo => kind == OrderKind::CreditMemoRequest,
        Category::DebitMemo => kind == OrderKind::DebitMemoRequest,
        Category::Returns => kind == OrderKind::Returns,
        Category::Correction | Category::Cancellation => false,
    }
}

fn source_name(src: &Source) -> String {
    match src {
        Source::Order(o) | Source::Delivery(o) => o.clone(),
        Source::Plan { order, item, index } => format!("{order}/{item}/{index}"),
    }
}

/// What the sources still have to bill.
fn resolve(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType) -> R<Vec<Pending>> {
    let mut out = Vec::new();
    // Each source is resolved against the state: one listed twice would bill the same
    // quantity (or plan date) twice, so a request never names a reference twice.
    for (i, src) in req.sources.iter().enumerate() {
        if req.sources.iter().take(i).any(|x| x == src) {
            return Err(sales_err(SalesRejection::DuplicateSource(source_name(src))));
        }
    }
    for src in &req.sources {
        let order = match src {
            Source::Order(o) | Source::Plan { order: o, .. } => o.clone(),
            Source::Delivery(d) => st.sales.deliveries.get(d).ok_or_else(|| unknown("delivery", d))?.order.clone(),
        };
        let os = st.sales.orders.get(&order).ok_or_else(|| unknown("order", &order))?;
        if !kind_fits(bt.category, os.kind) {
            return Err(sales_err(SalesRejection::WrongCategory("billing type does not fit the order")));
        }
        if os.billing_block && bt.category != Category::ProForma {
            return Err(sales_err(SalesRejection::BillingBlocked(order)));
        }
        let scale = |it: &state::ItemState, q: Decimal| if q == it.ordered { Decimal::ONE } else { q / it.ordered };
        match src {
            Source::Order(_) => {
                for (no, it) in &os.items {
                    let cat = item_category(cfg, &it.category)?;
                    let order_related = cat.billing == BillingRelevance::Order
                        || cat.billing == BillingRelevance::ThirdParty
                        || (matches!(os.kind, OrderKind::CreditMemoRequest | OrderKind::DebitMemoRequest) && cat.billing != BillingRelevance::None);
                    // A third-party item bills what its supplier invoiced (SAL-106).
                    let open = if cat.billing == BillingRelevance::ThirdParty && os.kind == OrderKind::Standard {
                        it.supplied - it.billed
                    } else {
                        it.ordered - it.billed
                    };
                    if order_related && open > Decimal::ZERO {
                        out.push(Pending {
                            order: order.clone(),
                            item: *no,
                            delivery: None,
                            quantity: open,
                            plan_index: None,
                            fraction: Decimal::ZERO,
                            scale: scale(it, open),
                            service: None,
                        });
                    }
                }
            }
            Source::Delivery(dn) => {
                let ds = st.sales.deliveries.get(dn).ok_or_else(|| unknown("delivery", dn))?;
                for (no, (dq, bq)) in &ds.items {
                    let it = os.items.get(no).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: order.clone(), item: *no }))?;
                    if item_category(cfg, &it.category)?.billing != BillingRelevance::Delivery {
                        continue;
                    }
                    let open = *dq - *bq;
                    if open > Decimal::ZERO {
                        out.push(Pending {
                            order: order.clone(),
                            item: *no,
                            delivery: Some(dn.clone()),
                            quantity: open,
                            plan_index: None,
                            fraction: Decimal::ZERO,
                            scale: scale(it, open),
                            service: None,
                        });
                    }
                }
            }
            Source::Plan { item, index, .. } => out.push(plans::resolve(st, &order, *item, *index, req.date, bt.category)?),
        }
    }
    if out.is_empty() {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    // Different sources must not reach the same open quantity either.
    let mut refs = BTreeSet::new();
    for p in &out {
        if !refs.insert((p.order.as_str(), p.item, p.delivery.as_deref(), p.plan_index)) {
            let what = p.delivery.clone().unwrap_or_else(|| format!("{}/{}", p.order, p.item));
            return Err(sales_err(SalesRejection::DuplicateSource(what)));
        }
    }
    // Split criteria (SAL-054): one invoice never mixes payers, currencies or terms.
    let mut keys = BTreeSet::new();
    for p in &out {
        let o = &order_record(st, &p.order)?.order;
        keys.insert((
            o.payer.clone().unwrap_or_else(|| o.sold_to.clone()),
            o.currency.clone(),
            o.terms.clone(),
            o.sales_org.clone(),
            o.fixed_rate,
            o.value_date,
        ));
    }
    if keys.len() > 1 {
        return Err(sales_err(SalesRejection::BillingSplit("payer, currency, terms, sales unit, rate or value date differ")));
    }
    Ok(out)
}

/// Group billing sources into the invoices a collective run would create (SAL-054): one per
/// payer, currency, terms, sales unit, fixed rate and value date.
pub fn split(st: &State, sources: &[Source]) -> Vec<Vec<Source>> {
    let mut groups: BTreeMap<String, Vec<Source>> = BTreeMap::new();
    for s in sources {
        let order = match s {
            Source::Order(o) | Source::Plan { order: o, .. } => Some(o.clone()),
            Source::Delivery(d) => st.sales.deliveries.get(d).map(|x| x.order.clone()),
        };
        let key = order
            .and_then(|o| order_record(st, &o).ok())
            .map(|r| {
                let o = &r.order;
                format!(
                    "{:?}",
                    (o.payer.clone().unwrap_or_else(|| o.sold_to.clone()), &o.currency, &o.terms, &o.sales_org, o.fixed_rate, o.value_date)
                )
            })
            .unwrap_or_default();
        groups.entry(key).or_default().push(s.clone());
    }
    groups.into_values().collect()
}

/// Held billings waiting for release, with their status.
pub fn held_billings(st: &State) -> Vec<(String, HoldReason)> {
    st.sales.held.iter().filter(|(_, h)| h.released.is_none()).filter_map(|(n, h)| h.reason.map(|r| (n.clone(), r))).collect()
}

pub(crate) fn billing(cfg: &Config, st: &State, req: &BillingRequest, ctx: &Context) -> R<Draft> {
    let bt = billing_type(cfg, &req.billing_type)?;
    match bt.category {
        Category::Cancellation => return cancel(cfg, st, req, bt),
        Category::Correction => return correction(cfg, st, req, bt),
        _ => {}
    }
    if req.posting_date.is_some() {
        return Err(sales_err(SalesRejection::WrongCategory("a posting date is set by a release")));
    }
    let pending = resolve(cfg, st, req, bt)?;
    if bt.category == Category::DownPaymentRequest {
        return plans::request(cfg, st, req, bt, &pending);
    }
    if !bt.accounting || bt.category == Category::ProForma {
        return pro_forma(cfg, st, req, bt, &pending);
    }
    let payer = st.sales.orders.get(&pending.first().map(|p| p.order.clone()).unwrap_or_default()).map(|o| o.payer.clone()).unwrap_or_default();
    // Credit check at billing (SAL-118): released orders pass.
    if matches!(bt.category, Category::Invoice | Category::DebitMemo) && !bt.cash && req.card.is_none() {
        let released = pending.iter().all(|p| st.sales.orders.get(&p.order).is_some_and(|o| o.credit_released.is_some()));
        if !released {
            if let Some((exposure, limit)) = credit::blocked(cfg, st, &payer, Decimal::ZERO)? {
                return Err(sales_err(SalesRejection::CreditBlocked { customer: payer, exposure, limit }));
            }
        }
    }
    match build(cfg, st, req, bt, &pending, ctx, None) {
        Ok(d) => Ok(d),
        Err(e) => match hold_reason(&e) {
            Some(reason) if bt.hold_on_error => hold(cfg, st, req, &pending, reason, &e, &payer),
            _ => Err(e),
        },
    }
}

/// Keep the billing (number, items, status) without accounting (SAL-006 to SAL-010).
fn hold(cfg: &Config, st: &State, req: &BillingRequest, pending: &[Pending], reason: HoldReason, e: &Rejection, payer: &str) -> R<Draft> {
    if cfg.sales.held_doc_type.is_empty() {
        return Err(e.clone());
    }
    let mut value = Decimal::ZERO;
    let mut items = Vec::with_capacity(pending.len());
    for p in pending {
        let it = st.sales.orders.get(&p.order).and_then(|o| o.items.get(&p.item));
        if let Some(it) = it {
            let share = if p.plan_index.is_some() { p.fraction } else { p.scale };
            value += round_to(it.gross_local * share, decimals(cfg, &cfg.local_currency)?);
            items.push(billed_of(p, &it.material));
        }
    }
    Ok(Draft {
        doc_type: cfg.sales.held_doc_type.clone(),
        date: req.date,
        currency: cfg.local_currency.clone(),
        text: format!("Billing {} held: {reason:?}", req.billing_type),
        messages: vec![crate::engine::engine_message("SAL-006", format!("billing held for accounting: {e:?}"))],
        sales: Some(SalesRecord::Held(Box::new(HeldRecord {
            request: req.clone(),
            reason,
            error: format!("{e:?}"),
            payer: payer.to_string(),
            value,
            items,
        }))),
        ..Draft::default()
    })
}

/// Post a held billing (SAL-012): on the billing date unless another date is given; refused
/// (and still held) while anything is wrong, e.g. the period is closed.
pub(crate) fn release(cfg: &Config, st: &State, r: &ReleaseBilling, ctx: &Context) -> R<Draft> {
    if !st.sales.held.get(&r.billing).is_some_and(|h| h.released.is_none()) {
        return Err(sales_err(SalesRejection::NotHeld(r.billing.clone())));
    }
    let Some(SalesRecord::Held(rec)) = st.documents.get(&r.billing).and_then(|d| d.sales.as_deref()) else {
        return Err(sales_err(SalesRejection::NotHeld(r.billing.clone())));
    };
    let mut req = rec.request.clone();
    req.posting_date = r.date;
    req.export.extend(r.export.clone());
    if let Some(d) = r.date {
        if d < req.date {
            return Err(Rejection::ReversalBeforeOriginal { original: req.date });
        }
    }
    let bt = billing_type(cfg, &req.billing_type)?;
    let pending: Vec<Pending> = rec.items.iter().map(pending_of).collect();
    build(cfg, st, &req, bt, &pending, ctx, Some(r.billing.clone()))
}

/// Approve a memo request or release a credit block.
pub(crate) fn change(cfg: &Config, st: &State, c: &SalesChange) -> R<Draft> {
    let (order, date, rec) = match c {
        SalesChange::ReleaseBillingBlock { order, date, user } => {
            let os = st.sales.orders.get(order).ok_or_else(|| unknown("order", order))?;
            if !os.billing_block {
                return Err(Rejection::NothingToChange);
            }
            (order, *date, SalesRecord::ReleaseBillingBlock { order: order.clone(), user: user.clone() })
        }
        SalesChange::ReleaseCredit { order, date, user } => {
            let os = st.sales.orders.get(order).ok_or_else(|| unknown("order", order))?;
            if !os.credit_block || os.credit_released.is_some() {
                return Err(Rejection::NothingToChange);
            }
            let value = os.items.values().map(|i| i.gross_local).sum();
            (order, *date, SalesRecord::ReleaseCredit { order: order.clone(), user: user.clone(), value })
        }
    };
    Ok(Draft {
        doc_type: record_doc_type(cfg)?,
        date,
        currency: cfg.local_currency.clone(),
        text: format!("Release of {order}"),
        reference: Some(order.clone()),
        sales: Some(rec),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- valuation of billed items

pub(crate) struct Valued {
    pub p: Pending,
    pub material: String,
    pub tax_code: Option<String>,
    pub conditions: Vec<ConditionValue>,
    pub net: Decimal,
    pub tax: Vec<TaxPart>,
    /// Value that earns no cash discount.
    pub excluded: Decimal,
}

pub(crate) struct Priced {
    pub items: Vec<Valued>,
    pub pricing_date: Date,
    pub rounding: Option<RoundingRule>,
}

/// Price each order at the pricing date of the billing type and take the billed share of
/// every element; tax on the billed net value.
pub(crate) fn value(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType, pending: &[Pending]) -> R<Priced> {
    let mut by_order: BTreeMap<String, Pricing> = BTreeMap::new();
    let mut out = Vec::with_capacity(pending.len());
    let mut rounding = None;
    let mut pricing_date = req.date;
    for p in pending {
        let orec = order_record(st, &p.order)?;
        let o = &orec.order;
        let date = match bt.pricing {
            PricingDate::Order => o.date,
            PricingDate::Billing => req.date,
        };
        pricing_date = date;
        if !by_order.contains_key(&p.order) {
            by_order.insert(p.order.clone(), price_order(cfg, st, o, date, &req.corrections)?);
        }
        let pr = by_order.get(&p.order).ok_or_else(|| Rejection::Internal("pricing".into()))?;
        if rounding.is_none() {
            rounding = pr.rounding.clone();
        }
        let oi = order_items(o, p.item)?;
        let cat = item_category(cfg, &oi.category)?;
        let dd = decimals(cfg, &o.currency)?;
        let conditions: Vec<ConditionValue> = match pr.item(p.item) {
            Some(pi) if !pi.free => pi
                .conditions
                .iter()
                .map(|c| {
                    Ok(ConditionValue { value: if p.scale == Decimal::ONE { c.value } else { round_to(mul(c.value, p.scale)?, dd) }, ..c.clone() })
                })
                .collect::<R<Vec<_>>>()?,
            _ => Vec::new(),
        };
        let net: Decimal = conditions.iter().filter(|c| !c.statistical).map(|c| c.value).sum();
        let code = super::taxes::item_code(cfg, o, oi)?;
        if let Some(c) = &code {
            super::taxes::check_lut(cfg, c, o)?;
        }
        let tax = tax_of(cfg, code.as_deref(), net, dd, req.date)?;
        let excluded = if cat.no_cash_discount {
            net + super::taxes::charged(&tax)
        } else {
            conditions.iter().filter(|c| !c.statistical && c.no_cash_discount).map(|c| c.value).sum()
        };
        out.push(Valued { p: p.clone(), material: oi.material.clone(), tax_code: code, conditions, net, tax, excluded });
    }
    Ok(Priced { items: out, pricing_date, rounding })
}

fn pro_forma(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType, pending: &[Pending]) -> R<Draft> {
    let v = value(cfg, st, req, bt, pending)?;
    let first = pending.first().ok_or(sales_err(SalesRejection::NothingToBill))?;
    let o = &order_record(st, &first.order)?.order;
    let net: Decimal = v.items.iter().map(|x| x.net).sum();
    let tax: Decimal = v.items.iter().map(|x| super::taxes::charged(&x.tax)).sum();
    let items = v
        .items
        .iter()
        .map(|x| BilledItem { conditions: x.conditions.clone(), net: x.net, tax_code: x.tax_code.clone(), ..billed_of(&x.p, &x.material) })
        .collect();
    Ok(Draft {
        doc_type: bt.doc_type.clone(),
        date: req.date,
        currency: o.currency.clone(),
        text: format!("Pro forma for {}", first.order),
        reference: o.customer_reference.clone(),
        sales: Some(SalesRecord::Billing(Box::new(BillingRecord {
            billing_type: req.billing_type.clone(),
            category: Category::ProForma,
            date: req.date,
            payer: o.payer.clone().unwrap_or_else(|| o.sold_to.clone()),
            sold_to: o.sold_to.clone(),
            branch: None,
            currency: o.currency.clone(),
            items,
            net,
            tax,
            gross: net + tax,
            from_held: None,
            dp_settled: Vec::new(),
            reference: None,
            pricing_date: v.pricing_date,
            pricing_rate: None,
            ledger_rate: None,
            card_authorisation: None,
        }))),
        ..Draft::default()
    })
}

// ---------------------------------------------------------------- posting

type Amt3 = (Decimal, Decimal, Decimal);
type Accounts = Vec<(String, Decimal, Decimal)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Revenue element of a valued item (index).
    Rev(usize),
    Other,
}

struct Lines<'a> {
    fx: Fx<'a>,
    lines: Vec<Line>,
    kinds: Vec<Kind>,
}

impl Lines<'_> {
    fn push(&mut self, kind: Kind, role: LineRole, account: &str, doc: Decimal, text: Option<String>) -> R<()> {
        if doc.is_zero() {
            return Ok(());
        }
        let mut l = new_line(role, account.to_string());
        self.fx.fill(&mut l, doc)?;
        l.text = text;
        self.lines.push(l);
        self.kinds.push(kind);
        Ok(())
    }
    fn rev_indexes(&self, item: usize) -> Vec<usize> {
        self.kinds.iter().enumerate().filter(|(_, k)| **k == Kind::Rev(item)).map(|(i, _)| i).collect()
    }
}

/// Take the share `f` of the revenue lines `idx` off them (spread per currency); returns the
/// share's totals and its revenue accounts.
fn take(lines: &mut [Line], idx: &[usize], f: Decimal, dd: u32, dl: u32, dg: u32) -> R<(Amt3, Accounts)> {
    let get = |i: &usize| lines.get(*i).cloned();
    let sel: Vec<Line> = idx.iter().filter_map(get).collect();
    let tot = |g: fn(&Line) -> Decimal| sel.iter().map(g).sum::<Decimal>();
    let (td, tl, tg) = (tot(|l| l.doc), tot(|l| l.local), tot(|l| l.group));
    let part = if f == Decimal::ONE { (td, tl, tg) } else { (round_to(mul(td, f)?, dd), round_to(mul(tl, f)?, dl), round_to(mul(tg, f)?, dg)) };
    let sd = spread(part.0, &sel.iter().map(|l| l.doc).collect::<Vec<_>>(), dd)?;
    let sl = spread(part.1, &sel.iter().map(|l| l.local).collect::<Vec<_>>(), dl)?;
    let sg = spread(part.2, &sel.iter().map(|l| l.group).collect::<Vec<_>>(), dg)?;
    let mut accounts: Vec<(String, Decimal, Decimal)> = Vec::new();
    for (k, i) in idx.iter().enumerate() {
        let (a, b, c) = (sd.get(k).copied().unwrap_or_default(), sl.get(k).copied().unwrap_or_default(), sg.get(k).copied().unwrap_or_default());
        if let Some(l) = lines.get_mut(*i) {
            l.doc -= a;
            l.local -= b;
            l.group -= c;
            match accounts.iter_mut().find(|x| x.0 == l.account) {
                Some(x) => {
                    x.1 += b;
                    x.2 += c;
                }
                None => accounts.push((l.account.clone(), b, c)),
            }
        }
    }
    Ok((part, accounts))
}

/// Billing document lines and record (SAL-001 to SAL-003, SAL-014, SAL-015, SAL-029, SAL-034 to
/// SAL-039, SAL-048, SAL-049, SAL-051 to SAL-053, SAL-058, SAL-059, SAL-064, SAL-065, SAL-073 to SAL-078,
/// SAL-081, SAL-115, SAL-116).
fn build(
    cfg: &Config,
    st: &State,
    req: &BillingRequest,
    bt: &BillingType,
    pending: &[Pending],
    ctx: &Context,
    from_held: Option<String>,
) -> R<Draft> {
    let first = pending.first().ok_or(sales_err(SalesRejection::NothingToBill))?;
    let orec = order_record(st, &first.order)?;
    let o = &orec.order;
    let sold_to = o.sold_to.clone();
    let payer = o.payer.clone().unwrap_or_else(|| sold_to.clone());
    let cur = o.currency.as_str();
    // Accounting transfer checks (WP3): authority, foreign-trade data, posting block.
    if let Some(g) = &bt.authority {
        if !ctx.groups.contains(g) {
            return Err(sales_err(SalesRejection::NoAuthority(g.clone())));
        }
    }
    for f in &bt.export_fields {
        let filled = |m: &BTreeMap<String, String>| m.get(f).is_some_and(|v| !v.trim().is_empty());
        if !filled(&o.export) && !filled(&req.export) {
            return Err(sales_err(SalesRejection::ExportDataMissing(f.clone())));
        }
    }
    if bt.posting_block && from_held.is_none() {
        return Err(sales_err(SalesRejection::PostingBlocked));
    }
    let priced = value(cfg, st, req, bt, pending)?;
    let s = bt.category.sign();
    let (dd, dl, dg) = (decimals(cfg, cur)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let typed = if bt.rate_source == RateSource::Order { o.fixed_rate } else { None };
    let fx = Fx::new(cfg, &bt.doc_type, cur, req.date, typed)?;
    let ledger_rate = if cur == cfg.local_currency {
        None
    } else {
        Some(typed.map_or_else(|| crate::engine::factor(cfg, fx.rt, cur, &cfg.local_currency, req.date), Ok)?)
    };
    let pricing_rate =
        if cur == cfg.local_currency { None } else { Some(crate::engine::factor(cfg, fx.rt, cur, &cfg.local_currency, priced.pricing_date)?) };
    let mut b = Lines { fx: fx.clone(), lines: Vec::new(), kinds: Vec::new() };
    let mut taxes = super::taxes::TaxAcc::default();
    let mut records: Vec<BilledItem> = Vec::with_capacity(priced.items.len());
    let org = o.sales_org.as_deref();
    let (mut net_total, mut excluded) = (Decimal::ZERO, Decimal::ZERO);
    for (k, v) in priced.items.iter().enumerate() {
        let first_line = b.lines.len();
        let mut rebates = Vec::new();
        for c in &v.conditions {
            if !c.statistical && !c.value.is_zero() {
                let key = c.account_key.as_deref().unwrap_or("-");
                let rule = sales_account(cfg, key, &payer, &v.material, org)?;
                b.push(Kind::Rev(k), LineRole::Sales, &rule.account, -s * c.value, Some(c.condition.clone()))?;
            }
            if let Some(ak) = &c.accrual_key {
                let rule = sales_account(cfg, ak, &payer, &v.material, org)?;
                let acc = rule.accrual_account.as_deref().ok_or_else(|| sales_err(SalesRejection::NoAccrualAccount(ak.clone())))?;
                b.push(Kind::Other, LineRole::Sales, &rule.account, s * c.value, Some(c.condition.clone()))?;
                b.push(Kind::Other, LineRole::Sales, acc, -s * c.value, Some(c.condition.clone()))?;
            }
        }
        // Rebate accruals with every invoice (SAL-081).
        if matches!(bt.category, Category::Invoice | Category::DebitMemo | Category::CreditMemo | Category::Returns) {
            for (id, ag) in rebates::accruing(cfg, st, &payer, &v.material, req.date) {
                let amount = round_to(mul(v.net, ag.accrual_pct)? / Decimal::ONE_HUNDRED, dd);
                if amount.is_zero() {
                    continue;
                }
                let rule = sales_account(cfg, &ag.account_key, &payer, &v.material, org)?;
                let acc = rule.accrual_account.as_deref().ok_or_else(|| sales_err(SalesRejection::NoAccrualAccount(ag.account_key.clone())))?;
                b.push(Kind::Other, LineRole::Sales, &rule.account, s * amount, Some(format!("rebate {id}")))?;
                b.push(Kind::Other, LineRole::Sales, acc, -s * amount, Some(format!("rebate {id}")))?;
                rebates.push(RebateDelta { agreement: id.clone(), accrual: s * fx.local(amount)? });
            }
        }
        // Material, plant and profitability segment of the item's lines (SAL-005).
        if let Ok(r) = order_record(st, &v.p.order) {
            if let Ok(oi) = order_items(&r.order, v.p.item) {
                let n = b.lines.len();
                if let Some(sl) = b.lines.get_mut(first_line..n) {
                    super::segment::billing_lines(cfg, sl, &v.p.order, &r.order, oi);
                }
            }
        }
        // Profit centre of the item's lines from the material (plant view), SAL-005.
        if !cfg.dims.is_empty() {
            let plant = order_record(st, &v.p.order).ok().and_then(|r| order_items(&r.order, v.p.item).ok().and_then(|i| i.plant.clone()));
            let pc = crate::dims::derive::material_profit_center(cfg, &v.material, plant.as_deref());
            for l in b.lines.iter_mut().skip(first_line) {
                if l.profit_center.is_none() {
                    l.profit_center = pc.clone();
                }
            }
        }
        taxes.add(&v.tax, s);
        net_total += v.net;
        excluded += v.excluded;
        records.push(BilledItem {
            conditions: v.conditions.clone(),
            net: v.net,
            tax_code: v.tax_code.clone(),
            rebates,
            ..billed_of(&v.p, &v.material)
        });
    }
    let tax_total: Decimal = s * taxes.total();
    let (tax_lines, mut tax_items) = taxes.emit(cfg, &fx, req.date, doc_kind_of(bt.category))?;
    for l in tax_lines {
        b.lines.push(l);
        b.kinds.push(Kind::Other);
    }
    let mut gross = net_total + tax_total;
    if let Some(rr) = &priced.rounding {
        if rr.unit > Decimal::ZERO {
            let rounded = round_to(gross / rr.unit, 0) * rr.unit;
            let diff = round_to(rounded - gross, dd);
            if !diff.is_zero() {
                let mat = priced.items.first().map(|v| v.material.clone()).unwrap_or_default();
                let rule = sales_account(cfg, &rr.account_key, &payer, &mat, org)?;
                b.push(Kind::Other, LineRole::Sales, &rule.account, -s * diff, Some("rounding".into()))?;
                gross = rounded;
            }
        }
    }

    // Down payments of the orders deducted in the final invoice (SAL-064, SAL-065): each
    // advance keeps its own rate; the advanced part of revenue is at the advance rate.
    let mut dps = Vec::new();
    if req.clear_down_payments {
        if bt.category != Category::Invoice {
            return Err(sales_err(SalesRejection::WrongCategory("down payments are cleared by invoices")));
        }
        let orders: BTreeSet<String> = pending.iter().map(|p| p.order.clone()).collect();
        dps = plans::open_down_payments(st, &orders);
        if dps.is_empty() {
            return Err(sales_err(SalesRejection::NoOpenDownPayment));
        }
        let total: Decimal = dps.iter().map(|(_, x)| x.doc).sum();
        if total > gross {
            return Err(sales_err(SalesRejection::DownPaymentTooLarge { invoice: gross, down_payments: total }));
        }
        let (mut dl_, mut dg_) = (Decimal::ZERO, Decimal::ZERO);
        for (_, x) in &dps {
            let (l, g) = fx.amt(x.doc)?;
            dl_ += x.local - l;
            dg_ += x.group - g;
        }
        let idx: Vec<usize> = b.kinds.iter().enumerate().filter(|(_, k)| matches!(k, Kind::Rev(_))).map(|(i, _)| i).collect();
        let w: Vec<Decimal> = idx.iter().filter_map(|i| b.lines.get(*i)).map(|l| l.doc).collect();
        let al = spread(dl_, &w, dl)?;
        let ag = spread(dg_, &w, dg)?;
        for (n, i) in idx.iter().enumerate() {
            if let Some(l) = b.lines.get_mut(*i) {
                l.local -= al.get(n).copied().unwrap_or_default();
                l.group -= ag.get(n).copied().unwrap_or_default();
            }
        }
    }

    // Revenue recognition (WP5): deferred revenue / unbilled receivable instead of revenue.
    let mut extra: Vec<(String, (Decimal, Decimal, Decimal))> = Vec::new();
    for (k, rec) in records.iter_mut().enumerate() {
        let idx = b.rev_indexes(k);
        let net_local: Decimal = idx.iter().filter_map(|i| b.lines.get(*i)).map(|l| l.local).sum();
        rec.net_local = -s * net_local;
        let Some(v) = priced.items.get(k) else { continue };
        let oi = order_items(&order_record(st, &v.p.order)?.order, v.p.item)?;
        let rcat = &item_category(cfg, &oi.category)?.recognition;
        if *rcat == Recognition::AtBilling || idx.is_empty() || matches!(bt.category, Category::Correction) {
            continue;
        }
        let rv = cfg.sales.revenue.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("revenue recognition")))?;
        // Credit and debit memos follow the schedule of the invoice they refer to (SAL-078).
        let (korder, kitem) = match vo_reference(st, &v.p.order)? {
            Some((ro, _)) => (ro, oi.reference_item.unwrap_or(oi.item)),
            None => (v.p.order.clone(), v.p.item),
        };
        if *rcat == Recognition::Time && oi.service.is_none() && s > Decimal::ZERO {
            return Err(sales_err(SalesRejection::NotConfigured("service period of a time-based item")));
        }
        let slot = if *rcat == Recognition::BillingTime { v.p.plan_index.map_or(0, |i| u32::try_from(i + 1).unwrap_or(u32::MAX)) } else { 0 };
        let key = (korder, kitem, slot);
        let sched = st.sales.schedules.get(&key).cloned().unwrap_or_default();
        if matches!(rcat, Recognition::Event(_)) && sched.event_done {
            continue;
        }
        let (start, months) = match rcat {
            Recognition::Time => oi.service.map_or((None, 0), |(d, m)| (Some(d), m)),
            Recognition::BillingTime => v.p.service.or(oi.service).map_or((Some(req.date), 1), |(d, m)| (Some(d), m)),
            _ => (None, 0),
        };
        let total = (net_local, idx.iter().filter_map(|i| b.lines.get(*i)).map(|l| l.group).sum::<Decimal>());
        if s > Decimal::ZERO {
            // Progress: what was recognised ahead of billing (unbilled) is cleared first.
            let unbilled = if *rcat == Recognition::Progress { (-sched.deferred().0).max(Decimal::ZERO) } else { Decimal::ZERO };
            let fu = if unbilled.is_zero() || total.0.is_zero() { Decimal::ZERO } else { (unbilled / -total.0).min(Decimal::ONE) };
            let mut accounts = Vec::new();
            if fu > Decimal::ZERO {
                let (part, acc) = take(&mut b.lines, &idx, fu, dd, dl, dg)?;
                extra.push((rv.unbilled_account.clone(), part));
                accounts.extend(acc);
            }
            let (part, acc) = take(&mut b.lines, &idx, Decimal::ONE, dd, dl, dg)?;
            extra.push((rv.deferred_account.clone(), part));
            accounts.extend(acc);
            rec.rev = Some(RevDelta {
                key,
                recognition: rcat.clone(),
                start,
                months,
                billed: (-total.0, -total.1),
                recognized: (Decimal::ZERO, Decimal::ZERO),
                accounts: accounts.into_iter().map(|(a, l, g)| (a, -l, -g)).collect(),
            });
        } else {
            let open = sched.deferred().0;
            if open <= Decimal::ZERO || total.0.is_zero() {
                continue;
            }
            let f = (open / total.0).min(Decimal::ONE);
            let (part, acc) = take(&mut b.lines, &idx, f, dd, dl, dg)?;
            extra.push((rv.deferred_account.clone(), part));
            rec.rev = Some(RevDelta {
                key,
                recognition: rcat.clone(),
                start: None,
                months: 0,
                billed: (-total.0, -total.1),
                recognized: (-(total.0 - part.1), -(total.1 - part.2)),
                accounts: acc.into_iter().map(|(a, l, g)| (a, -l, -g)).collect(),
            });
        }
    }
    for (acc, (d, l, g)) in extra {
        let mut ln = new_line(LineRole::Sales, acc);
        (ln.doc, ln.local, ln.group) = (d, l, g);
        b.lines.push(ln);
        b.kinds.push(Kind::Other);
    }
    let mut lines: Vec<Line> = b.lines.into_iter().filter(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero())).collect();

    // Down-payment clearing lines.
    let recon = customer_partner(cfg, &payer)?.account.clone().ok_or_else(|| Rejection::PartnerRequired(payer.clone()))?;
    let head = customer_sales(cfg, &payer).and_then(|c| c.head_office.clone());
    let posted_to = head.clone().unwrap_or_else(|| payer.clone());
    let mut clears = Vec::new();
    let mut clears_own = Vec::new();
    let mut dp_settled = Vec::new();
    let mut tax_events = Vec::new();
    if !dps.is_empty() {
        let clearing = cfg.sales.down_payments.as_ref().and_then(|c| c.tax_clearing_account.clone());
        for (it, x) in &dps {
            // The advance's own account and indicator (special ledger or interim account).
            let (dp_acc, ind) = match st.documents.get(&it.document).and_then(|d| d.lines.iter().find(|l| l.no == it.line)) {
                Some(l) => (l.account.clone(), l.special.clone()),
                None => super::taxes::down_payment_account(cfg, &recon)?,
            };
            let mut l1 = new_line(LineRole::Clearing, dp_acc.clone());
            l1.special = ind;
            l1.partner = Some(posted_to.clone());
            (l1.doc, l1.local, l1.group) = (x.doc, x.local, x.group);
            l1.assignment = Some(x.order.clone());
            clears_own.push(lines.len());
            lines.push(l1);
            let mut l2 = new_line(LineRole::Customer, recon.clone());
            l2.partner = Some(posted_to.clone());
            fx.fill(&mut l2, -x.doc)?;
            l2.assignment = Some(x.order.clone());
            l2.text = Some("down payment deducted".into());
            lines.push(l2);
            clears.push(it.clone());
            dp_settled.push(it.clone());
            // Tax charged on the advance is taken back: the invoice charges it in full. Tax of
            // the tax module is reversed with its items (TAX-081).
            let module_tax = st.documents.get(&it.document).is_some_and(|d| d.tax_items.iter().any(|t| t.item == crate::tax::ItemKind::DownPayment));
            if module_tax && !tax_events.iter().any(|e| matches!(e, crate::tax::TaxEvent::AdvanceReversed { document } if *document == it.document)) {
                let (ls, its) = crate::tax::advance_reversal(cfg, st, &it.document, req.date)?;
                lines.extend(ls);
                tax_items.extend(its);
                tax_events.push(crate::tax::TaxEvent::AdvanceReversed { document: it.document.clone() });
            }
            for (acc, d, l, g) in &x.tax {
                let c = clearing.clone().ok_or(sales_err(SalesRejection::NotConfigured("tax clearing account for down payments")))?;
                let mut t = new_line(LineRole::Sales, acc.clone());
                (t.doc, t.local, t.group) = (*d, *l, *g);
                lines.push(t);
                let mut tc = new_line(LineRole::Sales, c);
                (tc.doc, tc.local, tc.group) = (-*d, -*l, -*g);
                lines.push(tc);
            }
        }
    }

    // Customer side: payer (or head office) with terms, installments and discount base; a
    // cash sale debits the sales point's cash account, a card sale the card company.
    let others = lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let total_doc = -others.0;
    let mut card_auth = None;
    let reference_item = match (&o.reference_invoice, s < Decimal::ZERO) {
        (Some(inv), true) => {
            let d = st.documents.get(inv).ok_or_else(|| Rejection::DocumentNotFound(inv.clone()))?;
            d.lines.iter().find(|l| l.role == LineRole::Customer && l.open_item).map(|l| ItemRef { document: inv.clone(), line: l.no })
        }
        _ => None,
    };
    if bt.cash || req.card.is_some() {
        let acc = if let Some(c) = &req.card {
            let auth = c.authorisation.clone().filter(|a| !a.trim().is_empty()).ok_or(sales_err(SalesRejection::CardNotAuthorised))?;
            if c.valid_to < req.date {
                return Err(sales_err(SalesRejection::CardExpired(c.valid_to)));
            }
            card_auth = Some(auth);
            cfg.sales.card_accounts.get(&c.card_type).cloned().ok_or_else(|| unknown("card type", &c.card_type))?
        } else {
            let sp = req.sales_point.clone().unwrap_or_default();
            cfg.sales.cash_accounts.get(&sp).cloned().ok_or_else(|| unknown("sales point", &sp))?
        };
        let mut l = new_line(if card_auth.is_some() { LineRole::Sales } else { LineRole::Payment }, acc);
        (l.doc, l.local, l.group) = (-others.0, -others.1, -others.2);
        l.assignment = card_auth.clone().or_else(|| Some(first.order.clone()));
        l.text = Some(format!("sold-to {sold_to}"));
        lines.push(l);
    } else {
        let parts: Vec<(Decimal, Option<String>)> = match o.terms.as_ref().and_then(|t| cfg.sales.installments.get(t)) {
            Some(plan) => plan.iter().map(|i| (i.percent, Some(i.terms.clone()))).collect(),
            None => vec![(Decimal::ONE_HUNDRED, o.terms.clone())],
        };
        let weights: Vec<Decimal> = parts.iter().map(|p| p.0).collect();
        let pd = spread(total_doc, &weights, dd)?;
        let pl = spread(-others.1, &pd, dl)?;
        let pg = spread(-others.2, &pd, dg)?;
        let base = if excluded.is_zero() { None } else { Some(s * (gross - excluded)) };
        let pb = match base {
            Some(x) => spread(x, &pd, dd)?.into_iter().map(Some).collect(),
            None => vec![None; parts.len()],
        };
        for (n, (_, terms)) in parts.iter().enumerate() {
            let mut l = new_line(LineRole::Customer, recon.clone());
            l.partner = Some(posted_to.clone());
            l.doc = pd.get(n).copied().unwrap_or_default();
            l.local = pl.get(n).copied().unwrap_or_default();
            l.group = pg.get(n).copied().unwrap_or_default();
            l.terms = terms.clone();
            l.baseline = o.value_date;
            l.payment_method = o.payment_method.clone();
            l.assignment = Some(first.order.clone());
            l.text = Some(match &head {
                Some(_) => format!("sold-to {sold_to}, branch {payer}"),
                None => format!("sold-to {sold_to}"),
            });
            l.invoice_ref = reference_item.clone();
            l.discount_base = pb.get(n).cloned().flatten();
            if let Some(ot) = &o.one_time {
                l.ext = Some(crate::items::ItemExtra { one_time: Some(ot.clone()), ..Default::default() });
            }
            lines.push(l);
        }
    }
    let _ = account(cfg, &recon)?;
    let post_date = req.posting_date.unwrap_or(req.date);
    // Credit-type billings (credit memos, returns) follow the billing type's negative-posting
    // rule as cancellations do; "same period" compares with the referenced invoice's period,
    // and a credit without a reference is then not negative. Turnover only, not balances.
    if s < Decimal::ZERO && cfg.negative_postings_allowed && cfg.series.get(&bt.doc_type).is_some_and(|x| x.negative_postings) {
        let negative = match bt.negative_posting {
            NegativeRule::Never => false,
            NegativeRule::Always => true,
            NegativeRule::SamePeriod => match &o.reference_invoice {
                Some(inv) => {
                    let d = st.documents.get(inv).ok_or_else(|| Rejection::DocumentNotFound(inv.clone()))?;
                    fiscal(cfg, d.date)? == fiscal(cfg, post_date)?
                }
                None => false,
            },
        };
        if negative {
            for l in &mut lines {
                l.negative = true;
            }
        }
    }
    let clearing_date = if clears.is_empty() { None } else { Some(post_date) };
    let tax_data = if tax_items.is_empty() { None } else { Some(super::taxes::tax_data(cfg, req.date, &payer, Some(o), doc_kind_of(bt.category))) };
    let mut draft = Draft {
        tax_items,
        tax_data,
        tax_events,
        doc_type: bt.doc_type.clone(),
        date: post_date,
        currency: cur.to_string(),
        text: format!("{:?} {} for {}", bt.category, req.billing_type, first.order),
        reference: o.customer_reference.clone(),
        lines,
        clears,
        clears_own,
        clearing_date,
        sales: Some(SalesRecord::Billing(Box::new(BillingRecord {
            billing_type: req.billing_type.clone(),
            category: bt.category,
            date: req.date,
            payer: payer.clone(),
            sold_to,
            branch: head.map(|_| payer.clone()),
            currency: cur.to_string(),
            items: records,
            net: net_total,
            tax: tax_total,
            gross,
            from_held,
            dp_settled,
            reference: o.reference_invoice.clone(),
            pricing_date: priced.pricing_date,
            pricing_rate,
            ledger_rate,
            card_authorisation: card_auth,
        }))),
        ..Draft::default()
    };
    // Tax collected at source on the invoice (SAL-033).
    super::tcs::collect(cfg, st, &mut draft, bt, req)?;
    Ok(draft)
}

/// The invoice (order, record) an order refers to (memo requests, returns).
fn vo_reference(st: &State, order: &str) -> R<Option<(String, String)>> {
    let o = &order_record(st, order)?.order;
    let Some(inv) = &o.reference_invoice else { return Ok(None) };
    let (_, rec) = billing_record(st, inv)?;
    let ro = rec.items.first().map(|i| i.order.clone()).unwrap_or_default();
    Ok(Some((ro, inv.clone())))
}

// ---------------------------------------------------------------- cancellation, correction

/// Cancellation (SAL-042 to SAL-047): the mirror document in the cancellation type, as a
/// negative posting by the billing type's rule; a paid invoice's cancellation leaves its
/// credit open against the payment (SAL-044, configurable).
fn cancel(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType) -> R<Draft> {
    let number = req.reference.clone().ok_or(Rejection::HeaderFieldRequired { field: "reference" })?;
    let (orig, rec) = billing_record(st, &number)?;
    if matches!(rec.category, Category::Cancellation | Category::ProForma) {
        return Err(Rejection::CannotReverseReversal(number));
    }
    // Items already cancelled one by one are not cancelled again with the whole (SAL-124).
    super::cancel_items::check_whole(st, &number)?;
    // Revenue already recognised from this invoice is not taken back by a cancellation.
    for bi in &rec.items {
        if let Some(rv) = &bi.rev {
            let sc = st.sales.schedules.get(&rv.key).cloned().unwrap_or_default();
            let open = sc.deferred().0;
            if (rv.billed.0 > Decimal::ZERO && open < rv.billed.0 - rv.recognized.0) || (rv.billed.0 < Decimal::ZERO && open < Decimal::ZERO) {
                return Err(Rejection::ReversalBlocked {
                    document: number,
                    reason: "revenue of this billing is already recognised; post a credit memo",
                });
            }
        }
    }
    let reason = bt.reversal_reason.clone().ok_or(sales_err(SalesRejection::NotConfigured("reversal reason of the cancellation type")))?;
    let mut d = reversal_ext(cfg, st, &Reversal { date: req.date, document: number.clone(), reason }, Some(bt.cancel_cleared_as_open_credit))?;
    let same_period = fiscal(cfg, orig.date)? == fiscal(cfg, req.date)?;
    let negative = cfg.negative_postings_allowed
        && match bt.negative_posting {
            NegativeRule::Never => false,
            NegativeRule::SamePeriod => same_period,
            NegativeRule::Always => true,
        };
    for (l, o) in d.lines.iter_mut().zip(&orig.lines) {
        l.negative = negative && !o.negative;
    }
    d.doc_type = bt.doc_type.clone();
    d.text = format!("Cancellation of {number}");
    d.sales = Some(SalesRecord::Billing(Box::new(BillingRecord {
        billing_type: req.billing_type.clone(),
        category: Category::Cancellation,
        date: req.date,
        payer: rec.payer.clone(),
        sold_to: rec.sold_to.clone(),
        branch: rec.branch.clone(),
        currency: rec.currency.clone(),
        items: Vec::new(),
        net: rec.net,
        tax: rec.tax,
        gross: rec.gross,
        from_held: None,
        dp_settled: Vec::new(),
        reference: Some(number),
        pricing_date: rec.pricing_date,
        pricing_rate: rec.pricing_rate,
        ledger_rate: rec.ledger_rate,
        card_authorisation: None,
    })));
    Ok(d)
}

/// Invoice correction (SAL-040): one document credits the original elements in full and
/// debits the corrected ones; the customer line carries the net difference. The original
/// elements are taken back at the rate the invoice posted at; the corrected ones are
/// translated by the correction type's rate source. The rebate accrual follows the change of
/// the net value, and the change of a deferred item's revenue goes to deferred revenue
/// (credit against what is still deferred), as at billing.
fn correction(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType) -> R<Draft> {
    let number = req.reference.clone().ok_or(Rejection::HeaderFieldRequired { field: "reference" })?;
    let (orig, rec) = billing_record(st, &number)?;
    if rec.category != Category::Invoice || st.reversed.contains(&number) {
        return Err(sales_err(SalesRejection::WrongCategory("only a posted invoice is corrected")));
    }
    super::cancel_items::check_whole(st, &number)?;
    let cur = rec.currency.as_str();
    let (dd, dl, dg) = (decimals(cfg, cur)?, decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let typed = match rec.items.first() {
        Some(bi) if bt.rate_source == RateSource::Order => order_record(st, &bi.order)?.order.fixed_rate,
        _ => None,
    };
    let fx = Fx::new(cfg, &bt.doc_type, cur, req.date, typed)?;
    let old_fx = Fx::new(cfg, &orig.doc_type, cur, rec.date, rec.ledger_rate)?;
    let mut b = Lines { fx: fx.clone(), lines: Vec::new(), kinds: Vec::new() };
    let mut items = Vec::new();
    let (mut old_total, mut new_total) = (Decimal::ZERO, Decimal::ZERO);
    let payer = rec.payer.clone();
    let mut by_order: BTreeMap<String, Pricing> = BTreeMap::new();
    let mut ctaxes = super::taxes::TaxAcc::default();
    for (k, bi) in rec.items.iter().enumerate() {
        let orec = order_record(st, &bi.order)?;
        let org = orec.order.sales_org.as_deref();
        if !by_order.contains_key(&bi.order) {
            by_order.insert(bi.order.clone(), price_order(cfg, st, &orec.order, rec.pricing_date, &req.corrections)?);
        }
        let pr = by_order.get(&bi.order).ok_or_else(|| Rejection::Internal("pricing".into()))?;
        let new: Vec<ConditionValue> = match pr.item(bi.item) {
            Some(pi) => pi
                .conditions
                .iter()
                .map(|c| {
                    Ok(ConditionValue { value: if bi.scale == Decimal::ONE { c.value } else { round_to(mul(c.value, bi.scale)?, dd) }, ..c.clone() })
                })
                .collect::<R<Vec<_>>>()?,
            None => Vec::new(),
        };
        let (mut change, mut new_net) = (Decimal::ZERO, Decimal::ZERO);
        for (sign, conds, side) in [(Decimal::NEGATIVE_ONE, &bi.conditions, &old_fx), (Decimal::ONE, &new, &fx)] {
            b.fx = side.clone();
            let mut net = Decimal::ZERO;
            for c in conds.iter().filter(|c| !c.statistical && !c.value.is_zero()) {
                let rule = sales_account(cfg, c.account_key.as_deref().unwrap_or("-"), &payer, &bi.material, org)?;
                b.push(Kind::Rev(k), LineRole::Sales, &rule.account, -sign * c.value, Some(c.condition.clone()))?;
                net = net.checked_add(c.value).ok_or(Rejection::Overflow)?;
            }
            change = change.checked_add(mul(sign, net)?).ok_or(Rejection::Overflow)?;
            let tax = tax_of(cfg, bi.tax_code.as_deref(), net, dd, req.date)?;
            ctaxes.add(&tax, sign);
            let gross = net + super::taxes::charged(&tax);
            if sign > Decimal::ZERO {
                new_total += gross;
                new_net = net;
            } else {
                old_total += gross;
            }
        }
        b.fx = fx.clone();
        // Rebate accruals follow the change of the net value (SAL-081).
        let mut rebate_deltas = Vec::new();
        if !change.is_zero() {
            for (id, ag) in rebates::accruing(cfg, st, &payer, &bi.material, req.date) {
                let amount = round_to(crate::engine::div(mul(change, ag.accrual_pct)?, Decimal::ONE_HUNDRED)?, dd);
                if amount.is_zero() {
                    continue;
                }
                let rule = sales_account(cfg, &ag.account_key, &payer, &bi.material, org)?;
                let acc = rule.accrual_account.as_deref().ok_or_else(|| sales_err(SalesRejection::NoAccrualAccount(ag.account_key.clone())))?;
                b.push(Kind::Other, LineRole::Sales, &rule.account, amount, Some(format!("rebate {id}")))?;
                b.push(Kind::Other, LineRole::Sales, acc, -amount, Some(format!("rebate {id}")))?;
                rebate_deltas.push(RebateDelta { agreement: id.clone(), accrual: fx.local(amount)? });
            }
        }
        // The correction bills no quantity, plan date or plan share again.
        items.push(BilledItem {
            quantity: Decimal::ZERO,
            fraction: Decimal::ZERO,
            plan_index: None,
            conditions: new.clone(),
            net: new_net,
            tax_code: bi.tax_code.clone(),
            rebates: rebate_deltas,
            ..billed_of(&pending_of(bi), &bi.material)
        });
    }

    // Revenue recognition (WP5): the change of a deferred item's revenue goes to deferred
    // revenue (an increase) or comes off what is still deferred (a decrease), as at billing.
    let mut extra: Vec<(String, (Decimal, Decimal, Decimal))> = Vec::new();
    for (k, (bi, ci)) in rec.items.iter().zip(items.iter_mut()).enumerate() {
        let idx = b.rev_indexes(k);
        let sum = |g: fn(&Line) -> Decimal| idx.iter().filter_map(|i| b.lines.get(*i)).map(g).sum::<Decimal>();
        let total = (sum(|l| l.local), sum(|l| l.group));
        // Signed change of the net value in company currency (counted by the rebate basis).
        ci.net_local = -total.0;
        let oi = order_items(&order_record(st, &bi.order)?.order, bi.item)?;
        let rcat = &item_category(cfg, &oi.category)?.recognition;
        if *rcat == Recognition::AtBilling || idx.is_empty() || total.0.is_zero() {
            continue;
        }
        let rv = cfg.sales.revenue.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("revenue recognition")))?;
        let (korder, kitem) = match vo_reference(st, &bi.order)? {
            Some((ro, _)) => (ro, oi.reference_item.unwrap_or(oi.item)),
            None => (bi.order.clone(), bi.item),
        };
        let slot = if *rcat == Recognition::BillingTime { bi.plan_index.map_or(0, |i| u32::try_from(i + 1).unwrap_or(u32::MAX)) } else { 0 };
        let key = (korder, kitem, slot);
        let sched = st.sales.schedules.get(&key).cloned().unwrap_or_default();
        if matches!(rcat, Recognition::Event(_)) && sched.event_done {
            continue;
        }
        if total.0 < Decimal::ZERO {
            // An increase: deferred like billed revenue; progress ahead of billing (unbilled)
            // is cleared first.
            let unbilled = if *rcat == Recognition::Progress { (-sched.deferred().0).max(Decimal::ZERO) } else { Decimal::ZERO };
            let fu = if unbilled.is_zero() { Decimal::ZERO } else { crate::engine::div(unbilled, -total.0)?.min(Decimal::ONE) };
            let mut accounts = Vec::new();
            if fu > Decimal::ZERO {
                let (part, acc) = take(&mut b.lines, &idx, fu, dd, dl, dg)?;
                extra.push((rv.unbilled_account.clone(), part));
                accounts.extend(acc);
            }
            let (part, acc) = take(&mut b.lines, &idx, Decimal::ONE, dd, dl, dg)?;
            extra.push((rv.deferred_account.clone(), part));
            accounts.extend(acc);
            ci.rev = Some(RevDelta {
                key,
                recognition: rcat.clone(),
                start: None,
                months: 0,
                billed: (-total.0, -total.1),
                recognized: (Decimal::ZERO, Decimal::ZERO),
                accounts: accounts.into_iter().map(|(a, l, g)| (a, -l, -g)).collect(),
            });
        } else {
            // A decrease: taken off what is still deferred; the rest reduces revenue.
            let open = sched.deferred().0;
            if open <= Decimal::ZERO {
                continue;
            }
            let f = crate::engine::div(open, total.0)?.min(Decimal::ONE);
            let (part, acc) = take(&mut b.lines, &idx, f, dd, dl, dg)?;
            extra.push((rv.deferred_account.clone(), part));
            ci.rev = Some(RevDelta {
                key,
                recognition: rcat.clone(),
                start: None,
                months: 0,
                billed: (-total.0, -total.1),
                recognized: (-(total.0 - part.1), -(total.1 - part.2)),
                accounts: acc.into_iter().map(|(a, l, g)| (a, -l, -g)).collect(),
            });
        }
    }
    for (acc, (d, l, g)) in extra {
        let mut ln = new_line(LineRole::Sales, acc);
        (ln.doc, ln.local, ln.group) = (d, l, g);
        b.lines.push(ln);
        b.kinds.push(Kind::Other);
    }
    b.lines.retain(|l| !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()));
    let (tax_lines, tax_items) = ctaxes.emit(cfg, &fx, req.date, None)?;
    for l in tax_lines {
        b.lines.push(l);
        b.kinds.push(Kind::Other);
    }
    let others = b.lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    if others.0.is_zero() {
        return Err(Rejection::NothingToChange);
    }
    let recon = customer_partner(cfg, &payer)?.account.clone().ok_or_else(|| Rejection::PartnerRequired(payer.clone()))?;
    let posted_to = customer_sales(cfg, &payer).and_then(|c| c.head_office.clone()).unwrap_or_else(|| payer.clone());
    let mut c = new_line(LineRole::Customer, recon);
    c.partner = Some(posted_to);
    (c.doc, c.local, c.group) = (-others.0, -others.1, -others.2);
    if c.doc < Decimal::ZERO {
        c.invoice_ref =
            orig.lines.iter().find(|l| l.role == LineRole::Customer && l.open_item).map(|l| ItemRef { document: number.clone(), line: l.no });
    }
    c.text = Some(format!("correction of {number}"));
    let mut lines = b.lines;
    lines.push(c);
    Ok(Draft {
        doc_type: bt.doc_type.clone(),
        date: req.date,
        currency: cur.to_string(),
        text: format!("Correction of {number}"),
        reference: orig.reference.clone(),
        lines,
        tax_data: if tax_items.is_empty() { None } else { Some(super::taxes::tax_data(cfg, req.date, &payer, None, None)) },
        tax_items,
        sales: Some(SalesRecord::Billing(Box::new(BillingRecord {
            billing_type: req.billing_type.clone(),
            category: Category::Correction,
            date: req.date,
            payer: payer.clone(),
            sold_to: rec.sold_to.clone(),
            branch: rec.branch.clone(),
            currency: cur.to_string(),
            items,
            net: new_total - old_total,
            tax: Decimal::ZERO,
            gross: new_total - old_total,
            from_held: None,
            dp_settled: Vec::new(),
            reference: Some(number),
            pricing_date: rec.pricing_date,
            pricing_rate: None,
            ledger_rate: None,
            card_authorisation: None,
        }))),
        ..Draft::default()
    })
}
