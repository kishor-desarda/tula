//! materials, package 5: invoice controls (the materials spec MAT-126, 127, 128, 133, 134, 135,
//! 144, 146): reduction, tolerance keys and blocks, stochastic and manual blocks, parked and
//! held invoices, prepayment, down payments and the net cash-discount method.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_invoice::{self as pi, InvoiceKind, ParkInvoice, PostParked, Reduction};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn received(k: &mut Kernel, po_no: &str, qty: &str, price: &str) {
    ok(k, &po(po_no, nov(1), vec![ol(10, "M-100", qty, price)]));
    ok(k, &gr(nov(2), vec![rl(po_no, 10, qty)]));
}

fn tol(c: &mut Config, key: ToleranceKey, upper_abs: Option<&str>, upper_pct: Option<&str>) {
    c.tolerances.push(Tolerance { key, lower_abs: None, upper_abs: upper_abs.map(dec), lower_pct: None, upper_pct: upper_pct.map(dec) });
}

fn park_req(p: ParkInvoice) -> Request {
    Request::Logistics(LogisticsRequest::Park(Box::new(p)))
}

fn post_parked(id: &str, date: Date, invoice: Option<pi::OrderInvoice>) -> Request {
    Request::Logistics(LogisticsRequest::PostParked(PostParked { id: s(id), date, invoice: invoice.map(Box::new) }))
}

#[test]
fn materials_126_invoice_reduction() {
    // Order 1,25,000; the vendor bills 1,30,000.
    let mut k = kernel();
    received(&mut k, "PO-900", "100", "1250");
    let i = ok(
        &mut k,
        &iv(
            nov(3),
            vec![il_with(il("PO-900", 10, "100", "125000"), |l| {
                l.reduction = Some(Reduction { vendor_quantity: None, vendor_amount: dec("130000") })
            })],
        ),
    );
    same(&i, vec![row(L::GrIr, "270200", "125000"), row(L::InvoiceReduction, "273600", "5000"), row(L::Vendor, "220900", "-130000")]);
    // The second document follows automatically: a credit memo to the vendor.
    let next = pi::follow_ups(&k.state, &i);
    assert_eq!(next.len(), 1);
    let cm = ok(&mut k, &next[0]);
    assert_eq!(rows(&cm), vec![row(L::Vendor, "220900", "5000"), row(L::InvoiceReduction, "273600", "-5000")]);
    assert_eq!(bal(&k, "273600"), dec("0"));
    assert_eq!(bal(&k, "220900"), dec("-125000"));
    assert!(pi::follow_ups(&k.state, &i).is_empty());
    // A "reduction" that raises the amount is refused.
    received(&mut k, "PO-901", "10", "100");
    assert!(matches!(
        k.execute(&iv(
            nov(3),
            vec![il_with(il("PO-901", 10, "10", "1000"), |l| l.reduction = Some(Reduction { vendor_quantity: None, vendor_amount: dec("900") }))]
        ))
        .err(),
        Some(Rejection::OrderLineRule { .. })
    ));
}

