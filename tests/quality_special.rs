//! quality, quality gaps: inspection lots on special stock (QUA-081, QUA-082), lots that follow
//! stock movements outside the inspection decision (QUA-029) and physical-inventory differences on
//! quality stock (QUA-083). The sample company of the materials tests: M-100 steel plate (moving price)
//! at 1,200 per plate on stock 441400, M-200 bearing on consignment from V-1 at 1,500, M-300
//! gearbox housing with sales-order stock on 444200, GR/IR 270200, scrapping 516300, sampling
//! 517200, consignment liability 274200, initial entry clearing 278010, inventory differences
//! 233000. The audit (quality stock = open lots, own and special) runs after every step.

mod materials_b_common;
mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::phys_inventory::*;
use ledger_kernel::quality::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{SpecialAction as A, SpecialKind as K};
use ledger_kernel::stock_transfer::{TransferStep, TwoStepTransfer};
use ledger_kernel::*;
use materials_b_common::*;
use materials_common::*;
use rust_decimal::Decimal;
use LineRole as L;

fn kq(special_stock_lots: bool, lots_follow_stock: bool) -> Kernel {
    let mut c = cfg_b();
    for m in ["M-100", "M-200", "M-300"] {
        for o in [LotOrigin::PurchaseReceipt, LotOrigin::OtherReceipt] {
            c.quality.setup.push(InspectionSetup {
                material: s(m),
                plant: s("P1"),
                origin: o,
                post_to_quality: true,
                skip: false,
                certificate: CertificateControl::None,
                cost_center: Some(s("CC-100")),
            });
        }
    }
    for (b, mt) in
        [(Bucket::Unrestricted, "TR_QI_FREE"), (Bucket::Blocked, "TR_QI_BLOCKED"), (Bucket::Scrap, "GI_SCRAP"), (Bucket::Sample, "GI_SAMPLE")]
    {
        c.quality.decision_movements.push(DecisionMovement { bucket: b, origin: None, from: StockType::Quality, movement: s(mt) });
    }
    c.quality.special_stock_lots = Some(special_stock_lots);
    c.quality.lots_follow_stock = Some(lots_follow_stock);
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
    Kernel::new(c)
}

fn q(r: QualityRequest) -> Request {
    Request::Quality(Box::new(r))
}

fn lot_of(doc: &Document) -> ItemRef {
    ItemRef { document: doc.number.clone(), line: 1 }
}

fn post(date: Date, lot: &ItemRef, bucket: Bucket, qty: &str) -> Request {
    q(QualityRequest::Post(LotPosting {
        date,
        lot: lot.clone(),
        bucket,
        quantity: dec(qty),
        cost_center: None,
        reason: Some(s("rejected")),
        to_storage_location: None,
        to_material: None,
        order: None,
    }))
}

fn lot(k: &Kernel, id: &ItemRef) -> Lot {
    k.state.quality.lots.get(id).cloned().expect("lot")
}

fn qerr(r: Rejection) -> &'static str {
    match r {
        Rejection::Quality { reason, .. } => reason,
        other => panic!("expected a quality rejection, got {other:?}"),
    }
}

/// A special-stock bucket of plant P1 (no storage location) in one stock type.
fn sb(k: &Kernel, mat: &str, kind: K, owner: &str, t: StockType) -> Decimal {
    let key = StockKey { special: s(kind.code()), owner: s(owner), ..StockKey::new(mat, "P1", "", t) };
    k.state.logistics.bucket(&k.state, &key)
}

/// Stock of a valuation record (plant or object key) in one stock type.
fn on(k: &Kernel, mat: &str, plant: &str, t: StockType) -> Decimal {
    k.state.logistics.of_type(&k.state, mat, plant, t)
}

const THROUGH_LOT: &str = "quality stock of an inspection-relevant material moves only through its inspection lot";

