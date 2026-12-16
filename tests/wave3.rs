//! Wave 3: movement types, standard price, returns, credit memos and subsequent debits, price
//! and value changes, GR/IR maintenance and regrouping, stock as of a date. Expected numbers
//! worked out by hand.

use ledger_kernel::materials;
use ledger_kernel::sample::{self, dec, invoice, issue, receipt};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn d(day: u32) -> Date {
    Date::new(2026, 11, day)
}

fn s(x: &str) -> String {
    x.to_string()
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn mv(mt: &str, day: u32, mat: &str, plant: &str, qty: &str, value: Option<&str>) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s(mt),
        date: d(day),
        material: s(mat),
        plant: s(plant),
        quantity: dec(qty),
        value: value.map(dec),
        cost_center: Some(s("CC-100")),
        account: None,
        to_plant: None,
        reason: None,
    })
}

fn with(mut r: Request, f: impl FnOnce(&mut GoodsMovement)) -> Request {
    if let Request::GoodsMovement(m) = &mut r {
        f(m);
    }
    r
}

type Row = (LineRole, String, Decimal);

fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.local)).collect()
}

fn row(role: LineRole, acc: &str, local: &str) -> Row {
    (role, s(acc), dec(local))
}

fn stock(k: &Kernel, m: &str, p: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of(m, p);
    (b.quantity, b.local)
}

fn credit(day: u32, po: &str, kind: CreditKind, qty: &str, amount: &str) -> Request {
    Request::VendorCredit(VendorCredit {
        date: d(day),
        po: s(po),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        kind,
        quantity: dec(qty),
        amount: dec(amount),
        reference: None,
    })
}

// ---------------------------------------------------------------- movement types

#[test]
fn movement_types_choose_offsetting_account_and_checks() {
    let mut k = Kernel::new(sample::config());
    // Initial entry 10 pcs for 100.00 against the take-over clearing account (T10).
    let init = ok(&mut k, &mv("GR_INITIAL", 2, "M-100", "P1", "10", Some("100")));
    assert_eq!(rows(&init), vec![row(LineRole::Stock, "441400", "100"), row(LineRole::Offsetting, "278010", "-100")]);
    // Issue to cost centre 2 pcs (V1: 20.00) -> consumption.
    let iss = ok(&mut k, &mv("GI_CC", 3, "M-100", "P1", "2", None));
    assert_eq!(rows(&iss), vec![row(LineRole::Offsetting, "510900", "20"), row(LineRole::Stock, "441400", "-20")]);
    // Scrapping needs a reason, and its account cannot be typed over.
    assert_eq!(k.execute(&mv("GI_SCRAP", 3, "M-100", "P1", "1", None)).err(), Some(Rejection::HeaderFieldRequired { field: "reason" }));
    let scrap = with(mv("GI_SCRAP", 3, "M-100", "P1", "1", None), |m| m.reason = Some(s("rusted")));
    let over = with(scrap.clone(), |m| m.account = Some(s("600500")));
    assert_eq!(k.execute(&over).err(), Some(Rejection::AccountOverrideNotAllowed(s("600500"))));
    let sc = ok(&mut k, &scrap);
    assert_eq!(sc.lines.first().map(|l| (l.account.as_str(), l.local)), Some(("516300", dec("10"))));
    // 201 allows a typed account.
    let typed = ok(&mut k, &with(mv("GI_CC", 4, "M-100", "P1", "1", None), |m| m.account = Some(s("600500"))));
    assert_eq!(typed.lines.first().map(|l| l.account.as_str()), Some("600500"));
    // Cost centre required on 201; unknown type refused.
    assert_eq!(
        k.execute(&with(mv("GI_CC", 4, "M-100", "P1", "1", None), |m| m.cost_center = None)).err(),
        Some(Rejection::HeaderFieldRequired { field: "cost center" })
    );
    assert_eq!(k.execute(&mv("999", 4, "M-100", "P1", "1", None)).err(), Some(Rejection::UnknownMovementType(s("999"))));
    // Receipt without order and no value: at the current price (6 left for 60.00 -> 10.00).
    let wo = ok(&mut k, &mv("GR_NO_PO", 5, "M-100", "P1", "3", None));
    assert_eq!(rows(&wo), vec![row(LineRole::Stock, "441400", "30"), row(LineRole::Offsetting, "271200", "-30")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("9"), dec("90")));
}

