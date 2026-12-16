//! maintenance, refurbishment of spares valued by condition (the maintenance spec MNT-070..MNT-077).
//! Spindle bearing sets M-SPN-01 (moving price) and M-SPN-02 (standard price) are split by
//! condition: NEW, REF (refurbished), REP (to be repaired). Stock on 441400, consumption on
//! 510900 (issue to an order), receipts from a refurbishment order credit the order on
//! 976600, outside repair on 602000, settlement credit on 736600. The audit (maintenance and
//! controlling re-derived) runs after every step.

mod controlling_common;
mod maintenance_c_common;
use ledger_kernel::controlling::*;
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use controlling_common::*;
use maintenance_c_common::*;

#[test]
fn maintenance_070_071_spare_valued_by_condition_and_worn_part_back() {
    let mut k = maint_kernel();
    // MNT-070: 2 new sets at 1,00,000 and 1 worn set at 10,000: one material, two records.
    entry(&mut k, d(2026, 6, 1), SPN, "NEW", "2", "200000");
    entry(&mut k, d(2026, 6, 1), SPN, "REP", "1", "10000");
    let sum = valuation::summary(&k.state, SPN, PLANT);
    assert_eq!((sum.quantity, sum.local), (dec("3"), dec("210000")));
    // Breakdown order on the boring mill.
    new_order(&mut k, create("MO-1", "MB", Some("EQ-HBM-01"), d(2026, 6, 10)));
    release(&mut k, Obj::order("MO-1"), d(2026, 6, 10));
    // MNT-071: the new set is issued at its type's price 1,00,000 ...
    let i = ok(&mut k, &issue("MO-1", d(2026, 6, 12), SPN, "NEW", "1"));
    assert_eq!(by_account(&i), amounts(&[("441400", "-100000"), ("510900", "100000")]));
    assert_eq!(on_order(&i, "MO-1"), amounts(&[("510900", "100000")]));
    // ... and the removed worn set comes back as "to be repaired" at that type's price 10,000,
    // credited to the same order: the order bears the net 90,000.
    let r = ok(&mut k, &give_back("MO-1", d(2026, 6, 12), SPN, "REP", "1"));
    assert_eq!(by_account(&r), amounts(&[("441400", "10000"), ("510900", "-10000")]));
    assert_eq!(on_order(&r, "MO-1"), amounts(&[("510900", "-10000")]));
    assert_eq!(order_bal(&k, "MO-1"), dec("90000"));
    assert_eq!(stock_of(&k, SPN, "NEW"), (dec("1"), dec("100000")));
    assert_eq!(stock_of(&k, SPN, "REP"), (dec("2"), dec("20000")));
    let sum = valuation::summary(&k.state, SPN, PLANT);
    assert_eq!((sum.quantity, sum.local), (dec("3"), dec("120000")));
    // Only what was issued to the order can come back from it.
    let e = refused(&mut k, &give_back("MO-1", d(2026, 6, 13), SPN, "REP", "1"));
    assert_eq!(maint_refusal(e), (s("MO-1"), "more is returned than was issued to the order"));
}

