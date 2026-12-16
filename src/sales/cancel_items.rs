//! Cancellation of selected items of a billing document (SAL-124): the rest of the document
//! stays valid. The cancellation takes back the selected items' pricing elements on the
//! accounts the sales account derivation gives them, their accruals and their tax, at the
//! rate the billing posted at, with one customer item for the total that refers to the
//! billing's customer item (left open, to be cleared against it or a payment). The cancelled
//! quantities are billable again. Negative posting follows the cancellation type's rule.
//!
//! An item whose revenue was deferred or that accrued a rebate is not cancelled this way (a
//! credit memo takes it back), nor is a billing with tax collected at source, deducted down
//! payments, a card authorisation or more than one customer item (installments): those are
//! cancelled whole. Once an item is cancelled, the whole document is no longer cancelled or
//! corrected; the remaining items are cancelled by item.

use super::pricing::sales_account;
use super::*;
use crate::engine::{fiscal, new_line};

/// One item to cancel: the order item it billed (the order may be left out when the item
/// number is unique on the billing).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CancelItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<String>,
    pub item: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemCancellation {
    /// Billing type of category cancellation.
    pub billing_type: String,
    pub date: Date,
    /// Billing document whose items are cancelled.
    pub reference: String,
    pub items: Vec<CancelItem>,
}

/// Items of `number` cancelled one by one so far.
fn cancelled<'a>(st: &'a State, number: &'a str) -> impl Iterator<Item = &'a BilledItem> + 'a {
    st.documents
        .values()
        .filter_map(move |d| match d.sales.as_deref() {
            Some(SalesRecord::Billing(b))
                if b.category == Category::Cancellation && !b.items.is_empty() && b.reference.as_deref() == Some(number) =>
            {
                Some(b.items.iter())
            }
            _ => None,
        })
        .flatten()
}

fn same(a: &BilledItem, b: &BilledItem) -> bool {
    a.order == b.order && a.item == b.item && a.delivery == b.delivery && a.plan_index == b.plan_index
}

/// A billing with items cancelled one by one is not cancelled or corrected as a whole.
pub(crate) fn check_whole(st: &State, number: &str) -> R<()> {
    if cancelled(st, number).next().is_some() {
        return Err(Rejection::ReversalBlocked { document: number.to_string(), reason: "items of this billing are cancelled one by one" });
    }
    Ok(())
}

fn blocked<T>(number: &str, reason: &'static str) -> R<T> {
    Err(Rejection::ReversalBlocked { document: number.to_string(), reason })
}

