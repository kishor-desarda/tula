//! Sales WP6 (the sales spec): rebate agreements accrued with every invoice, partial
//! and final settlement, correction after settlement, manual accruals, agreements entered late;
//! commission and freight accruals from pricing cleared by the agent's and carrier's invoices.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::rebates::{basis, RebateSettlement, SettlementKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn agreement(material: Option<&str>) -> RebateAgreement {
    RebateAgreement {
        customer: s("C-1"),
        material: material.map(s),
        valid_from: d(2026, 4, 1),
        valid_to: d(2027, 3, 31),
        accrual_pct: dec("2"),
        scales: vec![(Decimal::ZERO, dec("2")), (dec("50000000"), dec("3"))],
        account_key: s("rebate"),
    }
}

fn with_agreement() -> Kernel {
    let mut c = cfg();
    c.sales.rebates.insert(s("R1"), agreement(None));
    Kernel::new(c)
}

fn sell(k: &mut Kernel, value: &str, date: Date) -> Document {
    let o = order(k, so(date, "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", value)]));
    bill(k, "INV", date, vec![of_order(&o)])
}

fn settle(kind: SettlementKind, date: Date) -> Request {
    sales(SalesRequest::Rebate(RebateSettlement { agreement: s("R1"), date, kind }))
}

/// SAL-081, SAL-082, SAL-086, SAL-087: 2 % up to 5 crore, 3 % above, on the whole basis. Invoices of
/// 6 crore accrue 2 % = 12,00,000 (Dr 881200 / Cr 272000). Final settlement at 3 % =
/// 18,00,000: Dr 272000 12,00,000 · Dr 881200 6,00,000 · Cr C-1 18,00,000. A later invoice in
/// the period accrues nothing on the closed agreement; the correction pays 3 % of it.
#[test]
fn sales_081_086_087_accrual_final_settlement_and_correction() {
    let mut k = with_agreement();
    let a = sell(&mut k, "40000000", d(2026, 6, 1));
    assert_eq!(by_account(&a), amounts(&[("180300", "40000000"), ("865000", "-40000000"), ("881200", "800000"), ("272000", "-800000")]));
    sell(&mut k, "20000000", d(2026, 11, 1));
    assert_eq!(bal(&k, "272000"), dec("-1200000"));
    assert_eq!(basis(&k.config, &k.state, "R1").ok(), Some(dec("60000000")));
    let fin = ok(&mut k, &settle(SettlementKind::Final, d(2027, 3, 31)));
    assert_eq!(fin.doc_type, "CN");
    assert_eq!(
        rows(&fin),
        vec![(s("272000"), None, dec("1200000")), (s("881200"), None, dec("600000")), (s("180300"), Some(s("C-1")), dec("-1800000"))]
    );
    assert_eq!(bal(&k, "272000"), Decimal::ZERO);
    assert!(matches!(sales_refusal(refused(&mut k, &settle(SettlementKind::Final, d(2027, 3, 31)))), SalesRejection::AgreementClosed(_)));
    let late = sell(&mut k, "1000000", d(2027, 3, 31));
    assert!(!by_account(&late).contains_key("272000"));
    let corr = ok(&mut k, &settle(SettlementKind::Correction, d(2027, 3, 31)));
    assert_eq!(by_account(&corr), amounts(&[("881200", "30000"), ("180300", "-30000")]));
    assert_eq!(sales_refusal(refused(&mut k, &settle(SettlementKind::Correction, d(2027, 3, 31)))), SalesRejection::NothingDue);
}

