//! materials, package 6: special stocks (the materials spec MAT-007, 045, 057, 058, 062..071,
//! 073, 074). The audit runs after every step: buckets add up, liability accounts equal the
//! open withdrawals, stock accounts equal the valuation records (by their own class).

mod materials_b_common;
mod materials_common;
use ledger_kernel::inventory_state::SettleKind;
use ledger_kernel::logistics::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{Component, SpecialAction as A, SpecialKind as K, SubcontractAdjustment};
use ledger_kernel::*;
use materials_b_common::*;
use materials_common::*;
use LineRole as L;

fn withdraw(date: Date, mat: &str, qty: &str) -> Request {
    sp_with(A::Issue, K::Consignment, "V-1", date, mat, qty, |m| {
        m.movement_type = Some(s("GI_CC"));
        m.cost_center = Some(s("CC-200"));
    })
}

#[test]
fn materials_062_063_064_consignment_worked_example() {
    let mut k = kb();
    // Consignment receipt of 100 bearings: quantity only, no value, no liability.
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "100")));
    assert!(r.lines.is_empty());
    assert_eq!(special(&k, "M-200", K::Consignment, "V-1"), dec("100"));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("0"), dec("0")));
    // Withdrawal of 10 to CC-200 at the consignment price 1,500: 15,000 owed to the vendor.
    let w1 = ok(&mut k, &withdraw(nov(5), "M-200", "10"));
    same(&w1, vec![row(L::Offsetting, "510900", "15000"), row(L::SpecialLiability, "274200", "-15000")]);
    assert_eq!(special(&k, "M-200", K::Consignment, "V-1"), dec("90"));
    // From 20 Nov the price is 1,600: 5 x 1,600 = 8,000.
    let w2 = ok(&mut k, &withdraw(nov(21), "M-200", "5"));
    same(&w2, vec![row(L::Offsetting, "510900", "8000"), row(L::SpecialLiability, "274200", "-8000")]);
    assert_eq!(bal(&k, "274200"), dec("-23000"));
    // Settlement up to 10 Nov: the first withdrawal only (self-billing document).
    let st1 = ok(&mut k, &settle(nov(30), "V-1", |x| x.up_to = Some(nov(10))));
    same(&st1, vec![row(L::SpecialLiability, "274200", "15000"), row(L::Vendor, "220900", "-15000")]);
    assert_eq!(bal(&k, "274200"), dec("-8000"));
    assert_eq!(k.state.logistics.inventory.withdrawals.len(), 1);
    // A settled withdrawal cannot be reversed; the settlement can, which reopens it.
    assert!(matches!(no(&mut k, &reverse(nov(30), &w1)), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(nov(30), &st1));
    assert_eq!(k.state.logistics.inventory.withdrawals.len(), 2);
    // Settle everything: 23,000.
    let st2 = ok(&mut k, &settle(de(1), "V-1", |_| {}));
    same(&st2, vec![row(L::SpecialLiability, "274200", "23000"), row(L::Vendor, "220900", "-23000")]);
    assert_eq!(bal(&k, "274200"), dec("0"));
    assert_eq!(bal(&k, "220900"), dec("-23000"));
    // Nothing left to settle.
    assert!(matches!(no(&mut k, &settle(de(2), "V-1", |_| {})), Rejection::NothingToClear));
}

