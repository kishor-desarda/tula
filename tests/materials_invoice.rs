//! materials, package 3: receipt-level matching and multi-line invoices (the materials spec
//! MAT-115, 116, 117, 118, 119, 120, 136, 142). Rates: USD 84 INR from 1 Dec, 85 from 10 Dec.

mod materials_common;
use ledger_kernel::logistics::*;
use ledger_kernel::po_invoice::{GlLine, MaterialLine};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use materials_common::*;
use LineRole as L;

fn usd_order(k: &mut Kernel, po: &str, gr_based: bool) {
    let l = with_line(ol(10, "M-200", "20", "5"), |l| l.gr_based = gr_based);
    ok(k, &po_req(order(po, "V-1", "USD", nov(20), vec![l])));
}

#[test]
fn materials_115_receipt_based_clears_each_receipt_at_its_own_value() {
    // 10 at 5 USD on 1 Dec (84) = 4,200 INR; 10 on 10 Dec (85) = 4,250 INR.
    let mut k = kernel();
    usd_order(&mut k, "PO-700", true);
    let g1 = ok(&mut k, &gr(de(1), vec![rl("PO-700", 10, "10")]));
    assert_eq!(rows3(&g1), vec![row3(L::Stock, "441400", "50", "4200", "50"), row3(L::GrIr, "270200", "-50", "-4200", "-50")]);
    let g2 = ok(&mut k, &gr(de(10), vec![rl("PO-700", 10, "10")]));
    // The invoice for the second receipt at 85 clears exactly 4,250: no difference.
    let i = ok(&mut k, &iv_req(invoice(de(11), "V-1", "USD", vec![il_with(il("PO-700", 10, "10", "50"), |l| l.receipt = Some(rcpt(&g2, 1)))])));
    assert_eq!(rows3(&i), vec![row3(L::GrIr, "270200", "50", "4250", "50"), row3(L::Vendor, "220900", "-50", "-4250", "-50")]);
    assert_eq!(open(&k, "PO-700/10"), (dec("10"), dec("4200")));
    let r1 = k.state.logistics.receipts.get(&rcpt(&g1, 1)).unwrap();
    assert_eq!(r1.open_quantity(), dec("10"));
    // More than the receipt holds is refused.
    assert_eq!(
        k.execute(&iv_req(invoice(de(11), "V-1", "USD", vec![il_with(il("PO-700", 10, "1", "5"), |l| l.receipt = Some(rcpt(&g2, 1)))]))).err(),
        Some(Rejection::GrBasedQuantityExceeded { po: s("PO-700/10"), received: dec("0"), invoiced: dec("1") })
    );
    // Without a reference the oldest open receipt is taken: 4,200.
    let i2 = ok(&mut k, &iv_req(invoice(de(11), "V-1", "USD", vec![il("PO-700", 10, "10", "50")])));
    same(&i2, vec![row(L::GrIr, "270200", "4200"), row(L::Stock, "441400", "50"), row(L::Vendor, "220900", "-4250")]);
    assert_eq!(open(&k, "PO-700/10"), (dec("0"), dec("0")));
    // An invoiced receipt is returned, not cancelled.
    assert_eq!(
        k.execute(&gr(
            de(12),
            vec![rl_with(rl("PO-700", 10, "1"), |l| {
                l.action = ledger_kernel::po_receipt::ReceiptAction::Cancel;
                l.receipt = Some(rcpt(&g1, 1));
            })]
        ))
        .err(),
        Some(Rejection::OrderLineRule { key: s("PO-700/10"), reason: "receipt-based verification: an invoiced receipt is returned, not cancelled" })
    );
}

