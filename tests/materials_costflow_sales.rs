//! materials: customer deliveries and customer returns of a FIFO material (the materials spec
//! MAT-178; `materials_ext::layers`). Company: `sales_common` (stock 840900, cost of goods sold 664900).

mod sales_common;
use ledger_kernel::materials_ext::layers::{layers_of, CostFlow, CostFlowSettings};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use sales_common::*;
use std::collections::BTreeMap;

fn kc() -> Kernel {
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("FG-1"), CostFlow::Fifo)]), ..CostFlowSettings::default() });
    c.sales.item_categories.insert(
        s("REB"),
        ItemCategory {
            value_by_reference: true,
            billing: BillingRelevance::Delivery,
            movement_type: Some(s("GR_CUST_RETURN")),
            ..ItemCategory::default()
        },
    );
    Kernel::new(c)
}

fn receipt(date: Date, value: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_NO_PO"),
        date,
        material: s("FG-1"),
        plant: s(PLANT),
        quantity: dec("1"),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    })
}

/// MAT-178: FG-1 FIFO. One machine entered on 1 Apr at 10,00,000 (layer A), one received on 1
/// Jun at 12,00,000 (layer B). The delivery on 2 Jun takes A: cost of goods sold 10,00,000
/// (the moving average would give 11,00,000). The customer returns it on 10 Jun, valued by
/// reference at the original issue cost 10,00,000: a new layer C behind B. The next delivery
/// takes B (12,00,000), then C (10,00,000).
#[test]
fn materials_178_delivery_and_customer_return_at_the_original_issue_cost() {
    let mut k = kc();
    stock(&mut k, "FG-1", "1", "1000000");
    ok(&mut k, &receipt(d(2026, 6, 1), "1200000"));
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "1000000"), ("840900", "-1000000")]));
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let r = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![item(10, "FG-1", "1", "REB")])
        },
    );
    let back = deliver(&mut k, &r, d(2026, 6, 10), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "1000000"), ("664900", "-1000000")]));
    let values: Vec<_> = layers_of(&k.state, "FG-1", PLANT).into_iter().map(|(_, l)| (l.quantity, l.local)).collect();
    assert_eq!(values, vec![(dec("1"), dec("1200000")), (dec("1"), dec("1000000"))]);
    let o2 = order(&mut k, so(d(2026, 6, 12), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let dl2 = deliver(&mut k, &o2, d(2026, 6, 12), &[(10, "1")]);
    assert_eq!(by_account(&dl2), amounts(&[("664900", "1200000"), ("840900", "-1200000")]));
    let o3 = order(&mut k, so(d(2026, 6, 13), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let dl3 = deliver(&mut k, &o3, d(2026, 6, 13), &[(10, "1")]);
    assert_eq!(by_account(&dl3), amounts(&[("664900", "1000000"), ("840900", "-1000000")]));
    assert!(layers_of(&k.state, "FG-1", PLANT).is_empty());
}

fn settle(date: Date) -> Request {
    use ledger_kernel::materials_ext::wavg::AverageRun;
    use ledger_kernel::materials_ext::MaterialsRequest;
    Request::Materials(Box::new(MaterialsRequest::PeriodicAverage(AverageRun { date, materials: vec![], plants: vec![] })))
}

/// MAT-188: FG-1 at the periodic weighted average. One machine entered on 1 Apr at 10,00,000;
/// delivered on 2 Jun at the moving average 10,00,000 (provisional); one received on 5 Jun at
/// 12,00,000. Settlement of June: opening 1 at 10,00,000, receipts 1 at 12,00,000, average
/// 11,00,000: cost of goods sold +1,00,000, stock -1,00,000 (1 at 11,00,000). The customer
/// returns the machine on 10 Jul, valued by reference at the settled cost of its delivery,
/// 10,00,000 + 1,00,000 = 11,00,000: the return takes back exactly the cost of sales the
/// delivery bears (10,00,000 + 1,00,000 - 11,00,000 = 0). 2 on hand at 22,00,000. Before the
/// settlement the same return would come back at the provisional 10,00,000; with the
/// settlement reversed it does again.
#[test]
fn materials_188_periodic_average_delivery_and_customer_return() {
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("FG-1"), CostFlow::PeriodicAverage)]), ..CostFlowSettings::default() });
    c.sales.item_categories.insert(
        s("REB"),
        ItemCategory {
            value_by_reference: true,
            billing: BillingRelevance::Delivery,
            movement_type: Some(s("GR_CUST_RETURN")),
            ..ItemCategory::default()
        },
    );
    let mut k = Kernel::new(c);
    stock(&mut k, "FG-1", "1", "1000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "1", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "1000000"), ("840900", "-1000000")]));
    ok(&mut k, &receipt(d(2026, 6, 5), "1200000"));
    let t = ok(&mut k, &settle(d(2026, 6, 30)));
    assert_eq!(by_account(&t), amounts(&[("664900", "100000"), ("840900", "-100000")]));
    let inv = bill(&mut k, "INV", d(2026, 7, 1), vec![of_delivery(&dl)]);
    let r = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 7, 10), "C-1", vec![item(10, "FG-1", "1", "REB")])
        },
    );
    // While the settlement is in force the return is valued at the settled cost; reversing the
    // settlement (on its own date) brings back the provisional value.
    let mut k2 = k.clone();
    let back = deliver(&mut k, &r, d(2026, 7, 10), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "1100000"), ("664900", "-1100000")]));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("2200000"));
    assert_eq!(bal(&k, "664900"), dec("0"));
    assert!(matches!(refused(&mut k2, &ledger_kernel::sample::reverse(d(2026, 7, 1), &t.number)), Rejection::ReversalBlocked { .. }));
    ok(&mut k2, &ledger_kernel::sample::reverse(d(2026, 6, 30), &t.number));
    let back2 = deliver(&mut k2, &r, d(2026, 7, 10), &[(10, "1")]);
    assert_eq!(by_account(&back2), amounts(&[("840900", "1000000"), ("664900", "-1000000")]));
}

