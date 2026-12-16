//! materials, package 9: physical inventory (the materials spec MAT-076..MAT-079). The audit
//! runs after every step: the count documents are re-derived from the documents, buckets add
//! up and stock accounts equal the valuation records.

mod materials_b_common;
mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::phys_inventory::*;
use ledger_kernel::sample::dec;
use ledger_kernel::special_stock::{SpecialAction as A, SpecialKind as K};
use ledger_kernel::stock_transfer::{TransferStep, TwoStepTransfer};
use ledger_kernel::*;
use materials_b_common::*;
use materials_common::*;
use LineRole as L;

/// Gain / loss movement types of the physical inventory (offset: inventory differences).
fn with_inventory_types(mut c: Config) -> Config {
    if !c.accounts.contains_key("233000") {
        let mut a = Account::new("Inventory differences", AccountKind::Gl, true);
        a.pl_type = Some(s("X"));
        c.accounts.insert(s("233000"), a);
    }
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

fn own(mat: &str) -> StockKey {
    StockKey::new(mat, "P1", "", StockType::Unrestricted)
}

fn create(date: Date, items: Vec<StockKey>, freeze: bool, block: bool) -> Request {
    Request::Logistics(LogisticsRequest::CountCreate(Box::new(CreateCount { date, items, freeze, posting_block: block })))
}

fn count(doc: &Document, date: Date, counts: Vec<(u32, &str)>, f: impl FnOnce(&mut EnterCount)) -> Request {
    let mut e = EnterCount {
        document: doc.number.clone(),
        date,
        counts: counts.into_iter().map(|(n, q)| (n, dec(q))).collect(),
        recount: vec![],
        skip: vec![],
    };
    f(&mut e);
    Request::Logistics(LogisticsRequest::CountEnter(Box::new(e)))
}

fn post(doc: &Document, group: Option<&str>) -> Request {
    Request::Logistics(LogisticsRequest::CountPost(PostDifferences { document: doc.number.clone(), date: None, user_group: group.map(s) }))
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

fn count_doc<'a>(k: &'a Kernel, doc: &Document) -> &'a CountDoc {
    &k.state.logistics.inventory.counts[&doc.number]
}

#[test]
fn materials_076_count_document_with_posting_block() {
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "20", "24000");
    // Count document for the plates; book quantity 20 frozen; movements blocked.
    let c = ok(&mut k, &create(nov(28), vec![own("M-100")], true, true));
    assert!(c.lines.is_empty());
    assert_eq!(count_doc(&k, &c).items[0].book, Some(dec("20")));
    assert_eq!(
        no(&mut k, &issue(nov(29), "M-100", "1")),
        Rejection::StockRule { key: s("M-100"), reason: "the stock is blocked by a count document" }
    );
    // A stock is in one open count document at a time.
    assert_eq!(
        no(&mut k, &create(nov(28), vec![own("M-100")], true, false)),
        Rejection::StockRule { key: s("M-100"), reason: "the stock is already in an open count document" }
    );
    // Counted 18 on 30 Nov: loss 2 x 1,200 posted at the count date.
    ok(&mut k, &count(&c, nov(30), vec![(1, "18")], |_| {}));
    let p = ok(&mut k, &post(&c, None));
    assert_eq!(p.date, nov(30));
    same(&p, vec![row(L::Offsetting, "233000", "2400"), row(L::Stock, "441400", "-2400")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("18"), dec("21600")));
    assert!(!count_doc(&k, &c).open());
    assert_eq!(no(&mut k, &post(&c, None)), Rejection::StockRule { key: c.number.clone(), reason: "no counted item to post" });
    // Block lifted with the posting.
    ok(&mut k, &issue(de(1), "M-100", "1"));
}