#[test]
fn materials_058_withdrawal_into_own_stock() {
    let mut k = kb();
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "10")));
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-400", "10")));
    // Moving price: own stock takes the consignment price, 4 x 1,500 = 6,000.
    let a = ok(&mut k, &sp_req(sp(A::FromSpecial, K::Consignment, "V-1", nov(5), "M-200", "4")));
    same(&a, vec![row(L::Stock, "441400", "6000"), row(L::SpecialLiability, "274200", "-6000")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("4"), dec("6000")));
    assert_eq!(special(&k, "M-200", K::Consignment, "V-1"), dec("6"));
    // Standard price 10, consignment price 12: 5 units = stock 50, price difference 10.
    let b = ok(&mut k, &sp_req(sp(A::FromSpecial, K::Consignment, "V-1", nov(5), "M-400", "5")));
    same(&b, vec![row(L::Stock, "441400", "50"), row(L::PriceDifference, "333300", "10"), row(L::SpecialLiability, "274200", "-60")]);
    // Reversal mirrors it and removes the open withdrawal.
    ok(&mut k, &reverse(nov(6), &b));
    assert_eq!(k.state.logistics.inventory.withdrawals.len(), 1);
    assert_eq!(special(&k, "M-400", K::Consignment, "V-1"), dec("10"));
}

#[test]
fn materials_065_settlement_with_the_vendors_invoice() {
    let mut k = kb();
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "20")));
    ok(&mut k, &withdraw(nov(5), "M-200", "10"));
    // The vendor bills 15,300 for withdrawals worth 15,000: 300 to price differences.
    let x = ok(
        &mut k,
        &settle(nov(30), "V-1", |x| {
            x.invoice_amount = Some(dec("15300"));
            x.reference = Some(s("CONS-11"));
        }),
    );
    same(&x, vec![row(L::SpecialLiability, "274200", "15000"), row(L::PriceDifference, "333300", "300"), row(L::Vendor, "220900", "-15300")]);
    assert_eq!(x.reference.as_deref(), Some("CONS-11"));
}

#[test]
fn materials_066_pipeline_withdrawal_and_settlement() {
    let mut k = kb();
    // 1,000 kWh at 8: consumption 8,000 against the pipeline liability; no stock at all.
    let w = ok(
        &mut k,
        &sp_with(A::Issue, K::Pipeline, "V-1", nov(30), "M-700", "1000", |m| {
            m.movement_type = Some(s("GI_CC"));
            m.cost_center = Some(s("CC-200"));
        }),
    );
    same(&w, vec![row(L::Offsetting, "510900", "8000"), row(L::SpecialLiability, "274600", "-8000")]);
    assert_eq!(stock(&k, "M-700", "P1"), (dec("0"), dec("0")));
    // Pipeline stock is never received.
    assert!(matches!(no(&mut k, &sp_req(sp(A::Receipt, K::Pipeline, "V-1", nov(30), "M-700", "1"))), Rejection::StockRule { .. }));
    let x = ok(&mut k, &settle(de(1), "V-1", |x| x.kind = Some(SettleKind::Pipeline)));
    same(&x, vec![row(L::SpecialLiability, "274600", "8000"), row(L::Vendor, "220900", "-8000")]);
}

fn subcontract_order(k: &mut Kernel, per: &str) {
    let line = with_line(ol(10, "M-600", "1", "4000"), |l| {
        l.category = ItemCategory::Subcontracting;
        l.components = vec![Component { material: s("M-100"), quantity: dec(per), plant: None }];
    });
    ok(k, &po("PO-700", nov(1), vec![line]));
}

