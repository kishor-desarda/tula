//! materials, remaining rows (the materials spec): plant grouping (MAT-006), GR/IR
//! maintenance with a chosen offset (MAT-150). Company: `materials_common` (M-100 moving price,
//! stock 441400, GR/IR 270200, price differences 333300).

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_grir::GrirClear;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn movement(mt: &str, plant: &str, qty: &str, value: Option<&str>, cc: Option<&str>) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s(mt),
        date: nov(3),
        material: s("M-100"),
        plant: s(plant),
        quantity: dec(qty),
        value: value.map(dec),
        cost_center: cc.map(s),
        account: None,
        to_plant: None,
        reason: None,
    })
}

#[test]
fn materials_006_valuation_grouping_refines_the_stock_account_per_plant_group() {
    let mut c = cfg();
    c.accounts.insert(s("300200"), Account::new("Raw materials (export unit)", AccountKind::Gl, true));
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("RAW@EXP")),
        account: s("300200"),
        credit_account: None,
        modifier: None,
    });
    c.inventory.valuation_groups.insert(s("P2"), s("EXP"));
    let mut k = Kernel::new(c);
    // Same material and class: plant P1 (no group) posts to 441400, plant P2 (group EXP) to
    // 300200. 10 plates at 1,200 each.
    let a = ok(&mut k, &movement("GR_INITIAL", "P1", "10", Some("12000"), None));
    assert_eq!(a.lines.iter().find(|l| l.role == L::Stock).map(|l| (l.account.as_str(), l.local)), Some(("441400", dec("12000"))));
    let b = ok(&mut k, &movement("GR_INITIAL", "P2", "10", Some("12000"), None));
    assert_eq!(b.lines.iter().find(|l| l.role == L::Stock).map(|l| (l.account.as_str(), l.local)), Some(("300200", dec("12000"))));
    // Issue of 4 from P2 to CC-200: 4,800 out of 300200; consumption 510900 has no group rule
    // and falls back to the plain entry.
    let i = ok(&mut k, &movement("GI_CC", "P2", "4", None, Some("CC-200")));
    same(&i, vec![row(L::Offsetting, "510900", "4800"), row(L::Stock, "300200", "-4800")]);
    assert_eq!(bal(&k, "441400"), dec("12000"));
    assert_eq!(bal(&k, "300200"), dec("7200"));
    // The audit reconciles each stock account with the stock of its plants.
    assert_eq!(stock(&k, "M-100", "P2"), (dec("6"), dec("7200")));
}

fn clear(po: &str, offset: Option<&str>) -> Request {
    Request::Logistics(LogisticsRequest::GrirClear(Box::new(GrirClear { date: nov(30), po: s(po), offset_account: offset.map(s) })))
}

