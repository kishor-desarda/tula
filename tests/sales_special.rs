//! Sales WP7 (the sales spec SAL-096..104): customer consignment, returnable
//! packaging at the customer, sales-order stock, returns valued from the original issue and
//! received into blocked returns stock. Special stocks are the buckets of the materials half
//! (the materials spec package 6).

mod sales_common;
use ledger_kernel::logistics::{LogisticsRequest, StockKey, StockType, TransferPosting};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{SalesSpecial, SpecialAction, SpecialKind, SpecialMovement};
use ledger_kernel::stock_types::StockMovement;
use ledger_kernel::*;
use sales_common::*;

fn kc() -> Kernel {
    let mut c = cfg();
    c.materials.insert(
        s("FG-3"),
        Material { description: s("Press felt roll"), valuation_class: s("FINISHED"), price_control: PriceControl::Moving, standard_price: None },
    );
    c.sales.materials.insert(s("FG-3"), MaterialSales { account_group: Some(s("machines")), price_group: None, weight: dec("0"), tax_class: None });
    c.sales.prices.push(price("PRICE", Some("FG-3"), "8000"));
    let cat = |billing: BillingRelevance, movement: Option<&str>, sp: Option<SalesSpecial>| ItemCategory {
        billing,
        movement_type: movement.map(s),
        special: sp,
        ..ItemCategory::default()
    };
    for (k, v) in [
        ("CONS_FILL", cat(BillingRelevance::None, None, Some(SalesSpecial::ConsignmentFillUp))),
        ("CONS_ISSUE", cat(BillingRelevance::Delivery, Some("GI_DELIVERY"), Some(SalesSpecial::ConsignmentIssue))),
        ("CONS_PICK", cat(BillingRelevance::None, None, Some(SalesSpecial::ConsignmentPickUp))),
        (
            "CONS_RET",
            ItemCategory {
                value_by_reference: true,
                ..cat(BillingRelevance::Delivery, Some("GR_CUST_RETURN"), Some(SalesSpecial::ConsignmentReturn))
            },
        ),
        ("VP", cat(BillingRelevance::None, None, Some(SalesSpecial::PackagingIssue))),
        ("VR", cat(BillingRelevance::None, None, Some(SalesSpecial::PackagingReturn))),
        ("VB", cat(BillingRelevance::Delivery, Some("GI_DELIVERY"), Some(SalesSpecial::PackagingBilled))),
        ("SO_STOCK", cat(BillingRelevance::Delivery, Some("GI_DELIVERY"), Some(SalesSpecial::SalesOrderStock))),
        (
            "REB",
            ItemCategory {
                value_by_reference: true,
                stock_type: Some(StockType::Blocked),
                ..cat(BillingRelevance::Delivery, Some("GR_CUST_RETURN"), None)
            },
        ),
    ] {
        c.sales.item_categories.insert(s(k), v);
    }
    c.logistics.transfer_postings.insert(
        s("TR_BLOCKED_FREE"),
        TransferPosting { description: s("Blocked to unrestricted"), from: Some(StockType::Blocked), to: Some(StockType::Unrestricted) },
    );
    Kernel::new(c)
}

fn at_customer(k: &Kernel, mat: &str, kind: SpecialKind) -> rust_decimal::Decimal {
    let key = StockKey { special: s(kind.code()), owner: s("C-1"), ..StockKey::new(mat, PLANT, "", StockType::Unrestricted) };
    k.state.logistics.bucket(&k.state, &key)
}

fn returns(date: Date, inv: &Document, items: Vec<OrderItem>) -> SalesOrder {
    SalesOrder { kind: OrderKind::Returns, reference_invoice: Some(inv.number.clone()), ..so(date, "C-1", items) }
}

