//! materials, assets as account assignment (the materials spec MAT-017, MAT-038): receipt for an
//! asset purchase order (valuated: asset at receipt; non-valuated: asset at invoice) and the
//! issue of own material to an asset. The company is the asset test company (`assets::sample`):
//! plant and machinery account 140710, asset GR/IR 270400, stock 441400.

#[path = "assets_support/mod.rs"]
mod support;

use ledger_kernel::logistics::{LogisticsRequest, StockType};
use ledger_kernel::materials_assign::{AssignedMovement, Consumption};
use ledger_kernel::stock_types::StockMovement;
use ledger_kernel::{GoodsMovement, MovementKind, MovementType};
use support::*;

fn kernel_with_stock() -> Kernel {
    let mut k = kernel(&[("A1", ax::machine("Press line")), ("A2", ax::machine("Conveyor"))]);
    k.config.movement_types.insert(
        s("GI_ASSET"),
        MovementType {
            description: s("Issue to asset"),
            kind: MovementKind::Issue,
            modifier: Some(s("CONS")),
            reason_required: false,
            account_override_allowed: false,
            cost_center_required: false,
        },
    );
    // 10 plates at 1,200 = 12,000.
    ok_req(
        &mut k,
        Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date: d(2026, 8, 1),
            material: s("M-100"),
            plant: s("P1"),
            quantity: dec("10"),
            value: Some(dec("12000")),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    );
    k
}

fn to_asset(asset: &str, date: Date, qty: &str) -> Request {
    Request::Logistics(LogisticsRequest::Assigned(Box::new(AssignedMovement {
        movement: StockMovement {
            movement_type: s("GI_ASSET"),
            date,
            material: s("M-100"),
            plant: s("P1"),
            quantity: dec(qty),
            storage_location: None,
            stock_type: StockType::Unrestricted,
            to_storage_location: None,
            to_stock_type: None,
            to_plant: None,
            value: None,
            cost_center: None,
            account: None,
            reason: None,
        },
        object: Consumption::Asset(s(asset)),
    })))
}

#[test]
fn materials_017_receipt_for_an_asset_order_valuated_and_non_valuated() {
    let mut k = kernel_with_stock();
    // Valuated receipt: asset 5,00,000 Dr / asset GR/IR 5,00,000 Cr.
    let gr = ok(
        &mut k,
        AssetRequest::GoodsReceipt(AssetGoodsReceipt {
            po: s("PO-A1"),
            asset: s("A1"),
            date: d(2026, 8, 15),
            quantity: dec("1"),
            amount: dec("500000"),
            currency: s("INR"),
        }),
    );
    assert_eq!(lines(&gr), want(&[("140710", "500000"), ("270400", "-500000")]));
    // Invoice 5,10,000: GR/IR cleared at 5,00,000, the 10,000 difference to the asset.
    let inv = AssetInvoice {
        po: s("PO-A1"),
        asset: s("A1"),
        date: d(2026, 8, 20),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        quantity: dec("1"),
        amount: dec("510000"),
        currency: s("INR"),
        valuated_receipt: true,
        tax: vec![],
        reference: Some(s("INV-17")),
    };
    let doc = ok(&mut k, AssetRequest::Invoice(inv.clone()));
    assert_eq!(lines(&doc), want(&[("270400", "500000"), ("140710", "10000"), ("220900", "-510000")]));
    assert_eq!(reg(&k, "A1", "01").cost, dec("510000"));
    // Non-valuated receipt: nothing at receipt, the invoice of 3,00,000 capitalises.
    let doc =
        ok(&mut k, AssetRequest::Invoice(AssetInvoice { po: s("PO-A2"), asset: s("A2"), amount: dec("300000"), valuated_receipt: false, ..inv }));
    assert_eq!(lines(&doc), want(&[("140710", "300000"), ("220900", "-300000")]));
    assert_eq!(reg(&k, "A2", "01").cost, dec("300000"));
}

#[test]
fn materials_038_issue_of_own_material_to_an_asset() {
    let mut k = kernel_with_stock();
    // 3 plates at 1,200 = 3,600 capitalised on A1, stock credited, no consumption.
    let doc = ok_req(&mut k, to_asset("A1", d(2026, 8, 10), "3"));
    assert_eq!(lines(&doc), want(&[("140710", "3600"), ("441400", "-3600")]));
    assert_eq!(reg(&k, "A1", "01").cost, dec("3600"));
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("8400"));
    assert_eq!(k.state.stock_of("M-100", "P1").quantity, dec("7"));
    // Unknown asset refused; not more than the stock.
    assert!(matches!(k.execute(&to_asset("A9", d(2026, 8, 10), "1")), Err(Rejection::Asset(_))));
    assert!(matches!(k.execute(&to_asset("A1", d(2026, 8, 10), "8")), Err(Rejection::InsufficientStock { .. })));
    // Reversal takes the value off the asset and puts the plates back.
    let rev = ok_req(&mut k, Request::Reversal(ledger_kernel::Reversal { document: doc.number.clone(), date: d(2026, 8, 11), reason: s("02") }));
    assert_eq!(lines(&rev), want(&[("140710", "-3600"), ("441400", "3600")]));
    assert_eq!(reg(&k, "A1", "01").cost, Decimal::ZERO);
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("12000"));
}
