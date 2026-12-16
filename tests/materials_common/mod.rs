//! Shared set-up for the materials tests (packages 1-5 of the materials spec): the sample
//! company plus delivery-cost conditions, clearing accounts, units, transfer postings and a
//! few vendors. Every expected number in the tests is worked out by hand in a comment.
#![allow(dead_code)]

use ledger_kernel::logistics::*;
use ledger_kernel::po_invoice::*;
use ledger_kernel::po_receipt::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::stock_types::StockMovement;
use ledger_kernel::*;
use rust_decimal::Decimal;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn nov(day: u32) -> Date {
    Date::new(2026, 11, day)
}

pub fn de(day: u32) -> Date {
    Date::new(2026, 12, day)
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    for (no, name, auto) in [
        ("273200", "Freight clearing", true),
        ("273400", "Customs clearing", true),
        ("273600", "Invoice reduction", true),
        ("273800", "Prepayment clearing", true),
        ("274000", "Cash discount clearing", true),
        ("954800", "Cash discount lost", true),
        ("336900", "Small differences", true),
        ("271410", "Other receipts (free of charge)", true),
        ("517200", "Sampling", true),
        ("674800", "Unplanned freight", true),
    ] {
        c.accounts.insert(s(no), Account::new(name, AccountKind::Gl, auto));
    }
    for no in ["954800", "336900", "517200", "674800"] {
        if let Some(a) = c.accounts.get_mut(no) {
            a.pl_type = Some(s("X"));
        }
    }
    for (id, name) in [("V-9", "Road carrier"), ("V-CUS", "Customs authority")] {
        c.partners.insert(
            s(id),
            Partner {
                name: s(name),
                kind: AccountKind::Vendor,
                account: Some(s("220900")),
                tolerance_group: None,
                payment_terms: Some(s("N30")),
                bank_account: None,
                credit: None,
                interest: None,
            },
        );
    }
    c.materials.insert(
        s("M-500"),
        Material {
            description: s("Steel sheet (pieces, bought by kg)"),
            valuation_class: s("RAW"),
            price_control: PriceControl::Moving,
            standard_price: None,
        },
    );
    let lc = &mut c.logistics;
    lc.base_units.insert(s("M-500"), s("PC"));
    // 2.5 kg = 1 piece.
    lc.units.insert(s("M-500"), vec![UnitConversion { unit: s("KG"), alt: dec("2.5"), base: Decimal::ONE }]);
    lc.conditions.insert(s("FRT"), CostCondition { description: s("Freight"), clearing_account: s("273200") });
    lc.conditions.insert(s("CUS"), CostCondition { description: s("Customs duty"), clearing_account: s("273400") });
    lc.small_difference_account = Some(s("336900"));
    lc.reduction_account = Some(s("273600"));
    lc.prepayment_account = Some(s("273800"));
    lc.discount_clearing_account = Some(s("274000"));
    lc.discount_lost_account = Some(s("954800"));
    for (mt, desc, from, to) in [
        ("TR_LOCATION", "Storage location to storage location", None, None),
        ("TR_QI_FREE", "Quality inspection to unrestricted", Some(StockType::Quality), Some(StockType::Unrestricted)),
        ("TR_FREE_QI", "Unrestricted to quality inspection", Some(StockType::Unrestricted), Some(StockType::Quality)),
        ("TR_BLOCKED_FREE", "Blocked to unrestricted", Some(StockType::Blocked), Some(StockType::Unrestricted)),
        ("TR_QI_BLOCKED", "Quality inspection to blocked", Some(StockType::Quality), Some(StockType::Blocked)),
    ] {
        lc.transfer_postings.insert(s(mt), TransferPosting { description: s(desc), from, to });
    }
    c.movement_types.insert(
        s("GI_SAMPLE"),
        MovementType {
            description: s("Withdrawal for sampling"),
            kind: MovementKind::Issue,
            modifier: Some(s("VQP")),
            reason_required: false,
            account_override_allowed: false,
            cost_center_required: false,
        },
    );
    for (modifier, account) in [("FOC", "271410"), ("VQP", "517200")] {
        c.account_determination.push(AccountRule {
            key: AutoKey::Offsetting,
            valuation_class: None,
            account: s(account),
            credit_account: None,
            modifier: Some(s(modifier)),
        });
    }
    c.tolerances.push(Tolerance {
        key: ToleranceKey::SmallDifference,
        lower_abs: Some(Decimal::ONE),
        upper_abs: Some(Decimal::ONE),
        lower_pct: None,
        upper_pct: None,
    });
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

pub fn no(k: &mut Kernel, r: &Request) -> Rejection {
    match k.execute(r) {
        Ok(d) => panic!("expected a refusal, got {}", d.number),
        Err(e) => e,
    }
}

pub type Row = (LineRole, String, Decimal);

pub fn rows(doc: &Document) -> Vec<Row> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.local)).collect()
}

