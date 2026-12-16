//! Use cases: procure-to-pay, payables and inventory of the sample company (catalogue in
//! docs/usecases/p2p.md; test names follow its IDs). Every expected number is worked out by
//! hand in the comment above the assertion. The audit runs after every posting.
//!
//! Rates of the sample company: USD 83 from 1 Apr 2026, 84 from 1 Dec, 85 from 10 Dec;
//! EUR 90.1234 INR / 1.0850 USD; JPY 0.5555 INR / 0.0066 USD. Vendor V-1 pays on 2-10N30.

use ledger_kernel::materials;
use ledger_kernel::payments::{self, ExceptionReason, PaymentException, PaymentRun};
use ledger_kernel::periods;
use ledger_kernel::sample::{self, dec, invoice, issue, journal, receipt};
use ledger_kernel::*;
use rust_decimal::Decimal;
use LineRole as L;

// ---------------------------------------------------------------- helpers

fn s(x: &str) -> String {
    x.to_string()
}

fn nov(day: u32) -> Date {
    Date::new(2026, 11, day)
}

fn de(day: u32) -> Date {
    Date::new(2026, 12, day)
}

/// Sample company plus what these use cases need: tax, customs, asset, WIP, retention and
/// inventory-difference accounts, an MSME vendor on 45-day terms and four more movement types
/// (physical inventory gain/loss, return from cost centre, receipt from production).
fn cfg() -> Config {
    let mut c = sample::config();
    for (no, name) in [
        ("125100", "IGST input credit"),
        ("125110", "CGST input credit"),
        ("125120", "SGST input credit"),
        ("125130", "IGST input credit, reverse charge"),
        ("225130", "IGST payable, reverse charge"),
        ("225200", "TDS payable"),
        ("677200", "Customs duty clearing"),
        ("210000", "Plant and machinery"),
        ("165000", "Retention money payable"),
        ("791000", "Work in progress"),
        ("233000", "Inventory differences"),
    ] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
    }
    c.payment_terms.insert(
        s("N45"),
        PaymentTerm {
            description: s("Net 45 days (MSME)"),
            baseline: BaselineRule::DocumentDate,
            entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1: None, discount2: None, net_days: 45 }],
            customers_only: false,
            vendors_only: true,
            payment_block: false,
        },
    );
    c.partners.insert(
        s("V-2"),
        Partner {
            name: s("Precision Machining Works (MSME)"),
            kind: AccountKind::Vendor,
            account: Some(s("220900")),
            tolerance_group: None,
            payment_terms: Some(s("N45")),
            bank_account: Some(s("00098765432/SBIN0000002")),
            credit: None,
            interest: None,
        },
    );
    let mt = |description: &str, kind: MovementKind, modifier: &str| MovementType {
        description: s(description),
        kind,
        modifier: Some(s(modifier)),
        reason_required: false,
        account_override_allowed: false,
        cost_center_required: false,
    };
    c.movement_types.insert(s("PI_GAIN"), mt("Physical inventory gain", MovementKind::Receipt, "INV"));
    c.movement_types.insert(s("PI_LOSS"), mt("Physical inventory loss", MovementKind::Issue, "INV"));
    c.movement_types.insert(s("GR_CC"), mt("Return from cost centre", MovementKind::Receipt, "CONS"));
    c.movement_types.insert(s("101P"), mt("Receipt from production", MovementKind::Receipt, "WIP"));
    for (modifier, account) in [("INV", "233000"), ("WIP", "791000")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Offsetting,
            valuation_class: None,
            account: s(account),
            credit_account: None,
            modifier: Some(s(modifier)),
        });
    }
    c
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

type Row = (LineRole, String, Decimal);

fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.local)).collect()
}

fn row(role: LineRole, acc: &str, local: &str) -> Row {
    (role, s(acc), dec(local))
}

type Row3 = (LineRole, String, Decimal, Decimal, Decimal);

fn rows3(doc: &Document) -> Vec<Row3> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn row3(role: LineRole, acc: &str, doc: &str, local: &str, group: &str) -> Row3 {
    (role, s(acc), dec(doc), dec(local), dec(group))
}

fn stock(k: &Kernel, m: &str, p: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of(m, p);
    (b.quantity, b.local)
}

/// Open GR/IR of an order: quantity and company-currency value (received, not invoiced).
fn open(k: &Kernel, po: &str) -> (Decimal, Decimal) {
    k.state.open_receipts.get(po).map(|o| (o.quantity, o.local)).unwrap_or_default()
}

fn bal(k: &Kernel, acc: &str) -> Decimal {
    k.state.balance(acc).local
}

fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

/// The vendor item of an invoice, credit memo or reversal.
fn vitem(doc: &Document) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.role == L::Vendor).expect("vendor line");
    item(doc, l.no)
}

fn blocks(doc: &Document) -> Vec<BlockReason> {
    doc.lines.iter().find(|l| l.role == L::Vendor).map(|l| l.payment_block.clone()).unwrap_or_default()
}

fn inv_with(date: Date, po: &str, qty: &str, amount: &str, f: impl FnOnce(&mut VendorInvoice)) -> Request {
    let mut r = invoice(date, po, qty, amount);
    if let Request::VendorInvoice(v) = &mut r {
        f(v);
    }
    r
}

fn mv(mt: &str, date: Date, mat: &str, plant: &str, qty: &str, value: Option<&str>) -> Request {
    Request::GoodsMovement(GoodsMovement {
        movement_type: s(mt),
        date,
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

fn mv_with(mut r: Request, f: impl FnOnce(&mut GoodsMovement)) -> Request {
    if let Request::GoodsMovement(m) = &mut r {
        f(m);
    }
    r
}

fn credit(date: Date, po: &str, kind: CreditKind, qty: &str, amount: &str) -> Request {
    Request::VendorCredit(VendorCredit {
        date,
        po: s(po),
        vendor_account: s("220900"),
        vendor: s("V-1"),
        kind,
        quantity: dec(qty),
        amount: dec(amount),
        reference: None,
    })
}

fn ret(date: Date, po: &str, qty: &str) -> Request {
    Request::ReturnToVendor(ReturnToVendor { date, po: s(po), quantity: dec(qty) })
}

fn pay(date: Date, cur: &str, items: Vec<ItemRef>, bank: Option<&str>, mode: ClearingMode) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s("220900"),
        partner: Some(s("V-1")),
        items,
        bank: bank.map(|a| (s("111400"), dec(a))),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

fn pay_with(mut r: Request, f: impl FnOnce(&mut Clearing)) -> Request {
    if let Request::Clearing(c) = &mut r {
        f(c);
    }
    r
}

fn rev(date: Date, doc: &Document, reason: &str) -> Request {
    Request::Reversal(Reversal { date, document: doc.number.clone(), reason: s(reason) })
}

fn jl(account: &str, partner: Option<&str>, amount: &str, cost_center: Option<&str>) -> JournalLine {
    JournalLine { account: s(account), partner: partner.map(s), amount: dec(amount), cost_center: cost_center.map(s), ..Default::default() }
}

fn jr(date: Date, lines: Vec<JournalLine>) -> Request {
    let mut r = journal("JE", date, "INR", &[]);
    if let Request::Journal(j) = &mut r {
        j.lines = lines;
    }
    r
}

/// Vendor bill without order (expense): line 1 = vendor item.
fn bill(k: &mut Kernel, date: Date, vendor: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &journal("JE", date, "INR", &[("220900", Some(vendor), &neg), ("600500", None, amount)]))
}

fn value(date: Date, mat: &str, plant: &str, qty: &str, amount: &str, offset: &str) -> Request {
    Request::MaterialValue(MaterialValue {
        date,
        material: s(mat),
        plant: s(plant),
        quantity: dec(qty),
        amount: dec(amount),
        offset_account: s(offset),
    })
}

fn price(date: Date, mat: &str, plant: &str, p: &str) -> Request {
    Request::PriceChange(PriceChange { date, material: s(mat), plant: s(plant), price: dec(p) })
}

fn change(date: Date, it: &ItemRef, release: Vec<BlockReason>, block: Vec<BlockReason>) -> Request {
    Request::ChangeItem(ChangeItem { date, item: it.clone(), release, block, baseline: None, user: s("buyer1") })
}

fn run(date: Date, next_date: Date) -> PaymentRun {
    PaymentRun { date, next_date, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None }
}

// ================================================================ procure to pay

#[test]
fn p2p_01_goods_receipt_inr_against_order() {
    // 100 pcs steel plate @ 1,250.00 = 1,25,000.00 INR; group 1,25,000 / 83 = 1,506.02 USD.
    let mut k = kernel();
    let gr = ok(&mut k, &receipt(nov(2), "PO-101", "M-100", "P1", "100", "1250", "INR"));
    assert_eq!(gr.doc_type, "GRN");
    assert_eq!(rows3(&gr), vec![row3(L::Stock, "441400", "125000", "125000", "1506.02"), row3(L::GrIr, "270200", "-125000", "-125000", "-1506.02")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("125000")));
    assert_eq!(open(&k, "PO-101"), (dec("100"), dec("125000")));
    assert_eq!(bal(&k, "270200"), dec("-125000"));
    // Refusals: no quantity, no price, unknown material.
    assert_eq!(k.execute(&receipt(nov(2), "PO-101", "M-100", "P1", "0", "1250", "INR")).err(), Some(Rejection::NotPositive("quantity")));
    assert_eq!(k.execute(&receipt(nov(2), "PO-101", "M-100", "P1", "1", "0", "INR")).err(), Some(Rejection::NotPositive("unit price")));
    assert_eq!(k.execute(&receipt(nov(2), "PO-999", "M-999", "P1", "1", "1", "INR")).err(), Some(Rejection::UnknownMaterial(s("M-999"))));
}

#[test]
fn p2p_02_goods_receipt_usd_import_and_order_consistency() {
    // 200 bearings @ 12.50 USD = 2,500 USD on 5 Dec at 84 = 2,10,000.00 INR, group 2,500.
    // Second delivery 100 @ 12.50 = 1,250 USD on 11 Dec at 85 = 1,06,250.00 INR.
    let mut k = kernel();
    let gr = ok(&mut k, &receipt(de(5), "PO-102", "M-200", "P1", "200", "12.50", "USD"));
    assert_eq!(gr.currency, "USD");
    assert_eq!(rows3(&gr), vec![row3(L::Stock, "441400", "2500", "210000", "2500"), row3(L::GrIr, "270200", "-2500", "-210000", "-2500")]);
    ok(&mut k, &receipt(de(11), "PO-102", "M-200", "P1", "100", "12.50", "USD"));
    let o = k.state.open_receipts.get("PO-102").expect("order");
    assert_eq!((o.quantity, o.doc, o.local, o.group), (dec("300"), dec("3750"), dec("316250"), dec("3750")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("300"), dec("316250")));
    // The order keeps its currency, material and plant.
    let mismatch = |reason| Some(Rejection::PurchaseOrderMismatch { po: s("PO-102"), reason });
    assert_eq!(k.execute(&receipt(de(11), "PO-102", "M-200", "P1", "1", "1", "EUR")).err(), mismatch("currency differs from earlier postings"));
    assert_eq!(k.execute(&receipt(de(11), "PO-102", "M-100", "P1", "1", "1", "USD")).err(), mismatch("material differs from earlier postings"));
    assert_eq!(k.execute(&receipt(de(11), "PO-102", "M-200", "P2", "1", "1", "USD")).err(), mismatch("plant differs from earlier postings"));
}

#[test]
fn p2p_03_goods_receipt_eur_and_jpy_and_jpy_invoice() {
    // EUR: 10 @ 450 = 4,500 EUR x 90.1234 = 4,05,555.30 INR; x 1.0850 = 4,882.50 USD.
    // JPY: 100 @ 1,234 = 1,23,400 JPY x 0.5555 = 68,548.70 INR; x 0.0066 = 814.44 USD.
    let mut k = kernel();
    let e = ok(&mut k, &receipt(nov(5), "PO-103E", "M-200", "P2", "10", "450", "EUR"));
    assert_eq!(rows3(&e)[0], row3(L::Stock, "441400", "4500", "405555.30", "4882.50"));
    let j = ok(&mut k, &receipt(nov(5), "PO-103J", "M-200", "P2", "100", "1234", "JPY"));
    assert_eq!(rows3(&j)[0], row3(L::Stock, "441400", "123400", "68548.70", "814.44"));
    // 4,05,555.30 + 68,548.70 = 4,74,104.00 for 110 pcs.
    assert_eq!(stock(&k, "M-200", "P2"), (dec("110"), dec("474104.00")));
    // JPY has no decimals.
    assert_eq!(
        k.execute(&invoice(nov(6), "PO-103J", "100", "123400.5")).err(),
        Some(Rejection::TooManyDecimals { currency: s("JPY"), amount: dec("123400.5") })
    );
    // Exact invoice at the same rate: GR/IR cleared, nothing else.
    let i = ok(&mut k, &invoice(nov(6), "PO-103J", "100", "123400"));
    assert_eq!(
        rows3(&i),
        vec![row3(L::GrIr, "270200", "123400", "68548.70", "814.44"), row3(L::Vendor, "220900", "-123400", "-68548.70", "-814.44")]
    );
    assert_eq!(open(&k, "PO-103J"), (dec("0"), dec("0")));
    assert_eq!(open(&k, "PO-103E"), (dec("10"), dec("405555.30")));
}

#[test]
fn p2p_04_partial_deliveries_each_invoiced() {
    // GR 40 @ 1,000 -> invoice 40 for 40,000 -> GR 60 @ 1,000 -> invoice 60 for 60,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(3), "PO-104", "M-100", "P1", "40", "1000", "INR"));
    let i1 = ok(&mut k, &invoice(nov(4), "PO-104", "40", "40000"));
    assert_eq!(rows(&i1), vec![row(L::GrIr, "270200", "40000"), row(L::Vendor, "220900", "-40000")]);
    assert_eq!(open(&k, "PO-104"), (dec("0"), dec("0")));
    ok(&mut k, &receipt(nov(10), "PO-104", "M-100", "P1", "60", "1000", "INR"));
    assert_eq!(open(&k, "PO-104"), (dec("60"), dec("60000")));
    ok(&mut k, &invoice(nov(12), "PO-104", "60", "60000"));
    let o = k.state.open_receipts.get("PO-104").expect("order");
    assert_eq!((o.quantity, o.local, o.received_quantity, o.received_local), (dec("0"), dec("0"), dec("100"), dec("100000")));
    assert_eq!(bal(&k, "270200"), dec("0"));
    assert_eq!(bal(&k, "220900"), dec("-100000"));
}

#[test]
fn p2p_06_invoice_with_supplier_reference_and_terms() {
    // Invoice 6 Nov on 2-10N30: 2 % until 16 Nov, net 6 Dec. Terms typed N30: net 6 Dec, no
    // discount.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-106", "M-200", "P1", "10", "1500", "INR"));
    let i = ok(&mut k, &inv_with(nov(6), "PO-106", "10", "15000", |v| v.reference = Some(s("PS/26-27/0457"))));
    assert_eq!(i.reference.as_deref(), Some("PS/26-27/0457"));
    let due = terms::item_due(&k.config, &k.state, &vitem(&i)).expect("due");
    assert_eq!((due.discount1, due.net), (Some((nov(16), dec("2"))), de(6)));
    ok(&mut k, &receipt(nov(2), "PO-106B", "M-200", "P1", "10", "1500", "INR"));
    let i2 = ok(&mut k, &inv_with(nov(6), "PO-106B", "10", "15000", |v| v.terms = Some(s("N30"))));
    let due2 = terms::item_due(&k.config, &k.state, &vitem(&i2)).expect("due");
    assert_eq!((due2.discount1, due2.net), (None, de(6)));
    // Terms for customers only cannot be used.
    k.config.payment_terms.get_mut("N30").expect("N30").customers_only = true;
    ok(&mut k, &receipt(nov(2), "PO-106C", "M-200", "P1", "1", "1500", "INR"));
    assert_eq!(
        k.execute(&inv_with(nov(6), "PO-106C", "1", "1500", |v| v.terms = Some(s("N30")))).err(),
        Some(Rejection::TermNotAllowed { terms: s("N30"), kind: AccountKind::Vendor })
    );
}

#[test]
fn p2p_07_price_variance_within_tolerance_goes_to_stock() {
    // GR 100 @ 1,250 = 1,25,000; invoice 1,25,400: +400 (< 500 and 0.32 % < 5 %): no block;
    // all 100 still on hand -> stock +400.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-107", "M-100", "P1", "100", "1250", "INR"));
    let i = ok(&mut k, &invoice(nov(6), "PO-107", "100", "125400"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "125000"), row(L::Stock, "441400", "400"), row(L::Vendor, "220900", "-125400")]);
    assert!(blocks(&i).is_empty());
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("125400")));
}

