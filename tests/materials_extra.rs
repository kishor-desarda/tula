//! materials: valuation in the previous material period (MAT-083, MAT-106), LIFO layers and the
//! LIFO reserve (MAT-094), reversal of order invoices by today's coverage (MAT-137), multiple and
//! unknown account assignment of order lines (MAT-158, MAT-159). Company: `materials_common` (local
//! INR, group USD; 83 INR per USD until 30 Nov, 84 from 1 Dec, 85 from 10 Dec). Every number is
//! worked out by hand in the comments; postings are compared in document, company and group
//! currency.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_ext::assign::{Distribution, LineAssignment, PartialInvoice, Target};
use ledger_kernel::materials_ext::lifo::{LifoPool, LifoRun, LifoSettings};
use ledger_kernel::materials_ext::prevper::CarryForward;
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::po_invoice::{InvoiceKind, OrderInvoice};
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

fn mat(r: MaterialsRequest) -> Request {
    Request::Materials(Box::new(r))
}

fn issue(date: Date, m: &str, qty: &str) -> Request {
    sm_with("GI_CC", date, m, qty, |x| x.cost_center = Some(s("CC-100")))
}

/// December (2026 period 9) is the current material period, November the previous one, with
/// back-posting allowed and previous-period valuation on (the default).
fn kernel_planning() -> Kernel {
    let mut c = cfg();
    c.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 9, back_posting: true, back_posting_off_after_change: false });
    Kernel::new(c)
}

// ---------------------------------------------------------------- MAT-106

/// MAT-106: M-400 (standard price 10): 166 on hand from 1 Nov (1,660 INR, 20.00 USD). On 2 Dec
/// the price becomes 12: stock +332 / +4.00 (24.00 USD in all). An issue of 83 back-posted on
/// 20 Nov leaves stock at today's price (83 x 12 = 996, 12.00 USD) but is valued at November's
/// price 10 (830, 10.00 USD); the difference 166 / 2.00 goes to revaluation in the same
/// document. A price change dated in November is then refused: December has its own.
#[test]
fn materials_106_back_posting_valued_at_the_previous_period_price() {
    let mut k = kernel_planning();
    initial(&mut k, nov(1), "M-400", "166", "1660");
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: de(2), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    same3(&pc, vec![row3(L::Stock, "441400", "332", "332", "4"), row3(L::Revaluation, "336300", "-332", "-332", "-4")]);
    let i = ok(&mut k, &issue(nov(20), "M-400", "83"));
    same3(
        &i,
        vec![
            row3(L::Stock, "441400", "-996", "-996", "-12"),
            row3(L::Offsetting, "510900", "830", "830", "10"),
            row3(L::Revaluation, "336000", "166", "166", "2"),
        ],
    );
    let b = k.state.stock_of("M-400", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("83"), dec("996"), dec("12")));
    let e = no(&mut k, &Request::PriceChange(PriceChange { date: nov(28), material: s("M-400"), plant: s("P1"), price: dec("11") }));
    assert!(matches!(e, Rejection::StockRule { .. }), "{e:?}");
    // With the option switched off (the previous behaviour) the back-posting is valued at
    // today's price: 83 x 12 = 996.
    let mut k = kernel_planning();
    k.config.materials_options.previous_period_valuation = Some(false);
    initial(&mut k, nov(1), "M-400", "166", "1660");
    ok(&mut k, &Request::PriceChange(PriceChange { date: de(2), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    let i = ok(&mut k, &issue(nov(20), "M-400", "83"));
    same3(&i, vec![row3(L::Stock, "441400", "-996", "-996", "-12"), row3(L::Offsetting, "510900", "996", "996", "12")]);
}

// ---------------------------------------------------------------- MAT-083

/// MAT-083: M-100 (moving price): 100 received on 1 Nov for 8,300 (100.00 USD); 50 issued on 3
/// Dec (4,150, 50.00 USD). On 5 Dec a price change to 90 dated 25 Nov: November's closing stock
/// of 100 is revalued to 9,000 (+700; 100.00 x 9,000 / 8,300 = 108.43 USD, +8.43) in November.
/// The carry-forward then brings December's 50 to 4,500: 4,850 - 4,500 = -350; group 58.43 x
/// 4,500 / 4,850 = 54.21, -4.22.
#[test]
fn materials_083_previous_period_price_change_and_carry_forward() {
    let mut k = kernel_planning();
    initial(&mut k, nov(1), "M-100", "100", "8300");
    ok(&mut k, &issue(de(3), "M-100", "50"));
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: nov(25), material: s("M-100"), plant: s("P1"), price: dec("90") }));
    same3(&pc, vec![row3(L::Stock, "441400", "700", "700", "8.43"), row3(L::Revaluation, "336300", "-700", "-700", "-8.43")]);
    assert!(pc.materials.as_deref().and_then(|m| m.carry_forward.as_ref()).is_some());
    let cf = CarryForward { date: de(5), material: s("M-100"), plant: s("P1") };
    // The carry-forward is dated in the current period.
    let e = no(&mut k, &mat(MaterialsRequest::CarryForward(CarryForward { date: nov(30), ..cf.clone() })));
    assert!(matches!(e, Rejection::StockRule { .. }), "{e:?}");
    let c = ok(&mut k, &mat(MaterialsRequest::CarryForward(cf.clone())));
    same3(&c, vec![row3(L::Stock, "441400", "-350", "-350", "-4.22"), row3(L::Revaluation, "336000", "350", "350", "4.22")]);
    assert_eq!(c.materials.as_deref().and_then(|m| m.carried.clone()), Some(pc.number.clone()));
    let b = k.state.stock_of("M-100", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("50"), dec("4500"), dec("54.21")));
    let nov_end = ledger_kernel::materials::stock_as_of(&k.state, nov(30));
    let n = nov_end.get(&(s("M-100"), s("P1"))).cloned().unwrap_or_default();
    assert_eq!((n.quantity, n.local, n.group), (dec("100"), dec("9000"), dec("108.43")));
    // Done once. The carry-forward can be reversed (back to 4,850 / 58.43); the price change
    // itself is not reversed, before or after it (#326): a new price change corrects a price.
    assert_eq!(no(&mut k, &mat(MaterialsRequest::CarryForward(cf))), Rejection::NothingToChange);
    assert!(matches!(no(&mut k, &reverse(de(6), &pc)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(de(6), &c));
    let b = k.state.stock_of("M-100", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("50"), dec("4850"), dec("58.43")));
    let refused = Rejection::ReversalBlocked { document: pc.number.clone(), reason: "a price change is not reversed; post a new price change" };
    assert_eq!(no(&mut k, &reverse(de(6), &pc)), refused);
}

