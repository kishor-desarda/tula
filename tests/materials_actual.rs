//! materials: actual costing with the actual-cost ledger (MAT-100, AST-B47), parallel valuation
//! (MAT-099) and company-level valuation (MAT-097). Company: `materials_common` (local INR, group
//! USD; 83 INR per USD until 30 Nov, 84 from 1 Dec, 85 from 10 Dec). November is fiscal 2026
//! period 8, December period 9. Every number is worked out by hand in the comments; postings
//! are compared in document, company and group currency.

mod materials_common;
use ledger_kernel::dims::ledgers::{self, Ledger, Ledgers};
use ledger_kernel::materials_ext::actual::{self, ActualCosting, ActualRun, Category, CycleSettings, Level};
use ledger_kernel::materials_ext::area::CompanyValuation;
use ledger_kernel::materials_ext::parallel::{self, GroupCost, ParallelSettings, TransferPrice, ViewPosting, ViewRun};
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use rust_decimal::Decimal;
use LineRole as L;

fn same3(doc: &Document, exp: Vec<Row3>) {
    let mut a: Vec<Row3> = rows3(doc).into_iter().filter(|r| !(r.3.is_zero() && r.4.is_zero())).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

fn pair(a: &str, b: &str) -> (Decimal, Decimal) {
    (dec(a), dec(b))
}

fn settle(date: Date, level: Level) -> Request {
    Request::Materials(Box::new(MaterialsRequest::Actual(ActualRun { date, level })))
}

fn receipt(date: Date, po: &str, mat: &str, plant: &str, qty: &str, price: &str) -> Request {
    Request::GoodsReceipt(GoodsReceipt {
        date,
        po: s(po),
        material: s(mat),
        plant: s(plant),
        quantity: dec(qty),
        unit_price: dec(price),
        currency: s("INR"),
    })
}

fn issue(date: Date, mat: &str, plant: &str, q: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GI_CC"),
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(q),
        value: None,
        cost_center: Some(s("CC-200")),
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn entry(date: Date, mat: &str, plant: &str, q: &str, value: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(q),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn transfer(date: Date, mat: &str, q: &str) -> Request {
    transfer_from(date, mat, "P1", "P2", q)
}

fn transfer_from(date: Date, mat: &str, from: &str, to: &str, q: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("TR_PLANT"),
        date,
        material: s(mat),
        plant: s(from),
        quantity: dec(q),
        value: None,
        cost_center: None,
        account: None,
        to_plant: Some(s(to)),
        reason: None,
    })
}

fn kernel_ac(f: impl FnOnce(&mut ActualCosting)) -> Kernel {
    let mut c = cfg();
    for (no, name) in [("335700", "Price differences settled by actual costing"), ("511800", "Revaluation of consumption (actual costing)")] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
    }
    let mut ac = ActualCosting { offset_account: s("335700"), consumption_account: s("511800"), ..ActualCosting::default() };
    f(&mut ac);
    c.materials_options.actual_costing = Some(ac);
    Kernel::new(c)
}

/// November for MAT-100: M-400 (standard 10) 100 received at 11.50 on 2 Nov: stock 1,000 (USD
/// 1,000 / 83 = 12.05), price difference 150 (1,150 / 83 = 13.86 - 12.05 = 1.81). 60 issued on
/// 5 Nov at 600 (12.05 x 60 / 100 = 7.23): 40 left at 400 / 4.82. On 10 Nov a debit of 25 to
/// M-400 in plant P2, which holds no stock: all of it price difference (25 / 83 = 0.30).
fn november(k: &mut Kernel) {
    let gr = ok(k, &receipt(nov(2), "PO-AC", "M-400", "P1", "100", "11.50"));
    same3(
        &gr,
        vec![
            row3(L::Stock, "441400", "1000", "1000", "12.05"),
            row3(L::GrIr, "270200", "-1150", "-1150", "-13.86"),
            row3(L::PriceDifference, "333300", "150", "150", "1.81"),
        ],
    );
    ok(k, &issue(nov(5), "M-400", "P1", "60"));
    let mv =
        MaterialValue { date: nov(10), material: s("M-400"), plant: s("P2"), quantity: dec("10"), amount: dec("25"), offset_account: s("600500") };
    ok(k, &Request::MaterialValue(mv));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("40"), dec("400"), dec("4.82")));
}