#[test]
fn materials_116_invoice_selected_by_delivery_note() {
    let mut k = kernel();
    let a = with_line(ol(10, "M-100", "10", "1000"), |l| l.gr_based = true);
    let b = with_line(ol(20, "M-200", "10", "100"), |l| l.gr_based = true);
    ok(&mut k, &po("PO-701", nov(1), vec![a, b]));
    ok(&mut k, &gr_note(nov(2), "DN-77", vec![rl("PO-701", 10, "4"), rl("PO-701", 20, "10")]));
    ok(&mut k, &gr_note(nov(3), "DN-78", vec![rl("PO-701", 10, "6")]));
    // Only the receipts of delivery note DN-77: 4,000 + 1,000.
    let i = ok(&mut k, &iv_with(nov(4), vec![], |i| i.delivery_note = Some(s("DN-77"))));
    same(&i, vec![row(L::GrIr, "270200", "4000"), row(L::GrIr, "270200", "1000"), row(L::Vendor, "220900", "-5000")]);
    assert_eq!(open(&k, "PO-701/10"), (dec("6"), dec("6000")));
    assert_eq!(open(&k, "PO-701/20"), (dec("0"), dec("0")));
    // Nothing open for that note any more.
    assert_eq!(k.execute(&iv_with(nov(4), vec![], |i| i.delivery_note = Some(s("DN-77")))).err(), Some(Rejection::TooFewLines));
}

#[test]
fn materials_117_one_invoice_over_several_orders_with_a_credit_line() {
    let mut k = kernel();
    initial(&mut k, nov(1), "M-200", "10", "1000");
    ok(&mut k, &po("PO-702", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &po("PO-703", nov(1), vec![ol(10, "M-200", "5", "100"), with_line(ol(20, "M-200", "2", "100"), |l| l.returns_item = true)]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-702", 10, "10")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-703", 10, "5"), rl("PO-703", 20, "2")]));
    // 10,000 + 500 - 200 (returns item) = 10,300 on one vendor item.
    let i = ok(&mut k, &iv(nov(3), vec![il("PO-702", 10, "10", "10000"), il("PO-703", 10, "5", "500"), il("PO-703", 20, "2", "200")]));
    same(
        &i,
        vec![row(L::GrIr, "270200", "10000"), row(L::GrIr, "270200", "500"), row(L::GrIr, "270200", "-200"), row(L::Vendor, "220900", "-10300")],
    );
    assert_eq!(i.lines.iter().filter(|l| l.role == L::Vendor).count(), 1);
    assert_eq!(bal(&k, "270200"), dec("0"));
    // Another vendor's order cannot be in the same invoice.
    ok(&mut k, &po_req(order("PO-704", "V-2", "INR", nov(1), vec![ol(10, "M-100", "1", "1")])));
    assert!(matches!(k.execute(&iv(nov(3), vec![il("PO-704", 10, "1", "1")])).err(), Some(Rejection::OrderLineRule { .. })));
}