/// MAT-200: a customer return in the period of its delivery is an un-issue. FG-1 at the
/// periodic weighted average. Two machines entered on 1 Apr at 20,00,000; both delivered on 2
/// Jun at the moving average, 20,00,000 (provisional); one received on 5 Jun at 13,00,000. The
/// customer returns one machine on 10 Jun, valued by reference at the delivery's provisional
/// cost, 10,00,000 (2 on hand at 23,00,000). Settlement of June: the return takes its machine
/// off the delivery instead of entering the average as a receipt. Opening 2 at 20,00,000,
/// receipts 1 at 13,00,000: average 33,00,000 / 3 = 11,00,000. The delivery keeps 1 machine at
/// a provisional 20,00,000 - 10,00,000 = 10,00,000 and takes 11,00,000: cost of goods sold
/// +1,00,000, stock -1,00,000 (2 at 22,00,000 = 2 x 11,00,000); cost of goods sold is 11,00,000
/// for the one machine kept. (Counted as a receipt, the return would have made the average
/// 43,00,000 / 4 = 10,75,000, charged 21,50,000 for both machines and left 2 at 21,50,000.)
/// The other machine comes back on 10 Jul by reference at the delivery's settled cost: the
/// machine still issued at 11,00,000. Cost of goods sold is back to zero, 3 on hand at 33,00,000.
#[test]
fn materials_200_customer_return_in_the_period_of_its_delivery() {
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("FG-1"), CostFlow::PeriodicAverage)]), ..CostFlowSettings::default() });
    c.sales.item_categories.insert(
        s("REB"),
        ItemCategory {
            value_by_reference: true,
            billing: BillingRelevance::Delivery,
            movement_type: Some(s("GR_CUST_RETURN")),
            ..ItemCategory::default()
        },
    );
    let mut k = Kernel::new(c);
    stock(&mut k, "FG-1", "2", "2000000");
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![item(10, "FG-1", "2", "STD")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "2")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "2000000"), ("840900", "-2000000")]));
    ok(&mut k, &receipt(d(2026, 6, 5), "1300000"));
    let inv = bill(&mut k, "INV", d(2026, 6, 6), vec![of_delivery(&dl)]);
    let returns = |date: Date| SalesOrder {
        kind: OrderKind::Returns,
        reference_invoice: Some(inv.number.clone()),
        ..so(date, "C-1", vec![item(10, "FG-1", "1", "REB")])
    };
    let r1 = order(&mut k, returns(d(2026, 6, 10)));
    let back = deliver(&mut k, &r1, d(2026, 6, 10), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "1000000"), ("664900", "-1000000")]));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("2300000"));
    let t = ok(&mut k, &settle(d(2026, 6, 30)));
    assert_eq!(by_account(&t), amounts(&[("664900", "100000"), ("840900", "-100000")]));
    let rec = &t.materials.as_ref().expect("settlement record").average[0];
    assert_eq!((rec.opening.0, rec.opening.1, rec.receipts.0, rec.receipts.1), (dec("2"), dec("2000000"), dec("1"), dec("1300000")));
    let i = &rec.issues[0];
    assert_eq!((i.quantity, i.provisional.0, i.average.0), (dec("1"), dec("1000000"), dec("1100000")));
    assert_eq!((i.returned.len(), i.returned[0].document.as_str()), (1, back.number.as_str()));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("2200000"));
    assert_eq!(bal(&k, "664900"), dec("1100000"));
    let r2 = order(&mut k, returns(d(2026, 7, 10)));
    let back2 = deliver(&mut k, &r2, d(2026, 7, 10), &[(10, "1")]);
    assert_eq!(by_account(&back2), amounts(&[("840900", "1100000"), ("664900", "-1100000")]));
    assert_eq!(bal(&k, "664900"), dec("0"));
    assert_eq!(k.state.stock_of("FG-1", PLANT).local, dec("3300000"));
}