/// MAT-100 single level, closing stock revalued (the reference default).
///
/// November: differences 150 / 1.81 over 100 (no beginning stock): closing 40 takes 60 (1.81 x
/// 40 / 100 = 0.72), consumption 90 / 1.09; periodic price 11.50. Posted: stock +60 / 0.72,
/// revaluation of consumption 90 / 1.09, offset -150 / -1.81. P2 has no quantity: its 25 /
/// 0.30 is not distributed and carried to December, nothing posted.
///
/// December: 20 issued on 3 Dec at 460 x 20 / 40 = 230 (5.54 x 20 / 40 = 2.77), taking 30
/// above standard along (USD -2.77 x 30 / -230 = 0.36). 50 received on 4 Dec at 10.40: stock 500
/// (500 / 84 = 5.95), price difference 20 (520 / 84 = 6.19 - 5.95 = 0.24). End: 70 at 730 /
/// 8.72; 30 above standard (8.72 x 30 / 730 = 0.36). Differences 30 + 30 + 20 = 80 / 0.96 over
/// 40 + 50 = 90: closing 70 x 80 / 90 = 62.22 (0.96 x 70 / 90 = 0.75), consumption 17.78 / 0.21;
/// periodic price 10 + 80 / 90 = 10.89. Posted: stock 62.22 - 30 = 32.22 / 0.39; consumption
/// 17.78 - 30 = -12.22 / -0.15 (the issue took too much); offset -20 / -0.24.
#[test]
fn materials_100_single_level_settlement_revalues_closing_stock() {
    let mut k = kernel_ac(|_| {});
    november(&mut k);
    // Dated the last day of a period only.
    assert!(matches!(no(&mut k, &settle(nov(29), Level::Single)), Rejection::StockRule { .. }));
    let n = ok(&mut k, &settle(nov(30), Level::Single));
    same3(
        &n,
        vec![
            row3(L::Stock, "441400", "60", "60", "0.72"),
            row3(L::Offsetting, "511800", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
        ],
    );
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("40"), dec("460"), dec("5.54")));
    let p1 = actual::periodic(&k.state, "M-400", "P1", 2026, 8).expect("November P1");
    assert_eq!(p1.periodic_price, dec("11.50"));
    assert_eq!((p1.consumption, p1.closing), (pair("90", "1.09"), pair("60", "0.72")));
    let p2 = actual::periodic(&k.state, "M-400", "P2", 2026, 8).expect("November P2");
    assert_eq!((p2.not_distributed, p2.carried_out), (pair("25", "0.30"), pair("25", "0.30")));
    // Done once.
    assert_eq!(no(&mut k, &settle(nov(30), Level::Single)), Rejection::NothingToChange);
    // The actual-cost ledger of November: receipt, issue, and the settlement's revaluation.
    let led = actual::ledger(&k.config, &k.state, "M-400", "P1", nov(1), nov(30)).expect("ledger");
    assert_eq!(led.len(), 3);
    assert_eq!((led[0].category, led[0].quantity, led[0].standard), (Category::Receipt, dec("100"), dec("1000")));
    assert_eq!((led[0].value, led[0].price_difference), (pair("1000", "12.05"), pair("150", "1.81")));
    assert_eq!(
        (led[1].category, led[1].quantity, led[1].standard, led[1].value),
        (Category::Consumption, dec("-60"), dec("-600"), pair("-600", "-7.23"))
    );
    assert_eq!((led[2].category, led[2].value), (Category::Value, pair("60", "0.72")));

    ok(&mut k, &issue(de(3), "M-400", "P1", "20"));
    ok(&mut k, &receipt(de(4), "PO-AC2", "M-400", "P1", "50", "10.40"));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("70"), dec("730"), dec("8.72")));
    let dz = ok(&mut k, &settle(de(31), Level::Single));
    let exp = vec![
        row3(L::Stock, "441400", "32.22", "32.22", "0.39"),
        row3(L::Offsetting, "511800", "-12.22", "-12.22", "-0.15"),
        row3(L::Offsetting, "335700", "-20", "-20", "-0.24"),
    ];
    same3(&dz, exp.clone());
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("70"), dec("762.22"), dec("9.11")));
    let p1 = actual::periodic(&k.state, "M-400", "P1", 2026, 9).expect("December P1");
    assert_eq!((p1.periodic_price, p1.in_stock, p1.price_differences), (dec("10.89"), pair("60", "0.72"), pair("20", "0.24")));
    let p2 = actual::periodic(&k.state, "M-400", "P2", 2026, 9).expect("December P2");
    assert_eq!((p2.carried_in, p2.carried_out), (pair("25", "0.30"), pair("25", "0.30")));
    // Only the latest settlement is reversed; the period is then settled again the same way.
    assert!(matches!(no(&mut k, &reverse(de(31), &n)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(de(31), &dz));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("70"), dec("730"), dec("8.72")));
    let again = ok(&mut k, &settle(de(31), Level::Single));
    same3(&again, exp);
}

