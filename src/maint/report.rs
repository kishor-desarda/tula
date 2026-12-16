//! Commitments and cost reports of maintenance orders (MNT-023, MNT-024, MNT-087), re-derived
//! from the orders, the controlling values and the purchase orders.

use super::*;
use crate::engine::round_to;
use crate::logistics::{OrderLine, PurchaseOrder};

/// Value of a quantity of a purchase-order line in company currency (fixed rate for foreign
/// orders; without one, foreign lines do not count).
pub(crate) fn line_value(cfg: &Config, p: &PurchaseOrder, l: &OrderLine, q: Decimal) -> Decimal {
    let unit = l.price_unit.filter(|u| !u.is_zero()).unwrap_or(Decimal::ONE);
    let Some(v) = q.checked_mul(l.price).and_then(|v| v.checked_div(unit)) else { return Decimal::ZERO };
    let v = if p.currency == cfg.local_currency {
        v
    } else {
        match p.fixed_rate.and_then(|r| v.checked_mul(r)) {
            Some(x) => x,
            None => return Decimal::ZERO,
        }
    };
    round_to(v, crate::controlling::dl(cfg).unwrap_or(2))
}

/// Open value of a purchase-order line: ordered minus received (valuated receipt) or minus
/// invoiced (non-valuated receipt or no receipt).
pub(crate) fn line_open(cfg: &Config, st: &State, p: &PurchaseOrder, l: &OrderLine) -> Decimal {
    if l.delivery_completed {
        return Decimal::ZERO;
    }
    let s = st.logistics.line(&crate::logistics::line_key(&p.po, l.item));
    let done = if l.gr_non_valuated || !l.goods_receipt { s.invoiced } else { s.received };
    let open = (l.quantity - done).max(Decimal::ZERO);
    line_value(cfg, p, l, open)
}

fn po_lines<'a>(st: &'a State, order: &'a str) -> impl Iterator<Item = (&'a PurchaseOrder, &'a OrderLine)> + 'a {
    st.logistics
        .orders
        .values()
        .flat_map(|p| p.lines.iter().map(move |l| (p, l)))
        .filter(move |(_, l)| l.account_assignment.as_ref().and_then(|a| a.object.as_deref()) == Some(order))
}

/// Open purchase-order commitment of an order (kept until the order is closed).
pub(crate) fn po_commitment(cfg: &Config, st: &State, order: &str) -> Decimal {
    if status(st, order) == Status::Closed {
        return Decimal::ZERO;
    }
    po_lines(st, order).map(|(p, l)| line_open(cfg, st, p, l)).sum()
}

/// Open reservations of a released order: planned quantity not yet issued at the planned
/// price; none before release and after technical completion (MNT-080).
fn reservations(cfg: &Config, st: &State, o: &MaintOrder) -> Decimal {
    if status(st, &o.order) != Status::Released {
        return Decimal::ZERO;
    }
    let dl = crate::controlling::dl(cfg).unwrap_or(2);
    let mut used: BTreeMap<&str, Decimal> = BTreeMap::new();
    let mut out = Decimal::ZERO;
    for (c, price) in o.components.iter().zip(o.component_prices.iter()) {
        let issued = st.maint.issued_of(&o.order, &c.material);
        let taken = used.entry(c.material.as_str()).or_default();
        let left = (issued - *taken).max(Decimal::ZERO);
        let covered = left.min(c.quantity);
        *taken += covered;
        let open = c.quantity - covered;
        out += round_to(open.checked_mul(*price).unwrap_or_default(), dl);
    }
    out
}

/// Commitment of a maintenance order (MNT-023): open reservations plus open purchase-order
/// lines assigned to it.
pub fn commitment(cfg: &Config, st: &State, order: &str) -> Decimal {
    let Some(o) = st.maint.orders.get(order) else { return Decimal::ZERO };
    reservations(cfg, st, o) + po_commitment(cfg, st, order)
}

/// Plan / estimate / actual / commitment of an order by value category (MNT-024).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CostReport {
    pub estimated: BTreeMap<ValueCategory, Decimal>,
    pub planned: BTreeMap<ValueCategory, Decimal>,
    pub actual: BTreeMap<ValueCategory, Decimal>,
    pub commitment: BTreeMap<ValueCategory, Decimal>,
    /// Settled to receivers (positive).
    pub settled: Decimal,
    /// Balance still on the order.
    pub balance: Decimal,
}

