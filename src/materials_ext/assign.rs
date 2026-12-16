//! Account assignment of order lines beyond one object (the materials spec section M).
//!
//! * Multiple account assignment (MAT-158): an account-assigned order line is distributed over
//!   several objects by quantity or by percentage (`LineAssignment`). A receipt is split in
//!   proportion to the distribution; an invoice either in proportion too, or by filling the
//!   received quantities of the objects one after the other (`PartialInvoice::Sequential`).
//!   Each currency is split on its own (largest remainder), so the parts add up exactly.
//! * Unknown account assignment (MAT-159): a line charged to the company's clearing account
//!   for unknown assignments (`materials.unknown_assignment_account`) posts its receipts and
//!   invoices there; once the real object is known, a `LineAssignment` moves what is on the
//!   clearing account to the object(s), and later receipts and invoices go there directly.
//! * Payment block on the project budget (MAT-160): with `materials.budget_payment_block`, an
//!   order invoice that availability control would refuse is posted with the payment block
//!   `Budget`; `budget_release_proposals` releases it once the budget covers the costs.
//! * Third-party items (MAT-161, SAL-106): an order line assigned to a third-party sales item
//!   (`<sales order>/<item>` as its object) records the quantity the supplier supplied on the
//!   sales item: by the supplier's invoice, or by the (statistical) receipt for the item
//!   categories in `materials.third_party_by_receipt`. The sales item is then billed for it.

