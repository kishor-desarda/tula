//! Test company for the plant-maintenance tests of part C (the maintenance spec:
//! refurbishment, external services, budget, commitments, cost reports): the controlling test
//! company plus the maintenance cost centre CC-MAINT (activity FIT, 800 INR per fitter hour),
//! the machine shop CC-MACH, the boring mill EQ-HBM-01 (equipment on CC-MACH), the spare-part
//! workshop P1-WS (CC-MAINT) and the spindle bearing sets M-SPN-01 (moving price) and
//! M-SPN-02 (standard price), both valued by condition: NEW, REF (refurbished) and REP (to be
//! repaired). Outside repair services post to 602000; all in INR, April-March year.
#![allow(dead_code)]

use crate::controlling_common::*;
use ledger_kernel::controlling::{ActivityPrice, ActivityType, CostCenterLink, CostElement, ElementCategory, Obj, StatusAction};
use ledger_kernel::inventory_state::SplitValuation;
use ledger_kernel::logistics::*;
use ledger_kernel::maint::*;
use ledger_kernel::po_invoice::*;
use ledger_kernel::po_receipt::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub const SPN: &str = "M-SPN-01";
pub const SPN_STD: &str = "M-SPN-02";

pub fn maint_cfg() -> Config {
    let mut c = cfg();
    for (no, name) in [("602000", "External repair services"), ("601000", "Recoveries from vendors")] {
        let mut a = Account::new(name, AccountKind::Gl, false);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s(no), a);
        c.controlling.cost_elements.insert(s(no), CostElement { name: s(name), category: ElementCategory::Primary });
    }
    for cc in ["CC-MAINT", "CC-MACH"] {
        c.controlling.cost_centers.insert(s(cc), CostCenterLink { profit_center: Some(s("PC1")), segment: Some(s("SEG1")), lock_secondary: false });
    }
    c.controlling.activity_types.insert(s("FIT"), ActivityType { description: s("Fitter hour"), element: s("943000") });
    c.controlling.activity_prices.push(ActivityPrice { cost_center: s("CC-MAINT"), activity: s("FIT"), fiscal_year: 2026, price: dec("800") });
    c.materials.insert(
        s(SPN),
        Material { description: s("Spindle bearing set"), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None },
    );
    c.materials.insert(
        s(SPN_STD),
        Material {
            description: s("Roll bearing set"),
            valuation_class: s("RAW"),
            price_control: PriceControl::Standard,
            standard_price: Some(dec("100000")),
        },
    );
    for m in [SPN, SPN_STD] {
        c.inventory
            .split
            .insert(s(m), SplitValuation { types: [(s("NEW"), None), (s("REF"), None), (s("REP"), None)].into_iter().collect(), batch: false });
    }
    c.movement_types.insert(
        s("101M"),
        MovementType {
            description: s("Receipt from maintenance order"),
            kind: MovementKind::Receipt,
            modifier: Some(s("ORDER")),
            reason_required: false,
            account_override_allowed: false,
            cost_center_required: false,
        },
    );
    let mut m = MaintConfig::default();
    m.objects.insert(
        s("P1-WS"),
        TechnicalObject {
            kind: ObjectKind::Location,
            description: s("Spare-part workshop"),
            cost_center: Some(s("CC-MAINT")),
            profit_center: Some(s("PC1")),
            ..TechnicalObject::default()
        },
    );
    m.objects.insert(
        s("EQ-HBM-01"),
        TechnicalObject {
            kind: ObjectKind::Equipment,
            description: s("Horizontal boring mill"),
            cost_center: Some(s("CC-MACH")),
            profit_center: Some(s("PC1")),
            warranty: Some(Warranty { vendor: s("V-1"), until: d(2027, 3, 31) }),
            ..TechnicalObject::default()
        },
    );
    for (id, desc, kind) in [("MB", "Breakdown", MaintKind::Breakdown), ("MR", "Refurbishment", MaintKind::Refurbishment)] {
        m.order_types
            .insert(s(id), OrderType { description: s(desc), kind, settlement_profile: s("SP"), costing_sheet: None, budget_profile: Some(s("B1")) });
    }
    m.movements = Some(MaintMovements { issue: s("GI_ORDER"), ret: s("GR_ORDER"), receipt: Some(s("101M")) });
    m.categories =
        [(s("510900"), ValueCategory::Material), (s("943000"), ValueCategory::Labour), (s("602000"), ValueCategory::Service)].into_iter().collect();
    c.maint = m;
    c
}