/// MAT-100 with closing stock kept at standard and differences that cannot be distributed
/// posted to consumption; periodic and cumulative views.
///
/// November (as above): closing share 60 / 0.72 carried, not posted to stock; posted
/// consumption 90 / 1.09 and offset -90 / -1.09. P2's 25 / 0.30 goes to consumption: 25 /
/// 0.30 against the offset. December: the 40 left are issued on 3 Dec at 400 / 4.82 (exactly
/// standard). The carried 60 / 0.72 go to consumption: no closing stock left.
/// Cumulative view of the year to December: 100 received, 100 consumed, differences 150 /
/// 1.81, consumption 150 / 1.81, actual price 10 + 150 / 100 = 11.50.
#[test]
fn materials_100_closing_stock_at_standard_and_not_distributed_to_consumption() {
    let mut k = kernel_ac(|a| {
        a.keep_closing_stock_at_standard = true;
        a.not_distributed_to_consumption = true;
    });
    november(&mut k);
    let n = ok(&mut k, &settle(nov(30), Level::Single));
    same3(
        &n,
        vec![
            row3(L::Offsetting, "511800", "90", "90", "1.09"),
            row3(L::Offsetting, "335700", "-90", "-90", "-1.09"),
            row3(L::Offsetting, "511800", "25", "25", "0.30"),
            row3(L::Offsetting, "335700", "-25", "-25", "-0.30"),
        ],
    );
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("40"), dec("400"), dec("4.82")));
    ok(&mut k, &issue(de(3), "M-400", "P1", "40"));
    let d = ok(&mut k, &settle(de(31), Level::Single));
    same3(&d, vec![row3(L::Offsetting, "511800", "60", "60", "0.72"), row3(L::Offsetting, "335700", "-60", "-60", "-0.72")]);
    let c = actual::cumulative(&k.config, &k.state, "M-400", "P1", 2026, 9).expect("view").expect("settled");
    assert_eq!((c.beginning_quantity, c.receipt_quantity, c.consumption_quantity, c.closing_quantity), (dec("0"), dec("100"), dec("100"), dec("0")));
    assert_eq!((c.differences, c.consumption, c.actual_price), (pair("150", "1.81"), pair("150", "1.81"), dec("11.50")));
}

/// MAT-100 / AST-B47 multi-level through a transfer: 100 received in P1 at 11.50 (stock 1,000 /
/// 12.05, difference 150 / 1.81); 50 transferred to P2 on 6 Nov: P1 gives 500 / 6.03, P2's
/// standard 10 takes 500 / 6.02 (500 / 83), a group-currency price difference of 0.01 in P2;
/// 20 issued in P1 (200, 6.02 x 20 / 50 = 2.41) and 30 in P2 (300 / 3.61).
///
/// Single level: P1 spreads 150 / 1.81 over 100: closing 30 takes 45 / 0.54, consumption (70,
/// transfer included) 105 / 1.27. P2's 0.01 goes to consumption (0.01 x 20 / 50 rounds to
/// zero for closing stock). Multi-level: the transfer's share 105 x 50 / 70 = 75 (1.27 x 50 /
/// 70 = 0.91) goes to P2 instead of consumption; P2 spreads 75 / 0.92 over its 50: closing 20
/// takes 30 / 0.37, consumption 45 / 0.55 (0.01 of it posted before); periodic price 11.50 in
/// both plants. The multi-level run after the single-level one posts only the change.
#[test]
fn materials_100_multi_level_rolls_differences_through_a_transfer() {
    let mut k = kernel_ac(|_| {});
    ok(&mut k, &receipt(nov(2), "PO-AC", "M-400", "P1", "100", "11.50"));
    let t = ok(&mut k, &transfer(nov(6), "M-400", "50"));
    same3(
        &t,
        vec![
            row3(L::Stock, "441400", "-500", "-500", "-6.03"),
            row3(L::Stock, "441400", "500", "500", "6.02"),
            row3(L::PriceDifference, "333300", "0", "0", "0.01"),
        ],
    );
    ok(&mut k, &issue(nov(7), "M-400", "P1", "20"));
    ok(&mut k, &issue(nov(8), "M-400", "P2", "30"));
    let single = ok(&mut k, &settle(nov(30), Level::Single));
    same3(
        &single,
        vec![
            row3(L::Stock, "441400", "45", "45", "0.54"),
            row3(L::Offsetting, "511800", "105", "105", "1.27"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
            row3(L::Offsetting, "511800", "0", "0", "0.01"),
            row3(L::Offsetting, "335700", "0", "0", "-0.01"),
        ],
    );
    let multi = ok(&mut k, &settle(nov(30), Level::Multi));
    same3(
        &multi,
        vec![
            row3(L::Offsetting, "511800", "-75", "-75", "-0.91"),
            row3(L::Stock, "441400", "30", "30", "0.37"),
            row3(L::Offsetting, "511800", "45", "45", "0.54"),
        ],
    );
    let p1 = actual::periodic(&k.state, "M-400", "P1", 2026, 8).expect("P1");
    let p2 = actual::periodic(&k.state, "M-400", "P2", 2026, 8).expect("P2");
    assert_eq!((p1.rolled_out, p2.rolled_in), (pair("75", "0.91"), pair("75", "0.91")));
    assert_eq!((p1.periodic_price, p2.periodic_price), (dec("11.50"), dec("11.50")));
    let b = k.state.stock_of("M-400", "P2");
    assert_eq!((b.quantity, b.local, b.group), (dec("20"), dec("230"), dec("2.78")));
    // Nothing more to do multi-level; single-level is refused after multi-level.
    assert_eq!(no(&mut k, &settle(nov(30), Level::Multi)), Rejection::NothingToChange);
    assert!(matches!(no(&mut k, &settle(nov(30), Level::Single)), Rejection::StockRule { .. }));
    ok(&mut k, &reverse(nov(30), &multi));
    ok(&mut k, &reverse(nov(30), &single));
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("30"), dec("300"), dec("3.61")));
}