#[test]
fn materials_127_tolerance_keys_block_never_refuse() {
    let mut c = cfg();
    tol(&mut c, ToleranceKey::EstimatedPrice, None, Some("20"));
    tol(&mut c, ToleranceKey::DateVariance, Some("111400"), None);
    tol(&mut c, ToleranceKey::ItemAmountWithOrder, Some("200000"), None);
    tol(&mut c, ToleranceKey::ItemAmountWithoutOrder, Some("1000"), None);
    tol(&mut c, ToleranceKey::OrderPriceQuantity, None, Some("5"));
    let mut k = Kernel::new(c);
    // Estimated price: 10 % above passes its own 20 % key (the normal key would block).
    ok(&mut k, &po("PO-902", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.estimated_price = true), ol(20, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-902", 10, "10"), rl("PO-902", 20, "10")]));
    let a = ok(&mut k, &iv(nov(3), vec![il("PO-902", 10, "10", "11000")]));
    assert!(blocks(&a).is_empty());
    let b = ok(&mut k, &iv(nov(3), vec![il("PO-902", 20, "10", "11000")]));
    assert_eq!(blocks(&b), vec![BlockReason::Price]);
    // Date: invoiced 28 days before the planned delivery date: 10,000 x 28 > 1,00,000.
    ok(&mut k, &po("PO-903", nov(1), vec![with_line(ol(10, "M-100", "10", "1000"), |l| l.delivery_date = Some(de(1)))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-903", 10, "10")]));
    let d = ok(&mut k, &iv(nov(3), vec![il("PO-903", 10, "10", "10000")]));
    assert_eq!(blocks(&d), vec![BlockReason::Date]);
    release(&mut k, nov(30));
    assert!(!k.state.blocks_of(&vitem(&d)).is_empty());
    release(&mut k, de(1));
    assert!(k.state.blocks_of(&vitem(&d)).is_empty());
    // Amount of an item with order reference above 2,00,000.
    ok(&mut k, &po("PO-904", nov(1), vec![ol(10, "M-100", "250", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-904", 10, "250")]));
    let m = ok(&mut k, &iv(nov(3), vec![il("PO-904", 10, "250", "250000")]));
    assert_eq!(blocks(&m), vec![BlockReason::Amount]);
    // A G/L line above 1,000 in an invoice.
    ok(&mut k, &po("PO-905", nov(1), vec![ol(10, "M-100", "1", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-905", 10, "1")]));
    let g = ok(
        &mut k,
        &iv_with(nov(3), vec![il("PO-905", 10, "1", "1000")], |i| {
            i.gl_lines = vec![pi::GlLine {
                account: s("672400"),
                amount: dec("1500"),
                cost_center: Some(s("CC-100")),
                assignment: None,
                text: None,
                tax_code: None,
            }]
        }),
    );
    assert_eq!(blocks(&g), vec![BlockReason::Amount]);
    // Order-price quantity: billed 22 kg for 8 pieces (20 kg expected): 10 % > 5 %.
    ok(&mut k, &po("PO-906", nov(1), vec![with_line(ol(10, "M-500", "8", "125"), |l| l.price_uom = Some(s("KG")))]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-906", 10, "8")]));
    let q = ok(&mut k, &iv(nov(3), vec![il_with(il("PO-906", 10, "8", "2500"), |l| l.price_quantity = Some(dec("22")))]));
    same(&q, vec![row(L::GrIr, "270200", "2500"), row(L::Vendor, "220900", "-2500")]);
    assert_eq!(blocks(&q), vec![BlockReason::OrderPriceQuantity]);
}

#[test]
fn materials_127_limit_item_value_and_validity() {
    // Blanket order line: services up to 50,000 between 1 and 30 Nov, no receipt.
    let mut k = kernel();
    let l = with_line(ol_cc(10, "1", "0"), |l| {
        l.limit = Some(dec("50000"));
        l.goods_receipt = false;
    });
    ok(&mut k, &po_req(PurchaseOrder { validity: Some((nov(1), nov(30))), ..order("PO-907", "V-1", "INR", nov(1), vec![l]) }));
    let a = ok(&mut k, &iv(nov(5), vec![il("PO-907", 10, "1", "30000")]));
    same(&a, vec![row(L::AccountAssignment, "600500", "30000"), row(L::Vendor, "220900", "-30000")]);
    assert!(blocks(&a).is_empty());
    // 55,000 in total: over the limit.
    let b = ok(&mut k, &iv(nov(6), vec![il("PO-907", 10, "1", "25000")]));
    assert_eq!(blocks(&b), vec![BlockReason::Amount]);
    // After the validity period.
    let c = ok(&mut k, &iv(de(5), vec![il("PO-907", 10, "1", "100")]));
    assert_eq!(blocks(&c), vec![BlockReason::Date, BlockReason::Amount]);
    // A limit item must be account-assigned without receipt.
    assert!(matches!(
        k.execute(&po("PO-908", nov(1), vec![with_line(ol(10, "M-100", "1", "1"), |l| l.limit = Some(dec("1")))])).err(),
        Some(Rejection::OrderLineRule { .. })
    ));
}

#[test]
fn materials_128_stochastic_and_manual_blocks() {
    // From 10,000 up every second invoice on average; below proportionally less.
    let mut c = cfg();
    c.logistics.stochastic = Some(Stochastic { threshold: dec("10000"), pct: dec("50") });
    let mut k = Kernel::new(c);
    received(&mut k, "PO-909", "100", "1000");
    let hit = ok(&mut k, &iv_with(nov(3), vec![il("PO-909", 10, "10", "10000")], |i| i.random = Some(4999)));
    assert_eq!(blocks(&hit), vec![BlockReason::Random]);
    let miss = ok(&mut k, &iv_with(nov(3), vec![il("PO-909", 10, "10", "10000")], |i| i.random = Some(5000)));
    assert!(blocks(&miss).is_empty());
    // 5,000: probability 25 %: draw 3,000 misses, 2,000 hits.
    let low = ok(&mut k, &iv_with(nov(3), vec![il("PO-909", 10, "5", "5000")], |i| i.random = Some(3000)));
    assert!(blocks(&low).is_empty());
    let low2 = ok(&mut k, &iv_with(nov(3), vec![il("PO-909", 10, "5", "5000")], |i| i.random = Some(2000)));
    assert_eq!(blocks(&low2), vec![BlockReason::Random]);
    // Without a draw the result is derived from the invoice: the same every time.
    let r = iv_with(nov(4), vec![il("PO-909", 10, "10", "10000")], |i| i.reference = Some(s("X-1")));
    let p1 = post(&k.config, &k.state, &r).unwrap();
    let p2 = post(&k.config, &k.state, &r).unwrap();
    assert_eq!(p1.document, p2.document);
    // Manual block; random and manual blocks are not released automatically.
    let m = ok(
        &mut k,
        &iv_with(nov(4), vec![il("PO-909", 10, "1", "1000")], |i| {
            i.manual_block = true;
            i.random = Some(9999);
        }),
    );
    assert_eq!(blocks(&m), vec![BlockReason::Manual]);
    assert!(release(&mut k, nov(5)).is_empty());
    ok(&mut k, &change(nov(5), &vitem(&m), vec![BlockReason::Manual], vec![]));
    assert!(k.state.blocks_of(&vitem(&m)).is_empty());
}

#[test]
fn materials_135_parked_and_held_invoices() {
    let mut k = kernel();
    received(&mut k, "PO-910", "10", "1000");
    // Parked: checked, no ledger posting.
    let inv = invoice(nov(3), "V-1", "INR", vec![il("PO-910", 10, "4", "4000")]);
    let p =
        ok(&mut k, &park_req(ParkInvoice { invoice: pi::OrderInvoice { reference: Some(s("B-1")), ..inv.clone() }, held: false, prepayment: false }));
    assert!(p.lines.is_empty());
    assert!(k.state.logistics.parked.contains_key(&p.number));
    // A parked invoice counts for the duplicate check.
    assert_eq!(
        k.execute(&iv_with(nov(3), vec![il("PO-910", 10, "4", "4000")], |i| i.reference = Some(s("B-1")))).err(),
        Some(Rejection::DuplicateInvoice(p.number.clone()))
    );
    // Posted later (approval): an ordinary invoice.
    let i = ok(&mut k, &post_parked(&p.number, nov(5), None));
    same(&i, vec![row(L::GrIr, "270200", "4000"), row(L::Vendor, "220900", "-4000")]);
    assert_eq!(i.date, nov(5));
    assert!(k.state.logistics.parked.is_empty());
    assert_eq!(k.execute(&post_parked(&p.number, nov(5), None)).err(), Some(Rejection::ParkedNotFound(p.number.clone())));
    // Held: incomplete (header does not match the lines), not checked; completed at posting.
    let held = pi::OrderInvoice { gross: Some(dec("9999")), ..invoice(nov(3), "V-1", "INR", vec![il("PO-910", 10, "6", "6000")]) };
    assert!(k.execute(&iv_req(held.clone())).is_err());
    let h = ok(&mut k, &park_req(ParkInvoice { invoice: held.clone(), held: true, prepayment: false }));
    assert!(h.lines.is_empty());
    assert!(k.execute(&post_parked(&h.number, nov(6), None)).is_err());
    let j = ok(&mut k, &post_parked(&h.number, nov(6), Some(pi::OrderInvoice { gross: Some(dec("6000")), ..held.clone() })));
    same(&j, vec![row(L::GrIr, "270200", "6000"), row(L::Vendor, "220900", "-6000")]);
    // Deleted instead of posted.
    let d = ok(&mut k, &park_req(ParkInvoice { invoice: held, held: true, prepayment: false }));
    let del = ok(&mut k, &Request::Logistics(LogisticsRequest::DeleteParked(pi::DeleteParked { id: d.number.clone(), date: nov(7) })));
    assert!(del.lines.is_empty());
    assert!(k.state.logistics.parked.is_empty());
}

#[test]
fn materials_133_prepayment() {
    // The liability is posted when the invoice is parked, so it can be paid at once.
    let mut k = kernel();
    received(&mut k, "PO-911", "10", "1000");
    let inv = invoice(nov(3), "V-1", "INR", vec![il("PO-911", 10, "10", "10000")]);
    let p = ok(&mut k, &park_req(ParkInvoice { invoice: inv.clone(), held: false, prepayment: true }));
    assert_eq!(rows(&p), vec![row(L::Prepayment, "273800", "10000"), row(L::Vendor, "220900", "-10000")]);
    // Verification later: the prepayment clearing is reversed against GR/IR; no new liability.
    let i = ok(&mut k, &post_parked(&p.number, nov(5), None));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::Prepayment, "273800", "-10000")]);
    assert_eq!(bal(&k, "273800"), dec("0"));
    assert_eq!(bal(&k, "270200"), dec("0"));
    assert_eq!(bal(&k, "220900"), dec("-10000"));
    // A prepaid invoice deleted before verification takes the liability back.
    received(&mut k, "PO-912", "5", "1000");
    let q = ok(
        &mut k,
        &park_req(ParkInvoice { invoice: invoice(nov(3), "V-1", "INR", vec![il("PO-912", 10, "5", "5000")]), held: false, prepayment: true }),
    );
    let del = ok(&mut k, &Request::Logistics(LogisticsRequest::DeleteParked(pi::DeleteParked { id: q.number.clone(), date: nov(7) })));
    assert_eq!(rows(&del), vec![row(L::Vendor, "220900", "5000"), row(L::Prepayment, "273800", "-5000")]);
    assert_eq!(bal(&k, "273800"), dec("0"));
}

#[test]
fn materials_134_down_payment_cleared_in_the_invoice() {
    let mut k = kernel();
    received(&mut k, "PO-913", "30", "1000");
    // Down payment of 20,000 against the order (vendor debit assigned to the order).
    let dp = down_payment(&mut k, "PO-913", "20000");
    let i = ok(&mut k, &iv_with(nov(4), vec![il("PO-913", 10, "30", "30000")], |i| i.down_payments = vec![dp.clone()]));
    same(&i, vec![row(L::GrIr, "270200", "30000"), row(L::Clearing, "220900", "-20000"), row(L::Vendor, "220900", "-10000")]);
    assert!(k.state.cleared.contains_key(&dp));
    assert_eq!(bal(&k, "220900"), dec("-10000"));
    // A down payment for another order is not taken.
    let other = down_payment(&mut k, "PO-999", "1000");
    received(&mut k, "PO-914", "1", "5000");
    assert!(matches!(
        k.execute(&iv_with(nov(4), vec![il("PO-914", 10, "1", "5000")], |i| i.down_payments = vec![other.clone()])).err(),
        Some(Rejection::ItemMismatch { .. })
    ));
}

fn down_payment(k: &mut Kernel, po_no: &str, amount: &str) -> ItemRef {
    let mut r = ledger_kernel::sample::journal("JE", nov(2), "INR", &[]);
    if let Request::Journal(j) = &mut r {
        j.lines = vec![
            JournalLine { account: s("220900"), partner: Some(s("V-1")), amount: dec(amount), assignment: Some(s(po_no)), ..Default::default() },
            JournalLine { account: s("111400"), amount: -dec(amount), ..Default::default() },
        ];
    }
    let d = ok(k, &r);
    let l = d.lines.iter().find(|l| l.account == "220900").unwrap();
    ItemRef { document: d.number.clone(), line: l.no }
}

fn net_kernel() -> Kernel {
    let mut c = cfg();
    c.logistics.net_discount = true;
    Kernel::new(c)
}

#[test]
fn materials_144_net_discount_paid_in_time() {
    // 10 plates at 5,000 = 50,000; V-1 terms 2 % within 10 days.
    let mut k = net_kernel();
    received(&mut k, "PO-915", "10", "5000");
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-915", 10, "10", "50000")]));
    same(
        &i,
        vec![
            row(L::GrIr, "270200", "50000"),
            row(L::Stock, "441400", "-1000"),
            row(L::DiscountClearing, "274000", "1000"),
            row(L::Vendor, "220900", "-50000"),
        ],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("49000")));
    let p = ok(&mut k, &pay(nov(10), "V-1", vec![vitem(&i)], "49000", ClearingMode::Full));
    same(&p, vec![row(L::Payment, "111400", "-49000"), row(L::Clearing, "220900", "50000"), row(L::DiscountClearing, "274000", "-1000")]);
    assert_eq!(bal(&k, "274000"), dec("0"));
    assert_eq!(bal(&k, "952400"), dec("0"));
}

#[test]
fn materials_144_net_discount_paid_late() {
    let mut k = net_kernel();
    received(&mut k, "PO-916", "10", "5000");
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-916", 10, "10", "50000")]));
    let p = ok(&mut k, &pay(nov(25), "V-1", vec![vitem(&i)], "50000", ClearingMode::Full));
    same(
        &p,
        vec![
            row(L::Payment, "111400", "-50000"),
            row(L::Clearing, "220900", "50000"),
            row(L::DiscountClearing, "274000", "-1000"),
            row(L::DiscountLost, "954800", "1000"),
        ],
    );
    assert_eq!(bal(&k, "274000"), dec("0"));
    // Reversing the payment puts the discount back on the clearing account.
    ok(&mut k, &reverse(nov(26), &p));
    assert_eq!(bal(&k, "274000"), dec("1000"));
}

#[test]
fn materials_146_credit_after_final_invoice_goes_to_stock() {
    // After a final invoice the line has no GR/IR left: a later credit memo is valued
    // against stock / price differences only.
    let mut k = kernel();
    received(&mut k, "PO-917", "10", "1000");
    ok(&mut k, &iv(nov(3), vec![il_with(il("PO-917", 10, "10", "10000"), |l| l.final_invoice = true)]));
    let cm = ok(&mut k, &iv_with(nov(4), vec![il("PO-917", 10, "2", "2000")], |i| i.kind = InvoiceKind::CreditMemo));
    same(&cm, vec![row(L::Stock, "441400", "-2000"), row(L::Vendor, "220900", "2000")]);
    assert_eq!(bal(&k, "270200"), dec("0"));
}

#[test]
fn reset_and_reverse_of_clearing_restores_net_discount() {
    // Resetting and reversing a clearing in one step (G/L reset with a reversal reason) is a
    // reversal like any other: the discount it consumed is held again, so the next payment
    // clears the discount clearing account.
    use ledger_kernel::gl::model::{GlRequest, ResetClearing};
    let mut k = net_kernel();
    received(&mut k, "PO-918", "10", "5000");
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-918", 10, "10", "50000")]));
    let p = ok(&mut k, &pay(nov(25), "V-1", vec![vitem(&i)], "50000", ClearingMode::Full));
    assert_eq!(bal(&k, "274000"), dec("0"));
    let reset = Request::Gl(GlRequest::ResetClearing(ResetClearing { date: nov(26), document: p.number.clone(), reverse_reason: Some(s("02")) }));
    ok(&mut k, &reset);
    assert_eq!(bal(&k, "274000"), dec("1000"));
    assert!(k.state.logistics.discounts.contains_key(&vitem(&i)), "discount held again after the reversal");
    ok(&mut k, &pay(nov(27), "V-1", vec![vitem(&i)], "50000", ClearingMode::Full));
    assert_eq!(bal(&k, "274000"), dec("0"));
}