/// MAT-195: a FIFO delivery whose cost of sales is deferred until acceptance (item type
/// TAE, deferred cost account 842400). Layers as in MAT-178: A 10,00,000 (1 Apr), B 12,00,000
/// (1 Jun). The delivery on 2 Jun takes A: 842400 10,00,000 / stock -10,00,000 (the moving
/// average would give 11,00,000). The revenue schedule records the deferred cost of the layer,
/// so the acceptance on 15 Jun releases exactly 10,00,000 to cost of sales 664900 and leaves
/// 842400 at zero.
#[test]
fn materials_195_deferred_cost_of_sales_carries_the_layer_value() {
    let mut k = kc();
    stock(&mut k, "FG-1", "1", "1000000");
    ok(&mut k, &receipt(d(2026, 6, 1), "1200000"));
    let o = order(&mut k, so(d(2026, 6, 1), "C-4", vec![taxed(manual(item(10, "FG-1", "1", "ACCEPT"), "PRICE", "5000000"), "G18")]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("842400", "1000000"), ("840900", "-1000000")]));
    let deferred = match dl.sales.as_deref() {
        Some(SalesRecord::Delivery(r)) => r.items.iter().map(|i| i.deferred_cost.0).sum::<rust_decimal::Decimal>(),
        other => panic!("not a delivery: {other:?}"),
    };
    assert_eq!(deferred, dec("1000000"));
    bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let acc = ok(&mut k, &event_req(&o, 10, "acceptance", d(2026, 6, 15), None));
    assert_eq!(by_account(&acc), amounts(&[("272600", "5000000"), ("860500", "-5000000"), ("664900", "1000000"), ("842400", "-1000000")]));
    assert_eq!(bal(&k, "842400"), dec("0"));
    assert_eq!(layers_of(&k.state, "FG-1", PLANT).into_iter().map(|(_, l)| l.local).collect::<Vec<_>>(), vec![dec("1200000")]);
}

