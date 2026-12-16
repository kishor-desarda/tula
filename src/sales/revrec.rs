//! Revenue recognition (SAL-073 to SAL-080): billed revenue of deferred items waits on deferred
//! revenue; the period run releases time-based schedules month by month (what is still
//! deferred spread over the months left), an event releases event-based ones with their
//! deferred cost of sales, a progress event recognises by percentage of completion (unbilled
//! receivable when ahead of billing). Reconciliation: `report`.

use super::*;
use crate::engine::new_line;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevenueRun {
    /// Recognise up to and including the month of this date; posting date.
    pub date: Date,
}

fn months_between(a: Date, b: Date) -> i64 {
    (i64::from(b.y) * 12 + i64::from(b.m)) - (i64::from(a.y) * 12 + i64::from(a.m))
}

fn recognition_of(cfg: &Config, st: &State, order: &str, item: u32) -> Option<Recognition> {
    let it = st.sales.orders.get(order)?.items.get(&item)?;
    cfg.sales.item_categories.get(&it.category).map(|c| c.recognition.clone())
}

struct Out {
    lines: Vec<Line>,
    recognised: Vec<Recognised>,
}

impl Out {
    fn line(&mut self, account: &str, l: Decimal, g: Decimal, text: &str) {
        if l.is_zero() && g.is_zero() {
            return;
        }
        let mut x = new_line(LineRole::Sales, account.to_string());
        (x.doc, x.local, x.group) = (l, l, g);
        x.text = Some(text.to_string());
        self.lines.push(x);
    }
    /// Credit revenue spread over the schedule's revenue accounts.
    fn revenue(&mut self, weights: &[(String, Decimal)], l: Decimal, g: Decimal, dl: u32, dg: u32, text: &str) -> R<()> {
        let w: Vec<Decimal> = weights.iter().map(|x| x.1).collect();
        let sl = spread(l, &w, dl)?;
        let sg = spread(g, &w, dg)?;
        for (k, (acc, _)) in weights.iter().enumerate() {
            self.line(acc, -sl.get(k).copied().unwrap_or_default(), -sg.get(k).copied().unwrap_or_default(), text);
        }
        Ok(())
    }
}

/// Period run: time-based schedules up to the month of the run date.
pub(crate) fn run(cfg: &Config, st: &State, r: &RevenueRun) -> R<Draft> {
    let rv = cfg.sales.revenue.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("revenue recognition")))?;
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let mut out = Out { lines: Vec::new(), recognised: Vec::new() };
    for (key, sc) in &st.sales.schedules {
        if !matches!(recognition_of(cfg, st, &key.0, key.1), Some(Recognition::Time | Recognition::BillingTime)) {
            continue;
        }
        let Some(start) = sc.start else { continue };
        if sc.months_done >= sc.months || r.date < start {
            continue;
        }
        let elapsed = u32::try_from((months_between(start, r.date) + 1).clamp(0, i64::from(sc.months))).unwrap_or(0);
        if elapsed <= sc.months_done {
            continue;
        }
        let (n, left) = (elapsed - sc.months_done, sc.months - sc.months_done);
        let open = sc.deferred();
        let (l, g) = if elapsed == sc.months {
            open
        } else {
            let f = crate::engine::div(Decimal::from(n), Decimal::from(left))?;
            (round_to(mul(open.0, f)?, dl), round_to(mul(open.1, f)?, dg))
        };
        let weights: Vec<(String, Decimal)> = sc.accounts.iter().map(|(a, v)| (a.clone(), v.0)).collect();
        out.line(&rv.deferred_account, l, g, "revenue recognised");
        out.revenue(&weights, l, g, dl, dg, "revenue recognised")?;
        out.recognised.push(Recognised { key: key.clone(), amount: (l, g), months: n, cost: (Decimal::ZERO, Decimal::ZERO), event_done: false });
    }
    if out.recognised.is_empty() {
        return Err(sales_err(SalesRejection::NothingDue));
    }
    Ok(Draft {
        doc_type: rv.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Revenue recognition to {}", r.date),
        lines: out.lines,
        sales: Some(SalesRecord::Recognition(out.recognised)),
        ..Draft::default()
    })
}