/// Without the option the settlement is refused (nothing configured, nothing changes).
#[test]
fn materials_100_needs_the_option() {
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-AC", "M-400", "P1", "100", "11.50"));
    assert!(matches!(no(&mut k, &settle(nov(30), Level::Single)), Rejection::HeaderFieldRequired { .. }));
}

// ---------------------------------------------------------------- MAT-097

/// MAT-097: plants P1 and P2 valued together. M-100 (moving price): 10 entered in P1 at 1,000
/// (12.05 USD) and 10 in P2 at 2,000 (24.10): the company holds 20 at 3,000 / 36.15, each
/// plant 10 at 1,500 (P1 18.08 = 36.15 x 10 / 20, P2 the rest 18.07); no account changes (one
/// stock account). An issue of 5 from P1 is valued at the company price 150: 750 / 9.04 (with
/// plant valuation it would be 500). M-400 (standard 10): 10 in P1 at 100 (1.20), 5 in P2 at
/// 50 (0.60); a price change to 12 in P1 sets P2's price too: P1 +20 (1.20 x 120 / 100 = 1.44,
/// +0.24), P2 +10 (0.60 x 60 / 50 = 0.72, +0.12).
#[test]
fn materials_097_company_level_valuation() {
    let mut c = cfg();
    c.materials_options.company_valuation = Some(CompanyValuation { plants: vec![s("P1"), s("P2")] });
    let mut k = Kernel::new(c);
    ok(&mut k, &entry(nov(2), "M-100", "P1", "10", "1000"));
    let e2 = ok(&mut k, &entry(nov(3), "M-100", "P2", "10", "2000"));
    same3(&e2, vec![row3(L::Stock, "441400", "2000", "2000", "24.10"), row3(L::Offsetting, "278010", "-2000", "-2000", "-24.10")]);
    let b1 = k.state.stock_of("M-100", "P1");
    let b2 = k.state.stock_of("M-100", "P2");
    assert_eq!((b1.quantity, b1.local, b1.group), (dec("10"), dec("1500"), dec("18.08")));
    assert_eq!((b2.quantity, b2.local, b2.group), (dec("10"), dec("1500"), dec("18.07")));
    let i = ok(&mut k, &issue(de(2), "M-100", "P1", "5"));
    same3(&i, vec![row3(L::Stock, "441400", "-750", "-750", "-9.04"), row3(L::Offsetting, "510900", "750", "750", "9.04")]);
    let a = ledger_kernel::materials_ext::area::area_stock(&k.config, &k.state, "M-100", "P2");
    assert_eq!((a.quantity, a.local, a.group), (dec("15"), dec("2250"), dec("27.11")));

    ok(&mut k, &entry(nov(2), "M-400", "P1", "10", "100"));
    ok(&mut k, &entry(nov(3), "M-400", "P2", "5", "50"));
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: de(4), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    same3(
        &pc,
        vec![
            row3(L::Stock, "441400", "20", "20", "0.24"),
            row3(L::Revaluation, "336300", "-20", "-20", "-0.24"),
            row3(L::Stock, "441400", "10", "10", "0.12"),
            row3(L::Revaluation, "336300", "-10", "-10", "-0.12"),
        ],
    );
    assert_eq!(k.state.prices.get(&(s("M-400"), s("P2"))).copied(), Some(dec("12")));
    let b2 = k.state.stock_of("M-400", "P2");
    assert_eq!((b2.quantity, b2.local, b2.group), (dec("5"), dec("60"), dec("0.72")));
}

/// Plant-level valuation stays the default: the same issue is valued at P1's own price.
#[test]
fn materials_097_plant_level_stays_the_default() {
    let mut k = kernel();
    ok(&mut k, &entry(nov(2), "M-100", "P1", "10", "1000"));
    ok(&mut k, &entry(nov(3), "M-100", "P2", "10", "2000"));
    let i = ok(&mut k, &issue(de(2), "M-100", "P1", "5"));
    same3(&i, vec![row3(L::Stock, "441400", "-500", "-500", "-6.03"), row3(L::Offsetting, "510900", "500", "500", "6.03")]);
}