#[test]
fn materials_118_small_differences() {
    let mut k = kernel();
    ok(&mut k, &po("PO-705", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-705", 10, "10")]));
    // Header 10,000.40, lines 10,000.00, tolerance 1.00.
    let i = ok(&mut k, &iv_with(nov(3), vec![il("PO-705", 10, "10", "10000")], |i| i.gross = Some(dec("10000.40"))));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::SmallDifference, "336900", "0.40"), row(L::Vendor, "220900", "-10000.40")]);
    // 2.00 is too much.
    ok(&mut k, &po("PO-706", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-706", 10, "10")]));
    assert_eq!(
        k.execute(&iv_with(nov(3), vec![il("PO-706", 10, "10", "10000")], |i| i.gross = Some(dec("9998")))).err(),
        Some(Rejection::SmallDifferenceTooLarge { difference: dec("-2"), limit: dec("1") })
    );
    // A header below the lines within tolerance: credit.
    let j = ok(&mut k, &iv_with(nov(3), vec![il("PO-706", 10, "10", "10000")], |i| i.gross = Some(dec("9999.10"))));
    same(&j, vec![row(L::GrIr, "270200", "10000"), row(L::SmallDifference, "336900", "-0.90"), row(L::Vendor, "220900", "-9999.10")]);
}

#[test]
fn materials_119_gl_and_material_lines_in_the_invoice() {
    let mut k = kernel();
    ok(&mut k, &po("PO-707", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-707", 10, "10")]));
    let i = ok(
        &mut k,
        &iv_with(nov(3), vec![il("PO-707", 10, "10", "10000")], |i| {
            i.gl_lines = vec![GlLine {
                account: s("672400"),
                amount: dec("300"),
                cost_center: Some(s("CC-100")),
                assignment: None,
                text: None,
                tax_code: None,
            }];
            // Material debit of 500 on 5 plates; 10 are on hand: all to stock.
            i.material_lines = vec![MaterialLine { material: s("M-100"), plant: s("P1"), quantity: dec("5"), amount: dec("500") }];
        }),
    );
    same(
        &i,
        vec![row(L::GrIr, "270200", "10000"), row(L::Entered, "672400", "300"), row(L::Stock, "441400", "500"), row(L::Vendor, "220900", "-10800")],
    );
    assert_eq!(stock(&k, "M-100", "P1"), (dec("10"), dec("10500")));
    // An automatic account cannot be a G/L line.
    assert_eq!(
        k.execute(&iv_with(nov(3), vec![], |i| i.gl_lines =
            vec![GlLine { account: s("441400"), amount: dec("1"), cost_center: None, assignment: None, text: None, tax_code: None }]))
            .err(),
        Some(Rejection::AutomaticOnly(s("441400")))
    );
}

#[test]
fn materials_120_unplanned_delivery_costs() {
    // 10 plates at 1,200 received, 6 issued: 4 on hand. Freight of 500 nobody planned.
    let mut k = kernel();
    ok(&mut k, &po("PO-708", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-708", 10, "10")]));
    ok(&mut k, &sm_with("GI_CC", nov(2), "M-100", "6", |m| m.cost_center = Some(s("CC-100"))));
    let i = ok(&mut k, &iv_with(nov(3), vec![il("PO-708", 10, "10", "12000")], |i| i.unplanned_cost = Some(dec("500"))));
    same(
        &i,
        vec![
            row(L::GrIr, "270200", "12000"),
            row(L::Stock, "441400", "200"),
            row(L::PriceDifference, "333300", "300"),
            row(L::Vendor, "220900", "-12500"),
        ],
    );
    // By setting: to a separate account instead.
    let mut c = cfg();
    c.logistics.unplanned_cost_account = Some(s("674800"));
    let mut k2 = Kernel::new(c);
    ok(&mut k2, &po("PO-708", nov(1), vec![ol(10, "M-100", "10", "1200")]));
    ok(&mut k2, &gr(nov(2), vec![rl("PO-708", 10, "10")]));
    let j = ok(&mut k2, &iv_with(nov(3), vec![il("PO-708", 10, "10", "12000")], |i| i.unplanned_cost = Some(dec("500"))));
    same(&j, vec![row(L::GrIr, "270200", "12000"), row(L::UnplannedCost, "674800", "500"), row(L::Vendor, "220900", "-12500")]);
}

#[test]
fn materials_136_duplicate_invoice_check() {
    let mut k = kernel();
    ok(&mut k, &po("PO-709", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-709", 10, "10")]));
    let r = |q: &str, a: &str, reference: &str| iv_with(nov(3), vec![il("PO-709", 10, q, a)], |i| i.reference = Some(s(reference)));
    let i = ok(&mut k, &r("5", "5000", "INV-9"));
    // Same vendor, reference (case and blanks ignored), currency and amount.
    assert_eq!(k.execute(&r("5", "5000", " inv-9 ")).err(), Some(Rejection::DuplicateInvoice(i.number.clone())));
    // Another amount is not a duplicate.
    ok(&mut k, &r("4", "4000", "INV-9"));
    // Once reversed, the reference is free again.
    ok(&mut k, &reverse(nov(4), &i));
    ok(&mut k, &r("1", "1000", "INV-10"));
    ok(&mut k, &r("5", "5000", "INV-9"));
    // As a warning only, by setting.
    k.config.logistics.duplicate_check.warn_only = true;
    let (_, w) = ok_warn(&mut k, &r("1", "1000", "INV-10"));
    assert_eq!(w, vec![s("MAT-136")]);
}

#[test]
fn materials_142_rate_fixed_on_order_and_translation_date() {
    // Rate 83.50 fixed on the order: receipt and invoice both at it.
    let mut k = kernel();
    let o = PurchaseOrder { fixed_rate: Some(dec("83.5")), ..order("PO-710", "V-1", "USD", nov(20), vec![ol(10, "M-200", "10", "5")]) };
    ok(&mut k, &po_req(o));
    let g = ok(&mut k, &gr(de(10), vec![rl("PO-710", 10, "10")]));
    assert_eq!(rows3(&g), vec![row3(L::Stock, "441400", "50", "4175", "50"), row3(L::GrIr, "270200", "-50", "-4175", "-50")]);
    let i = ok(&mut k, &iv_req(invoice(de(11), "V-1", "USD", vec![il("PO-710", 10, "10", "50")])));
    assert_eq!(rows3(&i), vec![row3(L::GrIr, "270200", "50", "4175", "50"), row3(L::Vendor, "220900", "-50", "-4175", "-50")]);
    // Without a fixed rate: translated at 1 Dec (84) although posted on 11 Dec.
    usd_order(&mut k, "PO-711", false);
    ok(&mut k, &gr(de(1), vec![rl("PO-711", 10, "20")]));
    let j = ok(
        &mut k,
        &iv_req(OrderInvoiceExt::with(invoice(de(11), "V-1", "USD", vec![il("PO-711", 10, "20", "100")]), |i| i.translation_date = Some(de(1)))),
    );
    assert_eq!(rows3(&j), vec![row3(L::GrIr, "270200", "100", "8400", "100"), row3(L::Vendor, "220900", "-100", "-8400", "-100")]);
    // A typed rate wins: 86 makes 8,600 against 8,400 open (all on hand: stock).
    usd_order(&mut k, "PO-712", false);
    ok(&mut k, &gr(de(1), vec![rl("PO-712", 10, "20")]));
    let t =
        ok(&mut k, &iv_req(OrderInvoiceExt::with(invoice(de(11), "V-1", "USD", vec![il("PO-712", 10, "20", "100")]), |i| i.rate = Some(dec("86")))));
    assert_eq!(t.lines.iter().find(|l| l.role == L::Vendor).map(|l| l.local), Some(dec("-8600")));
    assert_eq!(t.lines.iter().find(|l| l.role == L::GrIr).map(|l| l.local), Some(dec("8400")));
}

trait OrderInvoiceExt: Sized {
    fn with(self, f: impl FnOnce(&mut Self)) -> Self;
}

impl OrderInvoiceExt for ledger_kernel::po_invoice::OrderInvoice {
    fn with(mut self, f: impl FnOnce(&mut Self)) -> Self {
        f(&mut self);
        self
    }
}

#[test]
fn issue_235_duplicate_check_by_vendor_rules() {
    use ledger_kernel::po_invoice::InvoiceKind;
    let mut k = kernel();
    k.config.logistics.duplicate_check.rules = Some(DuplicateRules { vendors: [s("V-1")].into_iter().collect(), ..DuplicateRules::default() });
    ok(&mut k, &po("PO-720", nov(1), vec![ol(10, "M-100", "10", "1000")]));
    ok(&mut k, &gr(nov(2), vec![rl("PO-720", 10, "10")]));
    let r = |d: Date, q: &str, a: &str| iv_with(d, vec![il("PO-720", 10, q, a)], |i| i.reference = Some(s("R-1")));
    let mm136 = |w: &Vec<String>| w.contains(&s("MAT-136"));
    ok(&mut k, &r(nov(3), "1", "1000"));
    // Same reference and invoice date, another amount: a warning by default, and posted.
    let (_, w) = ok_warn(&mut k, &r(nov(3), "2", "2000"));
    assert!(mm136(&w));
    // Another invoice date: not a duplicate.
    let (_, w) = ok_warn(&mut k, &r(nov(4), "1", "1000"));
    assert!(!mm136(&w));
    // A credit memo is not checked.
    let cm = iv_with(nov(3), vec![il("PO-720", 10, "1", "1000")], |i| {
        i.reference = Some(s("R-1"));
        i.kind = InvoiceKind::CreditMemo;
    });
    let (_, w) = ok_warn(&mut k, &cm);
    assert!(!mm136(&w));
    // As an error by setting.
    let set = |k: &mut Kernel, f: &dyn Fn(&mut DuplicateRules)| {
        if let Some(x) = k.config.logistics.duplicate_check.rules.as_mut() {
            f(x);
        }
    };
    set(&mut k, &|x| x.error = true);
    assert!(matches!(no(&mut k, &r(nov(3), "1", "1000")), Rejection::DuplicateInvoice(_)));
    // With the amount as a criterion, 3,000 matches no posted invoice.
    set(&mut k, &|x| x.amount = true);
    ok(&mut k, &r(nov(3), "1", "3000"));
    assert!(matches!(no(&mut k, &r(nov(3), "1", "1000")), Rejection::DuplicateInvoice(_)));
    // Without the date as a criterion, another date matches too.
    set(&mut k, &|x| x.ignore_date = true);
    assert!(matches!(no(&mut k, &r(nov(9), "1", "1000")), Rejection::DuplicateInvoice(_)));
    // A vendor without the check switched on is not checked.
    set(&mut k, &|x| x.vendors.clear());
    ok(&mut k, &r(nov(9), "1", "1000"));
}

#[test]
fn issue_236_vendor_tolerance_group_and_automatic_reduction() {
    let mut k = kernel();
    k.config.logistics.vendor_tolerances.insert(
        s("G1"),
        VendorTolerance { small_upper: Some(dec("5")), small_lower: Some(dec("2")), reduction_abs: Some(dec("100")), reduction_pct: Some(dec("2")) },
    );
    k.config.logistics.vendor_tolerance_groups.insert(s("V-1"), s("G1"));
    for p in ["PO-721", "PO-722", "PO-723"] {
        ok(&mut k, &po(p, nov(1), vec![ol(10, "M-100", "10", "1000")]));
        ok(&mut k, &gr(nov(2), vec![rl(p, 10, "10")]));
    }
    let inv = |p: &str, gross: &str| iv_with(nov(3), vec![il(p, 10, "10", "10000")], |i| i.gross = Some(dec(gross)));
    // 3.00 above the lines: within the group's limit 5 (the global key allows only 1).
    let i = ok(&mut k, &inv("PO-721", "10003"));
    same(&i, vec![row(L::GrIr, "270200", "10000"), row(L::SmallDifference, "336900", "3"), row(L::Vendor, "220900", "-10003")]);
    // 3.00 below the lines: above the lower limit 2, and a reduction only lowers a bill.
    assert_eq!(no(&mut k, &inv("PO-722", "9997")), Rejection::SmallDifferenceTooLarge { difference: dec("-3"), limit: dec("2") });
    // 50 above: beyond 5, within the reduction limits (100; 50 / 10,050 = 0.50 % <= 2 %):
    // the invoice is reduced to the lines, the 50 waits for the vendor's credit memo.
    let j = ok(&mut k, &inv("PO-722", "10050"));
    same(&j, vec![row(L::GrIr, "270200", "10000"), row(L::InvoiceReduction, "273600", "50"), row(L::Vendor, "220900", "-10050")]);
    assert!(k.state.logistics.reductions.contains_key(&j.number));
    // 150 above: beyond the reduction limit 100: refused.
    assert_eq!(no(&mut k, &inv("PO-723", "10150")), Rejection::SmallDifferenceTooLarge { difference: dec("150"), limit: dec("5") });
}
