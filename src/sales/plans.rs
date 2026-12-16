//! Down payments and billing plans (SAL-004, SAL-060 to SAL-072): down-payment requests as noted
//! items, down payments received on the alternative reconciliation account, their clearing
//! in the final invoice at their own rate, milestone plans (percentage or value, blocked
//! until an event, closing invoice) and periodic plans (in advance or in arrears).

use super::billing::{value, Pending};
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanKind {
    Milestone,
    /// Creates a down-payment request.
    DownPayment,
    /// Bills what the milestones left (final statement of the contract).
    Closing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDate {
    pub date: Date,
    pub kind: PlanKind,
    #[serde(default)]
    pub percent: Option<Decimal>,
    /// Value in document currency (instead of a percentage).
    #[serde(default)]
    pub value: Option<Decimal>,
    /// Billing block released by this event (dispatch, commissioning, ...).
    #[serde(default)]
    pub event: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BillingPlan {
    Milestone(Vec<PlanDate>),
    /// One invoice of the item value per period of `months`, from `start` until `end`.
    Periodic {
        start: Date,
        end: Date,
        months: u32,
        in_advance: bool,
    },
}

/// Billing dates of a periodic plan with the start of the period each one bills.
pub fn periodic_dates(start: Date, end: Date, months: u32, in_advance: bool) -> Vec<(Date, Date)> {
    let mut out = Vec::new();
    if months == 0 {
        return out;
    }
    let mut k = 0u32;
    loop {
        let from = start.add_months(k * months, None);
        if from > end || k > 1200 {
            break;
        }
        let bill = if in_advance { from } else { start.add_months((k + 1) * months, None).add_days(-1) };
        out.push((bill, from));
        k += 1;
    }
    out
}

/// The plan date `index` of an order item as an item to bill.
pub(crate) fn resolve(st: &State, order: &str, item: u32, index: usize, date: Date, cat: Category) -> R<Pending> {
    let os = st.sales.orders.get(order).ok_or_else(|| unknown("order", order))?;
    let it = os.items.get(&item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: order.to_string(), item }))?;
    let orec = order_record(st, order)?;
    let oi =
        orec.order.items.iter().find(|i| i.item == item).ok_or_else(|| sales_err(SalesRejection::UnknownItem { order: order.to_string(), item }))?;
    let plan = oi.plan.as_ref().ok_or(sales_err(SalesRejection::WrongCategory("the item has no billing plan")))?;
    if it.plan_billed.contains(&index) {
        return Err(sales_err(SalesRejection::AlreadyBilled { order: order.to_string(), item }));
    }
    let pending = |fraction: Decimal, scale: Decimal, service: Option<(Date, u32)>| Pending {
        order: order.to_string(),
        item,
        delivery: None,
        quantity: Decimal::ZERO,
        plan_index: Some(index),
        fraction,
        scale,
        service,
    };
    match plan {
        BillingPlan::Milestone(dates) => {
            let pd = dates.get(index).ok_or_else(|| unknown("plan date", &index.to_string()))?;
            let wanted = if pd.kind == PlanKind::DownPayment { Category::DownPaymentRequest } else { Category::Invoice };
            if cat != wanted && !(cat == Category::ProForma && wanted == Category::Invoice) {
                return Err(sales_err(SalesRejection::WrongCategory("billing type does not fit the plan date")));
            }
            if let Some(e) = &pd.event {
                if !it.events.contains(e) {
                    return Err(sales_err(SalesRejection::BillingBlocked(format!("{order}/{item}: waiting for {e}"))));
                }
            }
            if date < pd.date {
                return Err(sales_err(SalesRejection::NotDue(pd.date)));
            }
            let net = orec.values.iter().find(|v| v.item == item).map_or(Decimal::ZERO, |v| v.net_doc);
            let f = match (pd.kind, pd.percent, pd.value) {
                (PlanKind::Closing, _, _) => Decimal::ONE - it.fraction,
                (_, Some(p), _) => p / Decimal::ONE_HUNDRED,
                (_, None, Some(v)) if !net.is_zero() => v / net,
                _ => return Err(sales_err(SalesRejection::NotConfigured("plan date without percentage or value"))),
            };
            if f <= Decimal::ZERO {
                return Err(sales_err(SalesRejection::NothingToBill));
            }
            if pd.kind == PlanKind::DownPayment {
                return Ok(pending(Decimal::ZERO, f, None));
            }
            if it.fraction + f > Decimal::ONE {
                return Err(sales_err(SalesRejection::AlreadyBilled { order: order.to_string(), item }));
            }
            Ok(pending(f, f, None))
        }
        BillingPlan::Periodic { start, end, months, in_advance } => {
            if cat != Category::Invoice && cat != Category::ProForma {
                return Err(sales_err(SalesRejection::WrongCategory("billing type does not fit the plan date")));
            }
            let dates = periodic_dates(*start, *end, *months, *in_advance);
            let (bill, from) = dates.get(index).copied().ok_or_else(|| unknown("plan date", &index.to_string()))?;
            if date < bill {
                return Err(sales_err(SalesRejection::NotDue(bill)));
            }
            Ok(pending(Decimal::ZERO, Decimal::ONE, Some((from, *months))))
        }
    }
}