use super::{standing, MaterialsRecord};
use crate::engine::{account, decimals, div, engine_message, fiscal, mul, Draft};
use crate::logistics::{allocate, line_key, ordered_base, AccountAssignment, LogisticsRequest, R};
use crate::model::*;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Distribution {
    /// Shares are quantities (base unit) adding up to the ordered quantity.
    #[default]
    Quantity,
    /// Shares are percentages adding up to 100.
    Percentage,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartialInvoice {
    /// A partial invoice is split in proportion to the distribution.
    #[default]
    Proportional,
    /// A partial invoice fills the received quantities of the objects one after the other.
    Sequential,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub share: Decimal,
    /// Account (empty = the order line's), cost centre and object.
    pub assignment: AccountAssignment,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineAssignment {
    pub date: Date,
    pub po: String,
    pub item: u32,
    #[serde(default)]
    pub by: Distribution,
    #[serde(default)]
    pub invoices: PartialInvoice,
    pub targets: Vec<Target>,
}

impl LineAssignment {
    pub fn key(&self) -> String {
        line_key(&self.po, self.item)
    }
}

fn rule(key: &str, reason: &'static str) -> Rejection {
    Rejection::OrderLineRule { key: key.to_string(), reason }
}

/// The assignment in force for an order line (latest standing assignment document).
pub fn current(st: &State, key: &str) -> Option<LineAssignment> {
    standing(st).filter_map(|d| d.materials.as_deref().and_then(|m| m.assignment.clone())).filter(|a| a.key() == key).last()
}

/// Whether a standing document after `number` received, invoiced or charged the order line.
pub(crate) fn used_after(st: &State, number: &str, key: &str) -> bool {
    let Some(at) = st.order.iter().position(|n| n == number) else { return false };
    st.order
        .iter()
        .skip(at + 1)
        .filter_map(|n| st.documents.get(n))
        .filter(|d| d.reverses.is_none() && !st.reversed.contains(&d.number))
        .any(|d| d.lines.iter().any(|l| l.po.as_deref() == Some(key)) || d.logistics.as_deref().is_some_and(|r| r.lines.iter().any(|l| l.key == key)))
}

fn is_unknown(cfg: &Config, a: &AccountAssignment) -> bool {
    cfg.materials_options.unknown_assignment_account.as_deref().is_some_and(|u| a.account.as_deref() == Some(u)) && a.object.is_none()
}

/// Accounts and objects the line is charged to now, with their shares.
fn targets_now(st: &State, key: &str, line: &crate::logistics::OrderLine) -> Vec<Target> {
    match current(st, key) {
        Some(a) => a.targets,
        None => vec![Target { share: Decimal::ONE, assignment: line.account_assignment.clone().unwrap_or_default() }],
    }
}

pub(crate) fn assign(cfg: &Config, st: &State, r: &LineAssignment) -> R<Draft> {
    let key = r.key();
    let (order, line) = st.logistics.order_line(&key).ok_or_else(|| Rejection::UnknownOrderLine(key.clone()))?;
    if line.account_assignment.is_none() {
        return Err(rule(&key, "only an account-assigned line is distributed"));
    }
    if r.targets.is_empty() {
        return Err(rule(&key, "no account-assignment objects"));
    }
    for t in &r.targets {
        if t.share <= Decimal::ZERO {
            return Err(Rejection::NotPositive("share"));
        }
        if let Some(a) = &t.assignment.account {
            account(cfg, a)?;
        }
        if is_unknown(cfg, &t.assignment) {
            return Err(rule(&key, "the real object is required"));
        }
    }
    let total: Decimal = r.targets.iter().map(|t| t.share).sum();
    match r.by {
        Distribution::Quantity if total != ordered_base(cfg, line)? => {
            return Err(rule(&key, "the quantities do not add up to the ordered quantity"))
        }
        Distribution::Percentage if total != Decimal::ONE_HUNDRED => return Err(rule(&key, "the percentages do not add up to 100")),
        _ => {}
    }
    let rec = MaterialsRecord { assignment: Some(r.clone()), ..MaterialsRecord::default() };
    // What the line has charged so far.
    let charged: Vec<&Line> = standing(st)
        .flat_map(|d| d.lines.iter())
        .filter(|l| l.role == LineRole::AccountAssignment && l.po.as_deref() == Some(key.as_str()))
        .collect();
    let status = st.logistics.line(&key);
    let used = !charged.is_empty() || !status.received.is_zero() || !status.invoiced.is_zero();
    if !used {
        return Ok(Draft {
            doc_type: cfg.logistics.order_doc_type(),
            date: r.date,
            currency: order.currency.clone(),
            text: format!("Account assignment of {key}"),
            event: true,
            materials: Some(Box::new(rec)),
            ..Draft::default()
        });
    }
    let now = targets_now(st, &key, line);
    if !now.iter().all(|t| is_unknown(cfg, &t.assignment)) {
        return Err(rule(&key, "the line was received or invoiced: its account assignment cannot change"));
    }
    // Move what is on the clearing account to the real objects.
    let unknown = cfg.materials_options.unknown_assignment_account.clone().unwrap_or_default();
    let on_clearing: Vec<&Line> = charged.into_iter().filter(|l| l.account == unknown).collect();
    let (doc, local, group) =
        on_clearing.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let Some(template) = on_clearing.first() else { return Err(Rejection::NothingToChange) };
    let mut credit = (*template).clone();
    (credit.doc, credit.local, credit.group) = (-doc, -local, -group);
    credit.no = 0;
    credit.text = Some(format!("Account assignment of {key}"));
    let weights: Vec<Decimal> = r.targets.iter().map(|t| t.share).collect();
    let mut lines = vec![credit.clone()];
    lines.extend(parts(cfg, st, &credit, &r.targets, &weights, &order.currency, true)?);
    Ok(Draft {
        doc_type: DOC_PRICE_CHANGE.to_string(),
        date: r.date,
        currency: order.currency.clone(),
        text: format!("Account assignment of {key}"),
        lines,
        materials: Some(Box::new(rec)),
        ..Draft::default()
    })
}

/// A line split over targets by weights, each currency exactly. `negate`: the parts take the
/// opposite sign of `l` (a reposting).
fn parts(cfg: &Config, st: &State, l: &Line, targets: &[Target], weights: &[Decimal], cur: &str, negate: bool) -> R<Vec<Line>> {
    let s = if negate { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
    let fix = |d: Decimal| if d.is_zero() { Decimal::ZERO } else { d * s };
    let dd = allocate(fix(l.doc), weights, decimals(cfg, cur)?)?;
    let dl = allocate(fix(l.local), weights, decimals(cfg, &cfg.local_currency)?)?;
    let dg = allocate(fix(l.group), weights, decimals(cfg, &cfg.group_currency)?)?;
    let mut out = Vec::new();
    for (i, t) in targets.iter().enumerate() {
        let (Some(a), Some(b), Some(c)) = (dd.get(i), dl.get(i), dg.get(i)) else { continue };
        if a.is_zero() && b.is_zero() && c.is_zero() {
            continue;
        }
        let mut x = l.clone();
        x.no = 0;
        (x.doc, x.local, x.group) = (*a, *b, *c);
        if let Some(acc) = &t.assignment.account {
            x.account = acc.clone();
        }
        x.cost_center = t.assignment.cost_center.clone();
        x.assignment = t.assignment.object.clone();
        // A production order collects the cost on the order, as a single-object line does.
        x.controlling = t
            .assignment
            .object
            .as_ref()
            .filter(|o| st.controlling.production.contains_key(*o))
            .map(|o| crate::controlling::ControllingAssign::order(o));
        out.push(x);
    }
    Ok(out)
}

pub(crate) fn hook(cfg: &Config, st: &State, req: &Request, d: &mut Draft) -> R<()> {
    let invoice = match req {
        Request::Logistics(LogisticsRequest::Receipt(_)) => false,
        Request::Logistics(LogisticsRequest::Invoice(_) | LogisticsRequest::PostParked(_)) => true,
        _ => return Ok(()),
    };
    split(cfg, st, d, invoice)?;
    third_party(cfg, st, d, invoice)
}

/// Weights of the objects for this document's quantity on the line.
fn weights(cfg: &Config, st: &State, d: &Draft, a: &LineAssignment, invoice: bool) -> R<Vec<Decimal>> {
    let shares: Vec<Decimal> = a.targets.iter().map(|t| t.share).collect();
    if !invoice || a.invoices == PartialInvoice::Proportional {
        return Ok(shares);
    }
    let key = a.key();
    let Some((_, line)) = st.logistics.order_line(&key) else { return Ok(shares) };
    let status = st.logistics.line(&key);
    let q: Decimal = d.logistics.as_deref().map(|r| r.lines.iter().filter(|l| l.key == key).map(|l| l.invoiced).sum()).unwrap_or_default();
    let i0 = status.invoiced;
    let base = if line.goods_receipt { status.received } else { ordered_base(cfg, line)? };
    let sum: Decimal = shares.iter().copied().sum();
    if base <= Decimal::ZERO || sum.is_zero() {
        return Ok(shares);
    }
    let (lo, hi) = if q > Decimal::ZERO {
        (i0, i0 + q)
    } else if q < Decimal::ZERO {
        (i0 + q, i0)
    } else {
        (Decimal::ZERO, i0)
    };
    if hi <= lo {
        return Ok(shares);
    }
    let mut out = Vec::with_capacity(shares.len());
    let mut from = Decimal::ZERO;
    for (i, s) in shares.iter().enumerate() {
        let cap = div(mul(base, *s)?, sum)?;
        // The last object also takes what is invoiced beyond the receipts.
        let to = if i + 1 == shares.len() { hi.max(from + cap) } else { from + cap };
        out.push((to.min(hi) - from.max(lo)).max(Decimal::ZERO));
        from = to;
    }
    Ok(if out.iter().all(|w| w.is_zero()) { shares } else { out })
}

fn split(cfg: &Config, st: &State, d: &mut Draft, invoice: bool) -> R<()> {
    let mut keys: Vec<String> = Vec::new();
    for l in d.lines.iter().filter(|l| l.role == LineRole::AccountAssignment) {
        if let Some(k) = &l.po {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
    }
    for key in keys {
        let Some(a) = current(st, &key) else { continue };
        let w = weights(cfg, st, d, &a, invoice)?;
        let old = std::mem::take(&mut d.lines);
        for l in old {
            if l.role == LineRole::AccountAssignment && l.po.as_deref() == Some(key.as_str()) {
                d.lines.extend(parts(cfg, st, &l, &a.targets, &w, &d.currency, false)?);
            } else {
                d.lines.push(l);
            }
        }
    }
    Ok(())
}

fn third_party(cfg: &Config, st: &State, d: &mut Draft, invoice: bool) -> R<()> {
    let Some(rec) = d.logistics.as_deref() else { return Ok(()) };
    let mut found: Vec<(String, u32, Decimal)> = Vec::new();
    for ld in &rec.lines {
        let Some((_, line)) = st.logistics.order_line(&ld.key) else { continue };
        let Some(obj) = line.account_assignment.as_ref().and_then(|a| a.object.as_deref()) else { continue };
        let Some((order, item)) = obj.rsplit_once('/') else { continue };
        let Ok(item) = item.parse::<u32>() else { continue };
        let Some(it) = st.sales.orders.get(order).and_then(|o| o.items.get(&item)) else { continue };
        if !cfg.sales.item_categories.get(&it.category).is_some_and(|c| c.billing == crate::sales::BillingRelevance::ThirdParty) {
            continue;
        }
        let by_receipt = cfg.materials_options.third_party_by_receipt.contains(&it.category);
        let q = match (invoice, by_receipt) {
            (true, false) => ld.invoiced,
            (false, true) => ld.received,
            _ => continue,
        };
        if q.is_zero() {
            continue;
        }
        if it.supplied + q > it.ordered {
            return Err(rule(&ld.key, "more than the open quantity of the third-party sales item"));
        }
        found.push((order.to_string(), item, q));
    }
    match found.as_slice() {
        [] => Ok(()),
        [(order, item, quantity)] if d.sales.is_none() => {
            d.sales = Some(crate::sales::SalesRecord::Supplied { order: order.clone(), item: *item, quantity: *quantity });
            Ok(())
        }
        _ => Err(rule("third party", "one third-party sales item per document")),
    }
}

/// Order invoice refused by availability control: posted with the payment block `Budget`
/// instead when the company says so (MAT-160).
pub(crate) fn budget_block(cfg: &Config, d: &mut Draft, e: &Rejection) -> bool {
    if !cfg.materials_options.budget_payment_block || !matches!(e, Rejection::Projects(crate::projects::ProjectsRejection::BudgetExceeded { .. })) {
        return false;
    }
    if !d.logistics.as_deref().is_some_and(|r| r.invoice.is_some()) {
        return false;
    }
    let mut any = false;
    for l in d.lines.iter_mut().filter(|l| l.role == LineRole::Vendor) {
        if !l.payment_block.contains(&BlockReason::Budget) {
            l.payment_block.push(BlockReason::Budget);
        }
        any = true;
    }
    if any {
        d.messages.push(engine_message("MAT-160", format!("payment blocked: project budget exceeded ({e:?})")));
    }
    any
}

/// Releases of the budget block for invoices whose projects are within budget again.
pub fn budget_release_proposals(cfg: &Config, st: &State, date: Date, user: &str) -> Vec<Request> {
    let mut out = Vec::new();
    for doc in st.logistics.invoices.keys() {
        if st.reversed.contains(doc) {
            continue;
        }
        let Some(d) = st.documents.get(doc) else { continue };
        let Some(vl) = d.lines.iter().find(|l| l.role == LineRole::Vendor) else { continue };
        let item = ItemRef { document: doc.clone(), line: vl.no };
        if !st.open.contains(&item) || !st.blocks_of(&item).contains(&BlockReason::Budget) {
            continue;
        }
        let Ok((fy, _)) = fiscal(cfg, d.date) else { continue };
        let over = d.controlling.as_deref().is_some_and(|r| {
            r.entries.iter().any(|e| match &e.object {
                crate::controlling::Obj::Wbs(w) => crate::projects::budget::over_budget(cfg, st, w, fy),
                _ => false,
            })
        });
        if !over {
            out.push(Request::ChangeItem(ChangeItem {
                date,
                item,
                release: vec![BlockReason::Budget],
                block: vec![],
                baseline: None,
                user: user.to_string(),
            }));
        }
    }
    out
}