#[test]
fn materials_067_068_070_subcontracting_worked_example() {
    let mut k = kb();
    initial(&mut k, nov(1), "M-100", "8", "9600");
    // 8 plates provided to the subcontractor: still ours and valued, no posting.
    let p = ok(&mut k, &sp_req(sp(A::ToSpecial, K::AtVendor, "V-1", nov(2), "M-100", "8")));
    assert!(p.lines.is_empty());
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("8"));
    assert_eq!(bucket(&k, "M-100", "", StockType::Unrestricted), dec("0"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9600")));
    // Stock at the vendor cannot be issued from our warehouse.
    let gi = Request::GoodsMovement(GoodsMovement {
        movement_type: s("GI_CC"),
        date: nov(2),
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec("1"),
        value: None,
        cost_center: Some(s("CC-200")),
        account: None,
        to_plant: None,
        reason: None,
    });
    assert!(matches!(no(&mut k, &gi), Rejection::InsufficientStock { .. }));
    // Receipt of the machined part: part = components 9,600 + service 4,000.
    subcontract_order(&mut k, "8");
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-700", 10, "1")]));
    same(&g, vec![row(L::Stock, "840300", "13600"), row(L::Stock, "441400", "-9600"), row(L::GrIr, "270200", "-4000")]);
    assert_eq!(stock(&k, "M-600", "P1"), (dec("1"), dec("13600")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("0"));
    // Service invoice 4,200 with the part on hand: the variance goes to the part.
    let i = ok(&mut k, &iv(nov(4), vec![il("PO-700", 10, "1", "4200")]));
    same(&i, vec![row(L::GrIr, "270200", "4000"), row(L::Stock, "840300", "200"), row(L::Vendor, "220900", "-4200")]);
    assert_eq!(stock(&k, "M-600", "P1"), (dec("1"), dec("13800")));
    // A subcontract receipt is corrected by reversing it: components go back to the vendor.
    assert!(matches!(
        no(&mut k, &gr(nov(5), vec![rl_with(rl("PO-700", 10, "1"), |l| l.action = ledger_kernel::po_receipt::ReceiptAction::Return)])),
        Rejection::OrderLineRule { .. }
    ));
}

#[test]
fn materials_068_receipt_needs_the_components_at_the_vendor() {
    let mut k = kb();
    initial(&mut k, nov(1), "M-100", "8", "9600");
    subcontract_order(&mut k, "8");
    // Nothing provided yet.
    assert!(matches!(no(&mut k, &gr(nov(3), vec![rl("PO-700", 10, "1")])), Rejection::InsufficientStock { .. }));
    ok(&mut k, &sp_req(sp(A::ToSpecial, K::AtVendor, "V-1", nov(2), "M-100", "8")));
    let g = ok(&mut k, &gr(nov(3), vec![rl("PO-700", 10, "1")]));
    // Reversal: the part leaves, the components return to the vendor's stock.
    ok(&mut k, &reverse(nov(3), &g));
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("8"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("8"), dec("9600")));
    assert_eq!(stock(&k, "M-600", "P1"), (dec("0"), dec("0")));
}

#[test]
fn materials_069_subsequent_adjustment_of_components() {
    let mut k = kb();
    initial(&mut k, nov(1), "M-100", "10", "12000");
    ok(&mut k, &sp_req(sp(A::ToSpecial, K::AtVendor, "V-1", nov(2), "M-100", "9")));
    subcontract_order(&mut k, "8");
    ok(&mut k, &gr(nov(3), vec![rl("PO-700", 10, "1")]));
    let adj = |qty: &str| {
        Request::Logistics(LogisticsRequest::SubcontractAdjustment(SubcontractAdjustment {
            date: nov(4),
            po: s("PO-700"),
            item: 10,
            component: s("M-100"),
            quantity: dec(qty),
        }))
    };
    // One plate more was used: 1,200 from the vendor's stock to the part (fully on hand).
    let a = ok(&mut k, &adj("1"));
    same(&a, vec![row(L::Stock, "441400", "-1200"), row(L::Stock, "840300", "1200")]);
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("0"));
    assert_eq!(stock(&k, "M-600", "P1"), (dec("1"), dec("14800")));
    // And one less after all: back to the vendor's stock at the current price 1,200.
    let b = ok(&mut k, &adj("-1"));
    same(&b, vec![row(L::Stock, "441400", "1200"), row(L::Stock, "840300", "-1200")]);
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("1"));
    assert_eq!(stock(&k, "M-600", "P1"), (dec("1"), dec("13600")));
}

