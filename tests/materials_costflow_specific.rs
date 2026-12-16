//! materials: specific identification by lot and by serial number (the materials spec MAT-096,
//! MAT-190 to MAT-194; `materials_ext::layers`). Company: `materials_common` (local INR, group USD, 83 INR
//! per USD in November). M-200 is identified by lot and M-100 by serial number; both are
//! batch-valued (every lot or serial number its own valuation record `P1#<name>`), moving
//! price, class 3000 (stock 441400, consumption 510900, price differences 333300, GR/IR
//! 270200). Every number is worked out by hand in the comments; the audit (layers re-derived
//! from the documents, layers = stock = stock account) runs after every step.

mod materials_common;
use ledger_kernel::inventory_state::SplitValuation;
use ledger_kernel::logistics::*;
use ledger_kernel::materials_ext::layers::{layers_of, CostFlow, CostFlowSettings};
use ledger_kernel::po_receipt::ReceiptAction;
use ledger_kernel::sample::dec;
use ledger_kernel::stock_transfer::*;
use ledger_kernel::*;
use materials_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use LineRole as L;

fn config() -> Config {
    let mut c = cfg();
    c.materials_options.cost_flow = Some(CostFlowSettings {
        materials: BTreeMap::from([(s("M-200"), CostFlow::SpecificLot), (s("M-100"), CostFlow::SpecificSerial), (s("M-300"), CostFlow::SpecificLot)]),
        ..CostFlowSettings::default()
    });
    for m in ["M-100", "M-200"] {
        c.inventory.split.insert(s(m), SplitValuation { types: Default::default(), batch: true });
    }
    c
}

fn kc() -> Kernel {
    Kernel::new(config())
}

fn mv(mt: &str, date: Date, mat: &str, key: &str, q: &str) -> GoodsMovement {
    GoodsMovement {
        movement_type: s(mt),
        date,
        material: s(mat),
        plant: s(key),
        quantity: dec(q),
        value: None,
        cost_center: Some(s("CC-100")),
        account: None,
        to_plant: None,
        reason: None,
    }
}

fn issue(date: Date, mat: &str, key: &str, q: &str) -> Request {
    Request::GoodsMovement(mv("GI_CC", date, mat, key, q))
}

fn entry(date: Date, mat: &str, key: &str, q: &str, value: &str) -> Request {
    let mut g = mv("GR_INITIAL", date, mat, key, q);
    g.value = Some(dec(value));
    g.cost_center = None;
    Request::GoodsMovement(g)
}

/// Layers of a record: (quantity, company value).
fn layers(k: &Kernel, mat: &str, key: &str) -> Vec<(Decimal, Decimal)> {
    layers_of(&k.state, mat, key).into_iter().map(|(_, l)| (l.quantity, l.local)).collect()
}

/// Lot L1 ordered on PO-1 (10 at 830), lot L2 on PO-2 (10 at 1,660); received on 2 and 3 Nov.
fn two_lots(k: &mut Kernel) {
    ok(k, &po("PO-1", nov(1), vec![with_line(ol(10, "M-200", "10", "830"), |l| l.plant = s("P1#L1"))]));
    ok(k, &po("PO-2", nov(1), vec![with_line(ol(10, "M-200", "10", "1660"), |l| l.plant = s("P1#L2"))]));
    let g = ok(k, &gr(nov(2), vec![rl("PO-1", 10, "10")]));
    same(&g, vec![row(L::Stock, "441400", "8300"), row(L::GrIr, "270200", "-8300")]);
    ok(k, &gr(nov(3), vec![rl("PO-2", 10, "10")]));
}

/// MAT-190: every issue costs the lot it names. 3 of L2: 3 x 1,660 = 4,980 / 60 (the average of
/// both lots would be 1,245); 4 of L1: 3,320 / 40. An issue without a lot is refused, so is
/// one beyond the lot's quantity, and a material identified by lot without batch valuation.
#[test]
fn materials_190_specific_lot_issue_costs_the_named_lot() {
    let mut k = kc();
    two_lots(&mut k);
    let i = ok(&mut k, &issue(nov(4), "M-200", "P1#L2", "3"));
    same3_rows(&i, vec![row3(L::Offsetting, "510900", "4980", "4980", "60"), row3(L::Stock, "441400", "-4980", "-4980", "-60")]);
    let j = ok(&mut k, &issue(nov(4), "M-200", "P1#L1", "4"));
    same(&j, vec![row(L::Offsetting, "510900", "3320"), row(L::Stock, "441400", "-3320")]);
    assert_eq!(layers(&k, "M-200", "P1#L1"), vec![(dec("6"), dec("4980"))]);
    assert_eq!(layers(&k, "M-200", "P1#L2"), vec![(dec("7"), dec("11620"))]);
    // Without a lot: an entry is refused for the missing valuation type, an issue finds no
    // stock in the plant-level record (every lot is a record of its own).
    assert_eq!(
        no(&mut k, &entry(nov(5), "M-200", "P1", "1", "100")),
        Rejection::StockRule { key: s("P1"), reason: "a split-valued material needs its valuation type" }
    );
    assert_eq!(
        no(&mut k, &issue(nov(5), "M-200", "P1", "1")),
        Rejection::InsufficientStock { material: s("M-200"), plant: s("P1"), available: Decimal::ZERO, requested: dec("1") }
    );
    assert!(matches!(no(&mut k, &issue(nov(5), "M-200", "P1#L1", "7")), Rejection::InsufficientStock { .. }));
    assert_eq!(
        no(&mut k, &entry(nov(5), "M-300", "P1", "1", "100")),
        Rejection::StockRule {
            key: s("M-300"),
            reason: "specific identification needs batch valuation: every lot or serial number its own valuation type"
        }
    );
}