/// An event on an order item: releases plan dates waiting for it; recognises event-based
/// revenue with its deferred cost of sales; with a percentage, recognises by progress.
pub(crate) fn event(cfg: &Config, st: &State, e: &SalesEvent) -> R<Draft> {
    let os = st.sales.orders.get(&e.order).ok_or_else(|| unknown("order", &e.order))?;
    let it = os.items.get(&e.item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: e.order.clone(), item: e.item }))?;
    if it.events.contains(&e.event) && e.percent.is_none() {
        return Err(Rejection::NothingToChange);
    }
    let (dl, dg) = (decimals(cfg, &cfg.local_currency)?, decimals(cfg, &cfg.group_currency)?);
    let key = (e.order.clone(), e.item, 0u32);
    let sc = st.sales.schedules.get(&key).cloned().unwrap_or_default();
    let mut out = Out { lines: Vec::new(), recognised: Vec::new() };
    let rec = recognition_of(cfg, st, &e.order, e.item).unwrap_or_default();
    match (&rec, e.percent) {
        (Recognition::Event(name), None) if *name == e.event => {
            let rv = cfg.sales.revenue.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("revenue recognition")))?;
            let (l, g) = sc.deferred();
            let weights: Vec<(String, Decimal)> = sc.accounts.iter().map(|(a, v)| (a.clone(), v.0)).collect();
            if l > Decimal::ZERO {
                out.line(&rv.deferred_account, l, g, &e.event);
                out.revenue(&weights, l, g, dl, dg, &e.event)?;
            }
            let cost = (sc.cost_deferred.0 - sc.cost_released.0, sc.cost_deferred.1 - sc.cost_released.1);
            if !cost.0.is_zero() || !cost.1.is_zero() {
                let (Some(dc), Some(ca)) = (&rv.deferred_cost_account, &rv.cost_account) else {
                    return Err(sales_err(SalesRejection::NotConfigured("deferred cost of sales accounts")));
                };
                out.line(ca, cost.0, cost.1, &e.event);
                out.line(dc, -cost.0, -cost.1, &e.event);
            }
            let amount = if l > Decimal::ZERO { (l, g) } else { (Decimal::ZERO, Decimal::ZERO) };
            out.recognised.push(Recognised { key, amount, months: 0, cost, event_done: true });
        }
        (Recognition::Progress, Some(pct)) => {
            let rv = cfg.sales.revenue.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("revenue recognition")))?;
            if pct <= Decimal::ZERO || pct > Decimal::ONE_HUNDRED {
                return Err(Rejection::NotPositive("percent"));
            }
            let orec = order_record(st, &e.order)?;
            let v = orec
                .values
                .iter()
                .find(|v| v.item == e.item)
                .ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: e.order.clone(), item: e.item }))?;
            let target = round_to(crate::engine::div(mul(v.net_local, pct)?, Decimal::ONE_HUNDRED)?, dl);
            let l = target.checked_sub(sc.recognized.0).ok_or(Rejection::Overflow)?;
            if l <= Decimal::ZERO {
                return Err(sales_err(SalesRejection::NothingDue));
            }
            let g = crate::engine::translate(cfg, l, &cfg.local_currency, &cfg.group_currency, e.date)?;
            // Deferred (billed ahead) first, the rest is an unbilled receivable.
            let open = sc.deferred();
            let from_deferred = open.0.max(Decimal::ZERO).min(l);
            let gd = if from_deferred == l { g } else { crate::engine::share(g, from_deferred, l, dg)? };
            out.line(&rv.deferred_account, from_deferred, gd, "progress");
            out.line(&rv.unbilled_account, l - from_deferred, g - gd, "progress");
            let weights: Vec<(String, Decimal)> = v.accounts.clone();
            out.revenue(&weights, l, g, dl, dg, "progress")?;
            out.recognised.push(Recognised { key, amount: (l, g), months: 0, cost: (Decimal::ZERO, Decimal::ZERO), event_done: false });
        }
        _ => {}
    }
    let doc_type = match (&cfg.sales.revenue, out.lines.is_empty()) {
        (Some(rv), false) => rv.doc_type.clone(),
        _ if cfg.sales.record_doc_type.is_empty() => return Err(sales_err(SalesRejection::NotConfigured("record document type"))),
        _ => cfg.sales.record_doc_type.clone(),
    };
    Ok(Draft {
        doc_type,
        date: e.date,
        currency: cfg.local_currency.clone(),
        text: format!("{} for {}/{}", e.event, e.order, e.item),
        reference: Some(e.order.clone()),
        lines: out.lines,
        sales: Some(SalesRecord::Event { order: e.order.clone(), item: e.item, event: e.event.clone(), recognised: out.recognised }),
        ..Draft::default()
    })
}

/// One schedule in the reconciliation: billed = recognised + deferred (deferred negative =
/// unbilled receivable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportRow {
    pub order: String,
    pub item: u32,
    pub slot: u32,
    pub billed: Decimal,
    pub recognised: Decimal,
    pub deferred: Decimal,
}

pub fn report(st: &State) -> Vec<ReportRow> {
    st.sales
        .schedules
        .iter()
        .map(|(k, s)| ReportRow {
            order: k.0.clone(),
            item: k.1,
            slot: k.2,
            billed: s.billed.0,
            recognised: s.recognized.0,
            deferred: s.deferred().0,
        })
        .collect()
}