/// QUA-081, QUA-082, vendor consignment: 10 bearings M-200 received on consignment from V-1 go
/// into V-1's consignment quality stock with a lot of origin purchase receipt (no posting: the
/// vendor owns them). Decision: 6 accepted and 1 blocked within the consignment (quantity only);
/// 2 scrapped: withdrawn at the consignment price, Dr scrapping 2 x 1,500 = 3,000 / Cr
/// consignment liability 3,000; 1 destroyed as a sample: Dr sampling 1,500 / Cr liability
/// 1,500. Own stock never moves. A withdrawal straight from the consignment quality stock and
/// buckets that do not exist for a consignment lot are refused; without the option the receipt
/// is refused as before.
#[test]
fn quality_081_082_consignment_quality_stock_with_a_lot() {
    let mut k = kq(true, false);
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "10")));
    assert!(r.lines.is_empty());
    assert_eq!(sb(&k, "M-200", K::Consignment, "V-1", StockType::Quality), dec("10"));
    assert_eq!(sb(&k, "M-200", K::Consignment, "V-1", StockType::Unrestricted), dec("0"));
    let id = lot_of(&r);
    let l = lot(&k, &id);
    assert_eq!((l.origin, l.stock, l.quantity, l.plant.as_str()), (LotOrigin::PurchaseReceipt, StockType::Quality, dec("10"), "P1"));
    assert_eq!(l.special, Some(LotSpecial { kind: K::Consignment, owner: s("V-1"), valuated: false }));
    let a = ok(&mut k, &post(nov(3), &id, Bucket::Unrestricted, "6"));
    assert!(a.lines.is_empty());
    assert_eq!(sb(&k, "M-200", K::Consignment, "V-1", StockType::Unrestricted), dec("6"));
    let b = ok(&mut k, &post(nov(3), &id, Bucket::Blocked, "1"));
    assert!(b.lines.is_empty());
    assert_eq!(sb(&k, "M-200", K::Consignment, "V-1", StockType::Blocked), dec("1"));
    // Not offered for a consignment lot: return (no order line) and another material.
    let not_here = "this bucket is not posted out of a lot on special stock";
    assert_eq!(qerr(no(&mut k, &post(nov(3), &id, Bucket::Return, "1"))), not_here);
    assert_eq!(qerr(no(&mut k, &post(nov(3), &id, Bucket::OtherMaterial, "1"))), not_here);
    // The consignment quality stock is not withdrawn past the lot.
    let direct = sp_with(A::Issue, K::Consignment, "V-1", nov(3), "M-200", "1", |m| {
        m.stock_type = StockType::Quality;
        m.movement_type = Some(s("GI_SCRAP"));
        m.cost_center = Some(s("CC-100"));
        m.reason = Some(s("broken"));
    });
    assert_eq!(qerr(no(&mut k, &direct)), THROUGH_LOT);
    let x = ok(&mut k, &post(nov(4), &id, Bucket::Scrap, "2"));
    same(&x, vec![row(L::Offsetting, "516300", "3000"), row(L::SpecialLiability, "274200", "-3000")]);
    let smp = ok(&mut k, &post(nov(4), &id, Bucket::Sample, "1"));
    same(&smp, vec![row(L::Offsetting, "517200", "1500"), row(L::SpecialLiability, "274200", "-1500")]);
    assert!(lot(&k, &id).complete());
    assert_eq!(sb(&k, "M-200", K::Consignment, "V-1", StockType::Quality), dec("0"));
    assert_eq!(bal(&k, "274200"), dec("-4500"));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("0"), dec("0")));
    // Without lots on special stock the receipt stays refused (QUA-D11).
    let mut off = kq(false, false);
    assert_eq!(
        qerr(no(&mut off, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "10")))),
        "an inspection-relevant material is received through its order or an other receipt, which opens the inspection lot"
    );
}