#[test]
fn materials_071_return_and_scrap_at_the_subcontractor() {
    let mut k = kb();
    initial(&mut k, nov(1), "M-100", "5", "6000");
    ok(&mut k, &sp_req(sp(A::ToSpecial, K::AtVendor, "V-1", nov(2), "M-100", "5")));
    // 2 come back: quantity only.
    let r = ok(&mut k, &sp_req(sp(A::FromSpecial, K::AtVendor, "V-1", nov(3), "M-100", "2")));
    assert!(r.lines.is_empty());
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("3"));
    // 1 is scrapped at the vendor: valued issue from plant stock.
    let x = ok(
        &mut k,
        &sp_with(A::Issue, K::AtVendor, "V-1", nov(4), "M-100", "1", |m| {
            m.movement_type = Some(s("GI_SCRAP"));
            m.reason = Some(s("lost at vendor"));
            m.cost_center = Some(s("CC-100"));
        }),
    );
    same(&x, vec![row(L::Offsetting, "516300", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("2"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("4"), dec("4800")));
}

#[test]
fn materials_073_returnable_packaging_from_the_vendor() {
    let mut k = kb();
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::PackagingFromVendor, "V-1", nov(2), "M-200", "20")));
    assert!(r.lines.is_empty());
    assert_eq!(special(&k, "M-200", K::PackagingFromVendor, "V-1"), dec("20"));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("0"), dec("0")));
    let x = ok(&mut k, &sp_req(sp(A::Issue, K::PackagingFromVendor, "V-1", nov(9), "M-200", "20")));
    assert!(x.lines.is_empty());
    assert!(matches!(no(&mut k, &sp_req(sp(A::Issue, K::PackagingFromVendor, "V-1", nov(9), "M-200", "1"))), Rejection::InsufficientStock { .. }));
}

#[test]
fn materials_007_057_074_sales_order_stock() {
    let mut k = kb();
    let so_key = "P1|SO|SO-1/10";
    initial(&mut k, nov(1), "M-300", "10", "20000");
    // 4 housings assigned to sales order SO-1 item 10: own valuation record, own class 3050.
    let t = ok(&mut k, &sp_req(sp(A::ToSpecial, K::SalesOrder, "SO-1/10", nov(2), "M-300", "4")));
    same(&t, vec![row(L::Stock, "840300", "-8000"), row(L::Stock, "444200", "8000")]);
    assert_eq!(stock(&k, "M-300", so_key), (dec("4"), dec("8000")));
    assert_eq!(stock(&k, "M-300", "P1"), (dec("6"), dec("12000")));
    // Issue 1 from the order's stock.
    let i = ok(
        &mut k,
        &sp_with(A::Issue, K::SalesOrder, "SO-1/10", nov(3), "M-300", "1", |m| {
            m.movement_type = Some(s("GI_CC"));
            m.cost_center = Some(s("CC-200"));
        }),
    );
    same(&i, vec![row(L::Offsetting, "510900", "2000"), row(L::Stock, "444200", "-2000")]);
    // 1 back to own stock.
    let b = ok(&mut k, &sp_req(sp(A::FromSpecial, K::SalesOrder, "SO-1/10", nov(3), "M-300", "1")));
    same(&b, vec![row(L::Stock, "444200", "-2000"), row(L::Stock, "840300", "2000")]);
    // Purchased for the order: the order line's plant is the order's valuation record.
    ok(&mut k, &po("PO-710", nov(4), vec![with_line(ol(10, "M-300", "2", "2100"), |l| l.plant = s(so_key))]));
    let g = ok(&mut k, &gr(nov(5), vec![rl("PO-710", 10, "2")]));
    same(&g, vec![row(L::Stock, "444200", "4200"), row(L::GrIr, "270200", "-4200")]);
    assert_eq!(stock(&k, "M-300", so_key), (dec("4"), dec("8200")));
    // The invoice variance goes to the order's stock (4 on hand cover the 2 invoiced).
    let v = ok(&mut k, &iv(nov(6), vec![il("PO-710", 10, "2", "4400")]));
    same(&v, vec![row(L::GrIr, "270200", "4200"), row(L::Stock, "444200", "200"), row(L::Vendor, "220900", "-4400")]);
    assert_eq!(bal(&k, "444200"), dec("8400"));
    assert_eq!(bal(&k, "840300"), dec("14000"));
}

