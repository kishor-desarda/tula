//! Set-up for the second-half materials tests (packages 6-13 of the materials spec): the
//! first half's company (`materials_common`) plus liability accounts, consignment and pipeline
//! prices, a sales-order stock class, a subcontracted part and a pipeline material. Every
//! expected number in the tests is worked out by hand in a comment.
#![allow(dead_code)]

use super::materials_common::*;
use ledger_kernel::logistics::*;
use ledger_kernel::inventory_state::SpecialPrice;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::*;
use ledger_kernel::*;

pub fn cfg_b() -> Config {
    let mut c = cfg();
    for (no, name) in [("274200", "Consignment liability"), ("274600", "Pipeline liability"), ("444200", "Sales-order stock")] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, true));
    }
    c.account_determination.push(AccountRule {
        key: AutoKey::Stock,
        valuation_class: Some(s("RAW_D")),
        account: s("444200"),
        credit_account: None,
        modifier: None,
    });
    c.materials.insert(
        s("M-600"),
        Material {
            description: s("Machined plate (subcontracted)"),
            valuation_class: s("SEMI"),
            price_control: PriceControl::Moving,
            standard_price: None,
        },
    );
    c.materials.insert(
        s("M-700"),
        Material {
            description: s("Electric power (kWh, pipeline)"),
            valuation_class: s("RAW"),
            price_control: PriceControl::Moving,
            standard_price: None,
        },
    );
    c.inventory.consignment_liability_account = Some(s("274200"));
    c.inventory.pipeline_liability_account = Some(s("274600"));
    let price = |vendor: &str, mat: &str, p: &str, pipeline: bool| SpecialPrice {
        vendor: s(vendor),
        material: s(mat),
        plant: None,
        price: dec(p),
        currency: None,
        valid_from: nov(1),
        pipeline,
    };
    c.inventory.special_prices = vec![price("V-1", "M-200", "1500", false), price("V-1", "M-400", "12", false), price("V-1", "M-700", "8", true)];
    // A later consignment price for bearings.
    c.inventory.special_prices.push(SpecialPrice { valid_from: nov(20), ..price("V-1", "M-200", "1600", false) });
    c.inventory.sales_order_classes.insert(s("M-300"), s("RAW_D"));
    c
}

pub fn kb() -> Kernel {
    Kernel::new(cfg_b())
}

pub fn sp(action: SpecialAction, kind: SpecialKind, owner: &str, date: Date, mat: &str, qty: &str) -> SpecialMovement {
    SpecialMovement {
        action,
        special: kind,
        owner: s(owner),
        date,
        material: s(mat),
        plant: s("P1"),
        quantity: dec(qty),
        movement_type: None,
        storage_location: None,
        stock_type: StockType::Unrestricted,
        cost_center: None,
        account: None,
        reason: None,
        value: None,
        reference: None,
    }
}

pub fn sp_req(m: SpecialMovement) -> Request {
    Request::Logistics(LogisticsRequest::Special(Box::new(m)))
}

pub fn sp_with(
    action: SpecialAction,
    kind: SpecialKind,
    owner: &str,
    date: Date,
    mat: &str,
    qty: &str,
    f: impl FnOnce(&mut SpecialMovement),
) -> Request {
    let mut m = sp(action, kind, owner, date, mat, qty);
    f(&mut m);
    sp_req(m)
}

/// Bucket of a special stock in plant P1 (no storage location, unrestricted).
pub fn special(k: &Kernel, mat: &str, kind: SpecialKind, owner: &str) -> rust_decimal::Decimal {
    let key = StockKey { special: s(kind.code()), owner: s(owner), ..StockKey::new(mat, "P1", "", StockType::Unrestricted) };
    k.state.logistics.bucket(&k.state, &key)
}

pub fn settle(date: Date, vendor: &str, f: impl FnOnce(&mut SpecialSettlement)) -> Request {
    let mut x = SpecialSettlement {
        date,
        vendor: s(vendor),
        vendor_account: s("220900"),
        up_to: None,
        kind: None,
        invoice_amount: None,
        reference: None,
        terms: None,
    };
    f(&mut x);
    Request::Logistics(LogisticsRequest::SpecialSettlement(Box::new(x)))
}