fn same3_rows(doc: &Document, exp: Vec<Row3>) {
    let mut a: Vec<Row3> = rows3(doc).into_iter().filter(|r| !(r.3.is_zero() && r.4.is_zero())).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

/// MAT-191: an invoice difference goes to the lot it belongs to. 4 of L1 issued; the invoice of
/// PO-1 at 9,300 (+1,000): the 6 of the 10 invoiced still in L1 take 600 (L1: 6 at 5,580), the
/// consumed 400 go to price differences; L2 is untouched. A return to the vendor of 2 against
/// PO-2 leaves L2 at its own cost 2 x 1,660 = 3,320.
#[test]
fn materials_191_specific_lot_invoice_difference_and_return_to_vendor() {
    let mut k = kc();
    two_lots(&mut k);
    ok(&mut k, &issue(nov(4), "M-200", "P1#L1", "4"));
    let v = ok(&mut k, &iv(nov(5), vec![il("PO-1", 10, "10", "9300")]));
    same(
        &v,
        vec![
            row(L::GrIr, "270200", "8300"),
            row(L::Stock, "441400", "600"),
            row(L::PriceDifference, "333300", "400"),
            row(L::Vendor, "220900", "-9300"),
        ],
    );
    assert_eq!(layers(&k, "M-200", "P1#L1"), vec![(dec("6"), dec("5580"))]);
    assert_eq!(layers(&k, "M-200", "P1#L2"), vec![(dec("10"), dec("16600"))]);
    let r = ok(&mut k, &gr(nov(6), vec![rl_with(rl("PO-2", 10, "2"), |x| x.action = ReceiptAction::Return)]));
    same(&r, vec![row(L::GrIr, "270200", "3320"), row(L::Stock, "441400", "-3320")]);
    assert_eq!(layers(&k, "M-200", "P1#L2"), vec![(dec("8"), dec("13280"))]);
}

/// MAT-192: a transfer of part of lot L2 to lot L3 (relabelling) carries its cost: 4 x 1,660 =
/// 6,640 leave L2 and arrive in L3 as a layer with L2's receipt date; an issue of L3 costs it.
#[test]
fn materials_192_specific_lot_transfer_carries_the_cost() {
    let mut k = kc();
    two_lots(&mut k);
    let t = ok(
        &mut k,
        &Request::Logistics(LogisticsRequest::MaterialTransfer(Box::new(MaterialTransfer {
            date: nov(4),
            material: s("M-200"),
            plant: s("P1#L2"),
            quantity: dec("4"),
            to_material: None,
            to_plant: Some(s("P1#L3")),
            storage_location: None,
            stock_type: StockType::Unrestricted,
        }))),
    );
    same(&t, vec![row(L::Stock, "441400", "-6640"), row(L::Stock, "441400", "6640")]);
    let l3 = layers_of(&k.state, "M-200", "P1#L3");
    assert_eq!(l3.iter().map(|(id, l)| (id.date, l.quantity, l.local)).collect::<Vec<_>>(), vec![(nov(3), dec("4"), dec("6640"))]);
    let i = ok(&mut k, &issue(nov(5), "M-200", "P1#L3", "1"));
    same(&i, vec![row(L::Offsetting, "510900", "1660"), row(L::Stock, "441400", "-1660")]);
}

/// MAT-193: by serial number. S1 entered at 50,000, S2 at 52,000; each holds one unit: a second
/// unit of S1, or 2 units of S3, are refused. The issue of S2 costs exactly 52,000.
#[test]
fn materials_193_specific_serial_one_unit_each() {
    let mut k = kc();
    ok(&mut k, &entry(nov(1), "M-100", "P1#S1", "1", "50000"));
    ok(&mut k, &entry(nov(1), "M-100", "P1#S2", "1", "52000"));
    let one = Rejection::StockRule { key: s("P1#S1"), reason: "a serial number is one unit" };
    assert_eq!(no(&mut k, &entry(nov(2), "M-100", "P1#S1", "1", "50000")), one);
    assert_eq!(
        no(&mut k, &entry(nov(2), "M-100", "P1#S3", "2", "100000")),
        Rejection::StockRule { key: s("P1#S3"), reason: "a serial number is one unit" }
    );
    let i = ok(&mut k, &issue(nov(3), "M-100", "P1#S2", "1"));
    same(&i, vec![row(L::Offsetting, "510900", "52000"), row(L::Stock, "441400", "-52000")]);
    assert!(layers(&k, "M-100", "P1#S2").is_empty());
    assert_eq!(layers(&k, "M-100", "P1#S1"), vec![(dec("1"), dec("50000"))]);
}

/// MAT-194: the reversal of an issue gives the serial number back exactly (its layer at its
/// place); a price change of a lot is refused (no price to set: post a value change).
#[test]
fn materials_194_specific_reversal_restores_and_price_change_refused() {
    let mut k = kc();
    ok(&mut k, &entry(nov(1), "M-100", "P1#S1", "1", "50000"));
    let before = k.state.cost_layers.clone();
    let i = ok(&mut k, &issue(nov(3), "M-100", "P1#S1", "1"));
    let rv = ok(&mut k, &reverse(nov(3), &i));
    same(&rv, vec![row(L::Offsetting, "510900", "-50000"), row(L::Stock, "441400", "50000")]);
    assert_eq!(k.state.cost_layers, before);
    assert_eq!(
        no(&mut k, &Request::PriceChange(PriceChange { date: nov(4), material: s("M-100"), plant: s("P1#S1"), price: dec("51000") })),
        Rejection::StockRule { key: s("M-100"), reason: "a cost-flow material has no price to change: post a value change" }
    );
}

/// Count of one stock record and posting of its difference (inventory differences 233000).
fn count(k: &mut Kernel, date: Date, mat: &str, key: &str, counted: &str) -> Document {
    use ledger_kernel::phys_inventory::*;
    let c = ok(
        k,
        &Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount {
            date,
            items: vec![StockKey::new(mat, key, "", StockType::Unrestricted)],
            freeze: false,
            posting_block: false,
        }))),
    );
    ok(
        k,
        &Request::Logistics(LogisticsRequest::CountEnter(Box::new(EnterCount {
            document: c.number.clone(),
            date,
            counts: vec![(1, dec(counted))],
            recount: vec![],
            skip: vec![],
        }))),
    );
    ok(k, &Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: c.number.clone(), date: None, user_group: None })))
}

