//! Retroactive billing (SAL-041): prices agreed after invoicing are applied to the invoices
//! already posted. Each invoice is priced again at its own pricing date with the price records
//! now valid; the difference to what was billed (the invoice plus earlier retroactive memos
//! for it) is posted as a debit memo (prices went up) or a credit memo (prices went down) that
//! refers to the invoice: every element on its own sales account, tax on the difference, the
//! customer item with the invoice's reference. `affected` lists the invoices of a payer and
//! billing period that a run would touch, with their net differences.

use super::pricing::{price_order, sales_account, ConditionValue};
use super::*;
use crate::engine::new_line;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetroConfig {
    /// Billing type of difference debit memos (category debit memo).
    pub debit_type: String,
    /// Billing type of difference credit memos (category credit memo).
    pub credit_type: String,
}

/// Bill the price difference of one invoice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetroBilling {
    pub invoice: String,
    /// Billing date of the difference memo.
    pub date: Date,
}

/// Price difference of one billed item (document currency, positive = the customer owes more).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemDifference {
    pub order: String,
    pub item: u32,
    pub material: String,
    pub tax_code: Option<String>,
    pub conditions: Vec<ConditionValue>,
}

impl ItemDifference {
    pub fn net(&self) -> Decimal {
        self.conditions.iter().map(|c| c.value).sum()
    }
}

fn config(cfg: &Config) -> R<&RetroConfig> {
    cfg.sales.retro.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("retroactive billing")))
}

/// Whether a billing record is a retroactive memo of this configuration.
fn is_retro(rc: &RetroConfig, b: &BillingRecord) -> bool {
    b.billing_type == rc.debit_type || b.billing_type == rc.credit_type
}

/// Price differences of an invoice at the price records now valid.
pub fn differences(cfg: &Config, st: &State, invoice: &str) -> R<Vec<ItemDifference>> {
    let rc = config(cfg)?;
    let (_, rec) = billing_record(st, invoice)?;
    if rec.category != Category::Invoice || is_retro(rc, rec) {
        return Err(sales_err(SalesRejection::WrongCategory("retroactive billing applies to invoices")));
    }
    if st.reversed.contains(invoice) {
        return Err(Rejection::AlreadyReversed(invoice.to_string()));
    }
    // An invoice with items cancelled one by one is not billed retroactively (SAL-124).
    super::cancel_items::check_whole(st, invoice)?;
    let dd = decimals(cfg, &rec.currency)?;
    // What was billed so far per (order, item, step, element): the invoice and its earlier
    // retroactive memos that are not cancelled.
    let mut billed: BTreeMap<(String, u32, u32, String), (Decimal, ConditionValue)> = BTreeMap::new();
    let mut add = |bi: &BilledItem, sign: Decimal| {
        for c in bi.conditions.iter().filter(|c| !c.statistical) {
            let e = billed.entry((bi.order.clone(), bi.item, c.step, c.condition.clone())).or_insert((Decimal::ZERO, c.clone()));
            e.0 += c.value * sign;
        }
    };
    for bi in &rec.items {
        add(bi, Decimal::ONE);
    }
    for n in &st.order {
        if n == invoice || st.reversed.contains(n) {
            continue;
        }
        let Some(SalesRecord::Billing(b)) = st.documents.get(n).and_then(|d| d.sales.as_deref()) else { continue };
        if b.reference.as_deref() == Some(invoice) && is_retro(rc, b) {
            for bi in &b.items {
                add(bi, b.category.sign());
            }
        }
    }
    let mut priced: BTreeMap<String, super::pricing::Pricing> = BTreeMap::new();
    let mut out = Vec::new();
    for bi in &rec.items {
        if !priced.contains_key(&bi.order) {
            let o = &order_record(st, &bi.order)?.order;
            priced.insert(bi.order.clone(), price_order(cfg, st, o, rec.pricing_date, &[])?);
        }
        let Some(pi) = priced.get(&bi.order).and_then(|p| p.item(bi.item)) else { continue };
        if pi.free {
            continue;
        }
        let mut conditions = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for c in pi.conditions.iter().filter(|c| !c.statistical) {
            let new = if bi.scale == Decimal::ONE { c.value } else { round_to(mul(c.value, bi.scale)?, dd) };
            let key = (bi.order.clone(), bi.item, c.step, c.condition.clone());
            let old = billed.get(&key).map_or(Decimal::ZERO, |x| x.0);
            seen.insert(key);
            if new != old {
                conditions.push(ConditionValue { value: new - old, ..c.clone() });
            }
        }
        // Elements billed before that no longer apply are taken back.
        for (key, (old, c)) in &billed {
            if key.0 == bi.order && key.1 == bi.item && !seen.contains(key) && !old.is_zero() {
                conditions.push(ConditionValue { value: -*old, ..c.clone() });
            }
        }
        if !conditions.is_empty() {
            out.push(ItemDifference {
                order: bi.order.clone(),
                item: bi.item,
                material: bi.material.clone(),
                tax_code: bi.tax_code.clone(),
                conditions,
            });
        }
    }
    Ok(out)
}

/// Invoices of a payer billed in a period whose prices changed: (invoice, net difference).
pub fn affected(cfg: &Config, st: &State, payer: &str, from: Date, to: Date) -> R<Vec<(String, Decimal)>> {
    let rc = config(cfg)?;
    let mut out = Vec::new();
    for n in &st.order {
        let Some(SalesRecord::Billing(b)) = st.documents.get(n).and_then(|d| d.sales.as_deref()) else { continue };
        if b.category != Category::Invoice || is_retro(rc, b) || b.payer != payer || b.date < from || b.date > to || st.reversed.contains(n) {
            continue;
        }
        let net: Decimal = differences(cfg, st, n)?.iter().map(ItemDifference::net).sum();
        if !net.is_zero() {
            out.push((n.clone(), net));
        }
    }
    Ok(out)
}