#[test]
fn p2p_08_price_variance_over_tolerance_blocks_payment_until_released() {
    // Invoice 1,26,000 against 1,25,000 received: +1,000 > 500 -> price block. Stock +1,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-108", "M-100", "P1", "100", "1250", "INR"));
    let i = ok(&mut k, &invoice(nov(6), "PO-108", "100", "126000"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "125000"), row(L::Stock, "441400", "1000"), row(L::Vendor, "220900", "-126000")]);
    assert_eq!(blocks(&i), vec![BlockReason::Price]);
    let it = vitem(&i);
    assert_eq!(k.state.blocks_of(&it), &[BlockReason::Price]);
    // Paying by hand is refused while blocked.
    assert_eq!(
        k.execute(&pay(nov(20), "INR", vec![it.clone()], Some("126000"), ClearingMode::Full)).err(),
        Some(Rejection::PaymentBlocked(it.clone()))
    );
    // A price block cannot be set by hand; a block that is not set cannot be released.
    assert_eq!(
        k.execute(&change(nov(18), &it, vec![], vec![BlockReason::Price])).err(),
        Some(Rejection::ItemMismatch { item: it.clone(), reason: "only a manual block can be set by hand" })
    );
    assert_eq!(
        k.execute(&change(nov(18), &it, vec![BlockReason::Quantity], vec![])).err(),
        Some(Rejection::ItemMismatch { item: it.clone(), reason: "block not set" })
    );
    // Release: a change document without lines.
    let c = ok(&mut k, &change(nov(18), &it, vec![BlockReason::Price], vec![]));
    assert!(c.lines.is_empty());
    assert!(k.state.blocks_of(&it).is_empty());
    // A change document cannot be reversed.
    assert!(matches!(k.execute(&rev(nov(18), &c, "02")).err(), Some(Rejection::ReversalBlocked { .. })));
    // Paid on 20 Nov (discount ended 16 Nov): 1,26,000.
    let p = ok(&mut k, &pay(nov(20), "INR", vec![it.clone()], Some("126000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-126000"), row(L::Clearing, "220900", "126000")]);
    assert!(k.state.cleared.contains_key(&it));
}

#[test]
fn p2p_09_price_below_order_blocks_beyond_lower_limit() {
    // 10 @ 1,000; invoice 8,800: -1,200 (< -500 and -12 % < -10 %) -> price block, stock -1,200.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-109", "M-200", "P2", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-109", "10", "8800"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "10000"), row(L::Stock, "441400", "-1200"), row(L::Vendor, "220900", "-8800")]);
    assert_eq!(blocks(&i), vec![BlockReason::Price]);
    assert_eq!(stock(&k, "M-200", "P2"), (dec("10"), dec("8800")));
    // Within the lower limits: -400 and -4 % -> no block.
    ok(&mut k, &receipt(nov(2), "PO-109B", "M-100", "P2", "10", "1000", "INR"));
    let i2 = ok(&mut k, &invoice(nov(3), "PO-109B", "10", "9600"));
    assert_eq!(rows(&i2), vec![row(L::GrIr, "270200", "10000"), row(L::Stock, "441400", "-400"), row(L::Vendor, "220900", "-9600")]);
    assert!(blocks(&i2).is_empty());
}

#[test]
fn p2p_10_invoice_after_part_was_consumed_splits_stock_and_price_difference() {
    // 10 @ 1,000; 6 issued (6,000) -> 4 left (4,000). Invoice 10,300: +300; 4/10 to stock
    // (120), 180 to price differences.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-110", "M-200", "P1", "10", "1000", "INR"));
    ok(&mut k, &issue(nov(3), "M-200", "P1", "6"));
    let i = ok(&mut k, &invoice(nov(4), "PO-110", "10", "10300"));
    assert_eq!(
        rows(&i),
        vec![
            row(L::GrIr, "270200", "10000"),
            row(L::Stock, "441400", "120"),
            row(L::PriceDifference, "333300", "180"),
            row(L::Vendor, "220900", "-10300")
        ]
    );
    assert_eq!(stock(&k, "M-200", "P1"), (dec("4"), dec("4120")));
}

#[test]
fn p2p_11_more_invoiced_than_received_then_goods_arrive_and_block_is_released() {
    // GR 10 @ 500 = 5,000. Invoice 12 for 6,000: 10 clear 5,000, 2 extra at 500 = 1,000 to
    // GR/IR; quantity excess 20 % > 10 % -> quantity block. GR/IR open -2 / -1,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(3), "PO-111", "M-100", "P2", "10", "500", "INR"));
    let i = ok(&mut k, &invoice(nov(4), "PO-111", "12", "6000"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "6000"), row(L::Vendor, "220900", "-6000")]);
    assert_eq!(blocks(&i), vec![BlockReason::Quantity]);
    assert_eq!(open(&k, "PO-111"), (dec("-2"), dec("-1000")));
    assert!(payments::auto_release(&k.state, nov(6), true).expect("release").is_empty());
    // The 2 pcs arrive at an order price of 520 but take the invoiced 1,000.
    let gr = ok(&mut k, &receipt(nov(7), "PO-111", "M-100", "P2", "2", "520", "INR"));
    assert_eq!(rows(&gr), vec![row(L::Stock, "441400", "1000"), row(L::GrIr, "270200", "-1000")]);
    assert_eq!(open(&k, "PO-111"), (dec("0"), dec("0")));
    assert_eq!(stock(&k, "M-100", "P2"), (dec("12"), dec("6000")));
    // Automatic release, baseline moved to the release date.
    let rel = payments::auto_release(&k.state, nov(8), true).expect("release");
    assert_eq!(rel.len(), 1);
    for r in &rel {
        ok(&mut k, r);
    }
    let it = vitem(&i);
    assert!(k.state.blocks_of(&it).is_empty());
    assert_eq!(k.state.baselines.get(&it), Some(&nov(8)));
}

#[test]
fn p2p_12_invoice_without_any_receipt_is_refused_gap() {
    // GAP: orders are not modelled, so an invoice before the first receipt has nothing to post
    // against.
    let mut k = kernel();
    assert_eq!(k.execute(&invoice(nov(3), "PO-112", "10", "1000")).err(), Some(Rejection::NoOpenGoodsReceipt(s("PO-112"))));
}

