//! Treasury: open purchase and sales orders in the liquidity forecast (TRY-005,
//! the treasury spec), on the sales test company (USD 83 INR from April 2026).

#[path = "sales_common/mod.rs"]
mod common;

use common::*;
use ledger_kernel::logistics::{self as lg, LogisticsRequest, OrderLine, PurchaseOrder, StockType};
use ledger_kernel::sales::plans::{BillingPlan, PlanDate, PlanKind};
use ledger_kernel::sales::*;
use ledger_kernel::sample::dec;
use ledger_kernel::treasury::cash::{self, ForecastInput};
use ledger_kernel::treasury::orders::{self, OrderFlow};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn po_line(item: u32, qty: &str, price: &str, delivery: Date) -> OrderLine {
    OrderLine {
        item,
        category: lg::ItemCategory::Standard,
        material: Some(s("FG-1")),
        plant: s(PLANT),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        quantity: dec(qty),
        unit: None,
        price: dec(price),
        price_unit: None,
        price_uom: None,
        account_assignment: None,
        goods_receipt: true,
        gr_non_valuated: false,
        gr_based: false,
        free_of_charge: false,
        returns_item: false,
        over_tolerance_pct: None,
        under_tolerance_pct: None,
        unlimited_over: false,
        delivery_completed: false,
        delivery_date: Some(delivery),
        estimated_price: false,
        conditions: vec![],
        limit: None,
        tax_code: None,
        components: vec![],
        supplying_plant: None,
    }
}

fn pd(date: Date, kind: PlanKind, percent: Option<&str>, value: Option<&str>) -> PlanDate {
    PlanDate { date, kind, percent: percent.map(dec), value: value.map(dec), event: None }
}

fn flow(level: &str, order: &str, item: u32, cur: &str, date: Date, amount: &str) -> OrderFlow {
    OrderFlow { level: s(level), order: s(order), item, currency: s(cur), date, amount: dec(amount) }
}

