//! materials, packages 8, 11-13: negative stock, price control change, planned prices,
//! material debit at standard price, write-down allowance with lowest-value and FIFO
//! proposals, retroactive revaluation, self-billing and invoicing plans (the materials spec
//! MAT-047, 084, 086, 089, 090, 092, 093, 102, 131, 132). The audit runs after every step.

mod materials_common;
use ledger_kernel::inventory_state::NegativeStock;
use ledger_kernel::logistics::*;
use ledger_kernel::sample::dec;
use ledger_kernel::valuation_run::*;
use ledger_kernel::*;
use materials_common::*;
use std::collections::BTreeMap;
use LineRole as L;

fn mv(mt: &str, date: Date, mat: &str, q: &str, value: Option<&str>) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s(mt),
        date,
        material: s(mat),
        plant: s("P1"),
        quantity: dec(q),
        value: value.map(dec),
        cost_center: Some(s("CC-200")),
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn lg(r: LogisticsRequest) -> Request {
    Request::Logistics(r)
}

fn negative_kernel(material: Option<&str>) -> Kernel {
    let mut c = cfg();
    c.inventory.negative_stock.push(NegativeStock { plant: s("P1"), material: material.map(s) });
    Kernel::new(c)
}

#[test]
fn materials_047_negative_stock_moving_price() {
    let mut k = negative_kernel(Some("M-100"));
    initial(&mut k, nov(1), "M-100", "10", "12000");
    // 15 issued from 10 on hand: 10 at their value, 5 more at the current price 1,200.
    let i = ok(&mut k, &mv("GI_CC", nov(2), "M-100", "15", None));
    same(&i, vec![row(L::Offsetting, "510900", "18000"), row(L::Stock, "441400", "-18000")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("-5"), dec("-6000")));
    // Receipt of 8 at 1,300 (10,400): the 5 that clear the negative stock take 6,000 (their
    // issue value); 5/8 x 10,400 = 6,500 brought, 500 to price differences. Left 3 x 1,300.
    let r = ok(&mut k, &mv("GR_INITIAL", nov(3), "M-100", "8", Some("10400")));
    same(
        &r,
        vec![
            row(L::Stock, "441400", "10400"),
            row(L::Offsetting, "278010", "-10400"),
            row(L::Stock, "441400", "-500"),
            row(L::PriceDifference, "333300", "500"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("3"), dec("3900")));
    // Negative again: 8 issued from 3 on hand: 3 at 3,900 plus 5 at 1,300 = 10,400; left
    // -5 / -6,500.
    ok(&mut k, &mv("GI_CC", nov(4), "M-100", "8", None));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("-5"), dec("-6500")));
    // One receipt document with two order lines of 4 at 1,400 (5,600 each). The first clears
    // 4 of the 5: they take 4/5 x 6,500 = 5,200, 400 to price differences; -1 / -1,300 left.
    // The second clears the last 1 at 1,300; 1/4 x 5,600 = 1,400 brought, 100 to price
    // differences. Stock 3 at 1,400 = -6,500 + 11,200 - 500 = 4,200.
    ok(&mut k, &po("PO-947", nov(4), vec![ol(10, "M-100", "4", "1400"), ol(20, "M-100", "4", "1400")]));
    let g = ok(&mut k, &gr(nov(5), vec![rl("PO-947", 10, "4"), rl("PO-947", 20, "4")]));
    same(
        &g,
        vec![
            row(L::Stock, "441400", "5600"),
            row(L::GrIr, "270200", "-5600"),
            row(L::Stock, "441400", "5600"),
            row(L::GrIr, "270200", "-5600"),
            row(L::Stock, "441400", "-400"),
            row(L::PriceDifference, "333300", "400"),
            row(L::Stock, "441400", "-100"),
            row(L::PriceDifference, "333300", "100"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("3"), dec("4200")));
    // Other materials stay refused.
    initial(&mut k, nov(1), "M-200", "1", "1500");
    assert!(matches!(no(&mut k, &mv("GI_CC", nov(3), "M-200", "2", None)), Rejection::InsufficientStock { .. }));
}

#[test]
fn materials_047_negative_stock_needs_a_price() {
    let mut k = negative_kernel(None);
    assert_eq!(no(&mut k, &mv("GI_CC", nov(2), "M-200", "1", None)), Rejection::NothingToValue);
}

