//! Test company of the plant-maintenance tests (the maintenance spec): the sample company
//! with asset accounting, controlling (cost types, cost centres, fitter hour 800 INR/h),
//! technical objects (functional locations P1-MACH-01 / P1-ASSY-02, horizontal boring mill
//! EQ-HBM-01 on asset A-1001), maintenance order types and the split-valued spindle bearing set
//! M-SPN-01 (NEW / REF / REP). Amounts in INR; April-March year 2026.
#![allow(dead_code)]

use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{AssetMaster, AssetRequest, Offset, Terms};
use ledger_kernel::controlling::*;
use ledger_kernel::maint::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

pub fn s(x: &str) -> String {
    x.to_string()
}

pub const PLANT: &str = "P1";

fn mt(description: &str, kind: MovementKind, modifier: &str) -> MovementType {
    MovementType {
        description: s(description),
        kind,
        modifier: Some(s(modifier)),
        reason_required: false,
        account_override_allowed: false,
        cost_center_required: false,
    }
}

fn obj(kind: ObjectKind, description: &str, parent: Option<&str>, cc: Option<&str>) -> TechnicalObject {
    TechnicalObject {
        kind,
        description: s(description),
        parent: parent.map(s),
        cost_center: cc.map(s),
        profit_center: cc.map(|_| s("PC-MFG")),
        plant: Some(s(PLANT)),
        ..TechnicalObject::default()
    }
}

fn asset(description: &str, sub: u32, key: &str, years: u32) -> AssetMaster {
    let mut m = ax::machine(description);
    m.main = s("A-1001");
    m.sub = sub;
    m.terms.insert(s("01"), Terms { key: s(key), life_years: years, ..Terms::default() });
    m
}