pub fn maint_kernel() -> Kernel {
    Kernel::new(maint_cfg())
}

pub fn mreq(r: MaintRequest) -> Request {
    Request::Maint(Box::new(r))
}

/// Initial stock of a valuation type (movement 561).
pub fn entry(k: &mut Kernel, date: Date, material: &str, vtype: &str, qty: &str, value: &str) -> Document {
    ok(
        k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date,
            material: s(material),
            plant: format!("{PLANT}#{vtype}"),
            quantity: dec(qty),
            value: Some(dec(value)),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    )
}

/// Quantity and value of a valuation type.
pub fn stock_of(k: &Kernel, material: &str, vtype: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of(material, &format!("{PLANT}#{vtype}"));
    (b.quantity, b.local)
}

pub fn create(order: &str, order_type: &str, object: Option<&str>, date: Date) -> OrderCreate {
    OrderCreate {
        order: s(order),
        order_type: s(order_type),
        activity: if order_type == "MR" { Activity::Refurbishment } else { Activity::Breakdown },
        object: object.map(s),
        date,
        description: format!("Order {order}"),
        ..OrderCreate::default()
    }
}

pub fn refurb(material: &str) -> Refurbishment {
    Refurbishment { material: s(material), plant: s(PLANT), issue_type: s("REP"), receipt_type: s("REF") }
}

pub fn fitter(hours: &str) -> Operation {
    Operation { cost_center: s("CC-MAINT"), activity: s("FIT"), hours: dec(hours) }
}

pub fn component(material: &str, vtype: &str, qty: &str) -> Component {
    Component { material: s(material), plant: format!("{PLANT}#{vtype}"), quantity: dec(qty) }
}

pub fn outside(text: &str, amount: &str) -> Service {
    Service { text: s(text), amount: dec(amount), material: false, operation: true }
}

pub fn new_order(k: &mut Kernel, o: OrderCreate) -> Document {
    ok(k, &mreq(MaintRequest::Order(Box::new(o))))
}

pub fn issue(order: &str, date: Date, material: &str, vtype: &str, qty: &str) -> Request {
    mreq(MaintRequest::Issue(ComponentMove {
        order: s(order),
        date,
        material: s(material),
        plant: format!("{PLANT}#{vtype}"),
        quantity: dec(qty),
        equipment: None,
    }))
}

pub fn give_back(order: &str, date: Date, material: &str, vtype: &str, qty: &str) -> Request {
    mreq(MaintRequest::Return(ComponentMove {
        order: s(order),
        date,
        material: s(material),
        plant: format!("{PLANT}#{vtype}"),
        quantity: dec(qty),
        equipment: None,
    }))
}

pub fn confirm(order: &str, date: Date, hours: &str) -> Request {
    mreq(MaintRequest::Confirm(Box::new(Confirm {
        order: s(order),
        date,
        cost_center: s("CC-MAINT"),
        activity: s("FIT"),
        hours: dec(hours),
        final_confirmation: false,
        components: vec![],
    })))
}

pub fn refurb_receipt(order: &str, date: Date, qty: &str, last: bool) -> Request {
    mreq(MaintRequest::RefurbReceipt(RefurbReceipt { order: s(order), date, quantity: dec(qty), last }))
}