/// MAT-196: specific identification by lot through a sales delivery and a customer return.
/// FG-1 identified by lot (batch-valued). Lot L1: one machine at 10,00,000 (1 Apr); lot L2:
/// one at 12,00,000 (1 Apr) and one at 13,00,000 (1 Jun). The order names lot L2: the delivery
/// on 2 Jun costs L2's oldest receipt, 12,00,000 (the lot's moving average would be
/// 12,50,000; L1 is untouched). The return of that machine by reference on 10 Jun comes back
/// into L2 at 12,00,000, behind the 13,00,000.
#[test]
fn materials_196_specific_lot_delivery_and_customer_return() {
    use ledger_kernel::inventory_state::SplitValuation;
    use ledger_kernel::valuation::type_key;
    let mut c = cfg();
    c.materials_options.cost_flow =
        Some(CostFlowSettings { materials: BTreeMap::from([(s("FG-1"), CostFlow::SpecificLot)]), ..CostFlowSettings::default() });
    c.inventory.split.insert(s("FG-1"), SplitValuation { types: Default::default(), batch: true });
    c.sales.item_categories.insert(
        s("REB"),
        ItemCategory {
            value_by_reference: true,
            billing: BillingRelevance::Delivery,
            movement_type: Some(s("GR_CUST_RETURN")),
            ..ItemCategory::default()
        },
    );
    let mut k = Kernel::new(c);
    let lot_in = |k: &mut Kernel, lot: &str, date: Date, value: &str| {
        ok(
            k,
            &Request::GoodsMovement(GoodsMovement {
                movement_type: s("GR_INITIAL"),
                date,
                material: s("FG-1"),
                plant: type_key(PLANT, lot),
                quantity: dec("1"),
                value: Some(dec(value)),
                cost_center: None,
                account: None,
                to_plant: None,
                reason: None,
            }),
        );
    };
    lot_in(&mut k, "L1", d(2026, 4, 1), "1000000");
    lot_in(&mut k, "L2", d(2026, 4, 1), "1200000");
    lot_in(&mut k, "L2", d(2026, 6, 1), "1300000");
    let l2 = type_key(PLANT, "L2");
    let lot = |i: OrderItem| OrderItem { plant: Some(type_key(PLANT, "L2")), ..i };
    let o = order(&mut k, so(d(2026, 6, 1), "C-1", vec![lot(item(10, "FG-1", "1", "STD"))]));
    let dl = deliver(&mut k, &o, d(2026, 6, 2), &[(10, "1")]);
    assert_eq!(by_account(&dl), amounts(&[("664900", "1200000"), ("840900", "-1200000")]));
    assert!(dl.stock.iter().all(|x| x.plant == l2));
    let values = |k: &Kernel, key: &str| layers_of(&k.state, "FG-1", key).into_iter().map(|(_, l)| (l.quantity, l.local)).collect::<Vec<_>>();
    assert_eq!(values(&k, &l2), vec![(dec("1"), dec("1300000"))]);
    assert_eq!(values(&k, &type_key(PLANT, "L1")), vec![(dec("1"), dec("1000000"))]);
    let inv = bill(&mut k, "INV", d(2026, 6, 2), vec![of_delivery(&dl)]);
    let r = order(
        &mut k,
        SalesOrder {
            kind: OrderKind::Returns,
            reference_invoice: Some(inv.number.clone()),
            ..so(d(2026, 6, 10), "C-1", vec![lot(item(10, "FG-1", "1", "REB"))])
        },
    );
    let back = deliver(&mut k, &r, d(2026, 6, 10), &[(10, "1")]);
    assert_eq!(by_account(&back), amounts(&[("840900", "1200000"), ("664900", "-1200000")]));
    assert_eq!(values(&k, &l2), vec![(dec("1"), dec("1300000")), (dec("1"), dec("1200000"))]);
}