#[test]
fn p2p_13_gr_based_invoice_verification_refuses_excess() {
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-113", "M-100", "P1", "10", "500", "INR"));
    assert_eq!(
        k.execute(&inv_with(nov(3), "PO-113", "12", "6000", |v| v.gr_based = true)).err(),
        Some(Rejection::GrBasedQuantityExceeded { po: s("PO-113"), received: dec("10"), invoiced: dec("12") })
    );
    let i = ok(&mut k, &inv_with(nov(3), "PO-113", "10", "5000", |v| v.gr_based = true));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "5000"), row(L::Vendor, "220900", "-5000")]);
}

#[test]
fn p2p_14_exchange_difference_receipt_vs_invoice_follows_the_goods() {
    // GR 10 @ 5 USD on 5 Dec at 84 = 4,200 INR; invoice 50 USD on 12 Dec at 85 = 4,250 INR.
    // Difference 0 USD / 50 INR / 0 USD; all 10 on hand -> stock +50 INR (gearbox housings,
    // class 7900 -> 840300).
    let mut k = kernel();
    ok(&mut k, &receipt(de(5), "PO-114", "M-300", "P1", "10", "5", "USD"));
    let i = ok(&mut k, &invoice(de(12), "PO-114", "10", "50"));
    assert_eq!(
        rows3(&i),
        vec![row3(L::GrIr, "270200", "50", "4200", "50"), row3(L::Stock, "840300", "0", "50", "0"), row3(L::Vendor, "220900", "-50", "-4250", "-50")]
    );
    assert!(blocks(&i).is_empty());
    let b = k.state.stock_of("M-300", "P1");
    assert_eq!((b.quantity, b.local, b.group), (dec("10"), dec("4250"), dec("50")));
}

#[test]
fn p2p_15_exchange_difference_to_its_own_account_by_setting() {
    // Same as 14 with the company setting: 50 INR to the exchange difference account; stock
    // stays 4,200.
    let mut k = kernel();
    k.config.exchange_difference_separate = true;
    ok(&mut k, &receipt(de(5), "PO-115", "M-300", "P1", "10", "5", "USD"));
    let i = ok(&mut k, &invoice(de(12), "PO-115", "10", "50"));
    assert_eq!(
        rows3(&i),
        vec![
            row3(L::GrIr, "270200", "50", "4200", "50"),
            row3(L::ExchangeDifference, "330300", "0", "50", "0"),
            row3(L::Vendor, "220900", "-50", "-4250", "-50")
        ]
    );
    assert_eq!(stock(&k, "M-300", "P1"), (dec("10"), dec("4200")));
}

#[test]
fn p2p_17_unplanned_freight_loaded_onto_stock() {
    // Freight bill 5,000 (journal: freight / vendor), then the value moved onto the 100 pcs
    // on hand: stock +5,000, freight account back to zero.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-117", "M-100", "P1", "100", "1250", "INR"));
    ok(&mut k, &journal("JE", nov(9), "INR", &[("672400", None, "5000"), ("220900", Some("V-1"), "-5000")]));
    let v = ok(&mut k, &value(nov(9), "M-100", "P1", "100", "5000", "672400"));
    assert_eq!(v.doc_type, "PCH");
    assert_eq!(rows(&v), vec![row(L::Stock, "441400", "5000"), row(L::Entered, "672400", "-5000")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("100"), dec("130000")));
    assert_eq!(bal(&k, "672400"), dec("0"));
    // The offset may not be an automatic account.
    assert_eq!(k.execute(&value(nov(9), "M-100", "P1", "100", "1", "270200")).err(), Some(Rejection::AutomaticOnly(s("270200"))));
}

#[test]
fn p2p_17b_material_value_against_vendor_account_needs_a_partner() {
    // A value change whose offset is the vendor reconciliation account creates a vendor open
    // item with no vendor. Expected: refused like a journal line (PartnerRequired).
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-117B", "M-100", "P1", "100", "1250", "INR"));
    assert_eq!(k.execute(&value(nov(9), "M-100", "P1", "100", "5000", "220900")).err(), Some(Rejection::PartnerRequired(s("220900"))));
}

#[test]
fn p2p_18_import_with_customs_duty_and_igst() {
    // GR 100 bearings @ 10 USD = 1,000 USD on 5 Dec at 84 = 84,000 INR.
    // Bill of entry 7 Dec: basic customs duty 10 % = 8,400; social welfare surcharge 10 % of
    // it = 840; IGST 18 % on 84,000 + 8,400 + 840 = 93,240 -> 16,783.20; paid 26,023.20.
    // Duty 9,240 loaded onto the stock; IGST is input credit.
    // Supplier invoice 1,000 USD on 12 Dec at 85 = 85,000: 1,000 INR exchange difference to
    // stock (all on hand).
    let mut k = kernel();
    ok(&mut k, &receipt(de(5), "PO-118", "M-200", "P1", "100", "10", "USD"));
    ok(&mut k, &journal("JE", de(7), "INR", &[("677200", None, "9240"), ("125100", None, "16783.20"), ("111400", None, "-26023.20")]));
    let v = ok(&mut k, &value(de(7), "M-200", "P1", "100", "9240", "677200"));
    assert_eq!(rows(&v), vec![row(L::Stock, "441400", "9240"), row(L::Entered, "677200", "-9240")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("100"), dec("93240")));
    let i = ok(&mut k, &invoice(de(12), "PO-118", "100", "1000"));
    assert_eq!(
        rows3(&i),
        vec![
            row3(L::GrIr, "270200", "1000", "84000", "1000"),
            row3(L::Stock, "441400", "0", "1000", "0"),
            row3(L::Vendor, "220900", "-1000", "-85000", "-1000")
        ]
    );
    assert_eq!(stock(&k, "M-200", "P1"), (dec("100"), dec("94240")));
    assert_eq!((bal(&k, "677200"), bal(&k, "125100")), (dec("0"), dec("16783.20")));
}

#[test]
fn p2p_19_domestic_gst_cgst_sgst_as_separate_journal() {
    // Invoice 1,00,000 taxable against the order + CGST 9 % 9,000 + SGST 9 % 9,000 by journal
    // = 1,18,000 owed; both items paid together on 20 Nov (discount ended 14 Nov).
    let mut k = kernel();
    ok(&mut k, &receipt(nov(3), "PO-119", "M-100", "P1", "50", "2000", "INR"));
    let i = ok(&mut k, &invoice(nov(4), "PO-119", "50", "100000"));
    let t = ok(&mut k, &journal("JE", nov(4), "INR", &[("125110", None, "9000"), ("125120", None, "9000"), ("220900", Some("V-1"), "-18000")]));
    assert_eq!(bal(&k, "220900"), dec("-118000"));
    let p = ok(&mut k, &pay(nov(20), "INR", vec![vitem(&i), item(&t, 3)], Some("118000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-118000"), row(L::Clearing, "220900", "118000")]);
    assert_eq!((bal(&k, "220900"), bal(&k, "125110"), bal(&k, "125120")), (dec("0"), dec("9000"), dec("9000")));
}

#[test]
fn p2p_20_interstate_igst_as_separate_journal() {
    // 20 @ 3,000 = 60,000 + IGST 18 % = 10,800 -> 70,800 owed.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(3), "PO-120", "M-200", "P1", "20", "3000", "INR"));
    ok(&mut k, &invoice(nov(4), "PO-120", "20", "60000"));
    ok(&mut k, &journal("JE", nov(4), "INR", &[("125100", None, "10800"), ("220900", Some("V-1"), "-10800")]));
    assert_eq!((bal(&k, "125100"), bal(&k, "220900")), (dec("10800"), dec("-70800")));
}

#[test]
fn p2p_21_reverse_charge_on_transport_service() {
    // Goods transport agency 10,000; IGST 5 % under reverse charge = 500: we owe the tax, and
    // claim it as input credit.
    let mut k = kernel();
    let d = ok(
        &mut k,
        &journal(
            "JE",
            nov(10),
            "INR",
            &[("672400", None, "10000"), ("125130", None, "500"), ("220900", Some("V-1"), "-10000"), ("225130", None, "-500")],
        ),
    );
    assert_eq!(d.lines.len(), 4);
    assert_eq!((bal(&k, "220900"), bal(&k, "225130"), bal(&k, "125130")), (dec("-10000"), dec("-500"), dec("500")));
    // Tax paid in cash.
    ok(&mut k, &journal("JE", nov(20), "INR", &[("225130", None, "500"), ("111400", None, "-500")]));
    assert_eq!(bal(&k, "225130"), dec("0"));
}

#[test]
fn p2p_22_tds_on_job_work_invoice() {
    // Job-work charges 50,000 (contractor, section 194C at 2 %): vendor 49,000, TDS 1,000.
    // Paid 25 Nov (discount ended 22 Nov): 49,000.
    let mut k = kernel();
    let b = ok(
        &mut k,
        &jr(nov(12), vec![jl("600500", None, "50000", Some("CC-200")), jl("220900", Some("V-1"), "-49000", None), jl("225200", None, "-1000", None)]),
    );
    assert_eq!(b.lines[0].cost_center.as_deref(), Some("CC-200"));
    let p = ok(&mut k, &pay(nov(25), "INR", vec![item(&b, 2)], Some("49000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-49000"), row(L::Clearing, "220900", "49000")]);
    assert_eq!((bal(&k, "220900"), bal(&k, "225200")), (dec("0"), dec("-1000")));
}

#[test]
fn p2p_23_msme_vendor_paid_within_45_days_by_payment_run() {
    // MSME bill 20,000 on 20 Oct on N45: due 4 Dec. Run 20 Nov (next 30 Nov): not yet due.
    // Run 25 Nov (next 5 Dec): paid, 20,000 by NEFT.
    let mut k = kernel();
    let b = bill(&mut k, Date::new(2026, 10, 20), "V-2", "20000");
    let it = item(&b, 1);
    assert_eq!(terms::item_due(&k.config, &k.state, &it).expect("due").net, de(4));
    let early = payments::proposal(&k.config, &k.state, &run(nov(20), nov(30))).expect("proposal");
    assert!(early.payments.is_empty() && early.exceptions.is_empty());
    let r = run(nov(25), de(5));
    let prop = payments::proposal(&k.config, &k.state, &r).expect("proposal");
    assert_eq!(prop.payments.len(), 1);
    assert_eq!((prop.payments[0].amount, prop.payments[0].method.as_deref()), (dec("20000"), Some("NEFT")));
    for p in payments::payment_requests(&k.config, &r, &prop) {
        let d = ok(&mut k, &p);
        assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-20000"), row(L::Clearing, "220900", "20000")]);
    }
    assert!(k.state.cleared.contains_key(&it));
}