#[test]
fn materials_076_frozen_book_quantity() {
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "20", "24000");
    // Frozen at 20; counted 19; 3 issued after the count and before the posting: the
    // difference is 19 - 20 = -1, not 19 - 17.
    let c = ok(&mut k, &create(nov(28), vec![own("M-100")], true, false));
    ok(&mut k, &count(&c, nov(28), vec![(1, "19")], |_| {}));
    ok(&mut k, &issue(nov(29), "M-100", "3"));
    let p = ok(&mut k, &post(&c, None));
    same(&p, vec![row(L::Offsetting, "233000", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("16"), dec("19200")));
    // Without freezing, the book quantity at posting counts: 16 on the book, 17 counted.
    let d = ok(&mut k, &create(nov(30), vec![own("M-100")], false, false));
    ok(&mut k, &count(&d, nov(30), vec![(1, "17")], |_| {}));
    let g = ok(&mut k, &post(&d, None));
    same(&g, vec![row(L::Stock, "441400", "1200"), row(L::Offsetting, "233000", "-1200")]);
    // Reversing the posting reopens the count; reversing the count document itself is refused
    // while a later change stands.
    ok(&mut k, &reverse(nov(30), &g));
    assert!(count_doc(&k, &d).open());
    assert_eq!(stock(&k, "M-100", "P1"), (dec("16"), dec("19200")));
    assert!(matches!(no(&mut k, &reverse(nov(30), &d)), Rejection::ReversalBlocked { .. }));
}

#[test]
fn materials_077_recount_and_user_group_tolerance() {
    let mut c = cfg();
    c.inventory.count_tolerances.insert(s("WH"), CountTolerance { max_value: Some(dec("1000")), max_quantity: None });
    c.inventory.count_tolerances.insert(s("MGR"), CountTolerance::default());
    let mut k = Kernel::new(with_inventory_types(c));
    initial(&mut k, nov(1), "M-100", "20", "24000");
    let d = ok(&mut k, &create(nov(30), vec![own("M-100")], true, false));
    ok(&mut k, &count(&d, nov(30), vec![(1, "18")], |_| {}));
    // 2,400 is above the warehouse group's 1,000; a group is required once groups exist.
    assert_eq!(no(&mut k, &post(&d, Some("WH"))), Rejection::StockRule { key: s("M-100"), reason: "difference above the user group's tolerance" });
    assert_eq!(no(&mut k, &post(&d, None)), Rejection::HeaderFieldRequired { field: "tolerance profile" });
    assert_eq!(
        no(&mut k, &count(&d, nov(30), vec![(1, "19")], |_| {})),
        Rejection::StockRule { key: d.number.clone(), reason: "item already counted: recount it first" }
    );
    // Recount: 19 (loss 1,200), still above; the manager posts it.
    ok(&mut k, &count(&d, nov(30), vec![], |e| e.recount = vec![1]));
    assert_eq!(count_doc(&k, &d).items[0].recounts, 1);
    ok(&mut k, &count(&d, nov(30), vec![(1, "19")], |_| {}));
    assert!(no(&mut k, &post(&d, Some("WH"))) == Rejection::StockRule { key: s("M-100"), reason: "difference above the user group's tolerance" });
    let p = ok(&mut k, &post(&d, Some("MGR")));
    same(&p, vec![row(L::Offsetting, "233000", "1200"), row(L::Stock, "441400", "-1200")]);
}