// ---------------------------------------------------------------- standard price

#[test]
fn standard_price_receipt_and_invoice() {
    // Worked example (22): standard 10.00; 100 pcs on hand (1,000.00). Receipt 50 at 10.40:
    // stock 500.00, price difference 20.00, GR/IR -520.00. Invoice 50 for 525.00: GR/IR
    // 520.00, price difference 5.00, vendor -525.00; stock untouched.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &mv("GR_INITIAL", 2, "M-400", "P1", "100", Some("1000")));
    let gr = ok(&mut k, &receipt(d(3), "PO-S", "M-400", "P1", "50", "10.40", "INR"));
    assert_eq!(
        rows(&gr),
        vec![row(LineRole::Stock, "441400", "500"), row(LineRole::GrIr, "270200", "-520"), row(LineRole::PriceDifference, "333300", "20")]
    );
    let inv = ok(&mut k, &invoice(d(4), "PO-S", "50", "525"));
    assert_eq!(
        rows(&inv),
        vec![row(LineRole::GrIr, "270200", "520"), row(LineRole::PriceDifference, "333300", "5"), row(LineRole::Vendor, "220900", "-525")]
    );
    assert_eq!(stock(&k, "M-400", "P1"), (dec("150"), dec("1500")));
}

#[test]
fn transfer_to_a_plant_at_standard_and_price_change() {
    // Worked example (16): plant P1 has 100 pcs for 1,050.00; P2 values at standard 10.00.
    // Transfer 10: P1 -105.00 (V1), P2 +100.00, price difference 5.00.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &mv("GR_INITIAL", 2, "M-400", "P1", "100", Some("1000")));
    // Price change P1 to 10.50 revalues 100 pcs: +50.00 against revaluation (gain account).
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: d(3), material: s("M-400"), plant: s("P1"), price: dec("10.50") }));
    assert_eq!(rows(&pc), vec![row(LineRole::Stock, "441400", "50"), row(LineRole::Revaluation, "336300", "-50")]);
    let t = ok(&mut k, &with(mv("TR_PLANT", 4, "M-400", "P1", "10", None), |m| m.to_plant = Some(s("P2"))));
    assert_eq!(
        rows(&t),
        vec![row(LineRole::Stock, "441400", "-105"), row(LineRole::Stock, "441400", "100"), row(LineRole::PriceDifference, "333300", "5")]
    );
    assert_eq!(stock(&k, "M-400", "P2"), (dec("10"), dec("100")));
    // Same price again: a document for the record, no value lines (P2, P9).
    let same = ok(&mut k, &Request::PriceChange(PriceChange { date: d(5), material: s("M-400"), plant: s("P2"), price: dec("10") }));
    assert!(same.lines.is_empty() && same.price_changes.len() == 1);
    assert_eq!(k.execute(&with(mv("TR_PLANT", 4, "M-400", "P1", "1", None), |m| m.to_plant = Some(s("P1")))).err(), Some(Rejection::SamePlant));
}

#[test]
fn moving_price_change_revalues_and_zero_stock_keeps_no_value() {
    // Worked example (19): 6 pcs for 72.00 (12.00); new price 11.00 -> stock -6.00, loss 6.00.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &mv("GR_INITIAL", 2, "M-100", "P1", "6", Some("72")));
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: d(3), material: s("M-100"), plant: s("P1"), price: dec("11") }));
    assert_eq!(rows(&pc), vec![row(LineRole::Stock, "441400", "-6"), row(LineRole::Revaluation, "336000", "6")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("6"), dec("66")));
}