// ---------------------------------------------------------------- MAT-099

/// MAT-099: vendor V-1 is an affiliated company whose cost of M-100 is 80 a unit; P1 and P2
/// belong to profit centres PC-1 and PC-2, which trade M-100 at 110.
///
/// Order of 10 at 100 received on 2 Nov: legal 1,000 / 12.05 (the ledger as before); group
/// view 800 (12.05 x 800 / 1,000 = 9.64); profit-centre view as legal. 4 transferred to P2
/// on 3 Nov: legal 400 / 4.82 (12.05 x 4 / 10); group view 320 / 3.86 (9.64 x 4 / 10 = 3.856);
/// profit-centre view: P1 gives 400 / 4.82, P2 receives 440 (4.82 x 440 / 400 = 5.30). 2
/// issued from P2 on 4 Nov: legal 200 / 2.41, group 160 / 1.93, profit centre 220 / 2.65.
#[test]
fn materials_099_parallel_valuation() {
    let mut c = cfg();
    c.materials_options.parallel_valuation = Some(ParallelSettings {
        group_costs: vec![GroupCost { vendor: s("V-1"), material: s("M-100"), unit_cost: dec("80"), from: nov(1) }],
        transfer_prices: vec![TransferPrice { material: s("M-100"), unit_price: dec("110"), from: nov(1) }],
        posting: None,
    });
    c.dims.material_profit_centers.insert(s("M-100/P1"), s("PC-1"));
    c.dims.material_profit_centers.insert(s("M-100/P2"), s("PC-2"));
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-1", nov(1), vec![ol(1, "M-100", "10", "100")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-1", 1, "10")]));
    same3(&g, vec![row3(L::Stock, "441400", "1000", "1000", "12.05"), row3(L::GrIr, "270200", "-1000", "-1000", "-12.05")]);
    let v = parallel::views(&k.state, "M-100", "P1");
    assert_eq!((v.quantity, v.legal, v.group, v.profit_center), (dec("10"), pair("1000", "12.05"), pair("800", "9.64"), pair("1000", "12.05")));
    ok(&mut k, &transfer(nov(3), "M-100", "4"));
    let v1 = parallel::views(&k.state, "M-100", "P1");
    assert_eq!((v1.quantity, v1.legal, v1.group, v1.profit_center), (dec("6"), pair("600", "7.23"), pair("480", "5.78"), pair("600", "7.23")));
    let v2 = parallel::views(&k.state, "M-100", "P2");
    assert_eq!((v2.quantity, v2.legal, v2.group, v2.profit_center), (dec("4"), pair("400", "4.82"), pair("320", "3.86"), pair("440", "5.30")));
    let i = ok(&mut k, &issue(nov(4), "M-100", "P2", "2"));
    same3(&i, vec![row3(L::Stock, "441400", "-200", "-200", "-2.41"), row3(L::Offsetting, "510900", "200", "200", "2.41")]);
    let pv = i.materials.as_deref().map(|m| m.parallel.clone()).unwrap_or_default();
    assert_eq!(pv.len(), 1);
    assert_eq!((pv[0].legal, pv[0].group, pv[0].profit_center), (pair("-200", "-2.41"), pair("-160", "-1.93"), pair("-220", "-2.65")));
    // A reversal brings every view back.
    ok(&mut k, &reverse(nov(5), &i));
    let v2 = parallel::views(&k.state, "M-100", "P2");
    assert_eq!((v2.quantity, v2.legal, v2.group, v2.profit_center), (dec("4"), pair("400", "4.82"), pair("320", "3.86"), pair("440", "5.30")));
}

// ---------------------------------------------------------------- MAT-100 cycles

/// A two-plant transfer cycle in November: M-400 (standard 10) 100 received in P1 at 11.50
/// (1,000 / 12.05 USD, price difference 150 / 1.81); 50 to P2 on 6 Nov (P1 gives 500 / 6.03,
/// P2 takes 500 / 6.02 = 500 / 83, price difference 0 / 0.01 in P2); 10 back to P1 on 7 Nov
/// (P2 gives 100 / 1.20 = 6.02 x 100 / 500, P1 takes 100 / 1.20 = 100 / 83); 20 issued in P1
/// (200 / 2.41 = 7.22 x 200 / 600) and 30 in P2 (300 / 3.62 = 4.82 x 300 / 400). End: P1 40 at
/// 400 / 4.81, P2 10 at 100 / 1.20; P1 received 110 and gave 70 (50 to P2), P2 received 50
/// and gave 40 (10 to P1).
fn cycle(k: &mut Kernel) {
    ok(k, &receipt(nov(2), "PO-AC", "M-400", "P1", "100", "11.50"));
    ok(k, &transfer(nov(6), "M-400", "50"));
    let back = ok(k, &transfer_from(nov(7), "M-400", "P2", "P1", "10"));
    same3(&back, vec![row3(L::Stock, "441400", "-100", "-100", "-1.20"), row3(L::Stock, "441400", "100", "100", "1.20")]);
    ok(k, &issue(nov(8), "M-400", "P1", "20"));
    ok(k, &issue(nov(9), "M-400", "P2", "30"));
    let b1 = k.state.stock_of("M-400", "P1");
    let b2 = k.state.stock_of("M-400", "P2");
    assert_eq!(
        (b1.quantity, b1.local, b1.group, b2.quantity, b2.local, b2.group),
        (dec("40"), dec("400"), dec("4.81"), dec("10"), dec("100"), dec("1.20"))
    );
}