pub(crate) fn post(cfg: &Config, st: &State, r: &ItemCancellation) -> R<Draft> {
    let bt = cfg.sales.billing_types.get(&r.billing_type).ok_or_else(|| unknown("billing type", &r.billing_type))?;
    if bt.category != Category::Cancellation {
        return Err(sales_err(SalesRejection::WrongCategory("items are cancelled with a cancellation billing type")));
    }
    let number = r.reference.as_str();
    let (orig, rec) = billing_record(st, number)?;
    if !matches!(rec.category, Category::Invoice | Category::DebitMemo | Category::CreditMemo | Category::Returns) {
        return Err(sales_err(SalesRejection::WrongCategory("only invoices, debit and credit memos and returns are cancelled by item")));
    }
    if st.reversed.contains(number) {
        return blocked(number, "the billing is already cancelled");
    }
    if r.items.is_empty() {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    if !orig.wht_items.is_empty() || !rec.dp_settled.is_empty() || rec.card_authorisation.is_some() {
        return blocked(number, "a billing with collected tax, deducted down payments or a card payment is cancelled whole");
    }
    let customer: Vec<&Line> = orig.lines.iter().filter(|l| l.role == LineRole::Customer && l.open_item).collect();
    let [cl] = customer.as_slice() else {
        return blocked(number, "a billing without exactly one customer item is cancelled whole");
    };
    // The selected items: each once, each unique on the billing, none cancelled before.
    let mut selected: Vec<&BilledItem> = Vec::with_capacity(r.items.len());
    for sel in &r.items {
        let mut hits = rec.items.iter().filter(|b| b.item == sel.item && sel.order.as_ref().is_none_or(|o| *o == b.order));
        let (Some(bi), None) = (hits.next(), hits.next()) else {
            return Err(sales_err(SalesRejection::UnknownItem { order: sel.order.clone().unwrap_or_default(), item: sel.item }));
        };
        if selected.iter().any(|x| same(x, bi)) {
            return Err(sales_err(SalesRejection::DuplicateSource(format!("{}/{}", bi.order, bi.item))));
        }
        if cancelled(st, number).any(|x| same(x, bi)) {
            return blocked(number, "the item is already cancelled");
        }
        if bi.rev.is_some() || !bi.rebates.is_empty() {
            return blocked(number, "revenue of the item is deferred or a rebate was accrued; post a credit memo");
        }
        selected.push(bi);
    }

    let s = rec.category.sign();
    let cur = rec.currency.as_str();
    let dd = decimals(cfg, cur)?;
    // The billing's own rate: the cancelled lines take back exactly what was posted.
    let fx = Fx::new(cfg, &orig.doc_type, cur, rec.date, rec.ledger_rate)?;
    let mut lines: Vec<Line> = Vec::new();
    let mut taxes = super::taxes::TaxAcc::default();
    let (mut net, mut tax, mut excluded) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    let push = |lines: &mut Vec<Line>, account: &str, doc: Decimal, text: &str| -> R<()> {
        if doc.is_zero() {
            return Ok(());
        }
        let mut l = new_line(LineRole::Sales, account.to_string());
        fx.fill(&mut l, doc)?;
        l.text = Some(text.to_string());
        lines.push(l);
        Ok(())
    };
    for bi in &selected {
        let orec = order_record(st, &bi.order)?;
        let org = orec.order.sales_org.as_deref();
        let oi = orec.order.items.iter().find(|i| i.item == bi.item).ok_or_else(|| unknown("order item", &bi.item.to_string()))?;
        let cat = item_category(cfg, &oi.category)?;
        let first = lines.len();
        let mut item_net = Decimal::ZERO;
        let mut item_excluded = Decimal::ZERO;
        for c in &bi.conditions {
            if !c.statistical && !c.value.is_zero() {
                let rule = sales_account(cfg, c.account_key.as_deref().unwrap_or("-"), &rec.payer, &bi.material, org)?;
                push(&mut lines, &rule.account, s * c.value, &c.condition)?;
                item_net = item_net.checked_add(c.value).ok_or(Rejection::Overflow)?;
                if c.no_cash_discount {
                    item_excluded = item_excluded.checked_add(c.value).ok_or(Rejection::Overflow)?;
                }
            }
            if let Some(ak) = &c.accrual_key {
                let rule = sales_account(cfg, ak, &rec.payer, &bi.material, org)?;
                let acc = rule.accrual_account.as_deref().ok_or_else(|| sales_err(SalesRejection::NoAccrualAccount(ak.clone())))?;
                push(&mut lines, &rule.account, -s * c.value, &c.condition)?;
                push(&mut lines, acc, s * c.value, &c.condition)?;
            }
        }
        if let Some(sl) = lines.get_mut(first..) {
            super::segment::billing_lines(cfg, sl, &bi.order, &orec.order, oi);
        }
        let parts = match bi.tax_code.as_deref() {
            Some(code) if !item_net.is_zero() => super::taxes::parts(cfg, code, item_net, dd, rec.date)?,
            _ => Vec::new(),
        };
        let item_tax = super::taxes::charged(&parts);
        taxes.add(&parts, -s);
        if cat.no_cash_discount {
            item_excluded = item_net.checked_add(item_tax).ok_or(Rejection::Overflow)?;
        }
        net = net.checked_add(item_net).ok_or(Rejection::Overflow)?;
        tax = tax.checked_add(item_tax).ok_or(Rejection::Overflow)?;
        excluded = excluded.checked_add(item_excluded).ok_or(Rejection::Overflow)?;
    }
    let doc_kind = match rec.category {
        Category::CreditMemo | Category::Returns => Some(crate::tax::GstDocKind::CreditNote),
        Category::DebitMemo => Some(crate::tax::GstDocKind::DebitNote),
        _ => None,
    };
    let (tax_lines, tax_items) = taxes.emit(cfg, &fx, r.date, doc_kind)?;
    lines.extend(tax_lines);
    let gross = net.checked_add(tax).ok_or(Rejection::Overflow)?;

    // One customer item for the total, like the billing's, referring to it.
    let others = lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let mut c = (*cl).clone();
    c.no = 0;
    (c.doc, c.local, c.group) = (-others.0, -others.1, -others.2);
    c.invoice_ref = Some(ItemRef { document: number.to_string(), line: cl.no });
    c.discount_base = if excluded.is_zero() { None } else { Some(-s * (gross - excluded)) };
    c.split = Vec::new();
    lines.push(c);

    let same_period = fiscal(cfg, orig.date)? == fiscal(cfg, r.date)?;
    let negative = cfg.negative_postings_allowed
        && match bt.negative_posting {
            NegativeRule::Never => false,
            NegativeRule::SamePeriod => same_period,
            NegativeRule::Always => true,
        };
    for l in &mut lines {
        l.negative = negative;
    }
    let order = selected.first().and_then(|bi| order_record(st, &bi.order).ok()).map(|o| &o.order);
    let tax_data = if tax_items.is_empty() { None } else { Some(super::taxes::tax_data(cfg, r.date, &rec.payer, order, doc_kind)) };
    Ok(Draft {
        tax_items,
        tax_data,
        doc_type: bt.doc_type.clone(),
        date: r.date,
        currency: cur.to_string(),
        text: format!("Cancellation of items of {number}"),
        reference: orig.reference.clone(),
        lines,
        sales: Some(SalesRecord::Billing(Box::new(BillingRecord {
            billing_type: r.billing_type.clone(),
            category: Category::Cancellation,
            date: r.date,
            payer: rec.payer.clone(),
            sold_to: rec.sold_to.clone(),
            branch: rec.branch.clone(),
            currency: rec.currency.clone(),
            items: selected.into_iter().cloned().collect(),
            net,
            tax,
            gross,
            from_held: None,
            dp_settled: Vec::new(),
            reference: Some(number.to_string()),
            pricing_date: rec.pricing_date,
            pricing_rate: rec.pricing_rate,
            ledger_rate: rec.ledger_rate,
            card_authorisation: None,
        }))),
        ..Draft::default()
    })
}