#[test]
fn p2p_24_25_vendor_advance_and_its_adjustment() {
    // Advance 50,000 on 2 Nov (payment on account): vendor debit item.
    let mut k = kernel();
    let a = ok(&mut k, &pay(nov(2), "INR", vec![], Some("50000"), ClearingMode::OnAccount));
    assert_eq!(rows(&a), vec![row(L::Payment, "111400", "-50000"), row(L::Vendor, "220900", "50000")]);
    let adv = item(&a, 2);
    assert!(k.state.open.contains(&adv));
    // Invoice 50 @ 2,360 = 1,18,000 on 4 Nov; on 30 Nov the advance is set off and 68,000
    // paid. (No discount on the advance: see bug test p2p_25b.)
    ok(&mut k, &receipt(nov(3), "PO-125", "M-100", "P1", "50", "2360", "INR"));
    let i = ok(&mut k, &invoice(nov(4), "PO-125", "50", "118000"));
    let p = ok(
        &mut k,
        &pay_with(pay(nov(30), "INR", vec![vitem(&i), adv.clone()], Some("68000"), ClearingMode::Full), |c| {
            c.discount_override = vec![(adv.clone(), Decimal::ZERO)]
        }),
    );
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-68000"), row(L::Clearing, "220900", "68000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_25b_advance_set_off_takes_no_cash_discount() {
    // Same as 24/25 without the override. The payment on account carries the vendor's
    // 2-10N30 terms, and clearing gives it 2 % "discount" (+1,000) at any date. With the
    // invoice past its discount date the clearing then shows a 1,000 gain that is outside
    // tolerance (0.85 % > 0.5 %), so the correct settlement is refused.
    let mut k = kernel();
    let a = ok(&mut k, &pay(nov(2), "INR", vec![], Some("50000"), ClearingMode::OnAccount));
    ok(&mut k, &receipt(nov(3), "PO-125", "M-100", "P1", "50", "2360", "INR"));
    let i = ok(&mut k, &invoice(nov(4), "PO-125", "50", "118000"));
    let p = k.execute(&pay(nov(30), "INR", vec![vitem(&i), item(&a, 2)], Some("68000"), ClearingMode::Full));
    assert_eq!(p.map(|d| rows(&d)), Ok(vec![row(L::Payment, "111400", "-68000"), row(L::Clearing, "220900", "68000")]));
}

#[test]
fn p2p_26_payment_with_cash_discount() {
    // Invoice 50,000 on 3 Nov, 2 % until 13 Nov. 14 Nov: no discount, 49,000 is short by
    // 1,000 = 2 % > 0.5 % -> refused. 13 Nov: 49,000 + discount 1,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-126", "M-200", "P1", "10", "5000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-126", "10", "50000"));
    let it = vitem(&i);
    assert_eq!(
        k.execute(&pay(nov(14), "INR", vec![it.clone()], Some("49000"), ClearingMode::Full)).err(),
        Some(Rejection::OutsideTolerance { difference: dec("-1000"), limit: dec("0.5") })
    );
    let p = ok(&mut k, &pay(nov(13), "INR", vec![it.clone()], Some("49000"), ClearingMode::Full));
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-49000"), row(L::Clearing, "220900", "50000"), row(L::Discount, "952400", "-1000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_27_partial_payment_then_final_payment() {
    // Invoice 1,00,000 (3 Nov). 20 Nov: 40,000 partial (refers to the invoice). 25 Nov: both
    // items cleared with 60,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-127", "M-100", "P2", "50", "2000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-127", "50", "100000"));
    let it = vitem(&i);
    let p1 = ok(&mut k, &pay(nov(20), "INR", vec![it.clone()], Some("40000"), ClearingMode::Partial));
    assert_eq!(rows(&p1), vec![row(L::Payment, "111400", "-40000"), row(L::Vendor, "220900", "40000")]);
    assert_eq!(p1.lines[1].invoice_ref.as_ref(), Some(&it));
    assert!(k.state.open.contains(&it));
    let p2 = ok(&mut k, &pay(nov(25), "INR", vec![it.clone(), item(&p1, 2)], Some("60000"), ClearingMode::Full));
    assert_eq!(rows(&p2), vec![row(L::Payment, "111400", "-60000"), row(L::Clearing, "220900", "60000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_28_residual_payment_leaves_a_new_item() {
    // Invoice 1,00,000; 70,000 paid with residual: invoice cleared, 30,000 new item with the
    // invoice's terms and baseline; paid later.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-128", "M-200", "P2", "10", "10000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-128", "10", "100000"));
    let it = vitem(&i);
    let p = ok(&mut k, &pay(nov(20), "INR", vec![it.clone()], Some("70000"), ClearingMode::Residual));
    assert_eq!(rows(&p), vec![row(L::Payment, "111400", "-70000"), row(L::Clearing, "220900", "100000"), row(L::Vendor, "220900", "-30000")]);
    let resid = &p.lines[2];
    assert_eq!((resid.invoice_ref.as_ref(), resid.terms.as_deref(), resid.baseline), (Some(&it), Some("2-10N30"), Some(nov(3))));
    let p2 = ok(&mut k, &pay(nov(25), "INR", vec![item(&p, 3)], Some("30000"), ClearingMode::Full));
    assert_eq!(rows(&p2), vec![row(L::Payment, "111400", "-30000"), row(L::Clearing, "220900", "30000")]);
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_29_payment_run_takes_discount_and_skips_items_not_due() {
    // A: 50,000 on 3 Nov (2 % until 13 Nov). B: 30,000 on 1 Nov (discount ended 11 Nov, net
    // 1 Dec). Run 12 Nov, next run 19 Nov: A paid now with 2 % (49,000); B waits.
    let mut k = kernel();
    let a = bill(&mut k, nov(3), "V-1", "50000");
    let b = bill(&mut k, nov(1), "V-1", "30000");
    let r = run(nov(12), nov(19));
    let prop = payments::proposal(&k.config, &k.state, &r).expect("proposal");
    assert!(prop.exceptions.is_empty());
    assert_eq!(prop.payments.len(), 1);
    let x = &prop.payments[0];
    assert_eq!((x.amount, x.discount, x.items.clone()), (dec("49000"), dec("-1000"), vec![(item(&a, 1), dec("2"))]));
    for p in payments::payment_requests(&k.config, &r, &prop) {
        let d = ok(&mut k, &p);
        assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-49000"), row(L::Clearing, "220900", "50000"), row(L::Discount, "952400", "-1000")]);
    }
    assert!(k.state.open.contains(&item(&b, 1)));
    assert_eq!(bal(&k, "220900"), dec("-30000"));
}

#[test]
fn p2p_30_blocked_invoice_in_payment_run_released_then_paid() {
    // 10 @ 1,000 received; invoice 11,000 (+10 %) on 3 Nov -> price block. Run 10 Nov (next
    // 17 Nov): exception "blocked, discount lost". Released; a manual block stops it again;
    // released again: paid 11,000 - 2 % 220 = 10,780.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-130", "M-100", "P1", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-130", "10", "11000"));
    let it = vitem(&i);
    let r = run(nov(10), nov(17));
    let blocked = |k: &Kernel| payments::proposal(&k.config, &k.state, &r).expect("proposal");
    let p0 = blocked(&k);
    assert!(p0.payments.is_empty());
    assert_eq!(
        p0.exceptions,
        vec![PaymentException {
            account: s("220900"),
            partner: Some(s("V-1")),
            items: vec![it.clone()],
            reason: ExceptionReason::Blocked { discount_lost: true }
        }]
    );
    ok(&mut k, &change(nov(10), &it, vec![BlockReason::Price], vec![]));
    ok(&mut k, &change(nov(10), &it, vec![], vec![BlockReason::Manual]));
    assert_eq!(blocked(&k).exceptions.len(), 1);
    ok(&mut k, &change(nov(10), &it, vec![BlockReason::Manual], vec![]));
    let p = blocked(&k);
    assert_eq!((p.payments.len(), p.payments[0].amount, p.payments[0].discount), (1, dec("10780"), dec("-220")));
    for req in payments::payment_requests(&k.config, &r, &p) {
        let d = ok(&mut k, &req);
        assert_eq!(rows(&d), vec![row(L::Payment, "111400", "-10780"), row(L::Clearing, "220900", "11000"), row(L::Discount, "952400", "-220")]);
    }
}

#[test]
fn p2p_31_foreign_currency_payment_with_realised_exchange_loss() {
    // GR 100 @ 10 USD on 2 Dec (84) = 84,000; invoice 1,000 USD on 3 Dec (84) = 84,000.
    // The INR-only NEFT method cannot pay USD (run exception). Paid by hand 16 Dec at 85:
    // bank 85,000; loss 1,000 INR, nothing in USD.
    let mut k = kernel();
    ok(&mut k, &receipt(de(2), "PO-131", "M-200", "P1", "100", "10", "USD"));
    let i = ok(&mut k, &invoice(de(3), "PO-131", "100", "1000"));
    assert_eq!(rows3(&i), vec![row3(L::GrIr, "270200", "1000", "84000", "1000"), row3(L::Vendor, "220900", "-1000", "-84000", "-1000")]);
    let it = vitem(&i);
    let prop = payments::proposal(&k.config, &k.state, &run(de(16), Date::new(2027, 1, 5))).expect("proposal");
    assert_eq!(prop.exceptions.iter().map(|e| e.reason).collect::<Vec<_>>(), vec![ExceptionReason::NoMethod]);
    let p = ok(&mut k, &pay(de(16), "USD", vec![it], Some("1000"), ClearingMode::Full));
    assert_eq!(
        rows3(&p),
        vec![
            row3(L::Payment, "111400", "-1000", "-85000", "-1000"),
            row3(L::Clearing, "220900", "1000", "84000", "1000"),
            row3(L::ExchangeRealised, "330600", "0", "1000", "0")
        ]
    );
}

#[test]
fn p2p_32_debit_note_price_reduction_after_part_consumed() {
    // 20 @ 1,500 = 30,000 received and invoiced; 5 issued (7,500) -> 15 left (22,500).
    // Vendor accepts 100/pc less: subsequent credit 2,000 for 20 pcs: 15/20 to stock (-1,500),
    // -500 to price differences, vendor debit 2,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-132", "M-200", "P2", "20", "1500", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-132", "20", "30000"));
    ok(&mut k, &issue(nov(4), "M-200", "P2", "5"));
    let c = ok(&mut k, &credit(nov(6), "PO-132", CreditKind::SubsequentCredit, "20", "2000"));
    assert_eq!(rows(&c), vec![row(L::Stock, "441400", "-1500"), row(L::PriceDifference, "333300", "-500"), row(L::Vendor, "220900", "2000")]);
    assert_eq!(stock(&k, "M-200", "P2"), (dec("15"), dec("21000")));
    assert_eq!(open(&k, "PO-132"), (dec("0"), dec("0")));
}

#[test]
fn p2p_33_return_to_vendor_before_invoice() {
    // 20 @ 1,000 received; 5 rejected and returned: GR/IR +5,000, stock -5,000. Invoice for
    // the 15 kept closes the order.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-133", "M-100", "P1", "20", "1000", "INR"));
    let r = ok(&mut k, &ret(nov(4), "PO-133", "5"));
    assert_eq!(rows(&r), vec![row(L::GrIr, "270200", "5000"), row(L::Stock, "441400", "-5000")]);
    assert_eq!((open(&k, "PO-133"), stock(&k, "M-100", "P1")), ((dec("15"), dec("15000")), (dec("15"), dec("15000"))));
    ok(&mut k, &invoice(nov(5), "PO-133", "15", "15000"));
    assert_eq!(open(&k, "PO-133"), (dec("0"), dec("0")));
    assert_eq!(
        k.execute(&ret(nov(6), "PO-133", "16")).err(),
        Some(Rejection::ReturnExceedsReceived { po: s("PO-133"), received: dec("15"), requested: dec("16") })
    );
}

#[test]
fn p2p_34_return_after_invoice_then_credit_memo() {
    // 10 @ 2,000 received and invoiced. 2 returned: GR/IR +4,000 (invoiced value), stock
    // -4,000; GR/IR now -2 / -4,000 (invoiced, not received). Credit memo 2 for 4,000 closes.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-134", "M-200", "P1", "10", "2000", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-134", "10", "20000"));
    let r = ok(&mut k, &ret(nov(5), "PO-134", "2"));
    assert_eq!(rows(&r), vec![row(L::GrIr, "270200", "4000"), row(L::Stock, "441400", "-4000")]);
    assert_eq!(open(&k, "PO-134"), (dec("-2"), dec("-4000")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("8"), dec("16000")));
    let c = ok(&mut k, &credit(nov(6), "PO-134", CreditKind::CreditMemo, "2", "4000"));
    assert_eq!(rows(&c), vec![row(L::GrIr, "270200", "-4000"), row(L::Vendor, "220900", "4000")]);
    assert_eq!(open(&k, "PO-134"), (dec("0"), dec("0")));
    assert_eq!(bal(&k, "220900"), dec("-16000"));
}

#[test]
fn p2p_35_credit_memo_for_quantity_invoiced_in_error() {
    // 10 received and invoiced at 1,000. Credit memo 1 pc 1,000: GR/IR -1,000 at receipt
    // value; the order is open again for 1 / 1,000. Not more than invoiced (9 left).
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-135", "M-100", "P2", "10", "1000", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-135", "10", "10000"));
    let c = ok(&mut k, &credit(nov(4), "PO-135", CreditKind::CreditMemo, "1", "1000"));
    assert_eq!(rows(&c), vec![row(L::GrIr, "270200", "-1000"), row(L::Vendor, "220900", "1000")]);
    assert_eq!(open(&k, "PO-135"), (dec("1"), dec("1000")));
    assert_eq!(
        k.execute(&credit(nov(4), "PO-135", CreditKind::CreditMemo, "10", "10000")).err(),
        Some(Rejection::CreditExceedsInvoiced { po: s("PO-135"), invoiced: dec("9"), requested: dec("10") })
    );
}

#[test]
fn p2p_36_subsequent_debit_for_packing_charged_later() {
    // 10 gearbox housings @ 5,000 received and invoiced; packing 1,000 billed later, all on
    // hand -> stock +1,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-136", "M-300", "P1", "10", "5000", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-136", "10", "50000"));
    let c = ok(&mut k, &credit(nov(5), "PO-136", CreditKind::SubsequentDebit, "10", "1000"));
    assert_eq!(rows(&c), vec![row(L::Stock, "840300", "1000"), row(L::Vendor, "220900", "-1000")]);
    assert_eq!(stock(&k, "M-300", "P1"), (dec("10"), dec("51000")));
}

#[test]
fn materials_139_reverse_credit_memo_after_return() {
    // The goods stay returned. Undoing the memo restores the two invoiced pieces awaiting credit.
    let mut k = kernel();
    let po = "PO-139C";
    ok(&mut k, &receipt(nov(2), po, "M-200", "P1", "10", "2000", "INR"));
    let inv = ok(&mut k, &invoice(nov(3), po, "10", "20000"));
    ok(&mut k, &ret(nov(5), po, "2"));
    let memo = ok(&mut k, &credit(nov(6), po, CreditKind::CreditMemo, "2", "4000"));
    assert_eq!(open(&k, po), (dec("0"), dec("0")));

    let r = ok(&mut k, &rev(nov(7), &memo, "02"));
    assert_eq!(r.reverses.as_deref(), Some(memo.number.as_str()));
    assert_eq!(rows(&r), vec![row(L::GrIr, "270200", "4000"), row(L::Vendor, "220900", "-4000")]);
    assert_eq!(open(&k, po), (dec("-2"), dec("-4000")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("8"), dec("16000")));
    assert_eq!(bal(&k, "220900"), dec("-20000"));
    assert!(k.state.open.contains(&vitem(&inv)));
    assert!(!k.state.open.contains(&vitem(&memo)) && !k.state.open.contains(&vitem(&r)));
}

#[test]
fn materials_139_reverse_subsequent_debit_with_partial_coverage() {
    // Six of ten pieces remain. Reverse the 60/40 split at the original rate of 84 even after it rises to 85.
    let mut k = kernel();
    let po = "PO-139D";
    ok(&mut k, &receipt(de(2), po, "M-200", "P1", "10", "100", "USD"));
    let inv = ok(&mut k, &invoice(de(3), po, "10", "1000"));
    ok(&mut k, &issue(de(4), "M-200", "P1", "4"));
    let debit = ok(&mut k, &credit(de(5), po, CreditKind::SubsequentDebit, "10", "100"));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("6"), dec("55440")));

    let r = ok(&mut k, &rev(de(16), &debit, "02"));
    assert_eq!(r.reverses.as_deref(), Some(debit.number.as_str()));
    assert_eq!(
        rows3(&r),
        vec![
            row3(L::Stock, "441400", "-60", "-5040", "-60"),
            row3(L::PriceDifference, "333300", "-40", "-3360", "-40"),
            row3(L::Vendor, "220900", "100", "8400", "100"),
        ]
    );
    assert_eq!(open(&k, po), (dec("0"), dec("0")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("6"), dec("50400")));
    assert_eq!(bal(&k, "333300"), dec("0"));
    assert_eq!(bal(&k, "220900"), dec("-84000"));
    assert!(k.state.open.contains(&vitem(&inv)));
    assert!(!k.state.open.contains(&vitem(&debit)) && !k.state.open.contains(&vitem(&r)));
}

#[test]
fn materials_139_reverse_maintenance_for_invoice_ahead_of_receipt() {
    let mut k = kernel();
    let po = "PO-139M";
    ok(&mut k, &receipt(nov(2), po, "M-200", "P1", "10", "100", "INR"));
    ok(&mut k, &invoice(nov(3), po, "12", "1200"));
    let m = ok(&mut k, &Request::GrirMaintenance(GrirMaintenance { date: nov(4), po: s(po) }));
    assert_eq!(rows(&m), vec![row(L::GrIr, "270200", "-200"), row(L::Stock, "441400", "200")]);
    assert_eq!(open(&k, po), (dec("0"), dec("0")));

    let r = ok(&mut k, &rev(nov(5), &m, "02"));
    assert_eq!(rows(&r), vec![row(L::GrIr, "270200", "200"), row(L::Stock, "441400", "-200")]);
    assert_eq!(open(&k, po), (dec("-2"), dec("-200")));
    assert_eq!(stock(&k, "M-200", "P1"), (dec("10"), dec("1000")));
}

#[test]
fn p2p_37_subsequent_credit_after_everything_was_consumed() {
    // Retro discount 500 on 10 pcs, all issued: all to price differences.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-137", "M-200", "P2", "10", "1000", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-137", "10", "10000"));
    ok(&mut k, &issue(nov(4), "M-200", "P2", "10"));
    let c = ok(&mut k, &credit(nov(5), "PO-137", CreditKind::SubsequentCredit, "10", "500"));
    assert_eq!(rows(&c), vec![row(L::PriceDifference, "333300", "-500"), row(L::Vendor, "220900", "500")]);
    assert_eq!(stock(&k, "M-200", "P2"), (dec("0"), dec("0")));
}

#[test]
fn p2p_38_grir_balance_reconciles_with_open_orders_by_date() {
    // A: 10 @ 100 received 2 Nov, invoiced 3 Nov. B: 5 @ 200 received 4 Nov, not invoiced.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-138A", "M-100", "P1", "10", "100", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-138A", "10", "1000"));
    ok(&mut k, &receipt(nov(4), "PO-138B", "M-200", "P1", "5", "200", "INR"));
    assert_eq!(bal(&k, "270200"), dec("-1000"));
    let at = |day| materials::grir_as_of(&k.state, nov(day)).into_iter().map(|(po, (l, _))| (po, l)).collect::<Vec<_>>();
    assert_eq!(at(2), vec![(s("PO-138A"), dec("1000"))]);
    assert_eq!(at(3), vec![(s("PO-138A"), dec("0"))]);
    assert_eq!(at(4), vec![(s("PO-138A"), dec("0")), (s("PO-138B"), dec("1000"))]);
}

#[test]
fn p2p_39_grir_maintenance_closes_last_piece_never_invoiced() {
    // 10 @ 100 received; final invoice for 9 (900). 1 / 100 left open, all 10 on hand: GR/IR
    // +100, stock -100.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-139", "M-100", "P1", "10", "100", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-139", "9", "900"));
    assert_eq!(materials::grir_candidates(&k.state, nov(30), Some(dec("10")), Some(dec("500"))), vec![s("PO-139")]);
    let m = ok(&mut k, &Request::GrirMaintenance(GrirMaintenance { date: nov(30), po: s("PO-139") }));
    assert_eq!(rows(&m), vec![row(L::GrIr, "270200", "100"), row(L::Stock, "441400", "-100")]);
    assert_eq!((open(&k, "PO-139"), stock(&k, "M-100", "P1")), ((dec("0"), dec("0")), (dec("10"), dec("900"))));
    assert_eq!(k.execute(&Request::GrirMaintenance(GrirMaintenance { date: nov(30), po: s("PO-139") })).err(), Some(Rejection::NothingToClear));
}

#[test]
fn p2p_40_grir_regrouping_at_month_end_and_reversal() {
    // A: received 10 @ 100, not invoiced -> 1,000 received-not-invoiced. B: received 10 @ 100,
    // invoiced 12 for 1,200 -> 200 invoiced-not-received.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-140A", "M-100", "P1", "10", "100", "INR"));
    ok(&mut k, &receipt(nov(2), "PO-140B", "M-200", "P1", "10", "100", "INR"));
    ok(&mut k, &invoice(nov(3), "PO-140B", "12", "1200"));
    let g = ok(&mut k, &Request::GrirRegroup(KeyDate { date: nov(30) }));
    assert_eq!(
        rows(&g),
        vec![
            row(L::Entered, "270600", "1000"),
            row(L::Entered, "270800", "-1000"),
            row(L::Entered, "270600", "-200"),
            row(L::Entered, "271000", "200")
        ]
    );
    assert_eq!(g.reverse_on, Some(de(1)));
    ok(&mut k, &rev(de(1), &g, "02"));
    assert_eq!((bal(&k, "270600"), bal(&k, "270800"), bal(&k, "271000")), (dec("0"), dec("0"), dec("0")));
}

#[test]
fn p2p_41_unpaid_invoice_reversed_and_posted_again() {
    // 10 @ 1,000 received; invoice 10,400 (+400 to stock). Reversed: exact mirror; the order is
    // open again and stock is back to 10,000.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-141", "M-100", "P1", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-141", "10", "10400"));
    assert_eq!(k.execute(&rev(nov(5), &i, "99")).err(), Some(Rejection::ReversalReasonUnknown(s("99"))));
    assert_eq!(k.execute(&rev(nov(1), &i, "02")).err(), Some(Rejection::ReversalBeforeOriginal { original: nov(3) }));
    assert_eq!(k.execute(&rev(nov(5), &i, "01")).err(), Some(Rejection::ReversalDateNotAllowed { original: nov(3) }));
    let r = ok(&mut k, &rev(nov(5), &i, "02"));
    assert_eq!(r.reverses.as_deref(), Some(i.number.as_str()));
    assert_eq!(rows(&r), vec![row(L::GrIr, "270200", "-10000"), row(L::Stock, "441400", "-400"), row(L::Vendor, "220900", "10400")]);
    assert_eq!((open(&k, "PO-141"), stock(&k, "M-100", "P1")), ((dec("10"), dec("10000")), (dec("10"), dec("10000"))));
    assert!(!k.state.open.contains(&vitem(&i)) && !k.state.open.contains(&vitem(&r)));
    assert_eq!(k.execute(&rev(nov(5), &i, "02")).err(), Some(Rejection::AlreadyReversed(i.number.clone())));
    assert_eq!(k.execute(&rev(nov(5), &r, "02")).err(), Some(Rejection::CannotReverseReversal(r.number.clone())));
    let i2 = ok(&mut k, &invoice(nov(6), "PO-141", "10", "10000"));
    assert_eq!(rows(&i2), vec![row(L::GrIr, "270200", "10000"), row(L::Vendor, "220900", "-10000")]);
}

/// MAT-137, issue 192. The reversal of an invoice splits the price difference again by the
/// stock on hand when it is reversed. 10 @ 1,000 received (10 / 10,000); invoice 10,400 puts
/// 400 on stock (10 / 10,400); 5 issued at 5,200 (5 / 5,200). Reversal: the mirror takes 400
/// from stock, but only 5 of the 10 invoiced are still on hand, so 5/10 x 400 = 200 comes from
/// stock and 200 from price differences: correction stock +200 / price difference -200.
/// Stock 5 / 5,000 (price 1,000, the order price), not 5 / 4,800.
#[test]
fn issue_192_invoice_reversal_resplits_by_current_coverage() {
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-192", "M-100", "P1", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-192", "10", "10400"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "10000"), row(L::Stock, "441400", "400"), row(L::Vendor, "220900", "-10400")]);
    ok(&mut k, &issue(nov(4), "M-100", "P1", "5"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("5"), dec("5200")));
    let pd_before = bal(&k, "333300");
    let r = ok(&mut k, &rev(nov(5), &i, "02"));
    assert_eq!(
        rows(&r),
        vec![
            row(L::GrIr, "270200", "-10000"),
            row(L::Stock, "441400", "-400"),
            row(L::Vendor, "220900", "10400"),
            row(L::Stock, "441400", "200"),
            row(L::PriceDifference, "333300", "-200"),
        ]
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("5"), dec("5000")));
    assert_eq!(bal(&k, "333300") - pd_before, dec("-200"));
    assert_eq!(open(&k, "PO-192"), (dec("10"), dec("10000")));
}