/// Physical inventory differences against 233000 (701 gain / 702 loss).
fn with_inventory(mut c: Config) -> Config {
    let mut a = Account::new("Inventory differences", AccountKind::Gl, true);
    a.pl_type = Some(s("X"));
    c.accounts.insert(s("233000"), a);
    for (mt, desc, kind) in
        [("PI_GAIN", "Physical inventory gain", MovementKind::Receipt), ("PI_LOSS", "Physical inventory loss", MovementKind::Issue)]
    {
        c.movement_types.insert(
            s(mt),
            MovementType {
                description: s(desc),
                kind,
                modifier: Some(s("INV")),
                reason_required: false,
                account_override_allowed: false,
                cost_center_required: false,
            },
        );
    }
    c.account_determination.push(AccountRule {
        key: AutoKey::Offsetting,
        valuation_class: None,
        account: s("233000"),
        credit_account: None,
        modifier: Some(s("INV")),
    });
    c
}

/// MAT-198: physical inventory differences of a lot. Lot L1: 10 received on PO-1 at 8,300 (2
/// Nov) and 5 entered at 5,000 (3 Nov): 15 at 13,300. Counted 12 on 4 Nov: the loss of 3 takes
/// L1's oldest receipt, 3 x 830 = 2,490 to inventory differences (the lot's moving average
/// would give 13,300 x 3/15 = 2,660); L1 keeps 7 at 5,810 and 5 at 5,000. Lot L2 (10 at
/// 16,600) counted 11: the gain of 1 at the lot's value per unit 1,660 opens a layer of its own.
/// The loss reversed restores L1's layers exactly.
#[test]
fn materials_198_specific_lot_physical_inventory_differences() {
    let mut k = Kernel::new(with_inventory(config()));
    two_lots(&mut k);
    ok(&mut k, &entry(nov(3), "M-200", "P1#L1", "5", "5000"));
    let before = layers(&k, "M-200", "P1#L1");
    assert_eq!(before, vec![(dec("10"), dec("8300")), (dec("5"), dec("5000"))]);
    let loss = count(&mut k, nov(4), "M-200", "P1#L1", "12");
    same(&loss, vec![row(L::Offsetting, "233000", "2490"), row(L::Stock, "441400", "-2490")]);
    assert_eq!(layers(&k, "M-200", "P1#L1"), vec![(dec("7"), dec("5810")), (dec("5"), dec("5000"))]);
    let gain = count(&mut k, nov(4), "M-200", "P1#L2", "11");
    same(&gain, vec![row(L::Stock, "441400", "1660"), row(L::Offsetting, "233000", "-1660")]);
    assert_eq!(layers(&k, "M-200", "P1#L2"), vec![(dec("10"), dec("16600")), (dec("1"), dec("1660"))]);
    ok(&mut k, &reverse(nov(4), &loss));
    assert_eq!(layers(&k, "M-200", "P1#L1"), before);
}