/// TRY-005: the forecast from 15 Jun to 12 Sep 2026 in 30-day columns (15 Jun - 14 Jul,
/// 15 Jul - 13 Aug, 14 Aug - 12 Sep) holds the open purchase and sales orders at their expected
/// payment dates.
///
/// Purchase order PO-T5 of 1 Jun from V-1 (no terms on the order: the vendor's 2 % in 10 days,
/// net 30; we pay on the discount date): line 10, 10 x 1,000 = 10,000 delivered 20 Jun, paid
/// 30 Jun (column 1); line 20, 5 x 2,000 = 10,000 delivered 25 Jul, paid 4 Aug (column 2);
/// line 30 free of charge: nothing.
///
/// Sales order A of 1 Jun for C-4 (net 30): one plan item of 10,00,000 + 18 % tax = 11,80,000
/// gross. Milestone 30 % on 10 Jun (billed on 10 Jun: 3,54,000, now an open customer item due
/// 10 Jul, column 1 under "Customers"), milestone 2,00,000 by value on 1 Jul (gross 2,00,000 x
/// 11,80,000 / 10,00,000 = 2,36,000, due 31 Jul, column 2), closing on 1 Aug (what is left:
/// 11,80,000 x 70 % - 2,36,000 = 5,90,000, due 31 Aug, column 3).
///
/// Sales order B of 20 Jun for C-1 (customers are expected on the net date: 2 % in 10 days, net
/// 30 -> 20 Jul): 10 x 5,000 = 50,000 untaxed, delivery-relevant, column 2.
///
/// Sales order C of 1 Jul for C-2 in USD (net 60): 2 x 1,000 USD by order, due 30 Aug, column 3;
/// translated at the forecast start's rate of 83: 1,66,000 INR.
///
/// Totals in INR: column 1 3,54,000 - 10,000 = 3,44,000; column 2 -10,000 + 2,36,000 + 50,000
/// = 2,76,000; column 3 5,90,000 + 1,66,000 = 7,56,000.
#[test]
fn try_005_open_orders_in_the_liquidity_forecast() {
    let mut k = kernel();
    let mut free = po_line(30, "1", "0", d(2026, 6, 20));
    free.free_of_charge = true;
    let po = PurchaseOrder {
        po: s("PO-T5"),
        date: d(2026, 6, 1),
        vendor: s("V-1"),
        vendor_account: s("220900"),
        currency: s("INR"),
        fixed_rate: None,
        terms: None,
        validity: None,
        lines: vec![po_line(10, "10", "1000", d(2026, 6, 20)), po_line(20, "5", "2000", d(2026, 7, 25)), free],
    };
    ok(&mut k, &Request::Logistics(LogisticsRequest::PurchaseOrder(Box::new(po))));

    let plan = BillingPlan::Milestone(vec![
        pd(d(2026, 6, 10), PlanKind::Milestone, Some("30"), None),
        pd(d(2026, 7, 1), PlanKind::Milestone, None, Some("200000")),
        pd(d(2026, 8, 1), PlanKind::Closing, None, None),
    ]);
    let a = order(&mut k, so(d(2026, 6, 1), "C-4", vec![taxed(planned(manual(item(10, "FG-1", "1", "PLAN"), "PRICE", "1000000"), plan), "G18")]));
    let m1 = ok(&mut k, &bill_req(billing("INV", d(2026, 6, 10), vec![Source::Plan { order: a.number.clone(), item: 10, index: 0 }])));
    assert_eq!(by_account(&m1), amounts(&[("180300", "354000"), ("860500", "-300000"), ("233500", "-54000")]));
    let b = order(&mut k, so(d(2026, 6, 20), "C-1", vec![manual(item(10, "FG-1", "10", "STD"), "PRICE", "5000")]));
    let mut c = so(d(2026, 7, 1), "C-2", vec![manual(item(10, "SV-1", "2", "SRV"), "PRICE", "1000")]);
    c.currency = s("USD");
    let c = order(&mut k, c);

    let flows = orders::order_flows(&k.config, &k.state).unwrap();
    assert_eq!(
        flows,
        vec![
            flow("Purchase orders", "PO-T5", 10, "INR", d(2026, 6, 30), "-10000"),
            flow("Purchase orders", "PO-T5", 20, "INR", d(2026, 8, 4), "-10000"),
            flow("Sales orders", &a.number, 10, "INR", d(2026, 7, 31), "236000"),
            flow("Sales orders", &a.number, 10, "INR", d(2026, 8, 31), "590000"),
            flow("Sales orders", &b.number, 10, "INR", d(2026, 7, 20), "50000"),
            flow("Sales orders", &c.number, 10, "USD", d(2026, 8, 30), "2000"),
        ]
    );

    let x = ForecastInput { from: d(2026, 6, 15), to: d(2026, 9, 12), bucket_days: 30, memos: vec![] };
    let f = cash::liquidity_forecast(&k.config, &k.state, &x).unwrap();
    assert_eq!(f.columns, vec![d(2026, 6, 15), d(2026, 7, 15), d(2026, 8, 14)]);
    let row = |level: &str, cur: &str| f.rows.iter().find(|r| r.level == level && r.currency == cur).map(|r| r.buckets.clone());
    let v = |x: [&str; 3]| Some(x.iter().copied().map(dec).collect::<Vec<Decimal>>());
    assert_eq!(row("Customers", "INR"), v(["354000", "0", "0"]));
    assert_eq!(row("Purchase orders", "INR"), v(["-10000", "-10000", "0"]));
    assert_eq!(row("Sales orders", "INR"), v(["0", "286000", "590000"]));
    assert_eq!(row("Sales orders", "USD"), v(["0", "0", "2000"]));
    assert_eq!(f.rows.len(), 4, "{:?}", f.rows);
    assert_eq!(f.total_local, vec![dec("344000"), dec("276000"), dec("756000")]);

    // Billing the value milestone moves it from the sales orders to the customer items; the
    // closing date still expects the rest.
    ok(&mut k, &bill_req(billing("INV", d(2026, 7, 1), vec![Source::Plan { order: a.number.clone(), item: 10, index: 1 }])));
    let open_a: Vec<OrderFlow> = orders::sales_flows(&k.config, &k.state).unwrap().into_iter().filter(|f| f.order == a.number).collect();
    assert_eq!(open_a, vec![flow("Sales orders", &a.number, 10, "INR", d(2026, 8, 31), "590000")]);
}
