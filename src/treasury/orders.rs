//! Expected payments from open purchase and sales orders for the liquidity forecast (TRY-005).
//!
//! Purchase orders: every order line still to be invoiced gives an outflow of its open value
//! (open quantity x price / price unit, order currency) on the day it is expected to be paid:
//! the line's planned delivery date (else the order date) as baseline of the order's payment
//! terms (else the vendor's), paid on the first cash-discount date when the terms offer one,
//! else on the net due date. Lines free of charge, returns lines and lines with a final
//! invoice give nothing; a line whose delivery is completed expects invoices only for what was
//! received.
//!
//! Sales orders: every standard order item still to be billed gives an inflow of its open
//! gross value (net + tax, document currency) on the net due date of the order's terms (else the
//! payer's) from the order's fixed value date, else the order date; terms that split into
//! installments give one flow per installment. Items billed by a billing plan give one flow per
//! plan date not billed yet, with that date as baseline: a milestone its percentage or value,
//! the closing date what the milestones leave, a periodic plan the item value per period.
//! Down-payment dates give nothing here (the down-payment request is a noted item).
//!
//! Pure read over configuration and state; amounts are rounded to the currency's decimals.

use super::*;
use crate::engine::{div, mul, share};
use crate::sales::plans::{periodic_dates, BillingPlan, PlanKind};
use crate::sales::{BillingRelevance, OrderKind};

/// Forecast level of purchase-order flows.
pub const PURCHASE_ORDERS: &str = "Purchase orders";
/// Forecast level of sales-order flows.
pub const SALES_ORDERS: &str = "Sales orders";

/// One expected payment of an open order (inflows positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderFlow {
    pub level: String,
    /// Purchase order number, or the sales order's document number.
    pub order: String,
    pub item: u32,
    pub currency: String,
    pub date: Date,
    pub amount: Decimal,
}

/// Payment day from a baseline: the first discount date when `early` and the terms offer a
/// discount, else the net due date; the baseline itself without terms or with terms that do not
/// resolve.
fn pay_day(cfg: &Config, terms: Option<&str>, baseline: Date, early: bool) -> Date {
    let Some(t) = terms else { return baseline };
    match crate::terms::due_dates(cfg, t, baseline) {
        Ok(d) => match d.discount1 {
            Some((day, _)) if early => day,
            _ => d.net,
        },
        Err(_) => baseline,
    }
}

fn partner_terms<'a>(cfg: &'a Config, partner: &str) -> Option<&'a str> {
    cfg.partners.get(partner).and_then(|p| p.payment_terms.as_deref())
}

/// Expected payments of all open purchase and sales orders, in order of the order numbers.
pub fn order_flows(cfg: &Config, st: &State) -> R<Vec<OrderFlow>> {
    let mut out = purchase_flows(cfg, st)?;
    out.extend(sales_flows(cfg, st)?);
    Ok(out)
}

/// Outflows of the open purchase-order lines.
pub fn purchase_flows(cfg: &Config, st: &State) -> R<Vec<OrderFlow>> {
    let mut out = Vec::new();
    for o in st.logistics.orders.values() {
        let dp = decimals(cfg, &o.currency)?;
        let terms = o.terms.as_deref().or_else(|| partner_terms(cfg, &o.vendor));
        for ol in &o.lines {
            let s = st.logistics.line(&crate::logistics::line_key(&o.po, ol.item));
            if ol.free_of_charge || ol.returns_item || s.final_invoice > 0 {
                continue;
            }
            let expected = if ol.delivery_completed || s.completed > 0 { s.received } else { ol.quantity };
            let q = math::sub(expected, s.invoiced)?.max(Decimal::ZERO);
            let open = round_to(div(mul(q, ol.price)?, ol.price_unit())?, dp);
            if open.is_zero() {
                continue;
            }
            let baseline = ol.delivery_date.unwrap_or(o.date);
            out.push(OrderFlow {
                level: PURCHASE_ORDERS.to_string(),
                order: o.po.clone(),
                item: ol.item,
                currency: o.currency.clone(),
                date: pay_day(cfg, terms, baseline, true),
                amount: -open,
            });
        }
    }
    Ok(out)
}