#[test]
fn moving_price_jump_warns() {
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-V", "M-100", "P1", "10", "5", "INR"));
    let p = k.config.clone();
    let r = receipt(d(3), "PO-W", "M-100", "P1", "10", "50", "INR");
    let posting = post(&p, &k.state, &r).expect("posts");
    assert_eq!(posting.messages.first().map(|m| m.rule.as_str()), Some("V7"));
    k.config.moving_price_change_is_error = true;
    assert!(matches!(k.execute(&r).err(), Some(Rejection::MovingPriceChange { .. })));
}

// ---------------------------------------------------------------- returns, credits

#[test]
fn return_to_vendor_uses_open_then_invoiced_values() {
    // Receipt 10 @ 5.00; invoice 6 for 33.00 (GR/IR cleared 30.00, 3.00 to stock -> 53.00).
    // Return 6: 4 uninvoiced at their 20.00, 2 more at the invoiced GR/IR value 30/6 = 5.00
    // -> GR/IR +30.00; stock can carry it -> stock -30.00, no price difference (V5).
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-R", "M-100", "P2", "10", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-R", "6", "33"));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("10"), dec("53")));
    let rt = |q: &str| Request::ReturnToVendor(ReturnToVendor { date: d(4), po: s("PO-R"), quantity: dec(q) });
    assert_eq!(k.execute(&rt("11")).err(), Some(Rejection::ReturnExceedsReceived { po: s("PO-R"), received: dec("10"), requested: dec("11") }));
    let ret = ok(&mut k, &rt("6"));
    assert_eq!(rows(&ret), vec![row(LineRole::GrIr, "270200", "30"), row(LineRole::Stock, "441400", "-30")]);
    assert_eq!(stock(&k, "M-100", "P2"), (dec("4"), dec("23")));
    let o = k.state.open_receipts.get("PO-R").expect("order");
    assert_eq!((o.quantity, o.local, o.received_quantity), (dec("-2"), dec("-10"), dec("4")));
}

#[test]
fn credit_memo_after_the_goods_were_consumed() {
    // Worked example (18): receipt 10 @ 5.00, invoice 10 for 55.00 (stock +5.00), all 10
    // issued; credit memo 10 for 55.00: vendor +55, GR/IR -50, nothing on hand -> price
    // difference -5.00.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-C", "M-200", "P1", "10", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-C", "10", "55"));
    ok(&mut k, &issue(d(4), "M-200", "P1", "10"));
    let cm = ok(&mut k, &credit(5, "PO-C", CreditKind::CreditMemo, "10", "55"));
    assert_eq!(
        rows(&cm),
        vec![row(LineRole::GrIr, "270200", "-50"), row(LineRole::PriceDifference, "333300", "-5"), row(LineRole::Vendor, "220900", "55")]
    );
    // Nothing invoiced any more (R7).
    assert_eq!(
        k.execute(&credit(6, "PO-C", CreditKind::CreditMemo, "1", "5")).err(),
        Some(Rejection::CreditExceedsInvoiced { po: s("PO-C"), invoiced: dec("0"), requested: dec("1") })
    );
}

#[test]
fn subsequent_debit_follows_the_goods() {
    // Receipt 10 @ 5, invoice 10 for 50, 4 issued (6 left). Subsequent debit 10 pcs, 10.00:
    // 6/10 to stock (6.00), 4.00 to price differences, vendor -10.00; quantity unchanged.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-D", "M-200", "P2", "10", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-D", "10", "50"));
    ok(&mut k, &issue(d(4), "M-200", "P2", "4"));
    let sd = ok(&mut k, &credit(5, "PO-D", CreditKind::SubsequentDebit, "10", "10"));
    assert_eq!(
        rows(&sd),
        vec![row(LineRole::Stock, "441400", "6"), row(LineRole::PriceDifference, "333300", "4"), row(LineRole::Vendor, "220900", "-10")]
    );
    assert_eq!(stock(&k, "M-200", "P2"), (dec("6"), dec("36")));
    // Subsequent credit of the same: back again.
    ok(&mut k, &credit(6, "PO-D", CreditKind::SubsequentCredit, "10", "10"));
    assert_eq!(stock(&k, "M-200", "P2"), (dec("6"), dec("30")));
}