#[test]
fn materials_089_negative_stock_standard_price() {
    let mut k = negative_kernel(None);
    initial(&mut k, nov(1), "M-400", "5", "50");
    let i = ok(&mut k, &mv("GI_CC", nov(2), "M-400", "8", None));
    same(&i, vec![row(L::Offsetting, "510900", "80"), row(L::Stock, "441400", "-80")]);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("-3"), dec("-30")));
    // Receipt at standard; nothing to true up; the external value's difference as always.
    let r = ok(&mut k, &mv("GR_INITIAL", nov(3), "M-400", "4", Some("48")));
    same(&r, vec![row(L::Stock, "441400", "40"), row(L::PriceDifference, "333300", "8"), row(L::Offsetting, "278010", "-48")]);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("1"), dec("10")));
}

#[test]
fn materials_086_material_debit_at_standard_price() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-400", "100", "1000");
    let d = ok(
        &mut k,
        &Request::MaterialValue(MaterialValue {
            date: nov(2),
            material: s("M-400"),
            plant: s("P1"),
            quantity: dec("100"),
            amount: dec("75"),
            offset_account: s("672400"),
        }),
    );
    same(&d, vec![row(L::PriceDifference, "333300", "75"), row(L::Entered, "672400", "-75")]);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("100"), dec("1000")));
}

#[test]
fn materials_090_price_control_change() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    let to_std = PriceControlChange { date: nov(2), material: s("M-100"), plant: s("P1"), control: PriceControl::Standard, price: Some(dec("1250")) };
    let c = ok(&mut k, &lg(LogisticsRequest::PriceControlChange(Box::new(to_std.clone()))));
    same(&c, vec![row(L::Stock, "441400", "500"), row(L::Revaluation, "336300", "-500")]);
    assert_eq!(no(&mut k, &lg(LogisticsRequest::PriceControlChange(Box::new(to_std)))), Rejection::NothingToChange);
    // Now at standard: a receipt at 1,300 takes 1,250, 50 to price differences.
    let r = ok(&mut k, &mv("GR_INITIAL", nov(3), "M-100", "1", Some("1300")));
    same(&r, vec![row(L::Stock, "441400", "1250"), row(L::PriceDifference, "333300", "50"), row(L::Offsetting, "278010", "-1300")]);
    // Back to moving: no posting; a receipt then takes its own value.
    let back = PriceControlChange { date: nov(4), material: s("M-100"), plant: s("P1"), control: PriceControl::Moving, price: None };
    let b = ok(&mut k, &lg(LogisticsRequest::PriceControlChange(Box::new(back))));
    assert!(b.lines.is_empty());
    let r2 = ok(&mut k, &mv("GR_INITIAL", nov(5), "M-100", "1", Some("1300")));
    same(&r2, vec![row(L::Stock, "441400", "1300"), row(L::Offsetting, "278010", "-1300")]);
}

#[test]
fn materials_084_release_of_planned_prices() {
    let mut c = cfg();
    c.inventory.planned_prices = vec![
        PlannedPrice { material: s("M-400"), plant: s("P1"), price: dec("12"), valid_from: nov(1) },
        PlannedPrice { material: s("M-400"), plant: s("P1"), price: dec("13"), valid_from: de(1) },
        PlannedPrice { material: s("M-100"), plant: s("P1"), price: dec("999"), valid_from: nov(1) },
    ];
    let mut k = Kernel::new(c);
    initial(&mut k, nov(1), "M-400", "10", "100");
    // Moving-price M-100 is not released; M-400 gets 12.
    let rel = release_planned_prices(&k.config, &k.state, nov(15)).expect("release");
    assert_eq!(rel, vec![Request::PriceChange(PriceChange { date: nov(15), material: s("M-400"), plant: s("P1"), price: dec("12") })]);
    for r in &rel {
        ok(&mut k, r);
    }
    assert_eq!(stock(&k, "M-400", "P1"), (dec("10"), dec("120")));
    assert!(release_planned_prices(&k.config, &k.state, nov(15)).expect("release").is_empty());
    assert_eq!(release_planned_prices(&k.config, &k.state, de(2)).expect("release").len(), 1);
}