#[test]
fn maintenance_072_073_074_075_076_077_refurbishment_at_moving_price() {
    let mut k = maint_kernel();
    entry(&mut k, d(2026, 6, 1), SPN, "REP", "2", "20000");
    entry(&mut k, d(2026, 6, 1), SPN, "NEW", "1", "100000");
    // One refurbished set already in stock at 40,000: the moving price of type REF.
    entry(&mut k, d(2026, 6, 1), SPN, "REF", "1", "40000");
    // Refurbishment order: issue type REP, receipt type REF; plan 2 worn sets (2 x 10,000),
    // 5 fitter hours (5 x 800) and outside re-grinding 30,000.
    let mut o = create("MR-1", "MR", Some("P1-WS"), d(2026, 6, 15));
    o.refurbishment = Some(refurb(SPN));
    o.components = vec![component(SPN, "REP", "2")];
    o.operations = vec![fitter("5")];
    o.services = vec![outside("Re-grinding of bearing races", "30000")];
    new_order(&mut k, o);
    let mo = k.state.maint.orders.get("MR-1").cloned().unwrap_or_else(|| panic!("order MR-1"));
    assert_eq!(
        mo.planned,
        [(ValueCategory::Labour, dec("4000")), (ValueCategory::Material, dec("20000")), (ValueCategory::Service, dec("30000"))].into_iter().collect()
    );
    // MNT-075: the default rule settles to the refurbished stock.
    assert_eq!(mo.rules, vec![MaintRule::full(Receiver::Material { material: s(SPN), plant: s("P1#REF") })]);
    release(&mut k, Obj::order("MR-1"), d(2026, 6, 15));

    // MNT-072: only worn sets (REP) are issued to the order, at their price.
    let e = refused(&mut k, &issue("MR-1", d(2026, 6, 16), SPN, "NEW", "1"));
    assert_eq!(maint_refusal(e), (s("MR-1"), "a refurbishment order issues the spare in its issue valuation type"));
    let i = ok(&mut k, &issue("MR-1", d(2026, 6, 16), SPN, "REP", "2"));
    assert_eq!(by_account(&i), amounts(&[("441400", "-20000"), ("510900", "20000")]));
    assert_eq!(on_order(&i, "MR-1"), amounts(&[("510900", "20000")]));
    assert_eq!(stock_of(&k, SPN, "REP"), (dec("0"), dec("0")));

    // MNT-073 / MNT-077: own labour 5 h x 800 = 4,000 (no ledger lines inside PC1) and the
    // outside re-grinding of 30,000 accepted on the order line.
    let c = ok(&mut k, &confirm("MR-1", d(2026, 6, 20), "5"));
    assert!(c.lines.is_empty());
    ok(&mut k, &purchase("PO-R1", d(2026, 6, 16), vec![order_line(10, "602000", "MR-1", "1", "30000")]));
    assert_eq!(commitment(&k.config, &k.state, "MR-1"), dec("30000"));
    let g = ok(&mut k, &receive("PO-R1", 10, d(2026, 6, 25), "1"));
    assert_eq!(by_account(&g), amounts(&[("270200", "-30000"), ("602000", "30000")]));
    assert_eq!(on_order(&g, "MR-1"), amounts(&[("602000", "30000")]));
    assert_eq!(commitment(&k.config, &k.state, "MR-1"), dec("0"));
    // 20,000 + 4,000 + 30,000.
    assert_eq!(order_bal(&k, "MR-1"), dec("54000"));

    // MNT-074 / MNT-076: never more than issued; one set is unrepairable. The receipt of the
    // other passes no value from the order: it is valued at the REF moving price 40,000 and
    // credits the order with that; 14,000 stays on the order for settlement. (Corrected by
    // #225: this test used to assert the whole order cost 54,000 at receipt.)
    let e = refused(&mut k, &refurb_receipt("MR-1", d(2026, 6, 28), "3", false));
    assert_eq!(maint_refusal(e), (s("MR-1"), "more is received than was issued for refurbishment"));
    let r = ok(&mut k, &refurb_receipt("MR-1", d(2026, 6, 28), "1", true));
    assert_eq!(by_account(&r), amounts(&[("441400", "40000"), ("976600", "-40000")]));
    assert_eq!(on_order(&r, "MR-1"), amounts(&[("976600", "-40000")]));
    assert_eq!(stock_of(&k, SPN, "REF"), (dec("2"), dec("80000")));
    assert_eq!(order_bal(&k, "MR-1"), dec("14000"));
    assert_eq!(k.state.maint.received.get("MR-1"), Some(&(dec("1"), dec("40000"))));
    let e = refused(&mut k, &refurb_receipt("MR-1", d(2026, 6, 29), "1", false));
    assert_eq!(maint_refusal(e), (s("MR-1"), "the last receipt of the order was posted"));
    tech_complete(&mut k, "MR-1", d(2026, 6, 30));

    // MNT-075: the late invoice is 2,000 above the accepted value; the difference lands on the
    // order. Settlement takes the remaining 14,000 + 2,000 = 16,000 to the refurbished stock
    // (2 sets in REF cover it).
    let v = ok(&mut k, &invoice("PO-R1", 10, d(2026, 7, 2), "1", "32000"));
    assert_eq!(by_account(&v), amounts(&[("220900", "-32000"), ("270200", "30000"), ("602000", "2000")]));
    assert_eq!(on_order(&v, "MR-1"), amounts(&[("602000", "2000")]));
    assert_eq!(order_bal(&k, "MR-1"), dec("16000"));
    let st = ok(&mut k, &maint_settle("MR-1", d(2026, 7, 5)));
    assert_eq!(by_account(&st), amounts(&[("441400", "16000"), ("736600", "-16000")]));
    assert_eq!(stock_of(&k, SPN, "REF"), (dec("2"), dec("96000")));
    assert_eq!(order_bal(&k, "MR-1"), dec("0"));
}