/// MAT-100 multi-level with a cycle P1 -> P2 -> P1, solved by iteration (reference default).
///
/// P1 spreads 150 + x over 110 and passes 50 / 110 of it to P2; P2 spreads y over 50 and
/// passes 10 / 50 back. Fixed point: y = (150 + x) x 50 / 110, x = y / 5, so x = 15, y = 75:
/// everything at 11.50. Group: P1 1.81 + 0.19 = 2.00 (closing 2.00 x 40 / 110 = 0.73,
/// consumption 1.27, to P2 1.27 x 50 / 70 = 0.91); P2 0.01 + 0.91 = 0.92 (closing 0.92 x 10 /
/// 50 = 0.18, consumption 0.74, back 0.74 x 10 / 40 = 0.19). The passes reach it on the 10th
/// (68.18, 13.64, 74.38, 14.88, 74.94, 14.99, 74.99, 15.00, 75.00, unchanged).
/// Posted: P1 stock 165 x 40 / 110 = 60 / 0.73, consumption (20 of 70) 105 x 20 / 70 = 30 /
/// 0.36, offset -150 / -1.81; P2 stock 75 x 10 / 50 = 15 / 0.18, consumption (30 of 40) 60 x
/// 30 / 40 = 45 / 0.55, offset 0 / -0.01. Periodic price 11.50 in both plants.
///
/// With at most 2 passes: pass 1 gives P2 68.18 / 0.82 (P1's 95.45 / 1.15 x 50 / 70), P2 gives
/// back nothing (0.01 x 10 / 40 rounds to 0); pass 2 gives P1 54.54 x 10 / 40 = 13.64 / 0.17
/// (0.66 x 10 / 40 = 0.165), which P1 has not used: not distributed, carried (offset -150 +
/// 13.64 = -136.36 / -1.64). P1 stock 150 x 40 / 110 = 54.55 / 0.66, consumption 95.45 -
/// 68.18 = 27.27 / 0.33; P2 stock 68.18 x 10 / 50 = 13.64 / 0.17, consumption 54.54 - 13.64 =
/// 40.90 / 0.49. With `refuse_cycles` the run is refused.
#[test]
fn materials_100_multi_level_two_plant_transfer_cycle_by_iteration() {
    let mut k = kernel_ac(|_| {});
    cycle(&mut k);
    let m = ok(&mut k, &settle(nov(30), Level::Multi));
    same3(
        &m,
        vec![
            row3(L::Stock, "441400", "60", "60", "0.73"),
            row3(L::Offsetting, "511800", "30", "30", "0.36"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.81"),
            row3(L::Stock, "441400", "15", "15", "0.18"),
            row3(L::Offsetting, "511800", "45", "45", "0.55"),
            row3(L::Offsetting, "335700", "0", "0", "-0.01"),
        ],
    );
    let rec = m.materials.as_deref().and_then(|x| x.actual.clone()).expect("record");
    assert_eq!(rec.iterations, 10);
    let p1 = actual::periodic(&k.state, "M-400", "P1", 2026, 8).expect("P1");
    let p2 = actual::periodic(&k.state, "M-400", "P2", 2026, 8).expect("P2");
    assert_eq!(
        (p1.rolled_in, p1.rolled_out, p2.rolled_in, p2.rolled_out),
        (pair("15", "0.19"), pair("75", "0.91"), pair("75", "0.91"), pair("15", "0.19"))
    );
    assert_eq!((p1.periodic_price, p2.periodic_price, p1.not_distributed), (dec("11.50"), dec("11.50"), pair("0", "0")));

    let mut k = kernel_ac(|a| a.cycles = Some(CycleSettings { threshold: None, max_iterations: Some(2) }));
    cycle(&mut k);
    let m = ok(&mut k, &settle(nov(30), Level::Multi));
    same3(
        &m,
        vec![
            row3(L::Stock, "441400", "54.55", "54.55", "0.66"),
            row3(L::Offsetting, "511800", "27.27", "27.27", "0.33"),
            row3(L::Offsetting, "335700", "-136.36", "-136.36", "-1.64"),
            row3(L::Stock, "441400", "13.64", "13.64", "0.17"),
            row3(L::Offsetting, "511800", "40.90", "40.90", "0.49"),
            row3(L::Offsetting, "335700", "0", "0", "-0.01"),
        ],
    );
    let p1 = actual::periodic(&k.state, "M-400", "P1", 2026, 8).expect("P1");
    assert_eq!((p1.not_distributed, p1.carried_out), (pair("13.64", "0.17"), pair("13.64", "0.17")));

    let mut k = kernel_ac(|a| a.refuse_cycles = true);
    cycle(&mut k);
    assert!(matches!(no(&mut k, &settle(nov(30), Level::Multi)), Rejection::StockRule { .. }));
}

// ---------------------------------------------------------------- MAT-100 with MAT-097

/// MAT-100 with company-level valuation: P1 and P2 are one depreciation book, settled as one
/// record (`*`). M-400 (standard 10): 100 received in P1 at 11.50 (1,000 / 12.05, difference
/// 150 / 1.81), 50 moved to P2 (inside the area: no movement; the group-currency difference
/// of the move, -0.01 in stock and +0.01 price difference, nets to nothing), 20 issued in P1
/// (200 / 2.41 = 6.02 x 20 / 50) and 30 in P2 (300 / 3.61 = 6.02 x 30 / 50). The area spreads
/// 150 / 1.82 over its 100 received: closing 50 takes 75 / 0.91, consumption 75 / 0.91;
/// periodic price 11.50. The closing share goes to the plants by closing quantity: P1 30 of
/// 50 = 45 / 0.55 (0.91 x 30 / 50 = 0.546), P2 the rest 30 / 0.36.
#[test]
fn materials_100_actual_costing_with_company_level_valuation() {
    let mut k = kernel_ac(|_| {});
    k.config.materials_options.company_valuation = Some(CompanyValuation { plants: vec![s("P1"), s("P2")] });
    ok(&mut k, &receipt(nov(2), "PO-AC", "M-400", "P1", "100", "11.50"));
    ok(&mut k, &transfer(nov(6), "M-400", "50"));
    ok(&mut k, &issue(nov(7), "M-400", "P1", "20"));
    ok(&mut k, &issue(nov(8), "M-400", "P2", "30"));
    let n = ok(&mut k, &settle(nov(30), Level::Single));
    same3(
        &n,
        vec![
            row3(L::Stock, "441400", "45", "45", "0.55"),
            row3(L::Stock, "441400", "30", "30", "0.36"),
            row3(L::Offsetting, "511800", "75", "75", "0.91"),
            row3(L::Offsetting, "335700", "-150", "-150", "-1.82"),
        ],
    );
    let a = actual::periodic(&k.state, "M-400", "*", 2026, 8).expect("area record");
    assert_eq!((a.receipt_quantity, a.consumption_quantity, a.closing_quantity, a.periodic_price), (dec("100"), dec("50"), dec("50"), dec("11.50")));
    let b1 = k.state.stock_of("M-400", "P1");
    let b2 = k.state.stock_of("M-400", "P2");
    assert_eq!(
        (b1.quantity, b1.local, b1.group, b2.quantity, b2.local, b2.group),
        (dec("30"), dec("345"), dec("4.16"), dec("20"), dec("230"), dec("2.77"))
    );
}

// ---------------------------------------------------------------- MAT-099 posted

/// MAT-099, views posted to a group-valuation ledger and read by the consolidation. As in
/// `mm_099_parallel_valuation` (V-1 = company GP01 of the group, group cost 80 for M-100; P1
/// in PC-1, P2 in PC-2, transfer price 110): received 10 at 100 (legal 1,000 / 12.05, group
/// 800 / 9.64: 200 / 2.41 of GP01's profit), 4 to P2 (legal 400 / 4.82, group 320 / 3.86, so
/// 80 / 0.96 of the profit moves with them; profit-centre view 440 / 5.30), 2 issued from P2
/// (legal 200 / 2.41, group 160 / 1.93: 40 / 0.48 of profit leaves; profit centre 220 /
/// 2.65). Left: P1 6 with 120 / 1.45 profit, P2 2 with 40 / 0.48; P2's profit-centre view
/// is 20 / 0.24 above legal (220 - 200, 2.65 - 2.41).
///
/// Run of 30 Nov (ledger set GVG: the extension ledger GV only): group stock adjustment
/// 309100 Cr 120 / 1.45 (P1) and Cr 40 / 0.48 (P2) against the elimination 880500, trading
/// partner GP01; profit-centre adjustment 309200 Dr 20 / 0.24 against 880600 (PC-2). Nothing in
/// the main ledger. 3 more issued from P1 on 1 Dec (legal 300 / 3.62 = 7.23 x 3 / 6, group
/// 240 / 2.89 = 5.78 x 3 / 6: 60 / 0.73 of profit leaves); the run of 31 Dec
/// posts only that: 309100 Dr 60 / 0.73 for P1. The consolidation's unrealised profit of GP01
/// in this company's stock is the credit balance of 309100 with partner GP01: 160 at 30 Nov,
/// 100 at 31 Dec = the group-view profit still in stock (P1 3 x 20 + P2 2 x 20).
#[test]
fn materials_099_views_posted_to_a_ledger_reconcile_with_the_consolidation() {
    let mut c = cfg();
    for (no, name, pl) in [
        ("309100", "Stock adjustment, group valuation", false),
        ("309200", "Stock adjustment, profit-centre valuation", false),
        ("880500", "Inter-company profit in inventory eliminated", true),
        ("880600", "Internal profit in inventory eliminated", true),
    ] {
        let mut a = Account::new(name, AccountKind::Gl, true);
        if pl {
            a.pl_type = Some(s("X"));
        }
        c.accounts.insert(s(no), a);
    }
    c.materials_options.parallel_valuation = Some(ParallelSettings {
        group_costs: vec![GroupCost { vendor: s("V-1"), material: s("M-100"), unit_cost: dec("80"), from: nov(1) }],
        transfer_prices: vec![TransferPrice { material: s("M-100"), unit_price: dec("110"), from: nov(1) }],
        posting: Some(ViewPosting {
            ledger_group: Some(s("GVG")),
            group_stock_account: s("309100"),
            group_offset_account: s("880500"),
            profit_center_stock_account: Some(s("309200")),
            profit_center_offset_account: Some(s("880600")),
        }),
    });
    c.gl.trading_partners.insert(s("V-1"), s("GP01"));
    c.dims.material_profit_centers.insert(s("M-100/P1"), s("PC-1"));
    c.dims.material_profit_centers.insert(s("M-100/P2"), s("PC-2"));
    c.dims.ledgers = Some(Ledgers {
        leading: s("0L"),
        ledgers: [(s("GV"), Ledger { text: s("Group valuation"), extension_of: Some(s("0L")), ..Default::default() })].into_iter().collect(),
        groups: [(s("GVG"), vec![s("GV")])].into_iter().collect(),
    });
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-1", nov(1), vec![ol(1, "M-100", "10", "100")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-1", 1, "10")]));
    ok(&mut k, &transfer(nov(3), "M-100", "4"));
    ok(&mut k, &issue(nov(4), "M-100", "P2", "2"));
    let diffs = parallel::group_differences(&k.config, &k.state, nov(30)).expect("differences");
    let gp = |m: &str, p: &str| diffs.get(&(s(m), s(p))).and_then(|x| x.get(&Some(s("GP01")))).copied();
    assert_eq!((gp("M-100", "P1"), gp("M-100", "P2")), (Some(pair("120", "1.45")), Some(pair("40", "0.48"))));
    let run = |date: Date| Request::Materials(Box::new(MaterialsRequest::Views(ViewRun { date })));
    let v = ok(&mut k, &run(nov(30)));
    same3(
        &v,
        vec![
            row3(L::Entered, "309100", "-120", "-120", "-1.45"),
            row3(L::Entered, "880500", "120", "120", "1.45"),
            row3(L::Entered, "309100", "-40", "-40", "-0.48"),
            row3(L::Entered, "880500", "40", "40", "0.48"),
            row3(L::Entered, "309200", "20", "20", "0.24"),
            row3(L::Entered, "880600", "-20", "-20", "-0.24"),
        ],
    );
    assert!(v.lines.iter().filter(|l| l.account == "309100" || l.account == "880500").all(|l| l.trading_partner.as_deref() == Some("GP01")));
    assert!(v.lines.iter().filter(|l| l.account == "309200").all(|l| l.profit_center.as_deref() == Some("PC-2")));
    assert_eq!(k.state.balance("309100").local, Decimal::ZERO);
    assert_eq!(ledgers::balance(&k.config, &k.state, "GV", "309100").local, dec("-160"));
    assert_eq!(no(&mut k, &run(nov(30))), Rejection::NothingToChange);
    ok(&mut k, &issue(de(1), "M-100", "P1", "3"));
    let v2 = ok(&mut k, &run(de(31)));
    same3(&v2, vec![row3(L::Entered, "309100", "60", "60", "0.73"), row3(L::Entered, "880500", "-60", "-60", "-0.73")]);
    let src = ledger_kernel::consol::measured::ViewSource { ledger: Some("GV"), account: "309100" };
    let at =
        |key: Date| ledger_kernel::consol::measured::inventory_profit("GP01", "GS02", &k, src, Date::new(2026, 4, 1), key, "INR").expect("profit");
    assert_eq!((at(nov(30)).closing, at(de(31)).closing, at(de(31)).opening), (dec("160"), dec("100"), Decimal::ZERO));
    assert_eq!(at(de(31)).margin, ledger_kernel::consol::Margin::OnPrice(dec("100")));
}