#[test]
fn materials_078_inventory_of_special_stocks() {
    let mut k = Kernel::new(with_inventory_types(cfg_b()));
    // 100 bearings on consignment from V-1; 8 plates provided to V-1 (ours, 9,600).
    ok(&mut k, &sp_req(sp(A::Receipt, K::Consignment, "V-1", nov(2), "M-200", "100")));
    initial(&mut k, nov(1), "M-100", "8", "9600");
    ok(&mut k, &sp_req(sp(A::ToSpecial, K::AtVendor, "V-1", nov(2), "M-100", "8")));
    let cons = StockKey { special: s(K::Consignment.code()), owner: s("V-1"), ..own("M-200") };
    let at = StockKey { special: s(K::AtVendor.code()), owner: s("V-1"), ..own("M-100") };
    let d = ok(&mut k, &create(nov(30), vec![cons, at], true, false));
    ok(&mut k, &count(&d, nov(30), vec![(1, "97"), (2, "7")], |_| {}));
    // Consignment: quantity only (the vendor's goods). At the vendor: our value, 1 x 1,200.
    let p = ok(&mut k, &post(&d, None));
    same(&p, vec![row(L::Offsetting, "233000", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(special(&k, "M-200", K::Consignment, "V-1"), dec("97"));
    assert_eq!(special(&k, "M-100", K::AtVendor, "V-1"), dec("7"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("7"), dec("8400")));
}

#[test]
fn materials_079_cycle_counting_and_sampled_inventory() {
    let mut c = cfg();
    c.inventory.cycle_counting.insert(s("M-100"), 30);
    c.inventory.cycle_counting.insert(s("M-200"), 90);
    let mut k = Kernel::new(with_inventory_types(c));
    initial(&mut k, nov(1), "M-100", "20", "24000");
    initial(&mut k, nov(1), "M-200", "10", "15000");
    assert_eq!(cycle_count_due(&k.config, &k.state, "P1", nov(1)), vec![s("M-100"), s("M-200")]);
    // Sampled count: only the plates are selected; the bearings item is closed unposted.
    let d = ok(&mut k, &create(nov(15), vec![own("M-100"), own("M-200")], true, false));
    ok(&mut k, &count(&d, nov(15), vec![(1, "20")], |e| e.skip = vec![2]));
    let p = ok(&mut k, &post(&d, None));
    assert!(p.lines.is_empty());
    assert!(!count_doc(&k, &d).open());
    assert_eq!(stock(&k, "M-200", "P1"), (dec("10"), dec("15000")));
    // Plates counted on 15 Nov: due again from 15 Dec; bearings were never counted.
    assert_eq!(cycle_count_due(&k.config, &k.state, "P1", de(1)), vec![s("M-200")]);
    assert_eq!(cycle_count_due(&k.config, &k.state, "P1", de(15)), vec![s("M-100"), s("M-200")]);
}

fn at(mat: &str, sloc: &str) -> StockKey {
    StockKey::new(mat, "P1", sloc, StockType::Unrestricted)
}

const BLOCKED: &str = "the stock is blocked by a count document";

#[test]
fn issue_139_quantity_only_move_out_of_a_blocked_default_bucket() {
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "10", "12000");
    // 3 pcs to storage location A before the count; the default bucket keeps 7.
    ok(&mut k, &sm_with("TR_LOCATION", nov(2), "M-100", "3", |m| m.to_storage_location = Some(s("A"))));
    let c = ok(&mut k, &create(nov(28), vec![own("M-100")], true, true));
    assert_eq!(count_doc(&k, &c).items[0].book, Some(dec("7")));
    // Unrestricted to quality from the default bucket: no plant quantity change, but the
    // counted stock moves -> refused.
    assert_eq!(no(&mut k, &sm_req(sm("TR_FREE_QI", nov(29), "M-100", "5"))), Rejection::StockRule { key: s("M-100"), reason: BLOCKED });
    // Default bucket to storage location B: refused as well.
    assert_eq!(
        no(&mut k, &sm_with("TR_LOCATION", nov(29), "M-100", "1", |m| m.to_storage_location = Some(s("B")))),
        Rejection::StockRule { key: s("M-100"), reason: BLOCKED }
    );
    // A into the default bucket: refused (the counted stock changes).
    assert_eq!(
        no(
            &mut k,
            &sm_with("TR_LOCATION", nov(29), "M-100", "1", |m| {
                m.storage_location = Some(s("A"));
                m.to_storage_location = Some(s(""));
            })
        ),
        Rejection::StockRule { key: s("M-100"), reason: BLOCKED }
    );
    // A to B leaves the default bucket alone: allowed.
    ok(
        &mut k,
        &sm_with("TR_LOCATION", nov(29), "M-100", "1", |m| {
            m.storage_location = Some(s("A"));
            m.to_storage_location = Some(s("B"));
        }),
    );
    assert_eq!((bucket(&k, "M-100", "", StockType::Unrestricted), bucket(&k, "M-100", "B", StockType::Unrestricted)), (dec("7"), dec("1")));
    // All 7 found: no difference, nothing posted.
    ok(&mut k, &count(&c, nov(30), vec![(1, "7")], |_| {}));
    let p = ok(&mut k, &post(&c, None));
    assert!(p.lines.is_empty());
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("12000")));
}

