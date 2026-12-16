//! Sales WP3 (the sales spec): a billing whose accounting cannot be created is kept
//! with its status (account error, pricing error, posting block, export data, authority) and
//! released later; the legal invoice number is drawn when it posts.

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::sales::billing::held_billings;
use ledger_kernel::sales::credit::exposure;
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

fn spares_order(k: &mut Kernel) -> Document {
    order(k, so(d(2026, 6, 10), "C-1", vec![taxed(manual(item(10, "SP-1", "1", "SRV"), "PRICE", "100000"), "G18")]))
}

fn close_june(c: &mut Config) {
    for r in c.periods.iter_mut().filter(|r| r.kind != Some(PeriodKind::Material)) {
        r.from_period = 4;
    }
}

/// SAL-006, SAL-012: billing of 1,18,000 for spares without a revenue rule is held as an
/// account error: no ledger lines, no receivable, credit exposure unchanged. With June closed
/// the release is refused and the billing stays held; the rule is added, June reopened, and
/// the release posts on the billing date (15 Jun) with a legal invoice number.
#[test]
fn sales_006_012_account_error_held_then_released() {
    let mut k = kernel();
    let o = spares_order(&mut k);
    let before = exposure(&k.config, &k.state, "C-1").unwrap_or_else(|e| panic!("{e:?}")).total;
    assert_eq!(before, dec("118000"));
    let held = bill(&mut k, "INV", d(2026, 6, 15), vec![of_order(&o)]);
    assert_eq!((held.doc_type.as_str(), held.lines.len(), held.legal_numbering), ("VH", 0, false));
    let h = held_record(&held);
    assert_eq!(h.reason, HoldReason::AccountError);
    assert!(h.error.contains("spares"));
    assert_eq!(held_billings(&k.state), vec![(held.number.clone(), HoldReason::AccountError)]);
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    let e = exposure(&k.config, &k.state, "C-1").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((e.total, e.held_billings, e.open_orders), (before, dec("118000"), Decimal::ZERO));
    // The order is not billed twice while its billing is held.
    let again = bill_req(billing("INV", d(2026, 6, 16), vec![of_order(&o)]));
    assert_eq!(sales_refusal(refused(&mut k, &again)), SalesRejection::NothingToBill);
    // Still no rule: the release is refused and the billing stays held.
    assert!(matches!(sales_refusal(refused(&mut k, &release_req(&held, Some(d(2026, 6, 20))))), SalesRejection::NoSalesAccount { .. }));
    k.config.sales.account_rules.push(SalesAccountRule {
        key: s("revenue"),
        customer_group: None,
        material_group: Some(s("spares")),
        sales_org: None,
        account: s("860500"),
        accrual_account: None,
    });
    close_june(&mut k.config);
    assert!(matches!(refused(&mut k, &release_req(&held, None)), Rejection::PeriodClosed { period: 3, .. }));
    assert_eq!(held_billings(&k.state).len(), 1);
    k.config = {
        let mut c = k.config.clone();
        for r in c.periods.iter_mut() {
            r.from_period = 1;
        }
        c
    };
    let inv = ok(&mut k, &release_req(&held, None));
    assert_eq!((inv.doc_type.as_str(), inv.date, inv.period, inv.legal_numbering), ("SI", d(2026, 6, 15), 3, true));
    assert_eq!(by_account(&inv), amounts(&[("180300", "118000"), ("860500", "-100000"), ("233500", "-18000")]));
    assert_eq!(record(&inv).from_held.as_deref(), Some(held.number.as_str()));
    assert!(held_billings(&k.state).is_empty());
    assert_eq!(exposure(&k.config, &k.state, "C-1").map(|e| (e.receivables, e.total)).ok(), Some((dec("118000"), before)));
    assert_eq!(sales_refusal(refused(&mut k, &release_req(&held, None))), SalesRejection::NotHeld(held.number.clone()));
}