pub fn row(role: LineRole, acc: &str, local: &str) -> Row {
    (role, s(acc), dec(local))
}

pub type Row3 = (LineRole, String, Decimal, Decimal, Decimal);

pub fn rows3(doc: &Document) -> Vec<Row3> {
    doc.lines.iter().map(|l| (l.role, l.account.clone(), l.doc, l.local, l.group)).collect()
}

pub fn row3(role: LineRole, acc: &str, doc: &str, local: &str, group: &str) -> Row3 {
    (role, s(acc), dec(doc), dec(local), dec(group))
}

pub fn bal(k: &Kernel, acc: &str) -> Decimal {
    k.state.balance(acc).local
}

pub fn stock(k: &Kernel, m: &str, p: &str) -> (Decimal, Decimal) {
    let b = k.state.stock_of(m, p);
    (b.quantity, b.local)
}

/// Open GR/IR of an order line: quantity and company-currency value.
pub fn open(k: &Kernel, key: &str) -> (Decimal, Decimal) {
    k.state.open_receipts.get(key).map(|o| (o.quantity, o.local)).unwrap_or_default()
}

pub fn vendor_line(doc: &Document) -> &Line {
    doc.lines.iter().find(|l| l.role == LineRole::Vendor).expect("vendor line")
}

pub fn vitem(doc: &Document) -> ItemRef {
    ItemRef { document: doc.number.clone(), line: vendor_line(doc).no }
}

pub fn blocks(doc: &Document) -> Vec<BlockReason> {
    doc.lines.iter().find(|l| l.role == LineRole::Vendor).map(|l| l.payment_block.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------- orders

/// A stock line: material, plant P1, quantity and price per order unit.
pub fn ol(item: u32, material: &str, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        item,
        category: ItemCategory::Standard,
        material: Some(s(material)),
        plant: s("P1"),
        storage_location: None,
        stock_type: StockType::Unrestricted,
        quantity: dec(qty),
        unit: None,
        price: dec(price),
        price_unit: None,
        price_uom: None,
        account_assignment: None,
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

pub fn with_line(mut l: OrderLine, f: impl FnOnce(&mut OrderLine)) -> OrderLine {
    f(&mut l);
    l
}

/// An account-assigned line (no material) to cost centre CC-200 on account 600500.
pub fn ol_cc(item: u32, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: Some(s("CC-200")), object: None }),
        ..ol(item, "", qty, price)
    }
}

pub fn order(po: &str, vendor: &str, cur: &str, date: Date, lines: Vec<OrderLine>) -> PurchaseOrder {
    PurchaseOrder {
        po: s(po),
        date,
        vendor: s(vendor),
        vendor_account: s("220900"),
        currency: s(cur),
        fixed_rate: None,
        terms: None,
        validity: None,
        lines,
    }
}

pub fn po_req(o: PurchaseOrder) -> Request {
    Request::Logistics(LogisticsRequest::PurchaseOrder(Box::new(o)))
}

pub fn po(po: &str, date: Date, lines: Vec<OrderLine>) -> Request {
    po_req(order(po, "V-1", "INR", date, lines))
}

// ---------------------------------------------------------------- receipts

pub fn rl(po: &str, item: u32, qty: &str) -> ReceiptLine {
    ReceiptLine {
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
    }
}

pub fn rl_with(mut l: ReceiptLine, f: impl FnOnce(&mut ReceiptLine)) -> ReceiptLine {
    f(&mut l);
    l
}

pub fn gr_req(r: OrderReceipt) -> Request {
    Request::Logistics(LogisticsRequest::Receipt(Box::new(r)))
}

pub fn gr(date: Date, lines: Vec<ReceiptLine>) -> Request {
    gr_req(OrderReceipt { date, delivery_note: None, bill_of_lading: None, text: None, lines })
}

pub fn gr_note(date: Date, note: &str, lines: Vec<ReceiptLine>) -> Request {
    gr_req(OrderReceipt { date, delivery_note: Some(s(note)), bill_of_lading: None, text: None, lines })
}

/// Receipt item `line` of receipt document `doc`.
pub fn rcpt(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}

// ---------------------------------------------------------------- invoices

pub fn il(po: &str, item: u32, qty: &str, amount: &str) -> InvoiceLine {
    InvoiceLine {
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
    }
}

pub fn il_with(mut l: InvoiceLine, f: impl FnOnce(&mut InvoiceLine)) -> InvoiceLine {
    f(&mut l);
    l
}