#[test]
fn p2p_42_paid_invoice_reversed_vendor_refunds() {
    // Invoice 10,000 paid in full on 20 Nov; reversed 21 Nov: the payment stays, the mirror
    // vendor line is an open debit of 10,000. Refund received by journal (bank / vendor) and
    // the two items cleared against each other (no discount on either).
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-142", "M-100", "P1", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-142", "10", "10000"));
    ok(&mut k, &pay(nov(20), "INR", vec![vitem(&i)], Some("10000"), ClearingMode::Full));
    let r = ok(&mut k, &rev(nov(21), &i, "02"));
    let mirror = vitem(&r);
    assert!(k.state.open.contains(&mirror));
    assert_eq!(bal(&k, "220900"), dec("10000"));
    let refund = ok(&mut k, &journal("JE", nov(25), "INR", &[("111400", None, "10000"), ("220900", Some("V-1"), "-10000")]));
    let ri = item(&refund, 2);
    let c = ok(
        &mut k,
        &pay_with(pay(nov(25), "INR", vec![mirror.clone(), ri.clone()], None, ClearingMode::Full), |c| {
            c.discount_override = vec![(mirror.clone(), Decimal::ZERO), (ri.clone(), Decimal::ZERO)]
        }),
    );
    assert!(c.lines.is_empty());
    assert!(k.state.cleared.contains_key(&mirror) && k.state.cleared.contains_key(&ri));
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_42b_vendor_refund_received_by_payment_clearing() {
    // After 42's reversal the vendor owes us 10,000 (open debit). Clearing it with 10,000
    // received should post bank +10,000 / vendor -10,000. The engine always sends money out
    // for vendor accounts (bank -10,000) and also gives the debit 2 % discount, so the
    // "difference" is 19,800 and the clearing is refused as outside tolerance.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-142", "M-100", "P1", "10", "1000", "INR"));
    let i = ok(&mut k, &invoice(nov(3), "PO-142", "10", "10000"));
    ok(&mut k, &pay(nov(20), "INR", vec![vitem(&i)], Some("10000"), ClearingMode::Full));
    let r = ok(&mut k, &rev(nov(21), &i, "02"));
    let p = k.execute(&pay(nov(25), "INR", vec![vitem(&r)], Some("10000"), ClearingMode::Full));
    assert_eq!(p.map(|d| rows(&d)), Ok(vec![row(L::Payment, "111400", "10000"), row(L::Clearing, "220900", "-10000")]));
}