#[test]
fn materials_150_grir_maintenance_to_a_chosen_account_and_invoiced_ahead() {
    let mut c = cfg();
    c.accounts.insert(s("336600"), Account::new("GR/IR write-offs", AccountKind::Gl, false));
    let mut k = Kernel::new(c);
    // Received 10 at 1,200 = 12,000, invoiced 8 = 9,600: 2,400 received, never invoiced.
    ok(&mut k, &po("PO-150", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-150", 10, "10")]));
    ok(&mut k, &iv(nov(3), vec![il("PO-150", 10, "8", "9600")]));
    assert_eq!(open(&k, "PO-150/10"), (dec("2"), dec("2400")));
    // An automatic-only account cannot be chosen.
    assert_eq!(no(&mut k, &clear("PO-150/10", Some("441400"))), Rejection::AutomaticOnly(s("441400")));
    // Written off to the chosen account: GR/IR Dr 2,400 / write-offs Cr 2,400; stock stays.
    let w = ok(&mut k, &clear("PO-150/10", Some("336600")));
    same(&w, vec![row(L::GrIr, "270200", "2400"), row(L::Offsetting, "336600", "-2400")]);
    assert_eq!(open(&k, "PO-150/10"), (dec("0"), dec("0")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("12000")));
    // Reversal reopens it.
    ok(&mut k, &reverse(nov(30), &w));
    assert_eq!(open(&k, "PO-150/10"), (dec("2"), dec("2400")));

    // Invoiced ahead: 10 at 1,000 invoiced (10,000), only 4 arrive (4,000); the other 6 will
    // never come. 6,000 debit on GR/IR goes to price differences, not into stock.
    ok(&mut k, &po("PO-151", nov(1), vec![ol(10, "M-200", "10", "1000")]));
    ok(&mut k, &iv(nov(2), vec![il("PO-151", 10, "10", "10000")]));
    ok(&mut k, &gr(nov(5), vec![rl("PO-151", 10, "4")]));
    assert_eq!(open(&k, "PO-151/10"), (dec("-6"), dec("-6000")));
    let w = ok(&mut k, &clear("PO-151/10", None));
    same(&w, vec![row(L::GrIr, "270200", "-6000"), row(L::PriceDifference, "333300", "6000")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("4"), dec("4000")));
    assert_eq!(open(&k, "PO-151/10"), (dec("0"), dec("0")));
}

#[test]
fn materials_091_valuation_class_change_refused_with_stock() {
    use ledger_kernel::materials_class::{change_class, ClassChange};
    let mut c = cfg();
    c.accounts.insert(s("300110"), Account::new("Raw materials (imported)", AccountKind::Gl, true));
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("RAW_B")),
        account: s("300110"),
        credit_account: None,
        modifier: None,
    });
    let mut k = Kernel::new(c);
    ok(&mut k, &movement("GR_INITIAL", "P1", "10", Some("12000"), None));
    let to = ClassChange { material: s("M-100"), valuation_class: s("RAW_B") };
    // 10 plates (12,000) on 441400: the change would leave them on the old account.
    assert!(matches!(change_class(&k.config, &k.state, &to), Err(Rejection::StockRule { .. })));
    // A class without a stock account is refused too.
    let bad = ClassChange { material: s("M-100"), valuation_class: s("9999") };
    // Issue everything (10 x 1,200 = 12,000 to CC-200): the stock is empty, the change goes.
    ok(&mut k, &movement("GI_CC", "P1", "10", None, Some("CC-200")));
    assert!(matches!(change_class(&k.config, &k.state, &bad), Err(Rejection::NoAccountDetermination { .. })));
    k.config = change_class(&k.config, &k.state, &to).unwrap_or_else(|e| panic!("{e:?}"));
    // The next receipt, 2 at 1,300 = 2,600, goes to the new class's stock account.
    let r = ok(&mut k, &movement("GR_INITIAL", "P1", "2", Some("2600"), None));
    assert_eq!(r.lines.iter().find(|l| l.role == L::Stock).map(|l| (l.account.as_str(), l.local)), Some(("300110", dec("2600"))));
    assert_eq!(bal(&k, "441400"), dec("0"));
    assert_eq!(bal(&k, "300110"), dec("2600"));
}