fn wd_kernel() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("518100"), Account::new("Inventory write-down", AccountKind::Gl, true));
    c.accounts.insert(s("300900"), Account::new("Inventory write-down allowance", AccountKind::Gl, true));
    if let Some(a) = c.accounts.get_mut("518100") {
        a.pl_type = Some(s("X"));
    }
    c.inventory.write_down_expense_account = Some(s("518100"));
    c.inventory.write_down_allowance_account = Some(s("300900"));
    Kernel::new(c)
}

fn wd(w: WriteDown) -> Request {
    lg(LogisticsRequest::WriteDown(Box::new(w)))
}

#[test]
fn materials_092_lowest_value_write_down_and_write_back() {
    let mut k = wd_kernel();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    // Market price 1,000: 10 x 1,000 = 10,000, allowance 2,000.
    let market = BTreeMap::from([((s("M-100"), s("P1")), dec("1000"))]);
    let p = lowest_value_proposals(&k.config, &k.state, nov(30), &market).expect("proposals");
    assert_eq!(p, vec![WriteDown { date: nov(30), material: s("M-100"), plant: s("P1"), amount: dec("2000") }]);
    let w = ok(&mut k, &wd(p[0].clone()));
    same(&w, vec![row(L::Offsetting, "518100", "2000"), row(L::WriteDownAllowance, "300900", "-2000")]);
    // Stock value and price stay; the allowance is shown against it.
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("12000")));
    // Market recovers to 1,150: 500 needed, 1,500 written back.
    let market = BTreeMap::from([((s("M-100"), s("P1")), dec("1150"))]);
    let p2 = lowest_value_proposals(&k.config, &k.state, de(31), &market).expect("proposals");
    assert_eq!(p2[0].amount, dec("-1500"));
    let b = ok(&mut k, &wd(p2[0].clone()));
    same(&b, vec![row(L::Offsetting, "518100", "-1500"), row(L::WriteDownAllowance, "300900", "1500")]);
    assert_eq!(bal(&k, "300900"), dec("-500"));
    let over = WriteDown { date: de(31), material: s("M-100"), plant: s("P1"), amount: dec("-501") };
    assert_eq!(no(&mut k, &wd(over)), Rejection::StockRule { key: s("M-100"), reason: "write-back beyond the allowance" });
    let big = WriteDown { date: de(31), material: s("M-100"), plant: s("P1"), amount: dec("11501") };
    assert_eq!(no(&mut k, &wd(big)), Rejection::StockRule { key: s("M-100"), reason: "allowance above the stock value" });
}

#[test]
fn materials_093_fifo_adjustment() {
    let mut k = wd_kernel();
    // 10 @ 1,400 then 10 @ 1,000: average 1,200; 12 issued, 8 left at 9,600.
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "10", Some("14000")));
    ok(&mut k, &mv("GR_INITIAL", nov(2), "M-100", "10", Some("10000")));
    ok(&mut k, &mv("GI_CC", nov(3), "M-100", "12", None));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9600")));
    // FIFO: the 8 left are from the latest receipt, 8 x 1,000 = 8,000 -> 1,600 allowance.
    assert_eq!(fifo_value(&k.config, &k.state, "M-100", "P1").expect("fifo"), dec("8000"));
    let p = fifo_proposals(&k.config, &k.state, nov(30), &[(s("M-100"), s("P1"))]).expect("proposals");
    assert_eq!(p[0].amount, dec("1600"));
    ok(&mut k, &wd(p[0].clone()));
    assert_eq!(bal(&k, "300900"), dec("-1600"));
    assert!(fifo_proposals(&k.config, &k.state, nov(30), &[(s("M-100"), s("P1"))]).expect("proposals").is_empty());
}

fn reval(date: Date, price: &str) -> Request {
    lg(LogisticsRequest::Revaluation(Box::new(Revaluation { date, po: s("PO-950"), item: 10, price: dec(price), reference: None })))
}