pub fn invoice(date: Date, vendor: &str, cur: &str, lines: Vec<InvoiceLine>) -> OrderInvoice {
    OrderInvoice {
        date,
        vendor: s(vendor),
        vendor_account: s("220900"),
        currency: s(cur),
        kind: InvoiceKind::Invoice,
        gross: None,
        reference: None,
        terms: None,
        text: None,
        translation_date: None,
        rate: None,
        lines,
        gl_lines: vec![],
        material_lines: vec![],
        delivery_note: None,
        unplanned_cost: None,
        manual_block: false,
        random: None,
        down_payments: vec![],
    }
}

pub fn iv_req(i: OrderInvoice) -> Request {
    Request::Logistics(LogisticsRequest::Invoice(Box::new(i)))
}

pub fn iv(date: Date, lines: Vec<InvoiceLine>) -> Request {
    iv_req(invoice(date, "V-1", "INR", lines))
}

pub fn iv_with(date: Date, lines: Vec<InvoiceLine>, f: impl FnOnce(&mut OrderInvoice)) -> Request {
    let mut i = invoice(date, "V-1", "INR", lines);
    f(&mut i);
    iv_req(i)
}

// ---------------------------------------------------------------- stock movements

pub fn sm(mt: &str, date: Date, mat: &str, qty: &str) -> StockMovement {
    StockMovement {
        movement_type: s(mt),
        date,
        material: s(mat),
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
    }
}

pub fn sm_req(m: StockMovement) -> Request {
    Request::Logistics(LogisticsRequest::StockMovement(Box::new(m)))
}

pub fn sm_with(mt: &str, date: Date, mat: &str, qty: &str, f: impl FnOnce(&mut StockMovement)) -> Request {
    let mut m = sm(mt, date, mat, qty);
    f(&mut m);
    sm_req(m)
}

/// Quantity of a material in plant P1 in one stock type (all storage locations).
pub fn of_type(k: &Kernel, mat: &str, t: StockType) -> Decimal {
    k.state.logistics.of_type(&k.state, mat, "P1", t)
}

pub fn bucket(k: &Kernel, mat: &str, sloc: &str, t: StockType) -> Decimal {
    k.state.logistics.bucket(&k.state, &StockKey::new(mat, "P1", sloc, t))
}

pub fn line_status(k: &Kernel, key: &str) -> LineStatus {
    k.state.logistics.line(key)
}

/// Initial stock entry (561) of `qty` at `value` into the default bucket of plant P1.
pub fn initial(k: &mut Kernel, date: Date, mat: &str, qty: &str, value: &str) -> Document {
    let r = Request::GoodsMovement(GoodsMovement {
        movement_type: s("GR_INITIAL"),
        date,
        material: s(mat),
        plant: s("P1"),
        quantity: dec(qty),
        value: Some(dec(value)),
        cost_center: None,
        account: None,
        to_plant: None,
        reason: None,
    });
    ok(k, &r)
}

pub fn reverse(date: Date, doc: &Document) -> Request {
    sample::reverse(date, &doc.number)
}

pub fn release(k: &mut Kernel, date: Date) -> Vec<Document> {
    let reqs = ledger_kernel::po_invoice::release_proposals(&k.config, &k.state, date, "clerk");
    reqs.iter().map(|r| ok(k, r)).collect()
}

/// The document's lines equal `exp`, in any order. Lines with no company-currency amount
/// (group-currency rounding or exchange lines of a few cents) are left out of the comparison.
pub fn same(doc: &Document, exp: Vec<Row>) {
    let mut a: Vec<Row> = rows(doc).into_iter().filter(|r| !r.2.is_zero()).collect();
    a.sort();
    let mut e = exp;
    e.sort();
    assert_eq!(a, e, "document {}", doc.number);
}

pub fn change(date: Date, it: &ItemRef, release: Vec<BlockReason>, block: Vec<BlockReason>) -> Request {
    Request::ChangeItem(ChangeItem { date, item: it.clone(), release, block, baseline: None, user: s("clerk") })
}

pub fn pay(date: Date, vendor: &str, items: Vec<ItemRef>, bank: &str, mode: ClearingMode) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("220900"),
        partner: Some(s(vendor)),
        items,
        bank: Some((s("111400"), dec(bank))),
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

/// Post and return the rule codes of the warnings the posting carried.
pub fn ok_warn(k: &mut Kernel, r: &Request) -> (Document, Vec<String>) {
    let p = ledger_kernel::engine::post(&k.config, &k.state, r).unwrap_or_else(|e| panic!("{e:?}"));
    let codes = p.messages.iter().map(|m| m.rule.clone()).collect();
    let d = ok(k, r);
    assert_eq!(d, p.document);
    (d, codes)
}