/// SAL-101..104 worked example: FG-3 at 5,000. Fill-up 10: no ledger lines, still ours at
/// the same value. Consignment issue 4: cost of goods sold 20,000, then billing. Return 1:
/// stock 5,000 back from cost of goods sold. Pick-up 5: no posting.
#[test]
fn sales_101_104_customer_consignment() {
    let mut k = kc();
    stock(&mut k, "FG-3", "20", "100000");
    let o1 = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-3", "10", "CONS_FILL")]));
    let fill = deliver(&mut k, &o1, d(2026, 6, 2), &[(10, "10")]);
    assert!(fill.lines.is_empty());
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::AtCustomer), dec("10"));
    assert_eq!(k.state.stock_of("FG-3", PLANT).local, dec("100000"));
    // The customer used 4.
    let o2 = order(&mut k, so(d(2026, 6, 10), "C-1", vec![item(10, "FG-3", "4", "CONS_ISSUE")]));
    let issue = deliver(&mut k, &o2, d(2026, 6, 10), &[(10, "4")]);
    assert_eq!(by_account(&issue), amounts(&[("664900", "20000"), ("840900", "-20000")]));
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::AtCustomer), dec("6"));
    let inv = bill(&mut k, "INV", d(2026, 6, 10), vec![of_delivery(&issue)]);
    assert_eq!(record(&inv).items[0].quantity, dec("4"));
    // One billed unit comes back into the consignment stock at its original cost.
    let r = order(&mut k, returns(d(2026, 6, 15), &inv, vec![item(10, "FG-3", "1", "CONS_RET")]));
    let back = deliver(&mut k, &r, d(2026, 6, 15), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "5000"), ("664900", "-5000")]));
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::AtCustomer), dec("7"));
    // Pick-up of 5: back to the plant, no posting.
    let o3 = order(&mut k, so(d(2026, 6, 20), "C-1", vec![item(10, "FG-3", "5", "CONS_PICK")]));
    let pick = deliver(&mut k, &o3, d(2026, 6, 20), &[(10, "5")]);
    assert!(pick.lines.is_empty());
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::AtCustomer), dec("2"));
    assert_eq!(k.state.stock_of("FG-3", PLANT).quantity, dec("17"));
    // More than the customer holds cannot be issued.
    let o4 = order(&mut k, so(d(2026, 6, 21), "C-1", vec![item(10, "FG-3", "3", "CONS_ISSUE")]));
    assert!(matches!(refused(&mut k, &delivery_req(&o4, d(2026, 6, 21), &[(10, "3")])), Rejection::InsufficientStock { .. }));
}

/// SAL-100: returnable packaging sent without posting, partly returned, the rest billed.
#[test]
fn sales_100_returnable_packaging_at_the_customer() {
    let mut k = kc();
    stock(&mut k, "FG-3", "10", "50000");
    let o1 = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-3", "3", "VP")]));
    let sent = deliver(&mut k, &o1, d(2026, 6, 1), &[(10, "3")]);
    assert!(sent.lines.is_empty());
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::PackagingAtCustomer), dec("3"));
    let o2 = order(&mut k, so(d(2026, 6, 20), "C-1", vec![item(10, "FG-3", "1", "VR")]));
    assert!(deliver(&mut k, &o2, d(2026, 6, 20), &[(10, "1")]).lines.is_empty());
    let o3 = order(&mut k, so(d(2026, 6, 30), "C-1", vec![item(10, "FG-3", "2", "VB")]));
    let kept = deliver(&mut k, &o3, d(2026, 6, 30), &[(10, "2")]);
    assert_eq!(by_account(&kept), amounts(&[("664900", "10000"), ("840900", "-10000")]));
    assert_eq!(at_customer(&k, "FG-3", SpecialKind::PackagingAtCustomer), dec("0"));
    bill(&mut k, "INV", d(2026, 6, 30), vec![of_delivery(&kept)]);
}

/// SAL-096 / SAL-107: a machine built for one order item is issued from that item's stock.
#[test]
fn sales_096_issue_from_sales_order_stock() {
    let mut k = kc();
    stock(&mut k, "FG-1", "2", "2000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "SO_STOCK")]));
    let owner = format!("{}/10", o.number);
    let assign = Request::Logistics(LogisticsRequest::Special(Box::new(SpecialMovement {
        action: SpecialAction::ToSpecial,
        special: SpecialKind::SalesOrder,
        owner: owner.clone(),
        date: d(2026, 6, 2),
        material: s("FG-1"),
        plant: s(PLANT),
        quantity: dec("1"),
        movement_type: None,
        storage_location: None,
        stock_type: StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    })));
    ok(&mut k, &assign);
    let key = format!("{PLANT}|SO|{owner}");
    assert_eq!(k.state.stock_of("FG-1", &key).local, dec("1000000"));
    let dl = deliver(&mut k, &o, d(2026, 6, 5), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "1000000"), ("840900", "-1000000")]));
    assert_eq!(k.state.stock_of("FG-1", &key).quantity, dec("0"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).quantity, dec("1"));
}