#[test]
fn materials_102_retroactive_revaluation() {
    let mut k = kernel();
    ok(&mut k, &po("PO-950", nov(1), vec![ol(10, "M-100", "15", "1000")]));
    assert_eq!(no(&mut k, &reval(nov(2), "1050")), Rejection::StockRule { key: s("PO-950/10"), reason: "nothing invoiced to revalue" });
    ok(&mut k, &gr(nov(2), vec![rl("PO-950", 10, "10")]));
    ok(&mut k, &iv(nov(3), vec![il("PO-950", 10, "10", "10000")]));
    // Price agreed up to 1,050 from the start: 10 x 50 = 500 more to the vendor, into stock.
    let r = ok(&mut k, &reval(nov(20), "1050"));
    same(&r, vec![row(L::Stock, "441400", "500"), row(L::Vendor, "220900", "-500")]);
    assert_eq!(vendor_line(&r).partner.as_deref(), Some("V-1"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("10500")));
    // Half used, then the price is settled at 1,020: -300; 5 on hand cover half, the rest to
    // price differences.
    ok(&mut k, &mv("GI_CC", nov(21), "M-100", "5", None));
    let r2 = ok(&mut k, &reval(nov(25), "1020"));
    same(&r2, vec![row(L::Stock, "441400", "-150"), row(L::PriceDifference, "333300", "-150"), row(L::Vendor, "220900", "300")]);
    assert_eq!(no(&mut k, &reval(nov(25), "1020")), Rejection::NothingToChange);
    // The first revaluation cannot be reversed while the second stands.
    assert!(matches!(no(&mut k, &reverse(nov(26), &r)), Rejection::ReversalBlocked { .. }));
    // 5 more received at the order price (5,000; stock 10 / 10,100) and invoiced at 1,030
    // (5,150): GR/IR 5,000, the 150 variance into stock (10 cover 5): stock 10 / 10,250.
    ok(&mut k, &gr(nov(27), vec![rl("PO-950", 10, "5")]));
    let i2 = ok(&mut k, &iv(nov(27), vec![il("PO-950", 10, "5", "5150")]));
    same(&i2, vec![row(L::GrIr, "270200", "5000"), row(L::Stock, "441400", "150"), row(L::Vendor, "220900", "-5150")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("10250")));
    // Revalued to 1,040: 15 x 1,040 = 15,600 against what is settled: invoiced 10,000 +
    // 5,150 plus revaluations 500 - 300 = 15,350 -> 250 more to the vendor. 10 on hand
    // cover 10/15: 166.67 to stock, 83.33 to price differences.
    let r3 = ok(&mut k, &reval(nov(28), "1040"));
    same(&r3, vec![row(L::Stock, "441400", "166.67"), row(L::PriceDifference, "333300", "83.33"), row(L::Vendor, "220900", "-250")]);
}