/// SAL-012: a release may post on a later date (20 Jun) than the billing date (15 Jun), never an
/// earlier one.
#[test]
fn sales_012_release_on_a_later_date() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 10), "C-1", vec![item(10, "SV-1", "1", "SRV")]));
    let held = bill(&mut k, "FB", d(2026, 6, 15), vec![of_order(&o)]);
    assert_eq!(held_record(&held).reason, HoldReason::Blocked);
    assert!(matches!(refused(&mut k, &release_req(&held, Some(d(2026, 6, 14)))), Rejection::ReversalBeforeOriginal { .. }));
    let inv = ok(&mut k, &release_req(&held, Some(d(2026, 6, 20))));
    assert_eq!((inv.date, record(&inv).date), (d(2026, 6, 20), d(2026, 6, 15)));
    assert_eq!(bal(&k, "180300"), dec("10000"));
}

/// SAL-008: no price for a mandatory element: the order is recorded as incomplete and its
/// billing held with a pricing error; once the price exists the release posts.
#[test]
fn sales_008_pricing_incomplete_held() {
    let mut c = cfg();
    c.sales.prices.retain(|p| p.material.as_deref() != Some("FG-1"));
    let mut k = Kernel::new(c);
    let o = order(&mut k, so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "1", "SRV")]));
    match o.sales.as_deref() {
        Some(SalesRecord::Order(r)) => assert!(r.incomplete),
        other => panic!("{other:?}"),
    }
    let held = bill(&mut k, "INV", d(2026, 6, 15), vec![of_order(&o)]);
    assert_eq!(held_record(&held).reason, HoldReason::PricingError);
    k.config.sales.prices.push(price("PRICE", Some("FG-1"), "100000"));
    let inv = ok(&mut k, &release_req(&held, None));
    assert_eq!(by_account(&inv), amounts(&[("180300", "100000"), ("860500", "-100000")]));
}

/// SAL-009: an export billing type needs the shipping bill before accounting: held; the
/// release with the shipping bill number posts.
#[test]
fn sales_009_export_data_missing_held() {
    let mut k = kernel();
    let mut u = so(d(2026, 6, 10), "C-2", vec![manual(item(10, "SV-1", "1", "SRV"), "PRICE", "1000")]);
    u.currency = s("USD");
    let u = order(&mut k, u);
    let held = bill(&mut k, "FX", d(2026, 6, 15), vec![of_order(&u)]);
    assert_eq!(held_record(&held).reason, HoldReason::ExportData);
    assert_eq!(sales_refusal(refused(&mut k, &release_req(&held, None))), SalesRejection::ExportDataMissing(s("shipping_bill")));
    let mut r = ReleaseBilling { billing: held.number.clone(), date: None, export: Default::default() };
    r.export.insert(s("shipping_bill"), s("SB-9911"));
    let inv = ok(&mut k, &sales(SalesRequest::Release(r)));
    assert_eq!(by_account(&inv), amounts(&[("180300", "83000"), ("865000", "-83000")]));
}

/// SAL-010: a caller without the billing type's authority group gets a held billing; a caller
/// with it releases it.
#[test]
fn sales_010_authority_held() {
    let mut k = kernel();
    let o = order(&mut k, so(d(2026, 6, 10), "C-1", vec![item(10, "SV-1", "1", "SRV")]));
    let held = bill(&mut k, "FA", d(2026, 6, 15), vec![of_order(&o)]);
    assert_eq!(held_record(&held).reason, HoldReason::Authority);
    assert!(matches!(sales_refusal(refused(&mut k, &release_req(&held, None))), SalesRejection::NoAuthority(_)));
    let ctx = Context { groups: BTreeSet::from([s("BILLING")]), ..Context::default() };
    let inv = ok_with(&mut k, &release_req(&held, None), &ctx);
    assert_eq!(by_account(&inv), amounts(&[("180300", "10000"), ("865000", "-10000")]));
}