#[test]
fn material_value_change_by_coverage() {
    // 6 on hand for 60.00; +20.00 for 10 pcs: 6/10 -> stock 12.00, price difference 8.00.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &mv("GR_INITIAL", 2, "M-200", "P1", "6", Some("60")));
    let r = Request::MaterialValue(MaterialValue {
        date: d(3),
        material: s("M-200"),
        plant: s("P1"),
        quantity: dec("10"),
        amount: dec("20"),
        offset_account: s("672400"),
    });
    let doc = ok(&mut k, &r);
    assert_eq!(
        rows(&doc),
        vec![row(LineRole::Stock, "441400", "12"), row(LineRole::PriceDifference, "333300", "8"), row(LineRole::Entered, "672400", "-20")]
    );
    // A credit larger than the value: stock goes to zero, the rest to price differences.
    let r2 = Request::MaterialValue(MaterialValue {
        date: d(4),
        material: s("M-200"),
        plant: s("P1"),
        quantity: dec("6"),
        amount: dec("-100"),
        offset_account: s("672400"),
    });
    let doc2 = ok(&mut k, &r2);
    assert_eq!(rows(&doc2).first().cloned(), Some(row(LineRole::Stock, "441400", "-72")));
}

#[test]
fn reversing_a_paid_vendor_invoice_leaves_a_debit_to_collect() {
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-P", "M-100", "P1", "10", "5", "INR"));
    let inv = ok(&mut k, &invoice(d(3), "PO-P", "10", "50"));
    let vl = inv.lines.iter().find(|l| l.role == LineRole::Vendor).expect("vendor").no;
    let item = ItemRef { document: inv.number.clone(), line: vl };
    let pay = Request::Clearing(Clearing {
        date: d(4),
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("220900"),
        partner: Some(s("V-1")),
        items: vec![item.clone()],
        bank: Some((s("111400"), dec("49"))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    });
    ok(&mut k, &pay);
    let rev = ok(&mut k, &Request::Reversal(Reversal { date: d(5), document: inv.number.clone(), reason: s("02") }));
    let mirror = ItemRef { document: rev.number.clone(), line: vl };
    assert!(k.state.cleared.contains_key(&item));
    assert!(k.state.open.contains(&mirror));
    assert_eq!(k.state.balance("220900").local, dec("50")); // the vendor owes us the invoice amount back
}

// ---------------------------------------------------------------- GR/IR

#[test]
fn grir_maintenance_writes_off_by_coverage_and_can_be_reversed() {
    // Receipt 10 @ 5 (50), invoice 8 for 40: 2 pcs / 10.00 never invoiced. 9 issued, 1 left
    // (5.00). Maintenance: GR/IR +10.00; offset -10.00 split 1/2 -> stock -5.00, price
    // difference -5.00.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-G", "M-300", "P1", "10", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-G", "8", "40"));
    ok(&mut k, &issue(d(4), "M-300", "P1", "9"));
    assert_eq!(materials::grir_candidates(&k.state, d(30), Some(dec("25")), Some(dec("100"))), vec![s("PO-G")]);
    assert!(materials::grir_candidates(&k.state, d(2), None, None).is_empty()); // last movement after the key date
    let m = ok(&mut k, &Request::GrirMaintenance(GrirMaintenance { date: d(10), po: s("PO-G") }));
    assert_eq!(
        rows(&m),
        vec![row(LineRole::GrIr, "270200", "10"), row(LineRole::Stock, "840300", "-5"), row(LineRole::PriceDifference, "333300", "-5")]
    );
    assert_eq!(k.state.open_receipts.get("PO-G").map(|o| o.quantity), Some(dec("0")));
    ok(&mut k, &Request::Reversal(Reversal { date: d(11), document: m.number.clone(), reason: s("02") }));
    assert_eq!(k.state.open_receipts.get("PO-G").map(|o| (o.quantity, o.local)), Some((dec("2"), dec("10"))));
}

#[test]
fn grir_regrouping_splits_both_directions_and_is_reversed() {
    let mut k = Kernel::new(sample::config());
    // PO-A: received 10 @ 5, not invoiced -> GR/IR credit 50.
    ok(&mut k, &receipt(d(2), "PO-A", "M-100", "P1", "10", "5", "INR"));
    // PO-B: received 10 @ 5, invoiced 12 for 60 -> GR/IR debit 10 (invoiced, not received).
    ok(&mut k, &receipt(d(2), "PO-B", "M-200", "P1", "10", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-B", "12", "60"));
    let g = ok(&mut k, &Request::GrirRegroup(KeyDate { date: d(30) }));
    assert_eq!(
        rows(&g),
        vec![
            row(LineRole::Entered, "270600", "50"),
            row(LineRole::Entered, "270800", "-50"),
            row(LineRole::Entered, "270600", "-10"),
            row(LineRole::Entered, "271000", "10"),
        ]
    );
    ok(&mut k, &Request::Reversal(Reversal { date: Date::new(2026, 12, 1), document: g.number.clone(), reason: s("02") }));
    assert_eq!(k.state.balance("270600").local, dec("0"));
}

// ---------------------------------------------------------------- stock as of a date

#[test]
fn stock_as_of_date_forward_equals_rollback() {
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-1", "M-100", "P1", "10", "5", "INR"));
    ok(&mut k, &issue(d(5), "M-100", "P1", "4"));
    ok(&mut k, &receipt(d(8), "PO-2", "M-100", "P1", "10", "6", "INR"));
    // Posted later but dated earlier: still counts by posting date (S7).
    ok(&mut k, &mv("GR_INITIAL", 3, "M-200", "P2", "1", Some("7")));
    for day in [1, 2, 3, 5, 7, 8, 30] {
        assert_eq!(materials::stock_as_of(&k.state, d(day)), materials::stock_as_of_rollback(&k.state, d(day)), "day {day}");
    }
    let at6 = materials::stock_as_of(&k.state, d(6));
    let b = at6.get(&(s("M-100"), s("P1"))).expect("stock");
    assert_eq!((b.quantity, b.local), (dec("6"), dec("30")));
}

#[test]
fn issue_136_subsequent_debit_on_an_invoice_ahead_line() {
    // Receipt 6 @ 5.00 = 30.00; invoice 10 for 50.00 (4 invoiced ahead: GR/IR -4 / -20.00).
    // Subsequent debit 10 pcs, 10.00: 4/10 = 4.00 follows the goods not yet received into
    // GR/IR; the other 6.00 belongs to the 6 received pieces, all on hand -> stock 6.00, no
    // price difference.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-136", "M-200", "P2", "6", "5", "INR"));
    ok(&mut k, &invoice(d(3), "PO-136", "10", "50"));
    assert_eq!(stock(&k, "M-200", "P2"), (dec("6"), dec("30")));
    let o = k.state.open_receipts.get("PO-136").expect("order");
    assert_eq!((o.quantity, o.local), (dec("-4"), dec("-20")));
    let sd = ok(&mut k, &credit(4, "PO-136", CreditKind::SubsequentDebit, "10", "10"));
    assert_eq!(rows(&sd), vec![row(LineRole::GrIr, "270200", "4"), row(LineRole::Stock, "441400", "6"), row(LineRole::Vendor, "220900", "-10")]);
    assert_eq!(stock(&k, "M-200", "P2"), (dec("6"), dec("36")));
    let o = k.state.open_receipts.get("PO-136").expect("order");
    assert_eq!((o.quantity, o.local), (dec("-4"), dec("-24")));
}

#[test]
fn issue_151_return_to_vendor_with_extreme_amounts_is_refused_not_a_crash() {
    // Receipt 1 pc at 1,000,000,000,000,000.00 plus 1 pc at 100.00 on hand. Returning the
    // first piece needs 10^15 x 10^15 on the way to the document-currency stock value: above
    // the decimal range, so the return is refused with an overflow instead of a panic.
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &receipt(d(2), "PO-151", "M-200", "P2", "1", "1000000000000000", "INR"));
    ok(&mut k, &mv("GR_INITIAL", 2, "M-200", "P2", "1", Some("100")));
    let rt = Request::ReturnToVendor(ReturnToVendor { date: d(3), po: s("PO-151"), quantity: dec("1") });
    assert_eq!(k.execute(&rt).err(), Some(Rejection::Overflow));
}

fn reverse(day: u32, doc: &Document) -> Request {
    Request::Reversal(Reversal { date: d(day), document: doc.number.clone(), reason: s("02") })
}

fn price_reversal_refused(doc: &Document) -> Option<Rejection> {
    Some(Rejection::ReversalBlocked { document: doc.number.clone(), reason: "a price change is not reversed; post a new price change" })
}

/// Issue #326, standard price with stock: 4 pcs of M-400 in P1 at standard 10.00 = 40.00. The
/// price change to 12.00 revalues them to 48.00: stock +8.00 against the revaluation gain. Its
/// reversal is refused (standard practice): before the fix the mirror left the standard at
/// 12.00, so the stock stayed at 48.00 and price differences took a gain of 8.00. A new price
/// change back to 10.00 corrects it: stock -8.00 against the revaluation loss, 4 pcs / 40.00.
#[test]
fn issue_326_standard_price_change_with_stock_is_not_reversed() {
    let mut k = Kernel::new(sample::config());
    ok(&mut k, &mv("GR_INITIAL", 2, "M-400", "P1", "4", Some("40")));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("4"), dec("40")));
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: d(3), material: s("M-400"), plant: s("P1"), price: dec("12") }));
    assert_eq!(rows(&pc), vec![row(LineRole::Stock, "441400", "8"), row(LineRole::Revaluation, "336300", "-8")]);
    assert_eq!(k.execute(&reverse(4, &pc)).err(), price_reversal_refused(&pc));
    assert!(!k.state.reversed.contains(&pc.number));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("4"), dec("48")));
    assert_eq!(k.state.prices.get(&(s("M-400"), s("P1"))), Some(&dec("12")));
    let back = ok(&mut k, &Request::PriceChange(PriceChange { date: d(4), material: s("M-400"), plant: s("P1"), price: dec("10") }));
    assert_eq!(rows(&back), vec![row(LineRole::Stock, "441400", "-8"), row(LineRole::Revaluation, "336000", "8")]);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("4"), dec("40")));
    assert_eq!(k.state.prices.get(&(s("M-400"), s("P1"))), Some(&dec("10")));
}

/// Issue #326, moving price at zero stock: the price change of M-100 in P1 to 11.00 posts no
/// value, only the price. Its reversal is refused (before the fix it went through and left
/// 11.00 set); the price stays 11.00 and nothing is posted: no stock, no value.
#[test]
fn issue_326_moving_price_change_at_zero_stock_is_not_reversed() {
    let mut k = Kernel::new(sample::config());
    let pc = ok(&mut k, &Request::PriceChange(PriceChange { date: d(3), material: s("M-100"), plant: s("P1"), price: dec("11") }));
    assert!(pc.lines.is_empty() && pc.price_changes.len() == 1);
    let docs = k.state.documents.len();
    assert_eq!(k.execute(&reverse(4, &pc)).err(), price_reversal_refused(&pc));
    assert_eq!(k.state.documents.len(), docs);
    assert_eq!(k.state.prices.get(&(s("M-100"), s("P1"))), Some(&dec("11")));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("0"), dec("0")));
}