#[test]
fn materials_131_evaluated_receipt_settlement() {
    let mut c = cfg();
    c.inventory.self_billing_vendors.insert(s("V-1"));
    let mut k = Kernel::new(c);
    // Line 30 is ordered in kg (base unit piece, 2.5 kg = 1 piece): 25 kg at 50 per kg.
    let kg = with_line(ol(30, "M-500", "25", "50"), |l| l.unit = Some(s("KG")));
    ok(&mut k, &po("PO-960", nov(1), vec![ol(10, "M-100", "10", "1000"), ol(20, "M-200", "5", "1500"), kg]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-960", 10, "10"), rl("PO-960", 20, "3"), rl("PO-960", 30, "25")]));
    let inv = self_billing(&k.config, &k.state, nov(5), None).expect("ers");
    assert_eq!(inv.len(), 1);
    // 25 kg received = 10 pieces at 125 = 1,250; proposed in the base unit.
    assert_eq!(
        inv[0].lines.iter().map(|l| (l.item, l.quantity, l.amount)).collect::<Vec<_>>(),
        vec![(10, dec("10"), dec("10000")), (20, dec("3"), dec("4500")), (30, dec("10"), dec("1250"))]
    );
    assert!(inv[0].lines.iter().all(|l| l.unit.as_deref() == Some("")));
    let d = ok(&mut k, &iv_req(inv[0].clone()));
    same(
        &d,
        vec![row(L::GrIr, "270200", "10000"), row(L::GrIr, "270200", "4500"), row(L::GrIr, "270200", "1250"), row(L::Vendor, "220900", "-15750")],
    );
    assert!(blocks(&d).is_empty());
    assert_eq!((line_status(&k, "PO-960/30").received, line_status(&k, "PO-960/30").invoiced), (dec("10"), dec("10")));
    assert_eq!(open(&k, "PO-960/30"), (dec("0"), dec("0")));
    assert!(self_billing(&k.config, &k.state, nov(5), None).expect("ers").is_empty());
    // The next receipt is settled next time.
    ok(&mut k, &gr(nov(6), vec![rl("PO-960", 20, "2")]));
    let next = self_billing(&k.config, &k.state, nov(7), Some("V-1")).expect("ers");
    assert_eq!(next[0].lines.iter().map(|l| (l.item, l.amount)).collect::<Vec<_>>(), vec![(20, dec("3000"))]);
}

#[test]
fn materials_132_invoicing_plan() {
    let mut k = kernel();
    let line = with_line(ol_cc(10, "12", "100"), |l| l.goods_receipt = false);
    ok(&mut k, &po("PO-970", nov(1), vec![line, ol(20, "M-100", "1", "1000")]));
    let plan = |item: u32, amounts: &[(Date, &str)]| {
        lg(LogisticsRequest::InvoicingPlan(Box::new(InvoicingPlan {
            date: nov(1),
            po: s("PO-970"),
            item,
            plan: amounts.iter().map(|(d, a)| PlanDate { date: *d, amount: dec(a) }).collect(),
        })))
    };
    assert_eq!(no(&mut k, &plan(10, &[(nov(1), "1300")])), Rejection::StockRule { key: s("PO-970/10"), reason: "plan above the order value" });
    assert_eq!(
        no(&mut k, &plan(20, &[(nov(1), "100")])),
        Rejection::StockRule { key: s("PO-970/20"), reason: "an invoicing plan is for lines without goods receipt" }
    );
    ok(&mut k, &plan(10, &[(nov(1), "400"), (de(1), "400"), (Date::new(2027, 1, 1), "400")]));
    let due = plan_due(&k.config, &k.state, nov(15)).expect("plan");
    assert_eq!(due.len(), 1);
    assert_eq!((due[0].lines[0].quantity, due[0].lines[0].amount), (dec("4"), dec("400")));
    let d = ok(&mut k, &iv_req(due[0].clone()));
    assert_eq!(vendor_line(&d).local, dec("-400"));
    assert!(plan_due(&k.config, &k.state, nov(30)).expect("plan").is_empty());
    assert_eq!(plan_due(&k.config, &k.state, de(1)).expect("plan")[0].lines[0].amount, dec("400"));

    // A material bought to a cost centre in kg (base unit piece, 2.5 kg = 1 piece): 100 kg at
    // 50 = 5,000. A plan amount of 500 is 500 / 125 per piece = 4 pieces (10 kg).
    let mut k = kernel();
    let kg = with_line(ol_cc(10, "100", "50"), |l| {
        l.goods_receipt = false;
        l.material = Some(s("M-500"));
        l.unit = Some(s("KG"));
    });
    ok(&mut k, &po("PO-971", nov(1), vec![kg]));
    ok(
        &mut k,
        &lg(LogisticsRequest::InvoicingPlan(Box::new(InvoicingPlan {
            date: nov(1),
            po: s("PO-971"),
            item: 10,
            plan: vec![PlanDate { date: nov(1), amount: dec("500") }],
        }))),
    );
    let due = plan_due(&k.config, &k.state, nov(15)).expect("plan");
    let x = &due[0].lines[0];
    assert_eq!((x.quantity, x.unit.as_deref(), x.amount), (dec("4"), Some(""), dec("500")));
    let d = ok(&mut k, &iv_req(due[0].clone()));
    same(&d, vec![row(L::AccountAssignment, "600500", "500"), row(L::Vendor, "220900", "-500")]);
    assert!(blocks(&d).is_empty());
    assert_eq!((line_status(&k, "PO-971/10").invoiced, line_status(&k, "PO-971/10").invoiced_amount), (dec("4"), dec("500")));
}

// ---------------------------------------------------------------- review issues

/// Stock -5 / -6,000 of M-100 (moving price, negative stock allowed).
fn negative_five() -> Kernel {
    let mut k = negative_kernel(Some("M-100"));
    initial(&mut k, nov(1), "M-100", "10", "12000");
    ok(&mut k, &mv("GI_CC", nov(2), "M-100", "15", None));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("-5"), dec("-6000")));
    k
}