/// SAL-084, SAL-085: 4 crore invoiced by 30 Sep, 8,00,000 accrued. A partial settlement of
/// 9,00,000 is refused (limit = accrued); 5,00,000 in October: Dr 272000 / Cr C-1. A manual
/// accrual of 1,00,000: Dr 881200 / Cr 272000.
#[test]
fn sales_084_085_partial_settlement_and_manual_accrual() {
    let mut k = with_agreement();
    sell(&mut k, "40000000", d(2026, 9, 30));
    let over = settle(SettlementKind::Partial(dec("900000")), d(2026, 10, 5));
    assert_eq!(sales_refusal(refused(&mut k, &over)), SalesRejection::RebateLimit { open: dec("800000"), requested: dec("900000") });
    let p = ok(&mut k, &settle(SettlementKind::Partial(dec("500000")), d(2026, 10, 5)));
    assert_eq!(by_account(&p), amounts(&[("272000", "500000"), ("180300", "-500000")]));
    let m = ok(&mut k, &settle(SettlementKind::Accrual(dec("100000")), d(2026, 10, 31)));
    assert_eq!(by_account(&m), amounts(&[("881200", "100000"), ("272000", "-100000")]));
    assert_eq!(bal(&k, "272000"), dec("-400000"));
    // The final settlement pays what is left of 2 % of 4 crore (8,00,000 - 5,00,000) and
    // takes back the remaining accrual (4,00,000): 1,00,000 less expense.
    let fin = ok(&mut k, &settle(SettlementKind::Final, d(2027, 3, 31)));
    assert_eq!(by_account(&fin), amounts(&[("272000", "400000"), ("881200", "-100000"), ("180300", "-300000")]));
    assert_eq!(bal(&k, "881200"), dec("800000"));
}

/// SAL-082, SAL-083: an agreement for SV-1 entered after invoices were posted: they count for the
/// basis (credit memos reduce it), nothing was accrued, so the settlement is all expense.
#[test]
fn sales_082_083_agreement_entered_late() {
    let mut k = kernel();
    let inv = sell(&mut k, "1000000", d(2026, 6, 1));
    let req = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::CreditMemoRequest,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000")])
        },
    );
    bill(&mut k, "CRM", d(2026, 6, 10), vec![of_order(&req)]);
    k.config.sales.rebates.insert(s("R1"), agreement(Some("SV-1")));
    assert_eq!(basis(&k.config, &k.state, "R1").ok(), Some(dec("900000")));
    let fin = ok(&mut k, &settle(SettlementKind::Final, d(2026, 12, 31)));
    assert_eq!(by_account(&fin), amounts(&[("881200", "18000"), ("180300", "-18000")]));
    // A credit memo inside the period of an open agreement takes its accrual back.
    let mut k = with_agreement();
    let inv = sell(&mut k, "1000000", d(2026, 6, 1));
    let req = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::CreditMemoRequest,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "100000")])
        },
    );
    let cm = bill(&mut k, "CRM", d(2026, 6, 10), vec![of_order(&req)]);
    assert_eq!(by_account(&cm), amounts(&[("865000", "100000"), ("180300", "-100000"), ("881200", "-2000"), ("272000", "2000")]));
    assert_eq!(bal(&k, "272000"), dec("-18000"));
}

/// SAL-088, SAL-089: commission 2 % (Dr 887200 / Cr 272200 2,000) and freight cost 500 per unit
/// (Dr 888400 / Cr 272400 1,000) accrued with the invoice; the agent's and the carrier's
/// invoices are posted against the accrual accounts, which are then cleared to zero.
#[test]
fn sales_088_089_commission_and_freight_accruals_cleared_by_invoices() {
    let mut c = cfg();
    c.sales.prices.push(PriceRecord { customer: Some(s("C-1")), ..price("PROV", None, "2") });
    c.sales.prices.push(price("FRAC", Some("SV-1"), "500"));
    let mut k = Kernel::new(c);
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![manual(item(10, "SV-1", "2", "SRV"), "PRICE", "50000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_order(&o)]);
    assert_eq!(
        by_account(&inv),
        amounts(&[("180300", "100000"), ("865000", "-100000"), ("887200", "2000"), ("272200", "-2000"), ("888400", "1000"), ("272400", "-1000")])
    );
    let agent = ok(&mut k, &journal(d(2026, 6, 30), &[("272200", None, "2000"), ("220900", Some("V-AG"), "-2000")]));
    ok(&mut k, &clear("272200", None, d(2026, 6, 30), vec![line_of(&inv, "272200"), line_of(&agent, "272200")]));
    let carrier = ok(&mut k, &journal(d(2026, 6, 30), &[("272400", None, "1000"), ("220900", Some("V-1"), "-1000")]));
    ok(&mut k, &clear("272400", None, d(2026, 6, 30), vec![line_of(&inv, "272400"), line_of(&carrier, "272400")]));
    assert_eq!((bal(&k, "272200"), bal(&k, "272400")), (Decimal::ZERO, Decimal::ZERO));
    assert!(!k.state.open.iter().any(|i| i.document == inv.number && i != &customer_item(&inv)));
}