/// A price change dated in the previous period may not leave today's stock invalid between
/// its two documents. M-100 (moving price): 100 received on 1 Nov for 8,300; 90 issued on 3 Dec
/// (7,470), leaving 10 worth 830. A change to 10 dated 25 Nov would revalue November's 100 to
/// 1,000 (-7,300) and leave today's 10 worth 830 - 7,300 = -6,470 until the carry-forward:
/// refused, nothing changes. The same change in the current period values the 10 at 100.
#[test]
fn materials_083_previous_period_change_refused_when_today_would_go_negative() {
    let mut k = kernel_planning();
    initial(&mut k, nov(1), "M-100", "100", "8300");
    ok(&mut k, &issue(de(3), "M-100", "90"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("830")));
    let back = Request::PriceChange(PriceChange { date: nov(25), material: s("M-100"), plant: s("P1"), price: dec("10") });
    let e = no(&mut k, &back);
    assert!(matches!(&e, Rejection::StockRule { reason, .. } if reason.contains("current period")), "{e:?}");
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("830")));
    ok(&mut k, &Request::PriceChange(PriceChange { date: de(5), material: s("M-100"), plant: s("P1"), price: dec("10") }));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("100")));
}

/// The carry-forward of a standard price is part of the price change and is not reversed: it
/// would put today's stock back at the old value while the new standard price stands. M-400
/// (standard 10): 100 from 1 Nov (1,000); 50 issued on 3 Dec (500 left). A change to 12 dated
/// 25 Nov revalues November's 100 (+200, today 700); the carry-forward brings today's 50 to
/// 600 (-100). Its reversal is refused and the stock stays at 50 x 12 = 600.
#[test]
fn materials_083_standard_price_carry_forward_is_not_reversed() {
    let mut k = kernel_planning();
    initial(&mut k, nov(1), "M-400", "100", "1000");
    ok(&mut k, &issue(de(3), "M-400", "50"));
    ok(&mut k, &Request::PriceChange(PriceChange { date: nov(25), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("50"), dec("700")));
    let c = ok(&mut k, &mat(MaterialsRequest::CarryForward(CarryForward { date: de(5), material: s("M-400"), plant: s("P1") })));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("50"), dec("600")));
    let refused = Rejection::ReversalBlocked {
        document: c.number.clone(),
        reason: "a standard price's carry-forward is not reversed; post a new price change",
    };
    assert_eq!(no(&mut k, &reverse(de(6), &c)), refused);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("50"), dec("600")));
}