pub fn maint_settle(order: &str, date: Date) -> Request {
    mreq(MaintRequest::Settle(MaintSettle { order: s(order), date, full: false, derecognise: None }))
}

pub fn tech_complete(k: &mut Kernel, order: &str, date: Date) -> Document {
    ok(k, &status(Obj::order(order), date, StatusAction::TechnicallyComplete))
}

pub fn maint_refusal(e: Rejection) -> (String, &'static str) {
    match e {
        Rejection::Maint { key, reason } => (key, reason),
        other => panic!("not a maintenance rejection: {other:?}"),
    }
}

// ---------------------------------------------------------------- purchasing

/// Purchase-order line without material, assigned to a maintenance order on `account`.
pub fn order_line(item: u32, account: &str, order: &str, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        item,
        category: ItemCategory::Standard,
        material: None,
        plant: s(PLANT),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        quantity: dec(qty),
        unit: None,
        price: dec(price),
        price_unit: None,
        price_uom: None,
        account_assignment: Some(AccountAssignment { account: Some(s(account)), cost_center: None, object: Some(s(order)) }),
        goods_receipt: true,
        gr_non_valuated: false,
        gr_based: false,
        free_of_charge: false,
        returns_item: false,
        over_tolerance_pct: None,
        under_tolerance_pct: None,
        unlimited_over: false,
        delivery_completed: false,
        delivery_date: None,
        estimated_price: false,
        conditions: vec![],
        limit: None,
        tax_code: None,
        components: vec![],
        supplying_plant: None,
    }
}

pub fn purchase(po: &str, date: Date, lines: Vec<OrderLine>) -> Request {
    Request::Logistics(LogisticsRequest::PurchaseOrder(Box::new(PurchaseOrder {
        po: s(po),
        date,
        vendor: s("V-1"),
        vendor_account: s("220900"),
        currency: s("INR"),
        fixed_rate: None,
        terms: None,
        validity: None,
        lines,
    })))
}

pub fn receive(po: &str, item: u32, date: Date, qty: &str) -> Request {
    Request::Logistics(LogisticsRequest::Receipt(Box::new(OrderReceipt {
        date,
        delivery_note: None,
        bill_of_lading: None,
        text: None,
        lines: vec![ReceiptLine {
            po: s(po),
            item,
            quantity: dec(qty),
            unit: None,
            action: ReceiptAction::Receipt,
            stock_type: None,
            storage_location: None,
            delivery_completed: false,
            receipt: None,
            reason: None,
        }],
    })))
}

pub fn invoice(po: &str, item: u32, date: Date, qty: &str, amount: &str) -> Request {
    Request::Logistics(LogisticsRequest::Invoice(Box::new(OrderInvoice {
        date,
        vendor: s("V-1"),
        vendor_account: s("220900"),
        currency: s("INR"),
        kind: InvoiceKind::Invoice,
        gross: None,
        reference: None,
        terms: None,
        text: None,
        translation_date: None,
        rate: None,
        lines: vec![InvoiceLine {
            po: s(po),
            item,
            quantity: dec(qty),
            unit: None,
            amount: dec(amount),
            receipt: None,
            condition: None,
            final_invoice: false,
            price_quantity: None,
            reduction: None,
            tax_code: None,
        }],
        gl_lines: vec![],
        material_lines: vec![],
        delivery_note: None,
        unplanned_cost: None,
        manual_block: false,
        random: None,
        down_payments: vec![],
    })))
}

/// Order lines (with an order as cost object) of a document by account.
pub fn on_order(doc: &Document, order: &str) -> BTreeMap<String, Decimal> {
    let mut m = BTreeMap::new();
    for l in doc.lines.iter().filter(|l| l.controlling.as_ref().and_then(|c| c.order.as_deref()) == Some(order)) {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m
}

pub fn order_bal(k: &Kernel, order: &str) -> Decimal {
    obj_bal(k, &Obj::order(order))
}