/// Down-payment request (SAL-060, SAL-069): a noted item for the plan date's share of the
/// item's gross value; no ledger value, visible to credit and dunning.
pub(crate) fn request(cfg: &Config, st: &State, req: &BillingRequest, bt: &BillingType, pending: &[Pending]) -> R<Draft> {
    let [p] = pending else {
        return Err(sales_err(SalesRejection::WrongCategory("one plan date per down-payment request")));
    };
    let v = value(cfg, st, req, bt, pending)?;
    let amount: Decimal = v.items.iter().map(|x| x.net + x.tax.iter().map(|t| t.amount).sum::<Decimal>()).sum();
    let os = st.sales.orders.get(&p.order).ok_or_else(|| unknown("order", &p.order))?;
    Ok(Draft {
        doc_type: bt.doc_type.clone(),
        date: req.date,
        currency: os.currency.clone(),
        text: format!("Down payment request {} for {}", amount, p.order),
        reference: Some(p.order.clone()),
        sales: Some(SalesRecord::DownPaymentRequest(DpRequestRecord {
            order: p.order.clone(),
            item: p.item,
            plan_index: p.plan_index.unwrap_or_default(),
            payer: os.payer.clone(),
            currency: os.currency.clone(),
            amount,
        })),
        ..Draft::default()
    })
}

/// Open down-payment requests (noted items) of a customer: (request, order, amount).
pub fn noted_items(st: &State, customer: &str) -> Vec<(String, String, Decimal)> {
    st.sales.dp_requests.iter().filter(|(_, r)| r.open && r.payer == customer).map(|(n, r)| (n.clone(), r.order.clone(), r.amount)).collect()
}

/// A down payment received for an order (SAL-061 to SAL-063).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownPayment {
    pub date: Date,
    pub order: String,
    /// The request it pays (the noted item is then closed).
    #[serde(default)]
    pub request: Option<String>,
    pub bank_account: String,
    /// Amount received in order currency, tax included.
    pub amount: Decimal,
    /// Tax on advances (services): the tax included in the amount is owed now.
    #[serde(default)]
    pub tax_code: Option<String>,
    #[serde(default)]
    pub rate: Option<Decimal>,
}