pub fn cfg() -> Config {
    let mut c = ax::config();
    for (no, name, pl) in [
        ("531200", "External maintenance services", true),
        ("736600", "Settlement of orders", true),
        ("993300", "Internal settlement (secondary)", true),
        ("972400", "Cost accounting reconciliation", true),
        ("977200", "Output of refurbishment orders", true),
        ("257600", "Insurance claims receivable", false),
    ] {
        let mut a = Account::new(name, AccountKind::Gl, false);
        if pl {
            a.pl_type = Some(s("X"));
        }
        c.accounts.insert(s(no), a);
    }
    c.series.insert(s("CO"), Series::new("CO", 8, false, None));
    for (id, desc) in [("M-SPN-01", "Spindle bearing set"), ("M-OIL", "Hydraulic oil"), ("M-MOT", "Crane hoist motor")] {
        c.materials
            .insert(s(id), Material { description: s(desc), valuation_class: s("RAW"), price_control: PriceControl::Moving, standard_price: None });
    }
    c.inventory.split.insert(
        s("M-SPN-01"),
        ledger_kernel::inventory_state::SplitValuation {
            types: [(s("NEW"), None), (s("REF"), None), (s("REP"), None)].into_iter().collect(),
            batch: false,
        },
    );
    c.movement_types.insert(s("GI_ORDER"), mt("Issue to order", MovementKind::Issue, "CONS"));
    c.movement_types.insert(s("GR_ORDER"), mt("Return from order", MovementKind::Receipt, "CONS"));
    c.movement_types.insert(s("101R"), mt("Receipt from refurbishment order", MovementKind::Receipt, "REF"));
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("977200"),
        credit_account: None,
        modifier: Some(s("REF")),
    });

    let mut co = ControllingConfig { doc_type: s("CO"), ..ControllingConfig::default() };
    use ElementCategory::*;
    for (no, name, cat) in [
        ("510900", "Material consumption", Primary),
        ("531200", "External services", Primary),
        ("600500", "Office expenses", Primary),
        ("977200", "Output of refurbishment", Primary),
        ("736600", "Settlement of orders", ExternalSettlement),
        ("993300", "Internal settlement", InternalSettlement),
        ("941000", "Overhead", Overhead),
        ("943000", "Labour", ActivityAllocation),
    ] {
        co.cost_elements.insert(s(no), CostElement { name: s(name), category: cat });
    }
    for (cc, pc) in
        [("CC-MACH", "PC-MFG"), ("CC-ASSY", "PC-MFG"), ("CC-MAINT", "PC-MFG"), ("CC-QC", "PC-MFG"), ("CC-OH", "PC-MFG"), ("CC-UTIL", "PC-UTL")]
    {
        co.cost_centers.insert(s(cc), CostCenterLink { profit_center: Some(s(pc)), segment: Some(s("SEG1")), lock_secondary: false });
    }
    co.settlement_profiles.insert(
        s("SP-PM"),
        SettlementProfile { internal_element: s("993300"), external_account: s("736600"), by_cost_element: false, area_exclusions: BTreeMap::new() },
    );
    co.activity_types.insert(s("FIT"), ActivityType { description: s("Fitter hour"), element: s("943000") });
    co.activity_types.insert(s("CAL"), ActivityType { description: s("Calibration hour"), element: s("943000") });
    co.activity_prices.push(ActivityPrice { cost_center: s("CC-MAINT"), activity: s("FIT"), fiscal_year: 2026, price: dec("800") });
    co.activity_prices.push(ActivityPrice { cost_center: s("CC-UTIL"), activity: s("FIT"), fiscal_year: 2026, price: dec("700") });
    co.activity_prices.push(ActivityPrice { cost_center: s("CC-QC"), activity: s("CAL"), fiscal_year: 2026, price: dec("1000") });
    co.costing_sheets.insert(
        s("CS-PM"),
        CostingSheet {
            rows: vec![OverheadRow { base: [s("510900")].into_iter().collect(), percent: dec("10"), credit: s("CC-OH"), element: s("941000") }],
        },
    );
    co.budget_profiles.insert(
        s("BP"),
        BudgetProfile {
            tolerances: vec![BudgetTolerance { percent: dec("100"), action: BudgetAction::Error }],
            exempt: BTreeSet::new(),
            annual: true,
        },
    );
    co.reconciliation_accounts =
        [(ControllingKind::ActivityAllocation, s("972400")), (ControllingKind::Settlement, s("972400")), (ControllingKind::Overhead, s("972400"))]
            .into_iter()
            .collect();
    c.controlling = co;

    let mut m = MaintConfig {
        movements: Some(MaintMovements { issue: s("GI_ORDER"), ret: s("GR_ORDER"), receipt: Some(s("101R")) }),
        ..MaintConfig::default()
    };
    for (id, desc, kind) in [
        ("BREAKDOWN", "Breakdown maintenance", MaintKind::Breakdown),
        ("PREVENTIVE", "Preventive maintenance", MaintKind::Preventive),
        ("REFURB", "Refurbishment", MaintKind::Refurbishment),
        ("OVERHAUL", "Overhaul (capital)", MaintKind::Overhaul),
        ("CALIBRATION", "Calibration", MaintKind::Calibration),
    ] {
        m.order_types.insert(
            s(id),
            OrderType { description: s(desc), kind, settlement_profile: s("SP-PM"), costing_sheet: None, budget_profile: Some(s("BP")) },
        );
    }
    if let Some(t) = m.order_types.get_mut("BREAKDOWN") {
        t.costing_sheet = Some(s("CS-PM"));
    }
    m.objects.insert(s("P1"), obj(ObjectKind::Location, "Plant 1", None, None));
    m.objects.insert(s("P1-MACH"), obj(ObjectKind::Location, "Machine shop", Some("P1"), Some("CC-MACH")));
    m.objects.insert(s("P1-MACH-01"), obj(ObjectKind::Location, "Boring line", Some("P1-MACH"), None));
    m.objects.insert(s("P1-ASSY-02"), obj(ObjectKind::Location, "Assembly bay 2", Some("P1"), Some("CC-ASSY")));
    m.objects.insert(s("P1-UTIL"), obj(ObjectKind::Location, "Utilities", Some("P1"), Some("CC-UTIL")));
    m.objects
        .insert(s("EQ-HBM-01"), TechnicalObject { asset: Some(s("A-1001")), ..obj(ObjectKind::Equipment, "Horizontal boring mill", None, None) });
    m.objects.insert(
        s("EQ-CRANE-3"),
        TechnicalObject {
            warranty: Some(Warranty { vendor: s("V-1"), until: d(2027, 3, 31) }),
            ..obj(ObjectKind::Equipment, "EOT crane 3", None, Some("CC-ASSY"))
        },
    );
    m.objects.insert(s("EQ-GAUGE-1"), obj(ObjectKind::Equipment, "Bore gauge", None, Some("CC-QC")));
    m.objects.insert(
        s("EQ-MOT-7"),
        TechnicalObject { material: Some(s("M-MOT")), serial: Some(s("SN-7")), ..obj(ObjectKind::Equipment, "Hoist motor SN-7", None, None) },
    );
    for (el, cat) in [
        ("510900", ValueCategory::Material),
        ("531200", ValueCategory::Service),
        ("943000", ValueCategory::Labour),
        ("941000", ValueCategory::Overhead),
    ] {
        m.categories.insert(s(el), cat);
    }
    m.task_lists.insert(
        s("TL-HBM-Q"),
        TaskList {
            description: s("Quarterly service of the boring mill"),
            operations: vec![Operation { cost_center: s("CC-MAINT"), activity: s("FIT"), hours: dec("6") }],
            components: vec![Component { material: s("M-OIL"), plant: s(PLANT), quantity: dec("20") }],
            services: vec![],
        },
    );
    m.plans.insert(
        s("MP-HBM"),
        MaintenancePlan {
            object: s("EQ-HBM-01"),
            order_type: s("PREVENTIVE"),
            activity: Activity::Preventive,
            task_list: s("TL-HBM-Q"),
            start: d(2026, 4, 15),
            cycle_months: 3,
            schedule: None,
        },
    );
    c.maint = m;

    c.assets.assets.insert(s("A-1001"), asset("Horizontal boring mill", 0, "SL", 15));
    c.assets.assets.insert(s("A-1001-1"), asset("Boring mill: overhaul 2026", 1, "SL", 5));
    c.assets.assets.insert(s("A-1001-2"), asset("Boring mill: overhaul 2021", 2, "NONE", 0));
    c.assets.assets.insert(s("CWIP-9"), ax::asset_of("CWIP", "Overhaul in progress"));
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