#[test]
fn materials_008_non_valuated_material_quantity_only() {
    let mut c = cfg();
    c.materials.insert(
        s("M-900"),
        Material { description: s("Safety gloves (pairs)"), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None },
    );
    c.inventory.non_valuated.insert(s("M-900"));
    let mut k = Kernel::new(c);
    let gloves = |item: u32, qty: &str, price: &str| OrderLine {
        material: Some(s("M-900")),
        account_assignment: Some(AccountAssignment { account: None, cost_center: Some(s("CC-200")), object: None }),
        ..ol(item, "M-900", qty, price)
    };
    // A stock line is refused for a non-valuated material.
    assert!(matches!(no(&mut k, &po("PO-800", nov(1), vec![ol(10, "M-900", "100", "50")])), Rejection::OrderLineRule { .. }));
    // 100 pairs at 50 = 5,000 expensed to CC-200 at receipt; 100 pairs in stock, value 0.
    ok(&mut k, &po("PO-800", nov(1), vec![gloves(10, "100", "50")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-800", 10, "100")]));
    same(&g, vec![row(L::AccountAssignment, "510900", "5000"), row(L::GrIr, "270200", "-5000")]);
    assert_eq!(stock(&k, "M-900", "P1"), (dec("100"), dec("0")));
    // Invoice 5,200: the 200 difference is consumption too, not stock.
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-800", 10, "100", "5200")]));
    same(&i, vec![row(L::GrIr, "270200", "5000"), row(L::AccountAssignment, "510900", "200"), row(L::Vendor, "220900", "-5200")]);
    // Issue of 30 pairs to a cost centre: quantity only, no ledger lines.
    let glove_issue = |qty: &str| match movement("GI_CC", "P1", qty, None, Some("CC-200")) {
        Request::GoodsMovement(m) => Request::GoodsMovement(GoodsMovement { material: s("M-900"), ..m }),
        other => other,
    };
    let iss = ok(&mut k, &glove_issue("30"));
    assert!(iss.lines.is_empty());
    assert_eq!(stock(&k, "M-900", "P1"), (dec("70"), dec("0")));
    // Not more than the quantity on hand.
    let too_much = glove_issue("71");
    assert!(matches!(no(&mut k, &too_much), Rejection::InsufficientStock { .. }));
    assert_eq!(bal(&k, "510900"), dec("5200"));
    assert_eq!(bal(&k, "441400"), dec("0"));
}

#[test]
fn materials_032_receipt_with_tied_empties() {
    use ledger_kernel::materials_empties::TiedEmpties;
    use ledger_kernel::po_receipt::ReceiptAction;
    let mut c = cfg();
    c.accounts.insert(s("300700"), Account::new("Returnable packaging", AccountKind::Gl, true));
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("PACKAGING")),
        account: s("300700"),
        credit_account: None,
        modifier: None,
    });
    for (id, desc, class) in [("M-620", "Oxygen (filled cylinder)", "RAW"), ("M-610", "Gas cylinder (returnable)", "PACKAGING")] {
        c.materials
            .insert(s(id), Material { description: s(desc), valuation_class: s(class), price_control: PriceControl::Moving, standard_price: None });
    }
    c.inventory.tied_empties.insert(s("M-620"), TiedEmpties { material: s("M-610"), per_unit: dec("1"), price: dec("2000") });
    let mut k = Kernel::new(c);
    // Order 10 oxygen at 500: the cylinders line 11 (10 at a deposit of 2,000) is added.
    ok(&mut k, &po("PO-032", nov(1), vec![ol(10, "M-620", "10", "500")]));
    let o = k.state.logistics.orders.get("PO-032").expect("order");
    assert_eq!(
        o.lines.iter().map(|l| (l.item, l.material.clone(), l.quantity, l.price)).collect::<Vec<_>>(),
        vec![(10, Some(s("M-620")), dec("10"), dec("500")), (11, Some(s("M-610")), dec("10"), dec("2000")),]
    );
    // Receipt of the oxygen brings the cylinders: stock 5,000 + packaging 20,000 against
    // GR/IR 25,000.
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-032", 10, "10")]));
    same(
        &g,
        vec![row(L::Stock, "441400", "5000"), row(L::GrIr, "270200", "-5000"), row(L::Stock, "300700", "20000"), row(L::GrIr, "270200", "-20000")],
    );
    assert_eq!(stock(&k, "M-610", "P1"), (dec("10"), dec("20000")));
    // Returning 2 oxygen returns 2 cylinders: 1,000 and 4,000 back to GR/IR.
    let r = ok(&mut k, &gr(nov(3), vec![rl_with(rl("PO-032", 10, "2"), |l| l.action = ReceiptAction::Return)]));
    same(
        &r,
        vec![row(L::Stock, "441400", "-1000"), row(L::GrIr, "270200", "1000"), row(L::Stock, "300700", "-4000"), row(L::GrIr, "270200", "4000")],
    );
    assert_eq!(open(&k, "PO-032/11"), (dec("8"), dec("16000")));
    // The cylinders are invoiced like any line: 8 x 2,000 = 16,000.
    let i = ok(&mut k, &iv(nov(4), vec![il("PO-032", 11, "8", "16000")]));
    same(&i, vec![row(L::GrIr, "270200", "16000"), row(L::Vendor, "220900", "-16000")]);
}