#[test]
fn issue_140_reversal_of_a_goods_movement_is_blocked_during_a_count() {
    let mut k = Kernel::new(with_inventory_types(cfg()));
    let x = initial(&mut k, nov(1), "M-100", "10", "12000");
    let c = ok(&mut k, &create(nov(28), vec![own("M-100")], true, true));
    assert_eq!(no(&mut k, &reverse(nov(29), &x)), Rejection::StockRule { key: s("M-100"), reason: BLOCKED });
    // Count 10, posted (no difference); the reversal of the count posting itself is not
    // blocked by its own document, and once the count is closed the receipt can go.
    ok(&mut k, &count(&c, nov(30), vec![(1, "10")], |_| {}));
    ok(&mut k, &post(&c, None));
    ok(&mut k, &reverse(nov(30), &x));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
}

#[test]
fn issue_143_count_of_several_buckets_of_one_material_is_valued_cumulatively() {
    // 3 pcs for 100.00, one in each of storage locations A, B and C. All three counted 0:
    // 33.33 + 33.33 + 33.34 (the last piece takes the rest) = 100.00; nothing left on stock.
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "3", "100");
    for sloc in ["A", "B", "C"] {
        ok(&mut k, &sm_with("TR_LOCATION", nov(2), "M-100", "1", |m| m.to_storage_location = Some(s(sloc))));
    }
    let c = ok(&mut k, &create(nov(28), vec![at("M-100", "A"), at("M-100", "B"), at("M-100", "C")], true, true));
    ok(&mut k, &count(&c, nov(30), vec![(1, "0"), (2, "0"), (3, "0")], |_| {}));
    let p = ok(&mut k, &post(&c, None));
    same(
        &p,
        vec![
            row(L::Offsetting, "233000", "33.33"),
            row(L::Stock, "441400", "-33.33"),
            row(L::Offsetting, "233000", "33.33"),
            row(L::Stock, "441400", "-33.33"),
            row(L::Offsetting, "233000", "33.34"),
            row(L::Stock, "441400", "-33.34"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
}

#[test]
fn issue_147_count_gain_at_zero_stock_takes_the_last_moving_price() {
    // 10 @ 5.00 received and all issued: stock 0 / 0.00, moving price kept at 5.00. Counted
    // 2: gain 2 x 5.00 = 10.00 (stock Dr, inventory differences Cr).
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "10", "50");
    ok(&mut k, &issue(nov(2), "M-100", "10"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
    let c = ok(&mut k, &create(nov(28), vec![own("M-100")], true, false));
    ok(&mut k, &count(&c, nov(30), vec![(1, "2")], |_| {}));
    let p = ok(&mut k, &post(&c, None));
    same(&p, vec![row(L::Stock, "441400", "10"), row(L::Offsetting, "233000", "-10")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("2"), dec("10")));
}

/// Two count items of one material and plant (two storage locations) both lose their whole
/// stock: together they take the record's whole value. Each item valued against the stock
/// before the posting would take half of 1.01 rounded up twice (0.51 + 0.51) and leave the
/// record at zero quantity with a value of -0.01.
#[test]
fn count_items_of_one_record_overissue_value_by_rounding() {
    let mut k = Kernel::new(with_inventory_types(cfg()));
    initial(&mut k, nov(1), "M-100", "2", "1.01");
    let mv = |step: TransferStep| {
        Request::Logistics(LogisticsRequest::TwoStep(Box::new(TwoStepTransfer {
            step,
            date: nov(2),
            material: s("M-100"),
            plant: s("P1"),
            quantity: dec("1"),
            storage_location: None,
            stock_type: StockType::Unrestricted,
            to_plant: None,
            to_storage_location: Some(s("L2")),
            to_stock_type: StockType::Unrestricted,
        })))
    };
    ok(&mut k, &mv(TransferStep::Removal));
    ok(&mut k, &mv(TransferStep::Placement));
    let l2 = StockKey::new("M-100", "P1", "L2", StockType::Unrestricted);
    let c = ok(&mut k, &create(nov(28), vec![own("M-100"), l2], true, false));
    ok(&mut k, &count(&c, nov(30), vec![(1, "0"), (2, "0")], |_| {}));
    let p = ok(&mut k, &post(&c, None));
    let stock_total: rust_decimal::Decimal = p.lines.iter().filter(|l| l.role == L::Stock).map(|l| l.local).sum();
    assert_eq!(stock_total, dec("-1.01"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
}