/// Negative stock of a standard-price material keeps its value at quantity x standard price
/// through an invoice and a credit memo: their differences go to price differences, never to
/// stock. M-400 (standard 10) at P2, where negative stock is allowed: 10 received on 2 Nov
/// (100), 15 issued on 3 Nov (-5 left, -50). The invoice of the 10 at 130 (+10 over the order)
/// and a credit memo of 2 for 20 (-4 against their 24) both go to price differences: the stock
/// stays at -5 / -50.
#[test]
fn negative_standard_price_stock_keeps_its_value_through_invoices() {
    let mut c = cfg();
    c.inventory.negative_stock.push(ledger_kernel::inventory_state::NegativeStock { plant: s("P2"), material: None });
    let mut k = Kernel::new(c);
    ok(&mut k, &po("PO-N", nov(1), vec![with_line(ol(10, "M-400", "10", "12"), |l| l.plant = s("P2"))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-N", 10, "10")]));
    assert_eq!(stock(&k, "M-400", "P2"), (dec("10"), dec("100")));
    ok(
        &mut k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GI_CC"),
            date: nov(3),
            material: s("M-400"),
            plant: s("P2"),
            quantity: dec("15"),
            value: None,
            cost_center: Some(s("CC-100")),
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    assert_eq!(stock(&k, "M-400", "P2"), (dec("-5"), dec("-50")));
    ok(&mut k, &iv(nov(4), vec![il("PO-N", 10, "10", "130")]));
    assert_eq!(stock(&k, "M-400", "P2"), (dec("-5"), dec("-50")));
    ok(&mut k, &iv_with(nov(5), vec![il("PO-N", 10, "2", "20")], |i| i.kind = InvoiceKind::CreditMemo));
    assert_eq!(stock(&k, "M-400", "P2"), (dec("-5"), dec("-50")));
}

// ---------------------------------------------------------------- MAT-094

fn kernel_lifo() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("445600"), Account::new("LIFO reserve", AccountKind::Gl, false));
    let mut x = Account::new("LIFO reserve change", AccountKind::Gl, false);
    x.pl_type = Some(s("X"));
    c.accounts.insert(s("519000"), x);
    let pool = LifoPool { materials: vec![s("M-200")], plants: vec![], start: Date::new(2026, 10, 31) };
    c.materials_options.lifo = Some(LifoSettings {
        pools: [(s("BRG"), pool)].into_iter().collect(),
        reserve_account: s("445600"),
        expense_account: s("519000"),
        per_period: true,
    });
    Kernel::new(c)
}

fn lifo(date: Date) -> Request {
    mat(MaterialsRequest::Lifo(LifoRun { date, pool: s("BRG") }))
}

/// MAT-094: pool BRG of M-200 from 31 Oct, a layer per period. Base layer: 100 at 8,300 (100.00
/// USD). November: 50 received for 4,980 (60.00 USD), 30 issued at the moving price 88.5333
/// (2,656, 32.00 USD): +20 is a new layer at the month's receipt price, 1,992 / 24.00 USD. LIFO
/// value 10,292 / 124.00 against the book value 10,624 / 128.00: reserve 332 / 4.00.
/// December: 40 issued (3,541.33, 42.67 USD): the layer of 20 and 20 of the base go (1,660 /
/// 20.00); LIFO 6,640 / 80.00, book 7,082.67 / 85.33, reserve needed 442.67 / 5.33, so 110.67 /
/// 1.33 more.
#[test]
fn materials_094_lifo_layers_and_reserve() {
    let mut k = kernel_lifo();
    initial(&mut k, Date::new(2026, 10, 15), "M-200", "100", "8300");
    initial(&mut k, nov(5), "M-200", "50", "4980");
    ok(&mut k, &issue(nov(20), "M-200", "30"));
    let e = no(&mut k, &lifo(nov(25)));
    assert!(matches!(e, Rejection::StockRule { .. }), "{e:?}");
    let n = ok(&mut k, &lifo(nov(30)));
    same3(&n, vec![row3(L::Offsetting, "519000", "332", "332", "4"), row3(L::WriteDownAllowance, "445600", "-332", "-332", "-4")]);
    let rec = n.materials.as_deref().and_then(|m| m.lifo.clone()).expect("LIFO record");
    let layers: Vec<_> = rec.layers.iter().map(|l| (l.period_end, l.quantity, l.local, l.group)).collect();
    assert_eq!(layers, vec![(Date::new(2026, 10, 31), dec("100"), dec("8300"), dec("100")), (nov(30), dec("20"), dec("1992"), dec("24"))]);
    assert_eq!((rec.book, rec.lifo), ((dec("10624"), dec("128")), (dec("10292"), dec("124"))));
    assert_eq!(no(&mut k, &lifo(nov(30))), Rejection::NothingToChange);
    ok(&mut k, &issue(de(10), "M-200", "40"));
    let d = ok(&mut k, &lifo(de(31)));
    same3(&d, vec![row3(L::Offsetting, "519000", "110.67", "110.67", "1.33"), row3(L::WriteDownAllowance, "445600", "-110.67", "-110.67", "-1.33")]);
    let rec = d.materials.as_deref().and_then(|m| m.lifo.clone()).expect("LIFO record");
    assert_eq!(rec.layers.iter().map(|l| (l.quantity, l.local, l.group)).collect::<Vec<_>>(), vec![(dec("80"), dec("6640"), dec("80"))]);
    assert_eq!(bal(&k, "445600"), dec("-442.67"));
    assert!(ledger_kernel::materials_ext::lifo::run_requests(&k.config, &k.state, de(31)).is_empty());
    // The stock itself keeps its moving price.
    assert_eq!(stock(&k, "M-200", "P1"), (dec("80"), dec("7082.67")));
}

// ---------------------------------------------------------------- MAT-137

fn by_acc(doc: &Document) -> Vec<(String, Decimal, Decimal)> {
    let mut m: std::collections::BTreeMap<String, (Decimal, Decimal)> = Default::default();
    for l in &doc.lines {
        let e = m.entry(l.account.clone()).or_default();
        e.0 += l.local;
        e.1 += l.group;
    }
    m.into_iter().map(|(a, (l, g))| (a, l, g)).collect()
}

fn acc3(a: &str, l: &str, g: &str) -> (String, Decimal, Decimal) {
    (s(a), dec(l), dec(g))
}

/// MAT-137: order of 10 M-100 at 830 and 10 M-200 at 166, received (8,300 + 1,660 = 9,960, 120.00
/// USD) and invoiced at 9,130 and 1,826 (both +10 %, all to stock: +830 / 10.00 and +166 /
/// 2.00). Half of each is issued; a subsequent debit of 332 on M-200 goes half to stock. The
/// subsequent debit is reversed (its stock share is still covered), then the invoice: each
/// line's difference is split again by today's stock, 5 of 10: stock -415 and -83 (-5.00,
/// -1.00 USD), price differences the rest, instead of taking 830 and 166 out of the 5 left.
#[test]
fn materials_137_order_invoice_with_two_lines_reversed_by_coverage() {
    let mut k = kernel();
    ok(&mut k, &po("PO-137", nov(1), vec![ol(10, "M-100", "10", "830"), ol(20, "M-200", "10", "166")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-137", 10, "10"), rl("PO-137", 20, "10")]));
    let inv = ok(&mut k, &iv(nov(3), vec![il("PO-137", 10, "10", "9130"), il("PO-137", 20, "10", "1826")]));
    assert_eq!(by_acc(&inv), vec![acc3("220900", "-10956", "-132"), acc3("270200", "9960", "120"), acc3("441400", "996", "12")]);
    ok(&mut k, &issue(nov(4), "M-100", "5"));
    ok(&mut k, &issue(nov(4), "M-200", "5"));
    let sd = ok(&mut k, &iv_with(nov(5), vec![il("PO-137", 20, "10", "332")], |i| i.kind = InvoiceKind::SubsequentDebit));
    assert_eq!(by_acc(&sd), vec![acc3("220900", "-332", "-4"), acc3("333300", "166", "2"), acc3("441400", "166", "2")]);
    let r1 = ok(&mut k, &reverse(nov(6), &sd));
    assert_eq!(by_acc(&r1), vec![acc3("220900", "332", "4"), acc3("333300", "-166", "-2"), acc3("441400", "-166", "-2")]);
    let r2 = ok(&mut k, &reverse(nov(6), &inv));
    assert_eq!(
        by_acc(&r2),
        vec![acc3("220900", "10956", "132"), acc3("270200", "-9960", "-120"), acc3("333300", "-498", "-6"), acc3("441400", "-498", "-6")]
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("5"), dec("4150")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("5"), dec("830")));
}

// ---------------------------------------------------------------- MAT-158, MAT-159

fn target(share: &str, account: &str, cc: &str) -> Target {
    Target { share: dec(share), assignment: AccountAssignment { account: Some(s(account)), cost_center: Some(s(cc)), object: None } }
}

fn assign(po: &str, by: Distribution, invoices: PartialInvoice, date: Date, targets: Vec<Target>) -> Request {
    mat(MaterialsRequest::Assign(Box::new(LineAssignment { date, po: s(po), item: 10, by, invoices, targets })))
}

fn cc_of(doc: &Document) -> Vec<(Option<String>, Decimal)> {
    let mut v: Vec<_> = doc.lines.iter().filter(|l| l.role == L::AccountAssignment).map(|l| (l.cost_center.clone(), l.local)).collect();
    v.sort();
    v
}

/// MAT-158: 10 services at 100 to be charged 40 % to CC-100 and 60 % to CC-200. The receipt
/// charges 400 and 600; the invoice of 1,030 its difference of 30 as 12 and 18.
#[test]
fn materials_158_line_distributed_by_percentage() {
    let mut k = kernel();
    ok(&mut k, &po("PO-158", nov(1), vec![ol_cc(10, "10", "100")]));
    let bad = assign("PO-158", Distribution::Percentage, PartialInvoice::Proportional, nov(1), vec![target("40", "600500", "CC-100")]);
    assert!(matches!(no(&mut k, &bad), Rejection::OrderLineRule { .. }));
    let a = assign(
        "PO-158",
        Distribution::Percentage,
        PartialInvoice::Proportional,
        nov(1),
        vec![target("40", "600500", "CC-100"), target("60", "600500", "CC-200")],
    );
    let ev = ok(&mut k, &a);
    assert!(ev.lines.is_empty());
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-158", 10, "10")]));
    same(&g, vec![row(L::AccountAssignment, "600500", "400"), row(L::AccountAssignment, "600500", "600"), row(L::GrIr, "270200", "-1000")]);
    assert_eq!(cc_of(&g), vec![(Some(s("CC-100")), dec("400")), (Some(s("CC-200")), dec("600"))]);
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-158", 10, "10", "1030")]));
    same(
        &i,
        vec![
            row(L::GrIr, "270200", "1000"),
            row(L::AccountAssignment, "600500", "12"),
            row(L::AccountAssignment, "600500", "18"),
            row(L::Vendor, "220900", "-1030"),
        ],
    );
    assert_eq!(cc_of(&i), vec![(Some(s("CC-100")), dec("12")), (Some(s("CC-200")), dec("18"))]);
    // Received and invoiced: the distribution no longer changes, and its event is not reversed.
    assert!(matches!(no(&mut k, &a), Rejection::OrderLineRule { .. }));
    assert!(matches!(no(&mut k, &reverse(nov(4), &ev)), Rejection::ReversalBlocked { .. }));
}

/// MAT-158: 10 services at 10 USD without goods receipt, 3 to CC-100 and 7 to CC-200, partial
/// invoices filling the objects one after the other. First invoice, 5 for 50 USD on 2 Nov (83):
/// 3 to CC-100 (30 USD, 2,490 INR), 2 to CC-200 (20 USD, 1,660 INR). Second, 5 for 50 USD on 2
/// Dec (84): all to CC-200 (4,200 INR).
#[test]
fn materials_158_partial_invoices_fill_the_objects_in_turn() {
    let mut k = kernel();
    let line = with_line(ol_cc(10, "10", "10"), |l| l.goods_receipt = false);
    ok(&mut k, &po_req(order("PO-159", "V-1", "USD", nov(1), vec![line])));
    let bad = assign(
        "PO-159",
        Distribution::Quantity,
        PartialInvoice::Sequential,
        nov(1),
        vec![target("3", "600500", "CC-100"), target("6", "600500", "CC-200")],
    );
    assert!(matches!(no(&mut k, &bad), Rejection::OrderLineRule { .. }));
    ok(
        &mut k,
        &assign(
            "PO-159",
            Distribution::Quantity,
            PartialInvoice::Sequential,
            nov(1),
            vec![target("3", "600500", "CC-100"), target("7", "600500", "CC-200")],
        ),
    );
    let usd = |i: &mut OrderInvoice| i.currency = s("USD");
    let i1 = ok(&mut k, &iv_with(nov(2), vec![il("PO-159", 10, "5", "50")], usd));
    same3(
        &i1,
        vec![
            row3(L::AccountAssignment, "600500", "30", "2490", "30"),
            row3(L::AccountAssignment, "600500", "20", "1660", "20"),
            row3(L::Vendor, "220900", "-50", "-4150", "-50"),
        ],
    );
    assert_eq!(cc_of(&i1), vec![(Some(s("CC-100")), dec("2490")), (Some(s("CC-200")), dec("1660"))]);
    let i2 = ok(&mut k, &iv_with(de(2), vec![il("PO-159", 10, "5", "50")], usd));
    same3(&i2, vec![row3(L::AccountAssignment, "600500", "50", "4200", "50"), row3(L::Vendor, "220900", "-50", "-4200", "-50")]);
    assert_eq!(cc_of(&i2), vec![(Some(s("CC-200")), dec("4200"))]);
}

/// MAT-159: a line ordered before its cost centre is known posts to the clearing account for
/// unknown assignments (199910). The receipt of 1,000 waits there; the assignment to CC-100
/// moves it (Cr 199910 / Dr 600500), and the invoice's difference of 50 goes to CC-100 directly.
#[test]
fn materials_159_unknown_account_assignment_reposted() {
    let mut c = cfg();
    c.accounts.insert(s("199910"), Account::new("Unknown account assignment", AccountKind::Gl, false));
    c.materials_options.unknown_assignment_account = Some(s("199910"));
    let mut k = Kernel::new(c);
    let line = with_line(ol_cc(10, "10", "100"), |l| {
        l.account_assignment = Some(AccountAssignment { account: Some(s("199910")), cost_center: None, object: None })
    });
    ok(&mut k, &po("PO-160", nov(1), vec![line]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-160", 10, "10")]));
    same(&g, vec![row(L::AccountAssignment, "199910", "1000"), row(L::GrIr, "270200", "-1000")]);
    // The clearing account is not a real object.
    let unknown = Target { share: dec("100"), assignment: AccountAssignment { account: Some(s("199910")), cost_center: None, object: None } };
    assert!(matches!(
        no(&mut k, &assign("PO-160", Distribution::Percentage, PartialInvoice::Proportional, nov(3), vec![unknown])),
        Rejection::OrderLineRule { .. }
    ));
    let a = ok(&mut k, &assign("PO-160", Distribution::Percentage, PartialInvoice::Proportional, nov(3), vec![target("100", "600500", "CC-100")]));
    same3(&a, vec![row3(L::AccountAssignment, "199910", "-1000", "-1000", "-12.05"), row3(L::AccountAssignment, "600500", "1000", "1000", "12.05")]);
    let i = ok(&mut k, &iv(nov(4), vec![il("PO-160", 10, "10", "1050")]));
    same(&i, vec![row(L::GrIr, "270200", "1000"), row(L::AccountAssignment, "600500", "50"), row(L::Vendor, "220900", "-1050")]);
    assert_eq!(cc_of(&i), vec![(Some(s("CC-100")), dec("50"))]);
    assert_eq!(bal(&k, "199910"), dec("0"));
    assert_eq!(bal(&k, "600500"), dec("1050"));
    assert!(matches!(no(&mut k, &reverse(nov(5), &a)), Rejection::ReversalBlocked { .. }));
}