#[test]
fn p2p_43_goods_receipt_reversed_before_invoice_refused_after() {
    let mut k = kernel();
    let gr = ok(&mut k, &receipt(nov(2), "PO-143", "M-100", "P1", "10", "1000", "INR"));
    let r = ok(&mut k, &rev(nov(3), &gr, "02"));
    assert_eq!(rows(&r), vec![row(L::Stock, "441400", "-10000"), row(L::GrIr, "270200", "10000")]);
    assert_eq!((stock(&k, "M-100", "P1"), open(&k, "PO-143")), ((dec("0"), dec("0")), (dec("0"), dec("0"))));
    // Partly invoiced receipt: refused.
    let gr2 = ok(&mut k, &receipt(nov(4), "PO-143B", "M-100", "P1", "10", "1000", "INR"));
    ok(&mut k, &invoice(nov(5), "PO-143B", "4", "4000"));
    assert_eq!(
        k.execute(&rev(nov(6), &gr2, "02")).err(),
        Some(Rejection::ReversalBlocked { document: gr2.number.clone(), reason: "goods receipt already invoiced" })
    );
}

#[test]
fn p2p_44_service_bill_to_cost_centre_by_journal() {
    // Annual maintenance of the paper machine line: 25,000 to cost centre CC-MAINT.
    let mut k = kernel();
    let b = ok(&mut k, &jr(nov(10), vec![jl("600500", None, "25000", Some("CC-MAINT")), jl("220900", Some("V-1"), "-25000", None)]));
    assert_eq!(b.lines[0].cost_center.as_deref(), Some("CC-MAINT"));
    assert!(k.state.open.contains(&item(&b, 2)));
    // Expense accounts are open to journals, stock accounts are not.
    assert_eq!(
        k.execute(&jr(nov(10), vec![jl("441400", None, "1", None), jl("220900", Some("V-1"), "-1", None)])).err(),
        Some(Rejection::AutomaticOnly(s("441400")))
    );
    assert_eq!(
        k.execute(&jr(nov(10), vec![jl("600500", None, "1", None), jl("220900", None, "-1", None)])).err(),
        Some(Rejection::PartnerRequired(s("220900")))
    );
}

#[test]
fn p2p_45_consumables_with_gst_to_cost_centre_by_journal() {
    // Welding rods 8,000 + CGST 720 + SGST 720 = 9,440.
    let mut k = kernel();
    ok(
        &mut k,
        &jr(
            nov(10),
            vec![
                jl("600500", None, "8000", Some("CC-200")),
                jl("125110", None, "720", None),
                jl("125120", None, "720", None),
                jl("220900", Some("V-1"), "-9440", None),
            ],
        ),
    );
    assert_eq!((bal(&k, "600500"), bal(&k, "220900")), (dec("8000"), dec("-9440")));
}

#[test]
fn p2p_46_capital_goods_purchase_by_journal() {
    // CNC machine 25,00,000 + IGST 18 % 4,50,000 = 29,50,000.
    let mut k = kernel();
    ok(&mut k, &journal("JE", nov(15), "INR", &[("210000", None, "2500000"), ("125100", None, "450000"), ("220900", Some("V-1"), "-2950000")]));
    assert_eq!((bal(&k, "210000"), bal(&k, "220900")), (dec("2500000"), dec("-2950000")));
}

#[test]
fn p2p_47_duplicate_invoice_is_caught_by_the_quantity_block_and_reversed() {
    // Same supplier invoice entered twice: the second finds nothing received to match and is
    // posted to GR/IR blocked for payment (excess 10 / 10,000 > 1,000). Reversing it restores
    // the order.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-147", "M-200", "P1", "10", "1000", "INR"));
    let r9 = |v: &mut VendorInvoice| v.reference = Some(s("INV-9"));
    ok(&mut k, &inv_with(nov(3), "PO-147", "10", "10000", r9));
    let dup = ok(&mut k, &inv_with(nov(4), "PO-147", "10", "10000", r9));
    assert_eq!(rows(&dup), vec![row(L::GrIr, "270200", "10000"), row(L::Vendor, "220900", "-10000")]);
    assert_eq!(blocks(&dup), vec![BlockReason::Quantity]);
    assert_eq!(open(&k, "PO-147"), (dec("-10"), dec("-10000")));
    ok(&mut k, &rev(nov(4), &dup, "01"));
    assert_eq!(open(&k, "PO-147"), (dec("0"), dec("0")));
    assert_eq!(bal(&k, "220900"), dec("-10000"));
}

#[test]
fn p2p_49_vendor_period_closed() {
    // Vendor postings closed after October (period 7): the receipt posts, the November invoice
    // is refused; an invoice dated 31 Oct posts.
    let mut k = kernel();
    for p in k.config.periods.iter_mut().filter(|p| p.kind == Some(PeriodKind::Vendor)) {
        p.to_period = 7;
    }
    ok(&mut k, &receipt(nov(2), "PO-149", "M-100", "P1", "10", "100", "INR"));
    assert_eq!(
        k.execute(&invoice(nov(3), "PO-149", "10", "1000")).err(),
        Some(Rejection::PeriodClosed { fiscal_year: 2026, period: 8, kind: PeriodKind::Vendor })
    );
    let i = ok(&mut k, &invoice(Date::new(2026, 10, 31), "PO-149", "10", "1000"));
    assert_eq!(i.period, 7);
}

#[test]
fn p2p_50_bank_charges_borne_on_payment() {
    // Bill 1,00,000; bank debits 1,00,300 incl. charges 300 (0.3 % < 0.5 %) with reason BC.
    let mut k = kernel();
    let b = bill(&mut k, nov(3), "V-1", "100000");
    let p = ok(&mut k, &pay_with(pay(nov(25), "INR", vec![item(&b, 1)], Some("100300"), ClearingMode::Full), |c| c.reason = Some(s("BC"))));
    assert_eq!(
        rows(&p),
        vec![row(L::Payment, "111400", "-100300"), row(L::Clearing, "220900", "100000"), row(L::PaymentDifference, "621100", "300")]
    );
}

#[test]
fn p2p_51_payment_returned_by_bank_is_reversed_and_paid_again() {
    let mut k = kernel();
    let b = bill(&mut k, nov(3), "V-1", "20000");
    let it = item(&b, 1);
    let p = ok(&mut k, &pay(nov(20), "INR", vec![it.clone()], Some("20000"), ClearingMode::Full));
    let r = ok(&mut k, &rev(nov(22), &p, "02"));
    assert_eq!(rows(&r), vec![row(L::Payment, "111400", "20000"), row(L::Clearing, "220900", "-20000")]);
    assert!(k.state.open.contains(&it));
    assert_eq!(bal(&k, "220900"), dec("-20000"));
    ok(&mut k, &pay(nov(25), "INR", vec![it.clone()], Some("20000"), ClearingMode::Full));
    assert_eq!(bal(&k, "220900"), dec("0"));
}

#[test]
fn p2p_52_open_usd_payable_valued_at_month_end() {
    // 1,000 USD invoice at 84 (84,000); 31 Dec rate 85 -> payable 85,000: unrealised loss
    // 1,000 on the adjustment account.
    let mut k = kernel();
    ok(&mut k, &receipt(de(3), "PO-152", "M-200", "P1", "10", "100", "USD"));
    ok(&mut k, &invoice(de(3), "PO-152", "10", "1000"));
    let v = ok(
        &mut k,
        &Request::FxValuation(FxValuation {
            method: s("INDAS"),
            key_date: de(31),
            posting_date: None,
            reversal_date: None,
            account: s("220900"),
            currency: s("USD"),
        }),
    );
    assert_eq!(v.reverse_on, Some(Date::new(2027, 1, 1)));
    assert_eq!((bal(&k, "221800"), bal(&k, "331200")), (dec("-1000"), dec("1000")));
}