#[test]
fn issue_119_two_receipts_into_negative_stock() {
    let mut k = negative_five();
    // One receipt document, two order lines of 8 at 1,300 (10,400 each). The first clears
    // the 5 negative units at their issue value 6,000: 5/8 x 10,400 = 6,500 brought, 500 to
    // price differences once. The second finds 3 units on hand: nothing to true up.
    // Stock 11 at -6,000 + 20,800 - 500 = 14,300 (1,300 each).
    ok(&mut k, &po("PO-1", nov(2), vec![ol(10, "M-100", "8", "1300"), ol(20, "M-100", "8", "1300")]));
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-1", 10, "8"), rl("PO-1", 20, "8")]));
    same(
        &g,
        vec![
            row(L::Stock, "441400", "10400"),
            row(L::GrIr, "270200", "-10400"),
            row(L::Stock, "441400", "10400"),
            row(L::GrIr, "270200", "-10400"),
            row(L::Stock, "441400", "-500"),
            row(L::PriceDifference, "333300", "500"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("11"), dec("14300")));
    assert_eq!(bal(&k, "333300"), dec("500"));
}

#[test]
fn issue_120_negative_stock_true_up_in_order_currency() {
    let mut k = negative_five();
    // Order in USD at a fixed rate of 80: 8 at USD 16.25 = USD 130 = 10,400 INR. The true-up
    // of 500 INR is USD 500 x 130 / 10,400 = 6.25 in the document currency.
    let o = PurchaseOrder { fixed_rate: Some(dec("80")), ..order("PO-2", "V-1", "USD", nov(2), vec![ol(10, "M-100", "8", "16.25")]) };
    ok(&mut k, &po_req(o));
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-2", 10, "8")]));
    let mut got: Vec<_> = g.lines.iter().map(|l| (l.role, l.doc, l.local)).collect();
    got.sort();
    let mut exp = vec![
        (L::Stock, dec("130"), dec("10400")),
        (L::GrIr, dec("-130"), dec("-10400")),
        (L::Stock, dec("-6.25"), dec("-500")),
        (L::PriceDifference, dec("6.25"), dec("500")),
    ];
    exp.sort();
    assert_eq!(got, exp);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("3"), dec("3900")));
}

fn reval_of(po: &str, date: Date, price: &str) -> Request {
    lg(LogisticsRequest::Revaluation(Box::new(Revaluation { date, po: s(po), item: 10, price: dec(price), reference: None })))
}