pub(crate) fn post(cfg: &Config, st: &State, r: &RetroBilling) -> R<Draft> {
    let rc = config(cfg)?;
    let diffs = differences(cfg, st, &r.invoice)?;
    if diffs.is_empty() {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    let (orig, rec) = billing_record(st, &r.invoice)?;
    let total: Decimal = diffs.iter().map(ItemDifference::net).sum();
    let type_name = if total < Decimal::ZERO { &rc.credit_type } else { &rc.debit_type };
    let bt = cfg.sales.billing_types.get(type_name).ok_or_else(|| unknown("billing type", type_name))?;
    let wanted = if total < Decimal::ZERO { Category::CreditMemo } else { Category::DebitMemo };
    if bt.category != wanted {
        return Err(sales_err(SalesRejection::WrongCategory("retroactive billing types must be a debit memo and a credit memo")));
    }
    let s = bt.category.sign();
    let first = diffs.first().ok_or(sales_err(SalesRejection::NothingToBill))?;
    let o = &order_record(st, &first.order)?.order;
    let cur = rec.currency.as_str();
    let dd = decimals(cfg, cur)?;
    let fx = Fx::new(cfg, &bt.doc_type, cur, r.date, None)?;
    let payer = rec.payer.clone();
    let org = o.sales_org.as_deref();
    let mut lines: Vec<Line> = Vec::new();
    let mut taxes = super::taxes::TaxAcc::default();
    let mut items = Vec::with_capacity(diffs.len());
    for dfi in &diffs {
        let first_line = lines.len();
        for c in &dfi.conditions {
            if c.value.is_zero() {
                continue;
            }
            let key = c.account_key.as_deref().unwrap_or("-");
            let rule = sales_account(cfg, key, &payer, &dfi.material, org)?;
            let mut l = new_line(LineRole::Sales, rule.account.clone());
            fx.fill(&mut l, -c.value)?;
            l.text = Some(format!("{} retroactive", c.condition));
            lines.push(l);
        }
        let io = &order_record(st, &dfi.order)?.order;
        if let Some(oi) = io.items.iter().find(|i| i.item == dfi.item) {
            let n = lines.len();
            if let Some(sl) = lines.get_mut(first_line..n) {
                super::segment::billing_lines(cfg, sl, &dfi.order, io, oi);
            }
        }
        let net = dfi.net();
        if let Some(code) = dfi.tax_code.as_deref().filter(|_| !net.is_zero()) {
            taxes.add(&super::taxes::parts(cfg, code, s * net, dd, r.date)?, s);
        }
        let net_local: Decimal = lines.iter().skip(first_line).map(|l| -l.local).sum();
        items.push(BilledItem {
            order: dfi.order.clone(),
            item: dfi.item,
            material: dfi.material.clone(),
            tax_code: dfi.tax_code.clone(),
            conditions: dfi.conditions.iter().map(|c| ConditionValue { value: s * c.value, ..c.clone() }).collect(),
            net: s * net,
            net_local: s * net_local,
            ..BilledItem::default()
        });
    }
    let doc_kind = if s < Decimal::ZERO { crate::tax::GstDocKind::CreditNote } else { crate::tax::GstDocKind::DebitNote };
    let (tax_lines, tax_items) = taxes.emit(cfg, &fx, r.date, Some(doc_kind))?;
    lines.extend(tax_lines);
    let tax_total = s * taxes.total();
    // Customer item: the payer (or its head office), referring to the invoice's item.
    let recon = cfg.partners.get(&payer).and_then(|p| p.account.clone()).ok_or_else(|| Rejection::PartnerRequired(payer.clone()))?;
    let posted_to = customer_sales(cfg, &payer).and_then(|c| c.head_office.clone()).unwrap_or_else(|| payer.clone());
    let others = lines.iter().fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group));
    let mut c = new_line(LineRole::Customer, recon);
    c.partner = Some(posted_to);
    (c.doc, c.local, c.group) = (-others.0, -others.1, -others.2);
    c.terms = o.terms.clone();
    c.assignment = Some(first.order.clone());
    c.text = Some(format!("retroactive price difference to {}", r.invoice));
    c.invoice_ref =
        orig.lines.iter().find(|l| l.role == LineRole::Customer && l.open_item).map(|l| ItemRef { document: r.invoice.clone(), line: l.no });
    lines.push(c);
    let net = s * total;
    let tax_data = if tax_items.is_empty() { None } else { Some(super::taxes::tax_data(cfg, r.date, &payer, Some(o), Some(doc_kind))) };
    Ok(Draft {
        tax_items,
        tax_data,
        doc_type: bt.doc_type.clone(),
        date: r.date,
        currency: cur.to_string(),
        text: format!("Retroactive billing of {}", r.invoice),
        reference: Some(r.invoice.clone()),
        lines,
        sales: Some(SalesRecord::Billing(Box::new(BillingRecord {
            billing_type: type_name.clone(),
            category: bt.category,
            date: r.date,
            payer: payer.clone(),
            sold_to: rec.sold_to.clone(),
            branch: rec.branch.clone(),
            currency: cur.to_string(),
            items,
            net,
            tax: tax_total,
            gross: net + tax_total,
            from_held: None,
            dp_settled: Vec::new(),
            reference: Some(r.invoice.clone()),
            pricing_date: rec.pricing_date,
            pricing_rate: None,
            ledger_rate: None,
            card_authorisation: None,
        }))),
        ..Draft::default()
    })
}