#[test]
fn materials_074_non_valuated_sales_order_stock() {
    let mut c = cfg_b();
    c.inventory.non_valuated_object_stock = true;
    let mut k = Kernel::new(c);
    // The cost is on the order already: receipt and issue move quantity only.
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::SalesOrder, "SO-2/10", nov(2), "M-300", "3")));
    assert!(r.lines.is_empty());
    assert_eq!(special(&k, "M-300", K::SalesOrder, "SO-2/10"), dec("3"));
    let i = ok(&mut k, &sp_req(sp(A::Issue, K::SalesOrder, "SO-2/10", nov(3), "M-300", "1")));
    assert!(i.lines.is_empty());
    assert_eq!(special(&k, "M-300", K::SalesOrder, "SO-2/10"), dec("2"));
    assert_eq!(stock(&k, "M-300", "P1"), (dec("0"), dec("0")));
    initial(&mut k, nov(1), "M-300", "1", "2000");
    assert!(matches!(no(&mut k, &sp_req(sp(A::ToSpecial, K::SalesOrder, "SO-2/10", nov(3), "M-300", "1"))), Rejection::StockRule { .. }));
}

#[test]
fn materials_045_initial_entry_into_special_stocks() {
    let mut k = kb();
    // Consignment: quantity only.
    let c = ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(1), "M-200", "50")));
    assert!(c.lines.is_empty());
    // Sales-order stock: with its own value, against the initial entry clearing.
    let e = ok(
        &mut k,
        &sp_with(A::Receipt, K::SalesOrder, "SO-3/10", nov(1), "M-300", "2", |m| {
            m.movement_type = Some(s("GR_INITIAL"));
            m.value = Some(dec("5000"));
        }),
    );
    same(&e, vec![row(L::Stock, "444200", "5000"), row(L::Offsetting, "278010", "-5000")]);
    assert_eq!(stock(&k, "M-300", "P1|SO|SO-3/10"), (dec("2"), dec("5000")));
    // Customer consignment from data migration: valued, inside plant stock.
    let w = ok(
        &mut k,
        &sp_with(A::Receipt, K::AtCustomer, "C-1", nov(1), "M-100", "3", |m| {
            m.movement_type = Some(s("GR_INITIAL"));
            m.value = Some(dec("3600"));
        }),
    );
    same(&w, vec![row(L::Stock, "441400", "3600"), row(L::Offsetting, "278010", "-3600")]);
    assert_eq!(special(&k, "M-100", K::AtCustomer, "C-1"), dec("3"));
    assert_eq!(bucket(&k, "M-100", "", StockType::Unrestricted), dec("0"));
}

#[test]
fn materials_063_refusals() {
    let mut k = kb();
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-100", "5")));
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "5")));
    // No consignment price for plates.
    assert!(matches!(no(&mut k, &withdraw(nov(5), "M-100", "1")), Rejection::StockRule { .. }));
    // More than the consignment stock.
    assert!(matches!(no(&mut k, &withdraw(nov(5), "M-200", "6")), Rejection::InsufficientStock { .. }));
    // Own stock is not moved into a vendor's consignment.
    assert!(matches!(no(&mut k, &sp_req(sp(A::ToSpecial, K::Consignment, "V-1", nov(5), "M-200", "1"))), Rejection::StockRule { .. }));
    // A withdrawal needs an issue movement type and its required fields.
    assert!(matches!(no(&mut k, &sp_req(sp(A::Issue, K::Consignment, "V-1", nov(5), "M-200", "1"))), Rejection::HeaderFieldRequired { .. }));
    let no_cc = sp_with(A::Issue, K::Consignment, "V-1", nov(5), "M-200", "1", |m| m.movement_type = Some(s("GI_CC")));
    assert!(matches!(no(&mut k, &no_cc), Rejection::HeaderFieldRequired { .. }));
}