#[test]
fn p2p_53_retention_money_withheld_by_journal() {
    // Erection services 2,00,000; 10 % retention 20,000 held as a separate liability.
    let mut k = kernel();
    ok(
        &mut k,
        &jr(
            nov(15),
            vec![jl("600500", None, "200000", Some("CC-ERECT")), jl("220900", Some("V-1"), "-180000", None), jl("165000", None, "-20000", None)],
        ),
    );
    assert_eq!((bal(&k, "220900"), bal(&k, "165000")), (dec("-180000"), dec("-20000")));
}

// ================================================================ inventory

#[test]
fn inv_01_initial_stock_entry_moving_and_standard() {
    // 50 plates for 60,000 against the take-over account. Shafts: 100 at standard 10 = 1,000,
    // entered at 1,050 -> 50 price difference.
    let mut k = kernel();
    let a = ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "50", Some("60000")));
    assert_eq!(rows(&a), vec![row(L::Stock, "441400", "60000"), row(L::Offsetting, "278010", "-60000")]);
    let b = ok(&mut k, &mv("GR_INITIAL", nov(1), "M-400", "P1", "100", Some("1050")));
    assert_eq!(rows(&b), vec![row(L::Stock, "441400", "1000"), row(L::PriceDifference, "333300", "50"), row(L::Offsetting, "278010", "-1050")]);
    // No value and nothing on hand to value it at.
    assert_eq!(k.execute(&mv("GR_INITIAL", nov(1), "M-200", "P2", "5", None)).err(), Some(Rejection::NotPositive("value")));
}

#[test]
fn inv_02_receipt_without_order() {
    let mut k = kernel();
    let a = ok(&mut k, &mv("GR_NO_PO", nov(2), "M-200", "P2", "5", Some("7500")));
    assert_eq!(rows(&a), vec![row(L::Stock, "441400", "7500"), row(L::Offsetting, "271200", "-7500")]);
    assert_eq!(stock(&k, "M-200", "P2"), (dec("5"), dec("7500")));
}

#[test]
fn inv_03_goods_issue_to_cost_centre() {
    // 30 @ 1,200 = 36,000. Issue 7 = 8,400 (CC-100); 201 issue 3 = 3,600 to CC-200.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "30", Some("36000")));
    let a = ok(&mut k, &issue(nov(2), "M-100", "P1", "7"));
    assert_eq!(rows(&a), vec![row(L::Consumption, "510900", "8400"), row(L::Stock, "441400", "-8400")]);
    assert_eq!(a.lines[0].cost_center.as_deref(), Some("CC-100"));
    let b = ok(&mut k, &mv_with(mv("GI_CC", nov(3), "M-100", "P1", "3", None), |m| m.cost_center = Some(s("CC-200"))));
    assert_eq!(rows(&b), vec![row(L::Offsetting, "510900", "3600"), row(L::Stock, "441400", "-3600")]);
    assert_eq!(b.lines[0].cost_center.as_deref(), Some("CC-200"));
    assert_eq!(stock(&k, "M-100", "P1"), (dec("20"), dec("24000")));
}

#[test]
fn inv_03b_goods_issue_needs_a_cost_centre() {
    // The GI_CC movement type refuses an issue without cost centre; the plain goods issue posts
    // consumption with cost centre "" instead.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "30", Some("36000")));
    let mut r = issue(nov(2), "M-100", "P1", "7");
    if let Request::GoodsIssue(g) = &mut r {
        g.cost_center = String::new();
    }
    assert_eq!(k.execute(&r).err(), Some(Rejection::HeaderFieldRequired { field: "cost center" }));
}

#[test]
fn inv_04_issue_to_production_with_typed_wip_account() {
    // 10 bearings @ 1,200; 4 issued to work in progress (4,800).
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-200", "P1", "10", Some("12000")));
    let a = ok(&mut k, &mv_with(mv("GI_CC", nov(2), "M-200", "P1", "4", None), |m| m.account = Some(s("791000"))));
    assert_eq!(rows(&a), vec![row(L::Offsetting, "791000", "4800"), row(L::Stock, "441400", "-4800")]);
}

#[test]
fn inv_04b_typed_offsetting_account_cannot_be_automatic() {
    // 201 allows a typed account; typing the stock account itself posts the "consumption" to
    // stock, so the stock account no longer equals stock value (the audit then fails).
    // Expected: AutomaticOnly("441400").
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-200", "P1", "10", Some("12000")));
    let r = mv_with(mv("GI_CC", nov(2), "M-200", "P1", "4", None), |m| m.account = Some(s("441400")));
    assert_eq!(k.execute(&r).err(), Some(Rejection::AutomaticOnly(s("441400"))));
}

#[test]
fn inv_05_finished_goods_receipt_from_production() {
    // Components 4,800 issued to WIP, labour 1,200 absorbed (journal); 1 gearbox housing
    // received from production at 6,000 against WIP -> WIP back to zero.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-200", "P1", "10", Some("12000")));
    ok(&mut k, &mv_with(mv("GI_CC", nov(2), "M-200", "P1", "4", None), |m| m.account = Some(s("791000"))));
    ok(&mut k, &journal("JE", nov(3), "INR", &[("791000", None, "1200"), ("600500", None, "-1200")]));
    let r = ok(&mut k, &mv("101P", nov(4), "M-300", "P1", "1", Some("6000")));
    assert_eq!(rows(&r), vec![row(L::Stock, "840300", "6000"), row(L::Offsetting, "791000", "-6000")]);
    assert_eq!((bal(&k, "791000"), stock(&k, "M-300", "P1")), (dec("0"), (dec("1"), dec("6000"))));
}

#[test]
fn inv_06_scrapping_needs_a_reason() {
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "10", Some("12000")));
    assert_eq!(k.execute(&mv("GI_SCRAP", nov(2), "M-100", "P1", "1", None)).err(), Some(Rejection::HeaderFieldRequired { field: "reason" }));
    let a = ok(&mut k, &mv_with(mv("GI_SCRAP", nov(2), "M-100", "P1", "1", None), |m| m.reason = Some(s("rusted"))));
    assert_eq!(rows(&a), vec![row(L::Offsetting, "516300", "1200"), row(L::Stock, "441400", "-1200")]);
    assert_eq!(a.lines[0].text.as_deref(), Some("rusted"));
}

#[test]
fn inv_07_transfer_between_plants_moving_price() {
    // 30 @ 1,200 in P1; 10 moved to P2 at 12,000.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "30", Some("36000")));
    assert_eq!(k.execute(&mv("TR_PLANT", nov(2), "M-100", "P1", "10", None)).err(), Some(Rejection::HeaderFieldRequired { field: "to plant" }));
    let t = ok(&mut k, &mv_with(mv("TR_PLANT", nov(2), "M-100", "P1", "10", None), |m| m.to_plant = Some(s("P2"))));
    assert_eq!(rows(&t), vec![row(L::Stock, "441400", "-12000"), row(L::Stock, "441400", "12000")]);
    assert_eq!((t.lines[0].plant.as_deref(), t.lines[1].plant.as_deref()), (Some("P1"), Some("P2")));
    assert_eq!((stock(&k, "M-100", "P1"), stock(&k, "M-100", "P2")), ((dec("20"), dec("24000")), (dec("10"), dec("12000"))));
}

#[test]
fn inv_08_transfer_into_a_standard_price_plant() {
    // 200 shafts at standard 10 (2,000) in P1; P1 price changed to 11 (+200). 20 moved to P2
    // (standard 10): P1 -220, P2 +200, price difference 20.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-400", "P1", "200", Some("2000")));
    let pc = ok(&mut k, &price(nov(2), "M-400", "P1", "11"));
    assert_eq!(rows(&pc), vec![row(L::Stock, "441400", "200"), row(L::Revaluation, "336300", "-200")]);
    let t = ok(&mut k, &mv_with(mv("TR_PLANT", nov(3), "M-400", "P1", "20", None), |m| m.to_plant = Some(s("P2"))));
    assert_eq!(rows(&t), vec![row(L::Stock, "441400", "-220"), row(L::Stock, "441400", "200"), row(L::PriceDifference, "333300", "20")]);
    assert_eq!((stock(&k, "M-400", "P1"), stock(&k, "M-400", "P2")), ((dec("180"), dec("1980")), (dec("20"), dec("200"))));
}

#[test]
fn inv_09_physical_inventory_differences() {
    // Plates: book 20 (24,000), counted 18 -> loss 2 x 1,200 = 2,400. Bearings: book 10
    // (15,000), counted 11 -> gain 1 at 1,500.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "20", Some("24000")));
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-200", "P1", "10", Some("15000")));
    let loss = ok(&mut k, &mv("PI_LOSS", nov(30), "M-100", "P1", "2", None));
    assert_eq!(rows(&loss), vec![row(L::Offsetting, "233000", "2400"), row(L::Stock, "441400", "-2400")]);
    let gain = ok(&mut k, &mv("PI_GAIN", nov(30), "M-200", "P1", "1", None));
    assert_eq!(rows(&gain), vec![row(L::Stock, "441400", "1500"), row(L::Offsetting, "233000", "-1500")]);
    assert_eq!(bal(&k, "233000"), dec("900"));
}

#[test]
fn inv_10_moving_price_change() {
    // 40 @ 1,200 = 48,000 -> new price 1,150 = 46,000: stock -2,000, revaluation loss.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-200", "P1", "40", Some("48000")));
    let pc = ok(&mut k, &price(nov(2), "M-200", "P1", "1150"));
    assert_eq!(rows(&pc), vec![row(L::Stock, "441400", "-2000"), row(L::Revaluation, "336000", "2000")]);
    assert_eq!(pc.price_changes.len(), 1);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("40"), dec("46000")));
}

#[test]
fn inv_11_standard_price_change_then_issue_and_receipt_at_new_standard() {
    // 100 at 10 -> 9.50: -50. Issue 10 = 95. Receipt 10 @ 10 = 100: stock 95, difference 5.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-400", "P1", "100", Some("1000")));
    let pc = ok(&mut k, &price(nov(2), "M-400", "P1", "9.50"));
    assert_eq!(rows(&pc), vec![row(L::Stock, "441400", "-50"), row(L::Revaluation, "336000", "50")]);
    let i = ok(&mut k, &issue(nov(3), "M-400", "P1", "10"));
    assert_eq!(rows(&i)[0], row(L::Consumption, "510900", "95"));
    let gr = ok(&mut k, &receipt(nov(4), "PO-411", "M-400", "P1", "10", "10", "INR"));
    assert_eq!(rows(&gr), vec![row(L::Stock, "441400", "95"), row(L::GrIr, "270200", "-100"), row(L::PriceDifference, "333300", "5")]);
    assert_eq!(stock(&k, "M-400", "P1"), (dec("100"), dec("950")));
}

#[test]
fn inv_11b_reversal_of_standard_receipt_after_price_change() {
    // 5 at standard 10 (50); receipt 10 @ 10 (100) -> 15 / 150; standard raised to 12 -> 180.
    // Reversing the receipt should take 10 x 12 = 120 out of stock (GR/IR +100, difference
    // +20), leaving 5 / 60 = 5 x 12. The engine mirrors the original 100 and leaves 5 / 80.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-400", "P1", "5", Some("50")));
    let gr = ok(&mut k, &receipt(nov(2), "PO-411B", "M-400", "P1", "10", "10", "INR"));
    ok(&mut k, &price(nov(3), "M-400", "P1", "12"));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("15"), dec("180")));
    ok(&mut k, &rev(nov(4), &gr, "02"));
    assert_eq!(stock(&k, "M-400", "P1"), (dec("5"), dec("60")));
}