// ---------------------------------------------------------------- helpers

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// The request is refused and nothing changes.
pub fn refused(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).err().unwrap_or_else(|| panic!("expected a rejection for {r:?}"));
    assert_eq!(k.state, before, "a refused request changed the state");
    e
}

pub fn reason(e: Rejection) -> &'static str {
    match e {
        Rejection::Maint { reason, .. } => reason,
        other => panic!("not a maintenance rejection: {other:?}"),
    }
}

pub fn mreq(r: MaintRequest) -> Request {
    Request::Maint(Box::new(r))
}

/// Local amount per account (summed, zero sums dropped).
pub fn by_account(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

pub fn amounts(pairs: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

pub fn obj_bal(k: &Kernel, o: &Obj) -> Decimal {
    k.state.controlling.balance(o, None).local
}

pub fn obj_values(k: &Kernel, o: &Obj) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = controlling::values(&k.state, o, None).into_iter().map(|(e, v)| (e, v.local)).collect();
    m.retain(|_, v| !v.is_zero());
    m
}

pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.balance(account).local
}

pub fn stock(k: &Kernel, m: &str, p: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of(m, p);
    (b.quantity, b.local)
}

pub fn status(o: &str, date: Date, action: StatusAction) -> Request {
    Request::Controlling(ControllingRequest::Status(StatusChange { object: Obj::order(o), date, action }))
}

pub fn release(k: &mut Kernel, o: &str, date: Date) -> Document {
    ok(k, &status(o, date, StatusAction::Release))
}

pub fn reverse(document: &str, date: Date) -> Request {
    Request::Reversal(Reversal { document: s(document), date, reason: s("02") })
}

pub fn install(eq: &str, loc: &str, date: Date) -> Request {
    mreq(MaintRequest::Install(Install { equipment: s(eq), location: s(loc), date }))
}

pub fn new_order(order: &str, order_type: &str, object: &str, date: Date) -> OrderCreate {
    OrderCreate {
        order: s(order),
        order_type: s(order_type),
        activity: Activity::Breakdown,
        object: Some(s(object)),
        date,
        description: format!("Order {order}"),
        ..OrderCreate::default()
    }
}

pub fn create(k: &mut Kernel, o: OrderCreate) -> Document {
    ok(k, &mreq(MaintRequest::Order(Box::new(o))))
}

