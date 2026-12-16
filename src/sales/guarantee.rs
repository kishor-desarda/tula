//! Letters of credit and payment guarantees checked before delivery (SAL-120). A payer whose
//! sales must be secured (export customers on documentary credit) cannot receive goods unless
//! the order names a financial document that is valid on the delivery date, belongs to the
//! customer, is in the order currency and still covers the value of the delivery. The value a
//! delivery uses is the order item's value including tax (document currency) for the delivered
//! share; the documents' use is re-derived from the deliveries, so a reversed delivery frees
//! its value again. Nothing is posted: the guarantee only blocks.

use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuaranteeKind {
    #[default]
    LetterOfCredit,
    BankGuarantee,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinancialDocument {
    #[serde(default)]
    pub kind: GuaranteeKind,
    /// Customer (payer or sold-to party) the document secures.
    pub customer: String,
    pub currency: String,
    pub amount: Decimal,
    pub valid_from: Date,
    pub valid_to: Date,
    /// Issuing (opening) bank, for reference.
    #[serde(default)]
    pub bank: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuaranteeConfig {
    /// Payers whose deliveries need a financial document.
    #[serde(default)]
    pub required: std::collections::BTreeSet<String>,
    #[serde(default)]
    pub documents: BTreeMap<String, FinancialDocument>,
}

/// Value including tax of one unit of an order item (document currency).
fn unit_value(rec: &OrderRecord, item: u32, ordered: Decimal) -> R<Decimal> {
    let Some(v) = rec.values.iter().find(|v| v.item == item) else { return Ok(Decimal::ZERO) };
    if ordered.is_zero() {
        return Ok(Decimal::ZERO);
    }
    let gross = if v.net_local.is_zero() { v.net_doc } else { crate::engine::mul(v.net_doc, v.gross_local)? / v.net_local };
    Ok(gross / ordered)
}

/// Value of the financial document already used by deliveries (document currency).
pub fn used(cfg: &Config, st: &State, document: &str) -> R<Decimal> {
    let mut total = Decimal::ZERO;
    for (number, os) in &st.sales.orders {
        let rec = order_record(st, number)?;
        if rec.order.financial_document.as_deref() != Some(document) {
            continue;
        }
        let dd = decimals(cfg, &rec.order.currency)?;
        for (item, it) in &os.items {
            total += round_to(crate::engine::mul(unit_value(rec, *item, it.ordered)?, it.delivered)?, dd);
        }
    }
    Ok(total)
}

/// Value still open on a financial document.
pub fn open(cfg: &Config, st: &State, document: &str) -> R<Decimal> {
    let gc = cfg.sales.guarantees.as_ref().ok_or(sales_err(SalesRejection::NotConfigured("payment guarantees")))?;
    let fd = gc.documents.get(document).ok_or_else(|| unknown("financial document", document))?;
    Ok(fd.amount - used(cfg, st, document)?)
}

/// Check a delivery of a standard order against its financial document.
pub(crate) fn check_delivery(cfg: &Config, st: &State, d: &Delivery) -> R<()> {
    let Some(gc) = &cfg.sales.guarantees else { return Ok(()) };
    let rec = order_record(st, &d.order)?;
    let o = &rec.order;
    let payer = o.payer.clone().unwrap_or_else(|| o.sold_to.clone());
    let Some(doc) = o.financial_document.as_deref().filter(|x| !x.trim().is_empty()) else {
        if gc.required.contains(&payer) {
            return Err(sales_err(SalesRejection::GuaranteeMissing(d.order.clone())));
        }
        return Ok(());
    };
    let fd = gc.documents.get(doc).ok_or_else(|| unknown("financial document", doc))?;
    let invalid = |reason: &'static str| Err(sales_err(SalesRejection::GuaranteeInvalid { document: doc.to_string(), reason }));
    if fd.customer != payer && fd.customer != o.sold_to {
        return invalid("issued for another customer");
    }
    if fd.currency != o.currency {
        return invalid("in another currency than the order");
    }
    if d.date < fd.valid_from || d.date > fd.valid_to {
        return invalid("not valid on the delivery date");
    }
    let os = st.sales.orders.get(&d.order).ok_or_else(|| unknown("order", &d.order))?;
    let dd = decimals(cfg, &o.currency)?;
    let mut needed = Decimal::ZERO;
    for di in &d.items {
        let ordered = os.items.get(&di.item).map_or(Decimal::ZERO, |i| i.ordered);
        needed += round_to(crate::engine::mul(unit_value(rec, di.item, ordered)?, di.quantity)?, dd);
    }
    let open = fd.amount - used(cfg, st, doc)?;
    if needed > open {
        return Err(sales_err(SalesRejection::GuaranteeExceeded { document: doc.to_string(), open, needed }));
    }
    Ok(())
}
