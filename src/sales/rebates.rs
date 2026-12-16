//! Rebate agreements (SAL-081 to SAL-087): accrued with every invoice at the agreement's
//! accrual rate; the basis is read from the billing documents of the agreement period (so an
//! agreement entered late counts earlier invoices); partial settlements up to what is
//! accrued, final settlement at the scale rate of the whole basis (remaining accrual
//! reversed, difference to expense, agreement closed), corrections after settlement and
//! manual accruals. Commission and freight accruals are accrual keys of pricing (WP1).

use super::pricing::account_rule;
use super::*;
use crate::engine::new_line;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SettlementKind {
    Partial(Decimal),
    Final,
    /// After the final settlement: pays what late billings changed.
    Correction,
    /// Manual accrual (positive) or reduction (negative).
    Accrual(Decimal),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateSettlement {
    pub agreement: String,
    pub date: Date,
    pub kind: SettlementKind,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebateRecord {
    pub agreement: String,
    /// Change of the accrual (company currency).
    pub accrual: Decimal,
    /// Paid to the customer.
    pub paid: Decimal,
    pub close: bool,
    /// Basis the settlement was computed on.
    pub basis: Decimal,
}

/// Agreements accruing for a billing item: customer, material and date fit, not settled.
pub(crate) fn accruing<'a>(cfg: &'a Config, st: &State, payer: &str, material: &str, date: Date) -> Vec<(&'a String, &'a RebateAgreement)> {
    cfg.sales
        .rebates
        .iter()
        .filter(|(id, a)| {
            a.customer == payer
                && a.material.as_deref().is_none_or(|m| m == material)
                && a.valid_from <= date
                && date <= a.valid_to
                && !st.sales.rebates.get(*id).is_some_and(|s| s.closed)
        })
        .collect()
}

/// Rebate basis: net value (company currency) of the billing items of the agreement period.
pub fn basis(cfg: &Config, st: &State, id: &str) -> R<Decimal> {
    let a = cfg.sales.rebates.get(id).ok_or_else(|| unknown("rebate agreement", id))?;
    let mut sum = Decimal::ZERO;
    for n in &st.order {
        if st.reversed.contains(n) {
            continue;
        }
        let Some(SalesRecord::Billing(b)) = st.documents.get(n).and_then(|d| d.sales.as_deref()) else { continue };
        let sign = match b.category {
            // A correction records the signed change of each item's net value.
            Category::Invoice | Category::DebitMemo | Category::Correction => Decimal::ONE,
            Category::CreditMemo | Category::Returns => Decimal::NEGATIVE_ONE,
            // Items cancelled one by one leave the basis (SAL-124).
            Category::Cancellation if !b.items.is_empty() => match b.reference.as_deref().and_then(|r| billing_record(st, r).ok()) {
                Some((_, o)) if matches!(o.category, Category::Invoice | Category::DebitMemo) => Decimal::NEGATIVE_ONE,
                Some((_, o)) if matches!(o.category, Category::CreditMemo | Category::Returns) => Decimal::ONE,
                _ => continue,
            },
            _ => continue,
        };
        if b.payer != a.customer || b.date < a.valid_from || b.date > a.valid_to {
            continue;
        }
        for i in b.items.iter().filter(|i| a.material.as_deref().is_none_or(|m| m == i.material)) {
            sum = sum.checked_add(mul(sign, i.net_local)?).ok_or(Rejection::Overflow)?;
        }
    }
    Ok(sum)
}

/// Scale rate for a basis: the last entry whose threshold the basis exceeds.
pub fn rate(a: &RebateAgreement, basis: Decimal) -> Decimal {
    a.scales.iter().rev().find(|(above, _)| basis > *above).map_or(Decimal::ZERO, |(_, p)| *p)
}

pub(crate) fn settle(cfg: &Config, st: &State, r: &RebateSettlement) -> R<Draft> {
    let a = cfg.sales.rebates.get(&r.agreement).ok_or_else(|| unknown("rebate agreement", &r.agreement))?;
    if cfg.sales.rebate_doc_type.is_empty() {
        return Err(sales_err(SalesRejection::NotConfigured("rebate document type")));
    }
    let s = st.sales.rebates.get(&r.agreement).cloned().unwrap_or_default();
    let dl = decimals(cfg, &cfg.local_currency)?;
    let cg = customer_sales(cfg, &a.customer).and_then(|c| c.account_group.as_deref());
    let mg = a.material.as_deref().and_then(|m| material_sales(cfg, m)).and_then(|m| m.account_group.as_deref());
    let rule = account_rule(cfg, &a.account_key, cg, mg, None)?;
    let accrual_acc = rule.accrual_account.clone().ok_or_else(|| sales_err(SalesRejection::NoAccrualAccount(a.account_key.clone())))?;
    let recon = cfg.partners.get(&a.customer).and_then(|p| p.account.clone()).ok_or_else(|| unknown("customer", &a.customer))?;
    let b = basis(cfg, st, &r.agreement)?;
    let full = round_to(b * rate(a, b) / Decimal::ONE_HUNDRED, dl);
    // (accrual change, expense, paid)
    let (accrual, expense, paid, close) = match &r.kind {
        SettlementKind::Partial(x) => {
            if s.closed {
                return Err(sales_err(SalesRejection::AgreementClosed(r.agreement.clone())));
            }
            if *x <= Decimal::ZERO {
                return Err(Rejection::NotPositive("amount"));
            }
            if *x > s.accrued {
                return Err(sales_err(SalesRejection::RebateLimit { open: s.accrued, requested: *x }));
            }
            (-*x, Decimal::ZERO, *x, false)
        }
        SettlementKind::Final => {
            if s.closed {
                return Err(sales_err(SalesRejection::AgreementClosed(r.agreement.clone())));
            }
            let payout = full - s.paid;
            (-s.accrued, payout - s.accrued, payout, true)
        }
        SettlementKind::Correction => {
            if !s.closed {
                return Err(sales_err(SalesRejection::WrongCategory("a correction follows the final settlement")));
            }
            let payout = full - s.paid;
            if payout.is_zero() {
                return Err(sales_err(SalesRejection::NothingDue));
            }
            (Decimal::ZERO, payout, payout, false)
        }
        SettlementKind::Accrual(x) => {
            if s.closed {
                return Err(sales_err(SalesRejection::AgreementClosed(r.agreement.clone())));
            }
            if x.is_zero() {
                return Err(Rejection::NotPositive("amount"));
            }
            (*x, *x, Decimal::ZERO, false)
        }
    };
    let mut lines = Vec::new();
    let mut push = |role: LineRole, acc: &str, amount: Decimal, partner: Option<&str>| -> R<()> {
        if amount.is_zero() {
            return Ok(());
        }
        let mut l = new_line(role, acc.to_string());
        l.partner = partner.map(str::to_string);
        l.doc = amount;
        l.local = amount;
        l.group = crate::engine::translate(cfg, amount, &cfg.local_currency, &cfg.group_currency, r.date)?;
        l.assignment = Some(r.agreement.clone());
        lines.push(l);
        Ok(())
    };
    // Dr accrual (taken back) / Dr expense (difference) / Cr customer (paid).
    push(LineRole::Sales, &accrual_acc, -accrual, None)?;
    push(LineRole::Sales, &rule.account, expense, None)?;
    push(LineRole::Customer, &recon, -paid, Some(&a.customer))?;
    if lines.is_empty() {
        return Err(sales_err(SalesRejection::NothingDue));
    }
    // Group currency: the customer line takes any translation remainder.
    let rest: Decimal = lines.iter().map(|l| l.group).sum();
    if let Some(l) = lines.iter_mut().rev().find(|l| !l.group.is_zero() || !l.local.is_zero()) {
        l.group -= rest;
    }
    Ok(Draft {
        doc_type: cfg.sales.rebate_doc_type.clone(),
        date: r.date,
        currency: cfg.local_currency.clone(),
        text: format!("Rebate {:?} {}", r.kind, r.agreement),
        reference: Some(r.agreement.clone()),
        lines,
        sales: Some(SalesRecord::Rebate(RebateRecord { agreement: r.agreement.clone(), accrual, paid, close, basis: b })),
        ..Draft::default()
    })
}