/// QUA-081, QUA-082, valuated sales-order stock: 2 housings M-300 entered into the stock of sales
/// order SO-3 item 10 at 5,000 (Dr sales-order stock 444200 5,000 / Cr initial entry clearing
/// 5,000) sit in the order's quality stock with a lot of origin other receipt. 1 accepted
/// (quantity only), 1 scrapped at the order record's price 5,000 / 2 = 2,500 (Dr scrapping
/// 2,500 / Cr 444200 2,500). A purchase for sales order SO-1 item 10 (order line on the order's
/// valuation record): 2 at 2,100 received, Dr 444200 4,200 / Cr GR/IR 4,200, into the order's
/// quality stock with a lot of origin purchase receipt; 1 returned to the vendor (Dr GR/IR
/// 2,100 / Cr 444200 2,100), 1 accepted.
#[test]
fn quality_081_082_sales_order_stock_with_a_lot() {
    let mut k = kq(true, false);
    let so3 = "P1|SO|SO-3/10";
    let e = ok(
        &mut k,
        &sp_with(A::Receipt, K::SalesOrder, "SO-3/10", nov(1), "M-300", "2", |m| {
            m.movement_type = Some(s("GR_INITIAL"));
            m.value = Some(dec("5000"));
        }),
    );
    same(&e, vec![row(L::Stock, "444200", "5000"), row(L::Offsetting, "278010", "-5000")]);
    assert_eq!((on(&k, "M-300", so3, StockType::Quality), on(&k, "M-300", so3, StockType::Unrestricted)), (dec("2"), dec("0")));
    let id = lot_of(&e);
    let l = lot(&k, &id);
    assert_eq!((l.origin, l.stock, l.quantity, l.stock_plant()), (LotOrigin::OtherReceipt, StockType::Quality, dec("2"), s(so3)));
    assert_eq!(l.special, Some(LotSpecial { kind: K::SalesOrder, owner: s("SO-3/10"), valuated: true }));
    assert!(ok(&mut k, &post(nov(2), &id, Bucket::Unrestricted, "1")).lines.is_empty());
    assert_eq!((on(&k, "M-300", so3, StockType::Quality), on(&k, "M-300", so3, StockType::Unrestricted)), (dec("1"), dec("1")));
    let x = ok(&mut k, &post(nov(2), &id, Bucket::Scrap, "1"));
    same(&x, vec![row(L::Offsetting, "516300", "2500"), row(L::Stock, "444200", "-2500")]);
    assert!(lot(&k, &id).complete());
    assert_eq!(stock(&k, "M-300", so3), (dec("1"), dec("2500")));
    // Purchased for sales order SO-1 item 10.
    let so1 = "P1|SO|SO-1/10";
    ok(&mut k, &po("PO-711", nov(4), vec![with_line(ol(10, "M-300", "2", "2100"), |l| l.plant = s(so1))]));
    let g = ok(&mut k, &gr(nov(5), vec![rl("PO-711", 10, "2")]));
    same(&g, vec![row(L::Stock, "444200", "4200"), row(L::GrIr, "270200", "-4200")]);
    assert_eq!(on(&k, "M-300", so1, StockType::Quality), dec("2"));
    let gid = lot_of(&g);
    let gl = lot(&k, &gid);
    assert_eq!((gl.origin, gl.plant.as_str(), gl.order_line.as_deref()), (LotOrigin::PurchaseReceipt, "P1", Some("PO-711/10")));
    assert_eq!(gl.special, Some(LotSpecial { kind: K::SalesOrder, owner: s("SO-1/10"), valuated: true }));
    let r = ok(&mut k, &post(nov(6), &gid, Bucket::Return, "1"));
    same(&r, vec![row(L::GrIr, "270200", "2100"), row(L::Stock, "444200", "-2100")]);
    assert!(ok(&mut k, &post(nov(6), &gid, Bucket::Unrestricted, "1")).lines.is_empty());
    assert!(lot(&k, &gid).complete());
    assert_eq!(stock(&k, "M-300", so1), (dec("1"), dec("2100")));
    assert_eq!(bal(&k, "444200"), dec("4600"));
}

/// QUA-081, QUA-082, non-valuated project stock: 3 housings M-300 received into the stock of
/// project PRJ-1, whose cost is on the project already (quantity only), sit in the project's
/// quality stock with a lot; 2 accepted and 1 scrapped, all quantity only.
#[test]
fn quality_081_082_non_valuated_project_stock_with_a_lot() {
    let mut c = kq(true, false).config;
    c.inventory.non_valuated_object_stock = true;
    let mut k = Kernel::new(c);
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::Project, "PRJ-1", nov(2), "M-300", "3")));
    assert!(r.lines.is_empty());
    assert_eq!(sb(&k, "M-300", K::Project, "PRJ-1", StockType::Quality), dec("3"));
    let id = lot_of(&r);
    assert_eq!(lot(&k, &id).special, Some(LotSpecial { kind: K::Project, owner: s("PRJ-1"), valuated: false }));
    assert!(ok(&mut k, &post(nov(3), &id, Bucket::Unrestricted, "2")).lines.is_empty());
    assert!(ok(&mut k, &post(nov(3), &id, Bucket::Scrap, "1")).lines.is_empty());
    assert!(lot(&k, &id).complete());
    assert_eq!(
        (sb(&k, "M-300", K::Project, "PRJ-1", StockType::Quality), sb(&k, "M-300", K::Project, "PRJ-1", StockType::Unrestricted)),
        (dec("0"), dec("2"))
    );
    assert_eq!(stock(&k, "M-300", "P1"), (dec("0"), dec("0")));
}