#[test]
fn inv_12_13_standard_price_receipt_and_invoice_variances() {
    // 200 shafts @ 9.75 = 1,950 against standard 10 (2,000): price difference -50.
    // Invoice 1,990: GR/IR 1,950, difference +40; stock untouched.
    let mut k = kernel();
    let gr = ok(&mut k, &receipt(nov(2), "PO-412", "M-400", "P2", "200", "9.75", "INR"));
    assert_eq!(rows(&gr), vec![row(L::Stock, "441400", "2000"), row(L::GrIr, "270200", "-1950"), row(L::PriceDifference, "333300", "-50")]);
    let i = ok(&mut k, &invoice(nov(3), "PO-412", "200", "1990"));
    assert_eq!(rows(&i), vec![row(L::GrIr, "270200", "1950"), row(L::PriceDifference, "333300", "40"), row(L::Vendor, "220900", "-1990")]);
    assert_eq!(stock(&k, "M-400", "P2"), (dec("200"), dec("2000")));
}

#[test]
fn inv_14_negative_stock_is_refused_everywhere() {
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "5", Some("6000")));
    let short = |m: &str, available: &str, requested: &str| {
        Some(Rejection::InsufficientStock { material: s(m), plant: s("P1"), available: dec(available), requested: dec(requested) })
    };
    assert_eq!(k.execute(&issue(nov(2), "M-100", "P1", "6")).err(), short("M-100", "5", "6"));
    assert_eq!(k.execute(&mv_with(mv("GI_SCRAP", nov(2), "M-100", "P1", "6", None), |m| m.reason = Some(s("x")))).err(), short("M-100", "5", "6"));
    assert_eq!(k.execute(&mv_with(mv("TR_PLANT", nov(2), "M-100", "P1", "6", None), |m| m.to_plant = Some(s("P2")))).err(), short("M-100", "5", "6"));
    // Received 10, 8 consumed: neither a return of 5 nor the reversal of the receipt.
    let gr = ok(&mut k, &receipt(nov(2), "PO-414", "M-200", "P1", "10", "100", "INR"));
    ok(&mut k, &issue(nov(3), "M-200", "P1", "8"));
    assert_eq!(k.execute(&ret(nov(4), "PO-414", "5")).err(), short("M-200", "2", "5"));
    assert_eq!(k.execute(&rev(nov(4), &gr, "02")).err(), short("M-200", "2", "10"));
}

#[test]
fn inv_15_closed_stock_period() {
    // Stock periods are open to December (period 9): a January receipt is refused; an exact
    // January invoice (no stock value change) posts; one with a variance going to stock is
    // refused.
    let mut k = kernel();
    let jan5 = Date::new(2027, 1, 5);
    let closed = Some(Rejection::PeriodClosed { fiscal_year: 2026, period: 10, kind: PeriodKind::Material });
    assert_eq!(k.execute(&receipt(jan5, "PO-415", "M-100", "P1", "10", "100", "INR")).err(), closed);
    ok(&mut k, &receipt(de(20), "PO-415", "M-100", "P1", "10", "100", "INR"));
    ok(&mut k, &receipt(de(20), "PO-415B", "M-100", "P1", "10", "100", "INR"));
    ok(&mut k, &invoice(jan5, "PO-415", "10", "1000"));
    assert_eq!(k.execute(&invoice(jan5, "PO-415B", "10", "1100")).err(), closed);
    // A material period: current November without back-posting refuses October.
    let mut c = cfg();
    c.material_period = Some(MaterialPeriod { fiscal_year: 2026, period: 8, back_posting: false, back_posting_off_after_change: false });
    let mut k2 = Kernel::new(c);
    let oct = Date::new(2026, 10, 30);
    assert_eq!(
        k2.execute(&receipt(oct, "PO-415C", "M-100", "P1", "1", "100", "INR")).err(),
        Some(Rejection::MaterialPeriodClosed { fiscal_year: 2026, period: 7 })
    );
    if let Some(mp) = k2.config.material_period.as_mut() {
        mp.back_posting = true;
    }
    ok(&mut k2, &receipt(oct, "PO-415C", "M-100", "P1", "1", "100", "INR"));
    // Moving on to December closes October for good; skipping a period is refused.
    assert!(periods::advance_material_period(&mut k2.config, (2026, 10)).is_err());
    periods::advance_material_period(&mut k2.config, (2026, 9)).expect("advance");
    assert!(k2.execute(&receipt(oct, "PO-415D", "M-100", "P1", "1", "100", "INR")).is_err());
}

#[test]
fn inv_16_components_sent_to_job_worker_as_plant_transfer() {
    // 8 of 20 plates (1,200 each) sent to the job worker's location "JW-V2": value moves, no
    // profit or loss.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "20", Some("24000")));
    let t = ok(&mut k, &mv_with(mv("TR_PLANT", nov(2), "M-100", "P1", "8", None), |m| m.to_plant = Some(s("JW-V2"))));
    assert_eq!(rows(&t), vec![row(L::Stock, "441400", "-9600"), row(L::Stock, "441400", "9600")]);
    assert_eq!((stock(&k, "M-100", "P1"), stock(&k, "M-100", "JW-V2")), ((dec("12"), dec("14400")), (dec("8"), dec("9600"))));
}

#[test]
fn inv_18_moving_average_after_receipts_at_two_prices() {
    // 10 @ 100 + 10 @ 130 = 20 / 2,300 (115); issue 5 = 575.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-418A", "M-200", "P2", "10", "100", "INR"));
    ok(&mut k, &receipt(nov(3), "PO-418B", "M-200", "P2", "10", "130", "INR"));
    let i = ok(&mut k, &issue(nov(4), "M-200", "P2", "5"));
    assert_eq!(rows(&i)[0], row(L::Consumption, "510900", "575"));
    assert_eq!(stock(&k, "M-200", "P2"), (dec("15"), dec("1725")));
}

#[test]
fn inv_19_last_unit_takes_the_remaining_value() {
    // 3 pcs for 100.00: 33.33, then 66.67 / 2 = 33.335 -> 33.34, then the last 33.33.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-300", "P2", "3", Some("100")));
    let mut got = Vec::new();
    for day in 2..5 {
        got.push(ok(&mut k, &issue(nov(day), "M-300", "P2", "1")).lines[0].local);
    }
    assert_eq!(got, vec![dec("33.33"), dec("33.34"), dec("33.33")]);
    assert_eq!(stock(&k, "M-300", "P2"), (dec("0"), dec("0")));
}

#[test]
fn inv_20_goods_issue_reversed() {
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P2", "10", Some("10000")));
    let i = ok(&mut k, &issue(nov(2), "M-100", "P2", "4"));
    let r = ok(&mut k, &rev(nov(3), &i, "02"));
    assert_eq!(rows(&r), vec![row(L::Consumption, "510900", "-4000"), row(L::Stock, "441400", "4000")]);
    assert_eq!(stock(&k, "M-100", "P2"), (dec("10"), dec("10000")));
}

#[test]
fn inv_21_stock_as_of_a_date() {
    // 2 Nov 10 / 1,000; 5 Nov issue 4 (400); 8 Nov receipt 10 @ 120. 6 Nov: 6 / 600;
    // 30 Nov: 16 / 1,800.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(2), "M-100", "P1", "10", Some("1000")));
    ok(&mut k, &issue(nov(5), "M-100", "P1", "4"));
    ok(&mut k, &receipt(nov(8), "PO-421", "M-100", "P1", "10", "120", "INR"));
    let at = |day| {
        let b = materials::stock_as_of(&k.state, nov(day)).get(&(s("M-100"), s("P1"))).cloned().unwrap_or_default();
        (b.quantity, b.local)
    };
    assert_eq!((at(6), at(30)), ((dec("6"), dec("600")), (dec("16"), dec("1800"))));
    for day in [1, 2, 5, 6, 8, 30] {
        assert_eq!(materials::stock_as_of(&k.state, nov(day)), materials::stock_as_of_rollback(&k.state, nov(day)), "day {day}");
    }
}

#[test]
fn inv_22_material_credit_by_coverage() {
    // 10 @ 100 received, 6 issued -> 4 / 400. Freight credit 500 for the 10 pcs: 4/10 to stock
    // (-200), -300 to price differences.
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-422", "M-200", "P1", "10", "100", "INR"));
    ok(&mut k, &issue(nov(3), "M-200", "P1", "6"));
    let v = ok(&mut k, &value(nov(4), "M-200", "P1", "10", "-500", "672400"));
    assert_eq!(rows(&v), vec![row(L::Stock, "441400", "-200"), row(L::PriceDifference, "333300", "-300"), row(L::Entered, "672400", "500")]);
    assert_eq!(stock(&k, "M-200", "P1"), (dec("4"), dec("200")));
}

#[test]
fn inv_23_moving_price_jump_warns_or_refuses() {
    // 10 @ 100, then 10 @ 1,000 (a typing error): average 100 -> 550 (+450 % > 50 %).
    let mut k = kernel();
    ok(&mut k, &receipt(nov(2), "PO-423A", "M-100", "P2", "10", "100", "INR"));
    let r = receipt(nov(3), "PO-423B", "M-100", "P2", "10", "1000", "INR");
    let p = post(&k.config, &k.state, &r).expect("posts with a warning");
    assert_eq!(p.messages.first().map(|m| m.rule.as_str()), Some("V7"));
    k.config.moving_price_change_is_error = true;
    assert_eq!(k.execute(&r).err(), Some(Rejection::MovingPriceChange { material: s("M-100"), old: dec("100"), new: dec("550") }));
}

#[test]
fn inv_24_return_from_cost_centre() {
    // 10 @ 1,200; 4 issued; 1 returned unused at the current price 1,200.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", nov(1), "M-100", "P1", "10", Some("12000")));
    ok(&mut k, &mv("GI_CC", nov(2), "M-100", "P1", "4", None));
    let r = ok(&mut k, &mv("GR_CC", nov(3), "M-100", "P1", "1", None));
    assert_eq!(rows(&r), vec![row(L::Stock, "441400", "1200"), row(L::Offsetting, "510900", "-1200")]);
    assert_eq!(stock(&k, "M-100", "P1"), (dec("7"), dec("8400")));
}

#[test]
fn inv_25_write_down_to_net_realisable_value() {
    // 5 housings at 20,000 = 1,00,000; net realisable value 17,000 -> 85,000: loss 15,000.
    let mut k = kernel();
    ok(&mut k, &mv("GR_INITIAL", de(1), "M-300", "P1", "5", Some("100000")));
    let pc = ok(&mut k, &price(de(31), "M-300", "P1", "17000"));
    assert_eq!(rows(&pc), vec![row(L::Stock, "840300", "-15000"), row(L::Revaluation, "336000", "15000")]);
}

#[test]
fn inv_29_free_of_charge_receipt_without_value_is_refused_gap() {
    let mut k = kernel();
    assert_eq!(k.execute(&mv("GR_NO_PO", nov(2), "M-200", "P2", "5", Some("0"))).err(), Some(Rejection::NotPositive("value")));
    assert_eq!(k.execute(&mv("GR_NO_PO", nov(2), "M-200", "P2", "5", None)).err(), Some(Rejection::NotPositive("value")));
}

#[test]
fn inv_30_unknown_material_and_movement_type() {
    let mut k = kernel();
    assert_eq!(k.execute(&issue(nov(2), "M-999", "P1", "1")).err(), Some(Rejection::UnknownMaterial(s("M-999"))));
    assert_eq!(k.execute(&mv("999", nov(2), "M-100", "P1", "1", None)).err(), Some(Rejection::UnknownMovementType(s("999"))));
}