pub fn order_of<'a>(k: &'a Kernel, id: &str) -> &'a MaintOrder {
    k.state.maint.orders.get(id).unwrap_or_else(|| panic!("no order {id}"))
}

pub fn issue(order: &str, date: Date, material: &str, plant: &str, qty: &str) -> Request {
    mreq(MaintRequest::Issue(ComponentMove { order: s(order), date, material: s(material), plant: s(plant), quantity: dec(qty), equipment: None }))
}

pub fn ret(order: &str, date: Date, material: &str, plant: &str, qty: &str) -> Request {
    mreq(MaintRequest::Return(ComponentMove { order: s(order), date, material: s(material), plant: s(plant), quantity: dec(qty), equipment: None }))
}

pub fn confirm(order: &str, date: Date, cc: &str, hours: &str, final_confirmation: bool) -> Request {
    mreq(MaintRequest::Confirm(Box::new(Confirm {
        order: s(order),
        date,
        cost_center: s(cc),
        activity: s("FIT"),
        hours: dec(hours),
        final_confirmation,
        components: vec![],
    })))
}

pub fn msettle(order: &str, date: Date, full: bool) -> Request {
    mreq(MaintRequest::Settle(MaintSettle { order: s(order), date, full, derecognise: None }))
}

/// Initial stock entry (movement 561) of a material (plant may carry a valuation type).
pub fn stock_in(k: &mut Kernel, material: &str, plant: &str, qty: &str, value: &str, date: Date) -> Document {
    ok(
        k,
        &Request::GoodsMovement(GoodsMovement {
            movement_type: s("GR_INITIAL"),
            date,
            material: s(material),
            plant: s(plant),
            quantity: dec(qty),
            value: Some(dec(value)),
            cost_center: None,
            account: None,
            to_plant: None,
            reason: None,
        }),
    )
}

pub fn journal(date: Date, lines: Vec<(&str, &str, Option<&str>)>) -> Request {
    Request::Journal(Journal {
        doc_type: s("JE"),
        date,
        currency: s("INR"),
        text: s("test"),
        lines: lines
            .into_iter()
            .map(|(a, amt, order)| JournalLine {
                account: s(a),
                amount: dec(amt),
                controlling: order.map(ControllingAssign::order),
                ..Default::default()
            })
            .collect(),
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Acquisition of an asset against the vendor with accumulated depreciation taken over.
pub fn acquire(k: &mut Kernel, asset: &str, date: Date, amount: &str, accumulated: Option<&str>) -> Document {
    let mut a = ax::acquisition(asset, date, amount);
    a.accumulated = accumulated.map(dec);
    a.offset = Offset::Vendor { account: s("220900"), partner: s("V-1") };
    ok(k, &Request::Asset(AssetRequest::Acquisition(a)))
}

/// Book (leading area) acquisition value and accumulated ordinary depreciation of an asset.
pub fn book(k: &Kernel, asset: &str) -> (Decimal, Decimal) {
    let t = ledger_kernel::assets::report::register(&k.config, &k.state, asset, "01").unwrap_or_else(|e| panic!("{e:?}"));
    (t.apc(), t.ordinary)
}

pub fn zero() -> Decimal {
    Decimal::ZERO
}

// ---------------------------------------------------------------- purchasing

use ledger_kernel::logistics::{AccountAssignment, ItemCategory, LogisticsRequest, OrderLine, PurchaseOrder, StockType};
use ledger_kernel::po_invoice::{InvoiceKind, InvoiceLine, OrderInvoice};
use ledger_kernel::po_receipt::{OrderReceipt, ReceiptAction, ReceiptLine};

/// A service line (no material) assigned to a maintenance order on account 531200.
pub fn service_line(item: u32, order: &str, qty: &str, price: &str) -> OrderLine {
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
        account_assignment: Some(AccountAssignment { account: Some(s("531200")), cost_center: None, object: Some(s(order)) }),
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

pub fn po(po: &str, date: Date, lines: Vec<OrderLine>) -> Request {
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

pub fn gr(date: Date, po: &str, item: u32, qty: &str) -> Request {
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

pub fn iv(date: Date, po: &str, item: u32, qty: &str, amount: &str) -> Request {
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