/// QUA-029, lots that follow the stock: 6 plates received on 2 Nov (lot L1) and 4 on 3 Nov (L2)
/// at 1,200. A transfer posting of 7 from quality to unrestricted stock (quantity only) takes
/// L1's 6 and 1 of L2; a scrapping of 1 from quality stock with the decision's scrap movement
/// (Dr scrapping 1,200 / Cr stock 1,200) takes 1 more of L2. Consumption from quality stock and
/// a transfer into it stay refused (QUA-032). The transfer reversed gives L1 its 6 and L2 its 1
/// back.
#[test]
fn quality_029_lots_follow_movements_out_of_quality_stock() {
    let mut k = kq(false, true);
    ok(&mut k, &po("PO-740", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g1 = ok(&mut k, &gr(nov(2), vec![rl("PO-740", 10, "6")]));
    let g2 = ok(&mut k, &gr(nov(3), vec![rl("PO-740", 10, "4")]));
    let (l1, l2) = (lot_of(&g1), lot_of(&g2));
    let t = ok(&mut k, &sm_with("TR_QI_FREE", nov(4), "M-100", "7", |m| m.stock_type = StockType::Quality));
    assert!(t.lines.is_empty());
    assert_eq!((lot(&k, &l1).posted(Bucket::Unrestricted), lot(&k, &l2).posted(Bucket::Unrestricted)), (dec("6"), dec("1")));
    assert!(lot(&k, &l1).complete());
    assert_eq!((of_type(&k, "M-100", StockType::Quality), of_type(&k, "M-100", StockType::Unrestricted)), (dec("3"), dec("7")));
    let x = ok(
        &mut k,
        &sm_with("GI_SCRAP", nov(5), "M-100", "1", |m| {
            m.stock_type = StockType::Quality;
            m.cost_center = Some(s("CC-100"));
            m.reason = Some(s("broken"));
        }),
    );
    same(&x, vec![row(L::Offsetting, "516300", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!((lot(&k, &l2).posted(Bucket::Scrap), lot(&k, &l2).open()), (dec("1"), dec("2")));
    let consume = sm_with("GI_CC", nov(5), "M-100", "1", |m| {
        m.stock_type = StockType::Quality;
        m.cost_center = Some(s("CC-100"));
    });
    assert_eq!(qerr(no(&mut k, &consume)), THROUGH_LOT);
    assert_eq!(qerr(no(&mut k, &sm_req(sm("TR_FREE_QI", nov(5), "M-100", "1")))), THROUGH_LOT);
    ok(&mut k, &reverse(nov(6), &t));
    assert_eq!((lot(&k, &l1).open(), lot(&k, &l2).open()), (dec("6"), dec("3")));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("9"));
}

/// QUA-083: 10 plates at 1,200 in quality stock with lot L1. Counted 9: the loss is posted (Dr
/// inventory differences 1,200 / Cr stock 1,200) and L1 is reduced by 1 (bucket difference).
/// Counted 11 later (book 9): the surplus of 2 is posted at the moving price (Dr stock 2,400 /
/// Cr inventory differences 2,400) and opens a lot of its own for the 2 found plates. A
/// difference is never posted through the decision.
#[test]
fn quality_083_count_differences_on_quality_stock() {
    let mut k = kq(false, true);
    ok(&mut k, &po("PO-750", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-750", 10, "10")]));
    let id = lot_of(&g);
    let create = |date: Date| {
        Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount {
            date,
            items: vec![StockKey::new("M-100", "P1", "", StockType::Quality)],
            freeze: true,
            posting_block: false,
        })))
    };
    let enter = |doc: &Document, date: Date, qty: &str| {
        Request::Logistics(LogisticsRequest::CountEnter(Box::new(EnterCount {
            document: doc.number.clone(),
            date,
            counts: vec![(1, dec(qty))],
            recount: vec![],
            skip: vec![],
        })))
    };
    let post_count = |doc: &Document| {
        Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: doc.number.clone(), date: None, user_group: None }))
    };
    let c1 = ok(&mut k, &create(nov(4)));
    ok(&mut k, &enter(&c1, nov(4), "9"));
    let loss = ok(&mut k, &post_count(&c1));
    same(&loss, vec![row(L::Offsetting, "233000", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!((lot(&k, &id).posted(Bucket::Difference), lot(&k, &id).open()), (dec("1"), dec("9")));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("9"));
    let c2 = ok(&mut k, &create(nov(6)));
    ok(&mut k, &enter(&c2, nov(6), "11"));
    let gain = ok(&mut k, &post_count(&c2));
    same(&gain, vec![row(L::Stock, "441400", "2400"), row(L::Offsetting, "233000", "-2400")]);
    let found = lot(&k, &lot_of(&gain));
    assert_eq!((found.origin, found.stock, found.quantity), (LotOrigin::OtherReceipt, StockType::Quality, dec("2")));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("11"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("11"), dec("13200")));
    assert_eq!(
        qerr(no(&mut k, &post(nov(7), &id, Bucket::Difference, "1"))),
        "a difference is posted by the physical inventory, not by the decision"
    );
}

/// QUA-084: 10 plates at 1,200 received into quality stock (lot L1). 3 are provided to
/// subcontractor V-1 straight from quality stock: no posting (still our stock and value), L1
/// hands 3 on to a lot at V-1. There 2 are accepted (quantity only) and 1 scrapped at the
/// moving price (Dr scrapping 1,200 / Cr stock 1,200). 2 go to customer C-1 on consignment
/// from quality stock and come back: each move hands the lot on; the returned 2 and L1's other
/// 5 are accepted at home. Plant stock: 9 plates, 10,800.
#[test]
fn quality_084_quality_stock_at_a_vendor_and_at_a_customer() {
    let mut k = kq(true, false);
    ok(&mut k, &po("PO-760", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-760", 10, "10")]));
    let l1 = lot_of(&g);
    let quality = |m: &mut ledger_kernel::special_stock::SpecialMovement| m.stock_type = StockType::Quality;
    let pv = ok(&mut k, &sp_with(A::ToSpecial, K::AtVendor, "V-1", nov(3), "M-100", "3", quality));
    assert!(pv.lines.is_empty());
    assert_eq!((sb(&k, "M-100", K::AtVendor, "V-1", StockType::Quality), of_type(&k, "M-100", StockType::Quality)), (dec("3"), dec("7")));
    assert_eq!((lot(&k, &l1).posted(Bucket::Relocated), lot(&k, &l1).open()), (dec("3"), dec("7")));
    let at_v = lot_of(&pv);
    let v = lot(&k, &at_v);
    assert_eq!((v.quantity, v.from_lot.clone(), v.order_line.as_deref()), (dec("3"), Some(l1.clone()), Some("PO-760/10")));
    assert_eq!(v.special, Some(LotSpecial { kind: K::AtVendor, owner: s("V-1"), valuated: false }));
    // The subcontractor's quality stock is not issued past its lot.
    let direct = sp_with(A::Issue, K::AtVendor, "V-1", nov(3), "M-100", "1", |m| {
        m.stock_type = StockType::Quality;
        m.movement_type = Some(s("GI_SCRAP"));
        m.cost_center = Some(s("CC-100"));
        m.reason = Some(s("broken"));
    });
    assert_eq!(qerr(no(&mut k, &direct)), THROUGH_LOT);
    assert!(ok(&mut k, &post(nov(4), &at_v, Bucket::Unrestricted, "2")).lines.is_empty());
    assert_eq!(sb(&k, "M-100", K::AtVendor, "V-1", StockType::Unrestricted), dec("2"));
    let x = ok(&mut k, &post(nov(4), &at_v, Bucket::Scrap, "1"));
    same(&x, vec![row(L::Offsetting, "516300", "1200"), row(L::Stock, "441400", "-1200")]);
    assert!(lot(&k, &at_v).complete());
    // To customer C-1 and back.
    let pc = ok(&mut k, &sp_with(A::ToSpecial, K::AtCustomer, "C-1", nov(5), "M-100", "2", quality));
    assert_eq!(sb(&k, "M-100", K::AtCustomer, "C-1", StockType::Quality), dec("2"));
    let back = ok(&mut k, &sp_with(A::FromSpecial, K::AtCustomer, "C-1", nov(6), "M-100", "2", quality));
    assert!(back.lines.is_empty());
    assert!(lot(&k, &lot_of(&pc)).complete());
    let home = lot_of(&back);
    assert_eq!((lot(&k, &home).special, lot(&k, &home).from_lot), (None, Some(lot_of(&pc))));
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("7"));
    assert!(ok(&mut k, &post(nov(7), &home, Bucket::Unrestricted, "2")).lines.is_empty());
    assert!(ok(&mut k, &post(nov(7), &l1, Bucket::Unrestricted, "5")).lines.is_empty());
    assert_eq!(of_type(&k, "M-100", StockType::Quality), dec("0"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("9"), dec("10800")));
}

fn two_step(step: TransferStep, date: Date, qty: &str, f: impl FnOnce(&mut TwoStepTransfer)) -> Request {
    let mut t = TwoStepTransfer {
        step,
        date,
        material: s("M-100"),
        plant: s("P1"),
        quantity: dec(qty),
        storage_location: None,
        stock_type: StockType::Quality,
        to_plant: Some(s("P2")),
        to_storage_location: None,
        to_stock_type: StockType::Unrestricted,
    };
    f(&mut t);
    Request::Logistics(LogisticsRequest::TwoStep(Box::new(t)))
}

/// QUA-085: 10 plates at 1,200 in P1's quality stock (lot L1); M-100 is also inspected in P2.
/// Removal of 6 from quality stock to P2 moves the value (Dr stock P2 7,200 / Cr stock P1
/// 7,200) and hands 6 of L1 on to a lot in stock in transfer, which cannot be decided. The
/// placement in P2 puts them into P2's quality stock with a successor lot (no posting), where
/// they are accepted. Removal of 2 more: their placement into blocked stock is refused.
#[test]
fn quality_085_quality_stock_in_transfer() {
    let mut k = kq(true, false);
    let p1 = k.config.quality.setup[0].clone();
    k.config.quality.setup.push(InspectionSetup { plant: s("P2"), ..p1 });
    ok(&mut k, &po("PO-770", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    let g = ok(&mut k, &gr(nov(2), vec![rl("PO-770", 10, "10")]));
    let l1 = lot_of(&g);
    let r = ok(&mut k, &two_step(TransferStep::Removal, nov(3), "6", |_| {}));
    same(&r, vec![row(L::Stock, "441400", "-7200"), row(L::Stock, "441400", "7200")]);
    assert_eq!((lot(&k, &l1).posted(Bucket::Relocated), of_type(&k, "M-100", StockType::Quality)), (dec("6"), dec("4")));
    let moving = lot_of(&r);
    let t = lot(&k, &moving);
    assert_eq!((t.plant.as_str(), t.in_transfer.as_deref(), t.quantity), ("P2", Some("P1"), dec("6")));
    assert_eq!(qerr(no(&mut k, &post(nov(3), &moving, Bucket::Unrestricted, "6"))), "a lot in transfer is decided after its placement");
    let p = ok(&mut k, &two_step(TransferStep::Placement, nov(4), "6", |_| {}));
    assert!(p.lines.is_empty());
    assert_eq!(on(&k, "M-100", "P2", StockType::Quality), dec("6"));
    assert!(lot(&k, &moving).complete());
    let placed = lot_of(&p);
    assert_eq!((lot(&k, &placed).plant.as_str(), lot(&k, &placed).from_lot.clone()), ("P2", Some(moving)));
    assert!(ok(&mut k, &post(nov(5), &placed, Bucket::Unrestricted, "6")).lines.is_empty());
    assert_eq!((on(&k, "M-100", "P2", StockType::Unrestricted), stock(&k, "M-100", "P2")), (dec("6"), (dec("6"), dec("7200"))));
    ok(&mut k, &two_step(TransferStep::Removal, nov(6), "2", |_| {}));
    assert_eq!(
        qerr(no(&mut k, &two_step(TransferStep::Placement, nov(6), "2", |t| t.to_stock_type = StockType::Blocked))),
        "stock in transfer from quality inspection is placed into quality stock"
    );
}

/// QUA-063 with QUA-082: consignment scrap and samples in the cost of quality. 4 bearings M-200
/// on V-1's consignment in quality inspection; 1 scrapped and 1 used up as a sample, each
/// withdrawn at 1,500 to the consignment liability: internal failure 1,500 and appraisal 1,500
/// for M-200 and vendor V-1.
#[test]
fn quality_063_082_consignment_scrap_and_samples_in_the_cost_of_quality() {
    let mut k = kq(true, false);
    let r = ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "4")));
    let id = lot_of(&r);
    ok(&mut k, &post(nov(3), &id, Bucket::Scrap, "1"));
    ok(&mut k, &post(nov(3), &id, Bucket::Sample, "1"));
    let cost = |category, amount: &str| QualityCost { category, material: Some(s("M-200")), vendor: Some(s("V-1")), amount: dec(amount) };
    assert_eq!(cost_report(&k.state, nov(1), nov(30)), vec![cost(CostCategory::Appraisal, "1500"), cost(CostCategory::InternalFailure, "1500")]);
}
