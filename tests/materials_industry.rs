//! materials: industry variants of valuation (MAT-009): purchase-account management, sales-price
//! valuation (retail method) and value-only articles. Company: `materials_common` (local INR,
//! group USD at 83 in November). Every number is worked out by hand in the comments; postings
//! are compared in document, company and group currency.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_ext::industry::{self, PurchaseAccountPosting, PurchaseAccounts, SalesPriceValuation};
use ledger_kernel::materials_ext::MaterialsRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn same3(doc: &Document, exp: Vec<Row3>) {
    let mut a: Vec<Row3> = rows3(doc).into_iter().filter(|r| !(r.3.is_zero() && r.4.is_zero())).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

fn add_accounts(c: &mut Config, list: &[(&str, &str, bool)]) {
    for (no, name, pl) in list {
        let mut a = Account::new(name, AccountKind::Gl, true);
        if *pl {
            a.pl_type = Some(s("X"));
        }
        c.accounts.insert(s(no), a);
    }
}

fn issue(date: Date, mat: &str, q: &str) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s("GI_CC"),
        date,
        material: s(mat),
        plant: s("P1"),
        quantity: dec(q),
        value: None,
        cost_center: Some(s("CC-200")),
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn receipt(date: Date, mat: &str, qty: &str, price: &str) -> Request {
    Request::GoodsReceipt(GoodsReceipt {
        date,
        po: s("PO-RT"),
        material: s(mat),
        plant: s("P1"),
        quantity: dec(qty),
        unit_price: dec(price),
        currency: s("INR"),
    })
}

/// Purchase-account management: 10 plates (M-100, moving price) ordered at 83 with fixed
/// freight 166 to carrier V-9. Receipt on 2 Nov: stock 996 (12.00 USD), GR/IR 830 (10.00),
/// freight clearing 166 (2.00); the purchase account shows the goods 830 / 10.00 and the
/// freight purchase account 166 / 2.00, each against its offset. The invoice of 913 (11.00)
/// adds 83 / 1.00 to stock (all on hand): purchase account 83 / 1.00. The carrier's invoice
/// of exactly 166 changes no value: no purchase-account line.
#[test]
fn materials_009_purchase_account_management() {
    let mut c = cfg();
    add_accounts(
        &mut c,
        &[
            ("512700", "Purchases (purchase account)", true),
            ("513600", "Purchase offset", true),
            ("514500", "Freight purchases", true),
            ("515400", "Freight purchase offset", true),
        ],
    );
    c.materials_options.purchase_account = Some(PurchaseAccounts {
        purchase_account: s("512700"),
        offset_account: s("513600"),
        freight_account: Some(s("514500")),
        freight_offset_account: Some(s("515400")),
        second_document: false,
    });
    let mut k = Kernel::new(c);
    let l = with_line(ol(1, "M-100", "10", "83"), |l| {
        l.conditions = vec![DeliveryCost {
            condition: s("FRT"),
            basis: CostBasis::Fixed,
            rate: dec("166"),
            vendor: Some(s("V-9")),
            currency: None,
            tax_code: None,
            ..DeliveryCost::default()
        }];
    });
    ok(&mut k, &po("PO-PA", nov(1), vec![l]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-PA", 1, "10")]));
    same3(
        &g,
        vec![
            row3(L::Stock, "441400", "996", "996", "12"),
            row3(L::GrIr, "270200", "-830", "-830", "-10"),
            row3(L::DeliveryCost, "273200", "-166", "-166", "-2"),
            row3(L::Entered, "512700", "830", "830", "10"),
            row3(L::Entered, "513600", "-830", "-830", "-10"),
            row3(L::Entered, "514500", "166", "166", "2"),
            row3(L::Entered, "515400", "-166", "-166", "-2"),
        ],
    );
    let i = ok(&mut k, &iv(nov(4), vec![il("PO-PA", 1, "10", "913")]));
    same3(
        &i,
        vec![
            row3(L::GrIr, "270200", "830", "830", "10"),
            row3(L::Stock, "441400", "83", "83", "1"),
            row3(L::Vendor, "220900", "-913", "-913", "-11"),
            row3(L::Entered, "512700", "83", "83", "1"),
            row3(L::Entered, "513600", "-83", "-83", "-1"),
        ],
    );
    let f = ok(&mut k, &iv_req(invoice(nov(5), "V-9", "INR", vec![il_with(il("PO-PA", 1, "10", "166"), |l| l.condition = Some(s("FRT")))])));
    same3(&f, vec![row3(L::DeliveryCost, "273200", "166", "166", "2"), row3(L::Vendor, "220900", "-166", "-166", "-2")]);
    assert_eq!(bal(&k, "512700"), dec("913"));
    assert_eq!(bal(&k, "514500"), dec("166"));
}

/// MAT-009, two-document variant (`second_document`): 10 M-100 (moving price) received at 83
/// on 2 Nov: the receipt posts stock 830 (830 / 83 = 10.00 USD) against GR/IR only and keeps
/// the purchase-account lines pending; the second document posts the purchase account 830 /
/// 10.00 against its offset. It is posted once; the receipt is reversed only after it.
#[test]
fn materials_009_purchase_account_in_a_second_document() {
    let mut c = cfg();
    add_accounts(&mut c, &[("512700", "Purchases (purchase account)", true), ("513600", "Purchase offset", true)]);
    c.materials_options.purchase_account =
        Some(PurchaseAccounts { purchase_account: s("512700"), offset_account: s("513600"), second_document: true, ..PurchaseAccounts::default() });
    let mut k = Kernel::new(c);
    let g = ok(&mut k, &receipt(nov(2), "M-100", "10", "83"));
    same3(&g, vec![row3(L::Stock, "441400", "830", "830", "10"), row3(L::GrIr, "270200", "-830", "-830", "-10")]);
    assert_eq!(industry::pending_purchase_documents(&k.state), vec![g.number.clone()]);
    let second = Request::Materials(Box::new(MaterialsRequest::PurchaseAccount(PurchaseAccountPosting { document: g.number.clone(), date: nov(2) })));
    let p = ok(&mut k, &second);
    same3(&p, vec![row3(L::Entered, "512700", "830", "830", "10"), row3(L::Entered, "513600", "-830", "-830", "-10")]);
    assert!(industry::pending_purchase_documents(&k.state).is_empty());
    assert_eq!(no(&mut k, &second), Rejection::NothingToChange);
    assert!(matches!(no(&mut k, &reverse(nov(3), &g)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(nov(3), &p));
    ok(&mut k, &reverse(nov(3), &g));
    assert_eq!(bal(&k, "512700"), dec("0"));
}

fn retail_kernel() -> Kernel {
    let mut c = cfg();
    add_accounts(&mut c, &[("447000", "Margin on stock at sales price", false)]);
    for (id, name, price) in [("M-RET", "Shirt (sold at 10)", "10"), ("M-VAL", "Haberdashery (value only)", "1")] {
        c.materials.insert(
            s(id),
            Material { description: s(name), valuation_class: s("RAW"), price_control: PriceControl::Standard, standard_price: Some(dec(price)) },
        );
    }
    c.materials_options.sales_price_valuation = Some(SalesPriceValuation { materials: vec![s("M-RET"), s("M-VAL")], margin_account: s("447000") });
    Kernel::new(c)
}

/// Sales-price valuation: M-RET sells at 10. 100 bought at 8 on 2 Nov: stock at sales value
/// 1,000 (12.05 USD), GR/IR 800 (9.64), margin 200 (2.41) instead of a price difference. 30
/// issued on 3 Nov at 300 (12.05 x 30 / 100 = 3.62); the margin 200 x 30 / 100 = 60 (2.41 x
/// 0.3 = 0.72) is released, so consumption is at cost 240. Markdown to 9 on 4 Nov: the 70 on
/// hand lose 70 (8.43 x 630 / 700 = 7.59, -0.84), charged to the margin. The last 70 issued on
/// 5 Nov at 630 / 7.59 release the margin left, 70 / 0.85: consumption 560 = 70 x 8.
#[test]
fn materials_009_sales_price_valuation() {
    let mut k = retail_kernel();
    let g = ok(&mut k, &receipt(nov(2), "M-RET", "100", "8"));
    same3(
        &g,
        vec![
            row3(L::Stock, "441400", "1000", "1000", "12.05"),
            row3(L::GrIr, "270200", "-800", "-800", "-9.64"),
            row3(L::WriteDownAllowance, "447000", "-200", "-200", "-2.41"),
        ],
    );
    let i = ok(&mut k, &issue(nov(3), "M-RET", "30"));
    same3(
        &i,
        vec![
            row3(L::Stock, "441400", "-300", "-300", "-3.62"),
            row3(L::Offsetting, "510900", "300", "300", "3.62"),
            row3(L::WriteDownAllowance, "447000", "60", "60", "0.72"),
            row3(L::Offsetting, "510900", "-60", "-60", "-0.72"),
        ],
    );
    let m = ok(&mut k, &Request::PriceChange(PriceChange { date: nov(4), material: s("M-RET"), plant: s("P1"), price: dec("9") }));
    same3(&m, vec![row3(L::Stock, "441400", "-70", "-70", "-0.84"), row3(L::WriteDownAllowance, "447000", "70", "70", "0.84")]);
    let i = ok(&mut k, &issue(nov(5), "M-RET", "70"));
    same3(
        &i,
        vec![
            row3(L::Stock, "441400", "-630", "-630", "-7.59"),
            row3(L::Offsetting, "510900", "630", "630", "7.59"),
            row3(L::WriteDownAllowance, "447000", "70", "70", "0.85"),
            row3(L::Offsetting, "510900", "-70", "-70", "-0.85"),
        ],
    );
    let sv = k.config.materials_options.sales_price_valuation.clone().expect("settings");
    assert_eq!(industry::margin(&k.state, &sv, "M-RET", "P1"), (dec("0"), dec("0")));
    assert_eq!(bal(&k, "510900"), dec("800"));
}

/// Value-only articles: M-VAL is kept at sales value only (one unit = 1 rupee of sales value,
/// sales price 1). Goods selling for 1,000 bought for 750 (9.04 USD): stock 1,000 (12.05),
/// margin 250 (3.01). Sales of 400 take 400 (4.82) from stock and release 100 (3.01 x 0.4 =
/// 1.20) of the margin: cost of the sales 300.
#[test]
fn materials_009_value_only_articles() {
    let mut k = retail_kernel();
    let g = ok(&mut k, &receipt(nov(2), "M-VAL", "1000", "0.75"));
    same3(
        &g,
        vec![
            row3(L::Stock, "441400", "1000", "1000", "12.05"),
            row3(L::GrIr, "270200", "-750", "-750", "-9.04"),
            row3(L::WriteDownAllowance, "447000", "-250", "-250", "-3.01"),
        ],
    );
    let i = ok(&mut k, &issue(nov(3), "M-VAL", "400"));
    same3(
        &i,
        vec![
            row3(L::Stock, "441400", "-400", "-400", "-4.82"),
            row3(L::Offsetting, "510900", "400", "400", "4.82"),
            row3(L::WriteDownAllowance, "447000", "100", "100", "1.20"),
            row3(L::Offsetting, "510900", "-100", "-100", "-1.20"),
        ],
    );
}