#[test]
fn issue_121_revaluation_after_later_invoices() {
    let mut k = kernel();
    ok(&mut k, &po("PO-951", nov(1), vec![ol(10, "M-100", "20", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-951", 10, "10")]));
    ok(&mut k, &iv(nov(3), vec![il("PO-951", 10, "10", "10000")]));
    // 10 x 1,050 = 10,500 against 10,000 settled: +500.
    let r = ok(&mut k, &reval_of("PO-951", nov(4), "1050"));
    same(&r, vec![row(L::Stock, "441400", "500"), row(L::Vendor, "220900", "-500")]);
    ok(&mut k, &gr(nov(5), vec![rl("PO-951", 10, "10")]));
    ok(&mut k, &iv(nov(6), vec![il("PO-951", 10, "10", "10000")]));
    // 20 x 1,060 = 21,200 against 10,000 + 500 + 10,000 = 20,500 settled: +700, all into
    // stock (20 on hand). Stock 20 at 1,060 = 21,200.
    let r2 = ok(&mut k, &reval_of("PO-951", nov(7), "1060"));
    same(&r2, vec![row(L::Stock, "441400", "700"), row(L::Vendor, "220900", "-700")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("20"), dec("21200")));
    assert_eq!(no(&mut k, &reval_of("PO-951", nov(8), "1060")), Rejection::NothingToChange);
}

#[test]
fn issue_121_revaluation_after_invoice_price_variance() {
    let mut k = kernel();
    ok(&mut k, &po("PO-952", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-952", 10, "10")]));
    // Invoiced at 1,100 (11,000): the 1,000 variance into stock: 10 / 11,000.
    ok(&mut k, &iv(nov(3), vec![il("PO-952", 10, "10", "11000")]));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("11000")));
    // 10 x 1,050 = 10,500 against 11,000 settled: a credit of 500 from the vendor.
    let r = ok(&mut k, &reval_of("PO-952", nov(4), "1050"));
    same(&r, vec![row(L::Stock, "441400", "-500"), row(L::Vendor, "220900", "500")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("10500")));
    // Reversed, the revaluation no longer counts as settled: the same run gives -500 again.
    ok(&mut k, &reverse(nov(5), &r));
    let again = ok(&mut k, &reval_of("PO-952", nov(6), "1050"));
    same(&again, vec![row(L::Stock, "441400", "-500"), row(L::Vendor, "220900", "500")]);
}

#[test]
fn issue_122_overflow_is_refused() {
    use ledger_kernel::po_receipt::ReceiptAction;
    // Return of 3 of 10 received at USD 10^14 each (rate 80): the document value of the
    // stock taken out would need USD 3 x 10^14 x INR 2.4 x 10^16 on the way.
    let mut k = kernel();
    let o = PurchaseOrder { fixed_rate: Some(dec("80")), ..order("PO-3", "V-1", "USD", nov(1), vec![ol(10, "M-100", "10", "100000000000000")]) };
    ok(&mut k, &po_req(o));
    ok(&mut k, &gr(nov(2), vec![rl("PO-3", 10, "10")]));
    assert_eq!(no(&mut k, &gr(nov(3), vec![rl_with(rl("PO-3", 10, "3"), |l| l.action = ReceiptAction::Return)])), Rejection::Overflow);
    // Over- and under-delivery tolerances far out of range.
    // 10^14 ordered x 10^15 % = 10^29, above the largest decimal (about 7.9 x 10^28).
    let (huge, pct) = ("100000000000000", "1000000000000000");
    let over = with_line(ol(10, "M-100", huge, "0.01"), |l| l.over_tolerance_pct = Some(dec(pct)));
    let under = with_line(ol(20, "M-100", huge, "0.01"), |l| {
        l.unlimited_over = true;
        l.under_tolerance_pct = Some(dec(pct));
    });
    ok(&mut k, &po("PO-4", nov(1), vec![over, under]));
    assert_eq!(no(&mut k, &gr(nov(2), vec![rl("PO-4", 10, "1")])), Rejection::Overflow);
    assert_eq!(no(&mut k, &gr(nov(2), vec![rl("PO-4", 20, "1")])), Rejection::Overflow);
    // Random block with a percentage far out of range below the threshold.
    let mut c = cfg();
    c.logistics.stochastic = Some(Stochastic { threshold: dec("100000000"), pct: dec("10000000000000000000000000") });
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-5", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-5", 10, "10")]));
    assert_eq!(no(&mut k, &iv(nov(3), vec![il("PO-5", 10, "10", "10000")])), Rejection::Overflow);
}

