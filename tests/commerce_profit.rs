//! Variance categories of production orders transferred to profitability (`commerce::profit`,
//! AST-B65), on the controlling test company (INR, group USD at 83 in September 2026).

#[path = "controlling_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::commerce::profit::*;
use ledger_kernel::commerce::{CommerceConfig, CommerceRequest};
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::sample::{chart, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn estimate(action: EstimateAction, date: Date) -> Request {
    ctrl_req(ControllingRequest::CostEstimate(CostEstimate { material: s("FG-5"), plant: s(PLANT), date, action }))
}

/// Production order PO-1 as in the controlling worked example (controlling_production): standard
/// 6,000 released on 1 August; two M-100 issued at the moving average 2,500 (plan 2,400),
/// 2.5 hours at 600 (plan 2), overhead 500 not in the standard; one FG-5 received at 6,000 on
/// 2 September and the order settled on 30 September: variance 1,000 to price differences
/// 333300, by category input price 200, input quantity 300, remaining input 500.
fn settled_order(k: &mut Kernel) -> Document {
    stock_in(k, "M-100", "10", "24000", d(2026, 4, 10));
    stock_in(k, "FG-5", "1", "5500", d(2026, 4, 10));
    ok(k, &estimate(EstimateAction::Mark, d(2026, 8, 1)));
    ok(k, &estimate(EstimateAction::Release, d(2026, 8, 1)));
    stock_in(k, "M-100", "10", "26000", d(2026, 8, 2));
    ok(
        k,
        &ctrl_req(ControllingRequest::ProductionOrder(Box::new(ProductionOrderCreate {
            order: s("PO-1"),
            material: s("FG-5"),
            plant: s(PLANT),
            quantity: dec("1"),
            date: d(2026, 8, 3),
            costing_sheet: Some(s("CS1")),
            profit_center: None,
            plan: vec![],
            plan_overhead: Decimal::ZERO,
        }))),
    );
    let po = Obj::order("PO-1");
    release(k, po.clone(), d(2026, 8, 3));
    ok(
        k,
        &ctrl_req(ControllingRequest::Issue(ComponentMovement {
            order: s("PO-1"),
            date: d(2026, 8, 4),
            material: s("M-100"),
            plant: s(PLANT),
            quantity: dec("2"),
        })),
    );
    ok(
        k,
        &ctrl_req(ControllingRequest::Confirm(Box::new(Confirmation {
            order: s("PO-1"),
            date: d(2026, 8, 20),
            activities: vec![ConfirmedActivity { cost_center: s("CC-PROD"), activity: s("LAB"), quantity: dec("2.5") }],
            yield_quantity: dec("1"),
            scrap: dec("0"),
            final_confirmation: false,
            backflush: vec![],
        }))),
    );
    ok(k, &ctrl_req(ControllingRequest::Overhead(OverheadRun { object: po.clone(), date: d(2026, 8, 31) })));
    ok(k, &ctrl_req(ControllingRequest::Receipt(OrderReceipt { order: s("PO-1"), date: d(2026, 9, 2), quantity: dec("1") })));
    let st = ok(k, &settle(po, d(2026, 9, 30), true));
    assert_eq!(by_account(&st), amounts(&[("333300", "1000"), ("976600", "-1000")]));
    st
}

fn transfer(date: Date, through: Date) -> Request {
    Request::Commerce(Box::new(CommerceRequest::VarianceTransfer(VarianceTransfer { doc_type: s("JE"), date, through, orders: vec![] })))
}

/// The transfer of 30 September moves each category with an account from price differences to
/// its own account, product FG-5 on both lines and the category on the debit (group = INR /
/// 83): input price 200 (2.41), input quantity 300 (3.61), remaining input 500 (6.02). The
/// profit is unchanged (333300 is back to zero for the order); profitability shows the
/// variance by category. Transferred once; the settlement is reversed only after the transfer.
#[test]
fn assets_b65_variance_categories_transferred_to_profitability() {
    let mut k = kernel();
    let accounts =
        [(VarianceCategory::InputPrice, "333600"), (VarianceCategory::InputQuantity, "333900"), (VarianceCategory::RemainingInput, "334500")];
    for (_, no) in accounts {
        let a = chart::account(no).unwrap_or_else(|| panic!("{no} not in the chart"));
        k.config.controlling.cost_elements.insert(s(no), CostElement { name: a.name.clone(), category: ElementCategory::Primary });
        k.config.accounts.insert(s(no), a);
    }
    k.config.commerce = Some(Box::new(CommerceConfig {
        profit: Some(ProfitConfig {
            accounts: accounts.iter().map(|(c, a)| (*c, s(a))).collect(),
            product_characteristic: None,
            plant_characteristic: None,
            category_characteristic: Some(s("variance")),
        }),
        ..CommerceConfig::default()
    }));
    let st = settled_order(&mut k);
    let t = ok(&mut k, &transfer(d(2026, 9, 30), d(2026, 9, 30)));
    let rows: Vec<(String, Decimal, Decimal, Decimal)> = t.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    let want: Vec<(String, Decimal, Decimal, Decimal)> = [
        ("333600", "200", "2.41"),
        ("333300", "-200", "-2.41"),
        ("333900", "300", "3.61"),
        ("333300", "-300", "-3.61"),
        ("334500", "500", "6.02"),
        ("333300", "-500", "-6.02"),
    ]
    .iter()
    .map(|(a, x, g)| (s(a), dec(x), dec(x), dec(g)))
    .collect();
    assert_eq!(rows, want);
    let first = t.lines.first().and_then(|l| l.controlling.clone()).unwrap_or_default();
    assert_eq!(first.market, [(s("product"), s("FG-5")), (s("variance"), s("InputPrice"))].into_iter().collect::<BTreeMap<_, _>>());
    assert_eq!(bal(&k, "333300"), Decimal::ZERO);
    assert_eq!(
        controlling::market_report(&k.state, "variance"),
        amounts(&[("InputPrice", "200"), ("InputQuantity", "300"), ("RemainingInput", "500")])
    );
    assert_eq!(by_product(&k.state).get(&(s("FG-5"), VarianceCategory::InputQuantity)).copied(), Some(dec("300")));
    // Nothing left to transfer; the settlement stays while the transfer counts.
    assert!(matches!(refused(&mut k, &transfer(d(2026, 9, 30), d(2026, 9, 30))), Rejection::CommerceInvalid(_)));
    assert!(matches!(refused(&mut k, &reverse(&st.number, d(2026, 9, 30))), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(&t.number, d(2026, 9, 30)));
    assert_eq!(bal(&k, "333300"), dec("1000"));
    ok(&mut k, &reverse(&st.number, d(2026, 9, 30)));
    assert!(matches!(refused(&mut k, &transfer(d(2026, 9, 30), d(2026, 9, 30))), Rejection::CommerceInvalid(_)));
}