#[test]
fn maintenance_074_075_refurbishment_at_standard_price() {
    let mut k = maint_kernel();
    // Standard prices by condition: worn 10,000, refurbished 25,000 (new 1,00,000).
    for (t, p) in [("REP", "10000"), ("REF", "25000")] {
        ok(&mut k, &Request::PriceChange(PriceChange { date: d(2026, 6, 1), material: s(SPN_STD), plant: format!("P1#{t}"), price: dec(p) }));
    }
    entry(&mut k, d(2026, 6, 1), SPN_STD, "REP", "2", "20000");
    let mut o = create("MR-2", "MR", Some("P1-WS"), d(2026, 6, 15));
    o.refurbishment = Some(refurb(SPN_STD));
    new_order(&mut k, o);
    release(&mut k, Obj::order("MR-2"), d(2026, 6, 15));
    let i = ok(&mut k, &issue("MR-2", d(2026, 6, 16), SPN_STD, "REP", "2"));
    assert_eq!(by_account(&i), amounts(&[("441400", "-20000"), ("510900", "20000")]));
    // 10 h x 800 = 8,000 and outside repair 30,000: order 58,000.
    ok(&mut k, &confirm("MR-2", d(2026, 6, 20), "10"));
    ok(&mut k, &purchase("PO-R2", d(2026, 6, 16), vec![order_line(10, "602000", "MR-2", "1", "30000")]));
    ok(&mut k, &receive("PO-R2", 10, d(2026, 6, 25), "1"));
    assert_eq!(order_bal(&k, "MR-2"), dec("58000"));
    // MNT-074: both sets received at the standard 2 x 25,000 = 50,000.
    let r = ok(&mut k, &refurb_receipt("MR-2", d(2026, 6, 28), "2", true));
    assert_eq!(by_account(&r), amounts(&[("441400", "50000"), ("976600", "-50000")]));
    assert_eq!(stock_of(&k, SPN_STD, "REF"), (dec("2"), dec("50000")));
    assert_eq!(order_bal(&k, "MR-2"), dec("8000"));
    // MNT-075: at standard price the rest 8,000 is a price difference, stock unchanged.
    let st = ok(&mut k, &maint_settle("MR-2", d(2026, 7, 5)));
    assert_eq!(by_account(&st), amounts(&[("333300", "8000"), ("736600", "-8000")]));
    assert_eq!(stock_of(&k, SPN_STD, "REF"), (dec("2"), dec("50000")));
    assert_eq!(order_bal(&k, "MR-2"), dec("0"));
}

/// #225: at moving price the receipt from a refurbishment order is valued at the refurbished
/// type's own price, not at the order's cost. REF at 600 per set, order cost 900 for 1 set:
/// receipt 600 against the order, the remaining 300 settled later to stock by coverage, or to
/// price differences when no REF stock is left.
#[test]
fn issue_225_refurb_receipt_at_refurbished_price() {
    for covered in [true, false] {
        let mut k = maint_kernel();
        entry(&mut k, d(2026, 6, 1), SPN, "REP", "1", "100");
        let mut o = create("MR-3", "MR", Some("P1-WS"), d(2026, 6, 15));
        o.refurbishment = Some(refurb(SPN));
        new_order(&mut k, o);
        release(&mut k, Obj::order("MR-3"), d(2026, 6, 15));
        // Worn set 100 + 1 fitter hour 800 = order cost 900.
        ok(&mut k, &issue("MR-3", d(2026, 6, 16), SPN, "REP", "1"));
        ok(&mut k, &confirm("MR-3", d(2026, 6, 20), "1"));
        assert_eq!(order_bal(&k, "MR-3"), dec("900"));
        // No REF stock and no REF price yet: nothing to value the receipt at.
        let e = refused(&mut k, &refurb_receipt("MR-3", d(2026, 6, 26), "1", true));
        assert_eq!(maint_refusal(e), (s("MR-3"), "the refurbished valuation type has no price to value the receipt"));
        entry(&mut k, d(2026, 6, 27), SPN, "REF", "1", "600");
        // Receipt at the REF moving price 600, not at the order cost 900.
        let r = ok(&mut k, &refurb_receipt("MR-3", d(2026, 6, 28), "1", true));
        assert_eq!(by_account(&r), amounts(&[("441400", "600"), ("976600", "-600")]));
        assert_eq!(on_order(&r, "MR-3"), amounts(&[("976600", "-600")]));
        assert_eq!(stock_of(&k, SPN, "REF"), (dec("2"), dec("1200")));
        assert_eq!(order_bal(&k, "MR-3"), dec("300"));
        tech_complete(&mut k, "MR-3", d(2026, 6, 30));
        if !covered {
            // Both REF sets go to a breakdown order before settlement: no stock to cover.
            new_order(&mut k, create("MO-1", "MB", Some("EQ-HBM-01"), d(2026, 7, 1)));
            release(&mut k, Obj::order("MO-1"), d(2026, 7, 1));
            ok(&mut k, &issue("MO-1", d(2026, 7, 2), SPN, "REF", "2"));
        }
        let st = ok(&mut k, &maint_settle("MR-3", d(2026, 7, 5)));
        if covered {
            assert_eq!(by_account(&st), amounts(&[("441400", "300"), ("736600", "-300")]));
            assert_eq!(stock_of(&k, SPN, "REF"), (dec("2"), dec("1500")));
        } else {
            assert_eq!(by_account(&st), amounts(&[("333300", "300"), ("736600", "-300")]));
            assert_eq!(stock_of(&k, SPN, "REF"), (dec("0"), dec("0")));
        }
        assert_eq!(order_bal(&k, "MR-3"), dec("0"));
    }
}
