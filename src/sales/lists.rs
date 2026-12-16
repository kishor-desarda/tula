//! Invoice lists and credit memo lists (SAL-055, SAL-056): billing documents of a period
//! collected for one payer (a buying group or head office) and sent together. The invoices
//! stay open items of their own; the list posts only its fee (del credere / factoring
//! discount) as a percentage of the net: Dr fee account / Cr payer for an invoice list, the
//! reverse for a credit memo list. A billing document goes on one list only; reversing the list
//! frees its documents.

use super::*;
use crate::engine::new_line;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceList {
    pub date: Date,
    pub doc_type: String,
    /// Payer of the list: the invoices' payer or the head office their items went to.
    pub payer: String,
    /// Billing documents: invoices and debit memos, or (credit list) credit memos and returns.
    pub billings: Vec<String>,
    #[serde(default)]
    pub credit: bool,
    /// Fee in % of the listed net value (0: the list posts nothing but is recorded).
    #[serde(default)]
    pub fee_pct: Decimal,
    /// Expense account of the fee (sales deductions).
    #[serde(default)]
    pub fee_account: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListRecord {
    pub payer: String,
    pub billings: Vec<String>,
    pub credit: bool,
    /// Listed net and gross (company currency, positive as on the billing documents).
    pub net: Decimal,
    pub gross: Decimal,
    /// Fee (positive); a credit memo list posts it the other way round.
    pub fee: Decimal,
}

pub(crate) fn post(cfg: &Config, st: &State, r: &InvoiceList) -> R<Draft> {
    if r.billings.is_empty() {
        return Err(sales_err(SalesRejection::NothingToBill));
    }
    let payer = cfg.partners.get(&r.payer).filter(|p| p.kind == AccountKind::Customer).ok_or_else(|| unknown("customer", &r.payer))?;
    let recon = payer.account.clone().ok_or_else(|| Rejection::PartnerRequired(r.payer.clone()))?;
    let (mut net, mut gross) = (Decimal::ZERO, Decimal::ZERO);
    let mut seen = std::collections::BTreeSet::new();
    for no in &r.billings {
        if !seen.insert(no) {
            return Err(sales_err(SalesRejection::BillingSplit("a billing document appears twice")));
        }
        let (d, b) = billing_record(st, no)?;
        if st.reversed.contains(no) {
            return Err(sales_err(SalesRejection::WrongCategory("cancelled billing document")));
        }
        let fits = match b.category {
            Category::Invoice | Category::DebitMemo => !r.credit,
            Category::CreditMemo | Category::Returns => r.credit,
            _ => false,
        };
        if !fits {
            return Err(sales_err(SalesRejection::WrongCategory(if r.credit {
                "a credit memo list takes credit memos and returns"
            } else {
                "an invoice list takes invoices and debit memos"
            })));
        }
        let head = customer_sales(cfg, &b.payer).and_then(|c| c.head_office.clone());
        if b.payer != r.payer && head.as_deref() != Some(r.payer.as_str()) {
            return Err(sales_err(SalesRejection::BillingSplit("billing document of another payer")));
        }
        if b.currency != cfg.local_currency || d.currency != cfg.local_currency {
            return Err(sales_err(SalesRejection::BillingSplit("lists are in company currency")));
        }
        if let Some(list) = st.sales.listed.get(no) {
            return Err(sales_err(SalesRejection::AlreadyBilled { order: list.clone(), item: 0 }));
        }
        net = net.checked_add(b.net).ok_or(Rejection::Overflow)?;
        gross = gross.checked_add(b.gross).ok_or(Rejection::Overflow)?;
    }
    let dp = crate::engine::decimals(cfg, &cfg.local_currency)?;
    let fee = crate::engine::round_to(net.checked_mul(r.fee_pct).ok_or(Rejection::Overflow)? / Decimal::ONE_HUNDRED, dp);
    let mut lines = Vec::new();
    if !fee.is_zero() {
        if !cfg.accounts.contains_key(&r.fee_account) {
            return Err(Rejection::UnknownAccount(r.fee_account.clone()));
        }
        // Billing documents carry a positive net for every category: a credit memo list gives
        // the fee back (Dr payer / Cr fee account).
        let amount = if r.credit { -fee } else { fee };
        let group = crate::engine::translate(cfg, amount, &cfg.local_currency, &cfg.group_currency, r.date)?;
        let mut f = new_line(LineRole::Sales, r.fee_account.clone());
        (f.doc, f.local, f.group) = (amount, amount, group);
        f.text = Some(format!("List fee {} %", r.fee_pct));
        let mut c = new_line(LineRole::Customer, recon);
        c.partner = Some(r.payer.clone());
        (c.doc, c.local, c.group) = (-amount, -amount, -group);
        c.text = Some(format!("Fee on list of {} documents", r.billings.len()));
        lines.push(f);
        lines.push(c);
    }
    Ok(Draft {
        doc_type: r.doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: if r.text.is_empty() { format!("{} list {}", if r.credit { "Credit memo" } else { "Invoice" }, r.payer) } else { r.text.clone() },
        lines,
        sales: Some(SalesRecord::List(ListRecord { payer: r.payer.clone(), billings: r.billings.clone(), credit: r.credit, net, gross, fee })),
        ..Draft::default()
    })
}