/// Inflows of the open standard sales-order items.
pub fn sales_flows(cfg: &Config, st: &State) -> R<Vec<OrderFlow>> {
    let mut out = Vec::new();
    for (no, os) in &st.sales.orders {
        if os.kind != OrderKind::Standard {
            continue;
        }
        let Ok(rec) = crate::sales::order_record(st, no) else { continue };
        let order = &rec.order;
        let cur = order.currency.clone();
        let dp = decimals(cfg, &cur)?;
        let terms = order.terms.clone().or_else(|| partner_terms(cfg, &os.payer).map(str::to_string));
        // Installment terms split every flow by percentage, each part with its own terms.
        let parts: Vec<(Decimal, Option<String>)> = match terms.as_ref().and_then(|t| cfg.sales.installments.get(t)) {
            Some(plan) => plan.iter().map(|i| (i.percent, Some(i.terms.clone()))).collect(),
            None => vec![(Decimal::ONE_HUNDRED, terms.clone())],
        };
        let mut push = |item: u32, baseline: Date, gross: Decimal| -> R<()> {
            let mut left = gross;
            for (n, (pct, t)) in parts.iter().enumerate() {
                // The last part takes the rounding rest.
                let amount = if n + 1 == parts.len() { left } else { share(gross, *pct, Decimal::ONE_HUNDRED, dp)? };
                left = math::sub(left, amount)?;
                if amount.is_zero() {
                    continue;
                }
                let base = order.value_date.unwrap_or(baseline);
                out.push(OrderFlow {
                    level: SALES_ORDERS.to_string(),
                    order: no.clone(),
                    item,
                    currency: cur.clone(),
                    date: pay_day(cfg, t.as_deref(), base, false),
                    amount,
                });
            }
            Ok(())
        };
        for (item_no, it) in &os.items {
            let Some(cat) = cfg.sales.item_categories.get(&it.category) else { continue };
            let Some(v) = rec.values.iter().find(|v| v.item == *item_no) else { continue };
            // Gross value of the whole item in document currency.
            let gross = if cur == cfg.local_currency {
                v.gross_local
            } else if v.net_local.is_zero() {
                v.net_doc
            } else {
                share(v.net_doc, v.gross_local, v.net_local, dp)?
            };
            match cat.billing {
                BillingRelevance::None => {}
                BillingRelevance::Delivery | BillingRelevance::Order | BillingRelevance::ThirdParty => {
                    if it.ordered <= Decimal::ZERO {
                        continue;
                    }
                    let q = math::sub(it.ordered, it.billed)?.max(Decimal::ZERO);
                    let open = share(gross, q, it.ordered, dp)?;
                    if !open.is_zero() {
                        push(*item_no, order.date, open)?;
                    }
                }
                BillingRelevance::Plan => {
                    let Some(plan) = order.items.iter().find(|i| i.item == *item_no).and_then(|i| i.plan.as_ref()) else { continue };
                    match plan {
                        BillingPlan::Milestone(dates) => {
                            let mut taken = Decimal::ZERO;
                            let mut closing = None;
                            for (i, pd) in dates.iter().enumerate() {
                                if it.plan_billed.contains(&i) {
                                    continue;
                                }
                                match pd.kind {
                                    PlanKind::DownPayment => {}
                                    PlanKind::Closing => closing = Some(pd.date),
                                    PlanKind::Milestone => {
                                        let amount = match (pd.percent, pd.value) {
                                            (Some(p), _) => share(gross, p, Decimal::ONE_HUNDRED, dp)?,
                                            (None, Some(val)) if !v.net_doc.is_zero() => share(val, gross, v.net_doc, dp)?,
                                            (None, Some(val)) => val,
                                            (None, None) => Decimal::ZERO,
                                        };
                                        taken = math::add(taken, amount)?;
                                        if !amount.is_zero() {
                                            push(*item_no, pd.date, amount)?;
                                        }
                                    }
                                }
                            }
                            if let Some(date) = closing {
                                // What the billed share and the open milestones leave.
                                let unbilled = round_to(mul(gross, math::sub(Decimal::ONE, it.fraction)?.max(Decimal::ZERO))?, dp);
                                let rest = math::sub(unbilled, taken)?;
                                if rest > Decimal::ZERO {
                                    push(*item_no, date, rest)?;
                                }
                            }
                        }
                        BillingPlan::Periodic { start, end, months, in_advance } => {
                            for (i, (bill, _)) in periodic_dates(*start, *end, *months, *in_advance).into_iter().enumerate() {
                                if !it.plan_billed.contains(&i) && !gross.is_zero() {
                                    push(*item_no, bill, gross)?;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}
