//! Customer self-billing (SAL-122): a large customer settles by its own document instead of
//! paying our invoice. The settlement is posted as our invoice: the deliveries it covers are
//! billed at our prices, the customer's document number becomes the reference, and the
//! customer item shows what the customer settled. A difference within the tolerance is written
//! off to the difference account; a larger one stays open on the customer as a separate item
//! to be clarified (claimed again or credited later), so the billed revenue is never changed by
//! the customer's figure.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfBillingConfig {
    /// Largest difference (document currency, either sign) written off automatically.
    pub tolerance: Decimal,
    /// Account the small differences go to.
    pub difference_account: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfBilling {
    /// The billing the settlement covers (invoice type, deliveries or orders).
    pub billing: BillingRequest,
    /// The customer's settlement number (ledger reference).
    pub customer_document: String,
    /// Amount the customer settles, including tax (document currency).
    pub amount: Decimal,
}

pub(crate) fn post(cfg: &Config, st: &State, r: &SelfBilling, ctx: &crate::periods::Context) -> R<Draft> {
    let sc = cfg.sales.self_billing.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("self-billing")))?;
    if r.customer_document.trim().is_empty() {
        return Err(Rejection::HeaderFieldRequired { field: "customer document" });
    }
    if r.amount <= Decimal::ZERO {
        return Err(Rejection::NotPositive("self-billing amount"));
    }
    let bt = cfg.sales.billing_types.get(&r.billing.billing_type).ok_or_else(|| unknown("billing type", &r.billing.billing_type))?;
    if bt.category != Category::Invoice || bt.cash {
        return Err(sales_err(SalesRejection::SelfBilling("a self-billing settlement is posted as a credit invoice")));
    }
    let mut d = super::billing::billing(cfg, st, &r.billing, ctx)?;
    if !matches!(d.sales, Some(SalesRecord::Billing(_))) {
        return Err(sales_err(SalesRejection::SelfBilling("the billing could not be posted")));
    }
    let idx: Vec<usize> = d.lines.iter().enumerate().filter(|(_, l)| l.role == LineRole::Customer).map(|(i, _)| i).collect();
    let [ci] = idx.as_slice() else {
        return Err(sales_err(SalesRejection::SelfBilling("the billing must have one customer item")));
    };
    let ci = *ci;
    let ours = d.lines.get(ci).cloned().ok_or_else(|| Rejection::Internal("customer item".into()))?;
    let diff = r.amount - ours.doc;
    let fx = Fx::new(cfg, &d.doc_type, &d.currency, d.date, None)?;
    if diff.abs() <= sc.tolerance {
        if !diff.is_zero() {
            let (dl, dg) = fx.amt(diff)?;
            if let Some(c) = d.lines.get_mut(ci) {
                (c.doc, c.local, c.group) = (c.doc + diff, c.local + dl, c.group + dg);
            }
            let mut w = crate::engine::new_line(LineRole::SmallDifference, sc.difference_account.clone());
            (w.doc, w.local, w.group) = (-diff, -dl, -dg);
            w.text = Some(format!("self-billing difference {}", r.customer_document));
            d.lines.push(w);
        }
    } else {
        // The customer's figure is the item it settles; the rest stays open for clarification.
        let (sl, sg) = fx.amt(r.amount)?;
        let mut rest = ours.clone();
        (rest.doc, rest.local, rest.group) = (ours.doc - r.amount, ours.local - sl, ours.group - sg);
        rest.text = Some(format!("self-billing difference {}", r.customer_document));
        rest.discount_base = None;
        if let Some(c) = d.lines.get_mut(ci) {
            (c.doc, c.local, c.group) = (r.amount, sl, sg);
            c.discount_base = None;
        }
        d.lines.push(rest);
    }
    d.reference = Some(r.customer_document.clone());
    d.text = format!("Self-billing {} by {}", r.customer_document, ours.partner.unwrap_or_default());
    Ok(d)
}