/// Dr bank / Cr down-payment account of the payer (alternative reconciliation account),
/// linked to the order; tax on the advance to its clearing account.
pub(crate) fn down_payment(cfg: &Config, st: &State, r: &DownPayment) -> R<Draft> {
    let dc = cfg.sales.down_payments.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("down payments")))?;
    let os = st.sales.orders.get(&r.order).ok_or_else(|| unknown("order", &r.order))?;
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("amount"));
    }
    crate::engine::check_scale(cfg, &os.currency, r.amount)?;
    if let Some(q) = &r.request {
        match st.sales.dp_requests.get(q) {
            Some(x) if x.open && x.order == r.order => {}
            _ => return Err(unknown("open down payment request", q)),
        }
    }
    let partner = cfg.partners.get(&os.payer).ok_or_else(|| unknown("customer", &os.payer))?;
    let recon = partner.account.clone().ok_or_else(|| Rejection::PartnerRequired(os.payer.clone()))?;
    let (dp_acc, indicator) = super::taxes::down_payment_account(cfg, &recon)?;
    let fx = Fx::new(cfg, &dc.doc_type, &os.currency, r.date, r.rate)?;
    let mut dp = crate::engine::new_line(LineRole::Customer, dp_acc);
    dp.special = indicator;
    dp.baseline = Some(r.date);
    dp.partner = Some(os.payer.clone());
    dp.assignment = Some(r.order.clone());
    dp.text = Some("down payment".into());
    fx.fill(&mut dp, -r.amount)?;
    let mut bank = crate::engine::new_line(LineRole::Payment, r.bank_account.clone());
    (bank.doc, bank.local, bank.group) = (-dp.doc, -dp.local, -dp.group);
    let mut lines = vec![dp.clone(), bank];
    let mut tax = Vec::new();
    let mut tax_items = Vec::new();
    let mut tax_data = None;
    if let Some(code) = r.tax_code.as_deref().filter(|c| super::taxes::module_code(cfg, c)).map(|c| super::taxes::resolve(cfg, c).to_string()) {
        // Tax module (SAL-062, TAX-080): the advance is gross; the tax is posted against the
        // key's down-payment clearing account (":DP") with tax items of kind down payment,
        // which the final invoice reverses.
        let ctx = crate::tax::TaxContext {
            currency: &os.currency,
            rt: fx.rt,
            translation_date: r.date,
            tax_date: r.date,
            rate_date: r.date,
            tax_factor: r.rate,
            business_place: cfg.tax.default_business_place.clone(),
            doc_kind: None,
            down_payment: true,
            discount_pct: None,
        };
        let mut base = vec![Line { tax_code: Some(code.clone()), ..dp.clone() }];
        let res = crate::tax::apply_to_lines(cfg, &ctx, &mut base, &[true], &[None], &[])?;
        if let Some(l) = lines.first_mut() {
            l.tax_code = Some(code.clone());
        }
        lines.extend(res.lines);
        tax_items = res.items;
        tax_data = Some(super::taxes::tax_data(cfg, r.date, &os.payer, None, None));
    } else if let Some(code) = &r.tax_code {
        let dd = decimals(cfg, &os.currency)?;
        let clearing = dc.tax_clearing_account.clone().ok_or(sales_err(SalesRejection::NotConfigured("tax clearing account for down payments")))?;
        // Tax included in the amount: base = amount x 100 / (100 + rate).
        let pct: Decimal = super::taxes::interim(cfg, code, Decimal::ONE_HUNDRED, 10)?.iter().map(|t| t.amount).sum();
        let base = round_to(mul(r.amount, Decimal::ONE_HUNDRED)? / (Decimal::ONE_HUNDRED + pct), dd);
        for t in cfg.sales.tax(code, base, dd)? {
            let (l, g) = fx.amt(t.amount)?;
            let mut c = crate::engine::new_line(LineRole::Sales, clearing.clone());
            (c.doc, c.local, c.group) = (t.amount, l, g);
            let mut o = crate::engine::new_line(LineRole::Sales, t.account.clone());
            (o.doc, o.local, o.group) = (-t.amount, -l, -g);
            o.text = Some(t.code.clone());
            lines.push(c);
            lines.push(o);
            tax.push((t.account.clone(), t.amount, l, g));
        }
    }
    Ok(Draft {
        doc_type: dc.doc_type.clone(),
        date: r.date,
        currency: os.currency.clone(),
        text: format!("Down payment for {}", r.order),
        reference: r.request.clone(),
        lines,
        tax_items,
        tax_data,
        payment: true,
        sales: Some(SalesRecord::DownPayment(Box::new(DpRecord {
            order: r.order.clone(),
            request: r.request.clone(),
            line: 1,
            doc: r.amount,
            local: -dp.local,
            group: -dp.group,
            tax,
        }))),
        ..Draft::default()
    })
}

/// Received, not yet settled down payments of the orders (still open items).
pub(crate) fn open_down_payments(st: &State, orders: &BTreeSet<String>) -> Vec<(ItemRef, DpItem)> {
    st.sales
        .dp_items
        .iter()
        .filter(|(it, x)| !x.settled && orders.contains(&x.order) && st.open.contains(*it))
        .map(|(it, x)| (it.clone(), x.clone()))
        .collect()
}

use super::state::DpItem;