/// SAL-097 / SAL-098: a machine sold at a cost of 10,00,000 is returned after the moving
/// average rose to 11,00,000: received at 10,00,000 (by reference) into blocked returns
/// stock, then released to unrestricted without a value change.
#[test]
fn sales_097_098_returns_at_original_cost_into_blocked_stock() {
    let mut k = kc();
    stock(&mut k, "FG-1", "2", "2000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "1000000"), ("840900", "-1000000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    // One more machine received at 12,00,000: average 11,00,000.
    ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_NO_PO"),
            date: d(2026, 6, 5),
            material: s("FG-1"),
            plant: s(PLANT),
            quantity: dec("1"),
            value: Some(dec("1200000")),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("2200000"));
    let r = order(&mut k, returns(d(2026, 6, 10), &inv, vec![item(10, "FG-1", "1", "REB")]));
    let back = deliver(&mut k, &r, d(2026, 6, 10), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "1000000"), ("664900", "-1000000")]));
    assert_eq!(k.state.logistics.of_type(&k.state, "FG-1", PLANT, StockType::Blocked), dec("1"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("3200000"));
    // Released after inspection: quantity only.
    let rel = ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::StockMovement(Box::new(StockMovement {
            movement_type: s("TR_BLOCKED_FREE"),
            date: d(2026, 6, 12),
            material: s("FG-1"),
            plant: s(PLANT),
            quantity: dec("1"),
            storage_location: None,
            stock_type: StockType::Blocked,
            to_storage_location: None,
            to_stock_type: None,
            to_plant: None,
            value: None,
            cost_center: None,
            account: None,
            reason: None,
        }))),
    );
    assert!(rel.lines.is_empty());
    assert_eq!(k.state.logistics.of_type(&k.state, "FG-1", PLANT, StockType::Blocked), dec("0"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("3200000"));
}

/// #323 (SAL-097): a return valued by reference takes what its own plant issued. FG-1 in P1 2 /
/// 20,00,000 (10,00,000 each; 20,00,000 / 83 = 24,096.39 USD) and in P2 2 / 24,00,000
/// (12,00,000 each). One order, item 10 from P1 and item 20 from P2, delivered together
/// (cost of goods sold 10,00,000 + 12,00,000 = 22,00,000) and billed. The return of item 10
/// into P1 is valued at P1's issue, 10,00,000 (10,00,000 / 83 = 12,048.19 USD), not at the
/// average of both plants (11,00,000 before the fix). P1 is back to 2 / 20,00,000; in USD
/// 24,096.39 - 12,048.20 (half of P1's group value issued) + 12,048.19 = 24,096.38.
#[test]
fn issue_323_return_by_reference_takes_its_plants_issue() {
    let mut k = kc();
    stock(&mut k, "FG-1", "2", "2000000");
    ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date: d(2026, 4, 1),
            material: s("FG-1"),
            plant: s("P2"),
            quantity: dec("2"),
            value: Some(dec("2400000")),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    let in_p2 = OrderItem { plant: Some(s("P2")), ..item(20, "FG-1", "1", "STD") };
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD"), in_p2]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1"), (20, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "2200000"), ("840900", "-2200000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let r = order(&mut k, returns(d(2026, 6, 10), &inv, vec![item(10, "FG-1", "1", "REB")]));
    let back = deliver(&mut k, &r, d(2026, 6, 10), &[(10, "1")]);
    let mut got: Vec<_> = back.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    got.sort();
    assert_eq!(
        got,
        vec![(s("664900"), dec("-1000000"), dec("-1000000"), dec("-12048.19")), (s("840900"), dec("1000000"), dec("1000000"), dec("12048.19"))]
    );
    let p1 = k.state.stock_of("FG-1", PLANT);
    assert_eq!((p1.quantity, p1.local, p1.group), (dec("2"), dec("2000000"), dec("24096.38")));
    let p2 = k.state.stock_of("FG-1", "P2");
    assert_eq!((p2.quantity, p2.local), (dec("1"), dec("1200000")));
}