#[test]
fn issue_124_self_billing_in_the_base_unit() {
    let mut c = cfg();
    c.inventory.self_billing_vendors.insert(s("V-1"));
    let mut k = Kernel::new(c);
    // 50 kg at 40 per kg = 2,000 (base unit piece, 2.5 kg = 1 piece): received 20 pieces.
    ok(&mut k, &po("PO-6", nov(1), vec![with_line(ol(10, "M-500", "50", "40"), |l| l.unit = Some(s("KG")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-6", 10, "50")]));
    let inv = self_billing(&k.config, &k.state, nov(3), None).expect("ers");
    let x = &inv[0].lines[0];
    assert_eq!((x.quantity, x.unit.as_deref(), x.amount), (dec("20"), Some(""), dec("2000")));
    // Posted, it clears GR/IR 2,000 exactly: no variance, no block, 20 pieces invoiced.
    let d = ok(&mut k, &iv_req(inv[0].clone()));
    same(&d, vec![row(L::GrIr, "270200", "2000"), row(L::Vendor, "220900", "-2000")]);
    assert!(blocks(&d).is_empty());
    assert_eq!(line_status(&k, "PO-6/10").invoiced, dec("20"));
    assert!(self_billing(&k.config, &k.state, nov(4), None).expect("ers").is_empty());
}

fn stock3(k: &Kernel, m: &str) -> (rust_decimal::Decimal, rust_decimal::Decimal, rust_decimal::Decimal) {
    let b = k.state.stock_of(m, "P1");
    (b.quantity, b.local, b.group)
}

/// #320 A: a reversed receipt is no FIFO layer. 10 @ 2,000 (20,000 INR / 20,000 / 83 =
/// 240.96 USD) and 10 @ 1,000 (10,000 / 120.48) received, the second reversed: stock 10 /
/// 20,000 / 240.96. The only layer is the first receipt, so FIFO = 20,000 = book value and
/// no allowance is proposed (before the fix: FIFO 10,000 from the reversed receipt and a
/// 10,000 write-down).
#[test]
fn issue_320_fifo_skips_reversed_receipts() {
    let mut k = wd_kernel();
    initial(&mut k, nov(1), "M-100", "10", "20000");
    let second = initial(&mut k, nov(2), "M-100", "10", "10000");
    ok(&mut k, &reverse(nov(3), &second));
    assert_eq!(stock3(&k, "M-100"), (dec("10"), dec("20000"), dec("240.96")));
    assert_eq!(fifo_value(&k.config, &k.state, "M-100", "P1").expect("fifo"), dec("20000"));
    assert!(fifo_proposals(&k.config, &k.state, nov(30), &[(s("M-100"), s("P1"))]).expect("proposals").is_empty());
}

/// #320 B: the invoice price difference belongs to the receipt's layer. Order 10 @ 1,000,
/// receipt 10 (10,000 INR / 120.48 USD), invoice 10 for 12,000 (144.58 USD): all 10 on hand,
/// stock takes the 2,000 (24.10 USD) and is 10 / 12,000 / 144.58. The layer of the receipt
/// carries 10,000 + 2,000 = 12,000, so FIFO = 12,000 = book value and no allowance (before the
/// fix: FIFO 10,000 and a 2,000 write-down).
#[test]
fn issue_320_fifo_layer_takes_invoice_price_difference() {
    let mut k = wd_kernel();
    ok(&mut k, &po("PO-320", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-320", 10, "10")]));
    let inv = ok(&mut k, &iv(nov(3), vec![il("PO-320", 10, "10", "12000")]));
    let st = inv.lines.iter().find(|l| l.role == L::Stock).expect("stock line");
    assert_eq!((st.doc, st.local, st.group), (dec("2000"), dec("2000"), dec("24.10")));
    assert_eq!(stock3(&k, "M-100"), (dec("10"), dec("12000"), dec("144.58")));
    assert_eq!(fifo_value(&k.config, &k.state, "M-100", "P1").expect("fifo"), dec("12000"));
    assert!(fifo_proposals(&k.config, &k.state, nov(30), &[(s("M-100"), s("P1"))]).expect("proposals").is_empty());
}

/// #322: a receipt without a value (count gain) takes the stock's own value in both
/// currencies. 1 Nov: 10 received for 83,000 INR at 83 = 1,000.00 USD. 10 Dec (rate 85): 10
/// more without a value: 83,000 INR and 10/10 x 1,000.00 = 1,000.00 USD (not 83,000 / 85 =
/// 976.47). Stock 20 / 166,000 / 2,000.00; issuing 10 takes 83,000 / 1,000.00 and leaves 10 /
/// 83,000 / 1,000.00: the group price stays 100.00 a unit.
#[test]
fn issue_322_valueless_receipt_takes_the_stock_group_price() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-100", "10", "83000");
    assert_eq!(stock3(&k, "M-100"), (dec("10"), dec("83000"), dec("1000.00")));
    let gain = ok(&mut k, &mv("GR_INITIAL", de(10), "M-100", "10", None));
    assert_eq!(
        rows3(&gain),
        vec![row3(L::Stock, "441400", "83000", "83000", "1000.00"), row3(L::Offsetting, "278010", "-83000", "-83000", "-1000.00")]
    );
    assert_eq!(stock3(&k, "M-100"), (dec("20"), dec("166000"), dec("2000.00")));
    let out = ok(&mut k, &mv("GI_CC", de(10), "M-100", "10", None));
    assert_eq!(
        rows3(&out),
        vec![row3(L::Offsetting, "510900", "83000", "83000", "1000.00"), row3(L::Stock, "441400", "-83000", "-83000", "-1000.00")]
    );
    assert_eq!(stock3(&k, "M-100"), (dec("10"), dec("83000"), dec("1000.00")));
}