/// Costs and settlement of an order from its documents: a sender credit of a settlement is
/// "settled" whatever element carries it (settlement element, original elements under a
/// profile by cost type, or a sub-order's credit to its superior); everything else is cost
/// by value category. Reversals count with the opposite sign.
pub fn cost_report(cfg: &Config, st: &State, order: &str) -> Option<CostReport> {
    let o = st.maint.orders.get(order)?;
    let mut r = CostReport { estimated: o.estimated.clone(), planned: o.planned.clone(), ..CostReport::default() };
    let target = Obj::order(order);
    for d in st.documents.values() {
        let orig = d.reverses.as_ref().and_then(|n| st.documents.get(n)).and_then(|x| x.controlling.as_deref());
        for (rec, sign) in [(d.controlling.as_deref(), Decimal::ONE), (orig, Decimal::NEGATIVE_ONE)] {
            for e in rec.map(|x| x.entries.as_slice()).unwrap_or_default() {
                if e.object != target || e.statistical {
                    continue;
                }
                let v = e.local * sign;
                if e.settled {
                    r.settled -= v;
                } else {
                    *r.actual.entry(cfg.maint.category(&e.element)).or_default() += v;
                }
                r.balance += v;
            }
        }
    }
    let res = reservations(cfg, st, o);
    if !res.is_zero() {
        r.commitment.insert(ValueCategory::Material, res);
    }
    for (p, l) in po_lines(st, order) {
        let v = if status(st, order) == Status::Closed { Decimal::ZERO } else { line_open(cfg, st, p, l) };
        if !v.is_zero() {
            // The line's account decides the category when it is configured (non-stock
            // material without a material number), else material lines are material.
            let by_account = l.account_assignment.as_ref().and_then(|a| a.account.as_deref()).and_then(|a| cfg.maint.categories.get(a)).copied();
            let cat = by_account.unwrap_or(if l.material.is_some() { ValueCategory::Material } else { ValueCategory::Service });
            *r.commitment.entry(cat).or_default() += v;
        }
    }
    r.actual.retain(|_, v| !v.is_zero());
    Some(r)
}

/// Maintenance cost history of a technical object (MNT-087): per order its actual cost, what
/// was settled and what was capitalised.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectHistory {
    /// Order -> (actual cost, settled, capitalised).
    pub orders: BTreeMap<String, (Decimal, Decimal, Decimal)>,
    pub actual: Decimal,
    pub capitalised: Decimal,
}

/// Technical object of an order's top order.
fn root_object(st: &State, o: &MaintOrder) -> Option<String> {
    let mut x = o;
    let mut n = 0;
    while let Some(s) = x.superior.as_ref().and_then(|s| st.maint.orders.get(s)) {
        x = s;
        n += 1;
        if n > 100 {
            break;
        }
    }
    x.object.clone()
}

pub fn object_history(cfg: &Config, st: &State, object: &str) -> ObjectHistory {
    let mut h = ObjectHistory::default();
    let mut capital: BTreeMap<String, Decimal> = BTreeMap::new();
    for d in st.documents.values() {
        let sign = if d.reverses.is_some() { Decimal::NEGATIVE_ONE } else { Decimal::ONE };
        let rec = match &d.reverses {
            Some(o) => st.documents.get(o).and_then(|x| x.maint.as_deref()),
            None => d.maint.as_deref(),
        };
        for e in rec.map(|r| r.events.as_slice()).unwrap_or_default() {
            if let MaintEvent::Capitalised { order, amount, .. } = e {
                *capital.entry(order.clone()).or_default() += *amount * sign;
            }
        }
    }
    for (id, o) in &st.maint.orders {
        if root_object(st, o).as_deref() != Some(object) {
            continue;
        }
        let Some(r) = cost_report(cfg, st, id) else { continue };
        let actual: Decimal = r.actual.values().copied().sum();
        let cap = capital.get(id).copied().unwrap_or_default();
        h.actual += actual;
        h.capitalised += cap;
        h.orders.insert(id.clone(), (actual, r.settled, cap));
    }
    h
}
