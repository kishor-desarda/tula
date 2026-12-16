//! Hand-calculated scenarios. Every expected number here was worked out by hand.

use ledger_kernel::sample::{self, dec, invoice, issue, journal, receipt, reverse};
use ledger_kernel::*;

const DEC5: Date = Date::new(2026, 12, 5);
const DEC11: Date = Date::new(2026, 12, 11);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC13: Date = Date::new(2026, 12, 13);

fn kernel() -> Kernel {
    Kernel::new(sample::config())
}

fn bal(local: &str, group: &str) -> Balance {
    Balance { local: dec(local), group: dec(group) }
}

fn stock(q: &str, local: &str, group: &str) -> StockBalance {
    StockBalance { quantity: dec(q), local: dec(local), group: dec(group) }
}

fn amounts(l: &Line) -> (Decimal, Decimal, Decimal) {
    (l.doc, l.local, l.group)
}

fn roles(d: &Document) -> Vec<(LineRole, (Decimal, Decimal, Decimal))> {
    d.lines.iter().map(|l| (l.role, amounts(l))).collect()
}

fn vendor_blocks(d: &Document) -> Vec<BlockReason> {
    d.lines.iter().flat_map(|l| l.payment_block.clone()).collect()
}

fn t(doc: &str, local: &str, group: &str) -> (Decimal, Decimal, Decimal) {
    (dec(doc), dec(local), dec(group))
}

use rust_decimal::Decimal;

#[test]
fn rounding_line_keeps_all_three_currencies_balanced() {
    // EUR 0.05 + 0.05 - 0.10. EUR->INR 90.1234: 4.51 + 4.51 - 9.01 = +0.01.
    // EUR->USD 1.0850: 0.05 + 0.05 - 0.11 = -0.01. A rounding line fixes both.
    let mut k = kernel();
    let d = k.execute(&journal("JE", DEC13, "EUR", &[("600500", None, "0.05"), ("600500", None, "0.05"), ("111400", None, "-0.10")])).unwrap();
    assert_eq!(d.lines.len(), 4);
    let r = d.lines.last().unwrap();
    assert_eq!(r.role, LineRole::Rounding);
    assert_eq!(r.account, "337200");
    assert_eq!(amounts(r), t("0", "-0.01", "0.01"));
    check::document(&d).unwrap();
    assert_eq!(d.number, "102600000001");
    assert_eq!((d.fiscal_year, d.period), (2026, 9));
}

#[test]
fn bad_journals_are_rejected_and_consume_no_number() {
    let mut k = kernel();
    let before = k.state.clone();
    assert_eq!(
        k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "100.00"), ("111400", None, "-99.99")])),
        Err(Rejection::Unbalanced { currency: "INR".into(), difference: dec("0.01") })
    );
    assert_eq!(
        k.execute(&journal("JE", DEC13, "INR", &[("441400", None, "100"), ("111400", None, "-100")])),
        Err(Rejection::AutomaticOnly("441400".into()))
    );
    assert_eq!(
        k.execute(&journal("JE", DEC13, "INR", &[("180300", None, "100"), ("860500", None, "-100")])),
        Err(Rejection::PartnerRequired("180300".into()))
    );
    assert!(matches!(
        k.execute(&journal("JE", DEC13, "JPY", &[("600500", None, "10.5"), ("111400", None, "-10.5")])),
        Err(Rejection::TooManyDecimals { .. })
    ));
    assert!(matches!(
        k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "1.005"), ("111400", None, "-1.005")])),
        Err(Rejection::TooManyDecimals { .. })
    ));
    assert_eq!(k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "100")])), Err(Rejection::TooFewLines));
    assert_eq!(
        k.execute(&journal("JE", Date::new(2027, 4, 5), "INR", &[("600500", None, "1"), ("111400", None, "-1")])),
        Err(Rejection::PeriodClosed { fiscal_year: 2027, period: 1, kind: PeriodKind::Gl })
    );
    assert_eq!(k.state, before, "rejections must not change anything");
    let d = k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "100"), ("111400", None, "-100")])).unwrap();
    assert_eq!(d.number, "102600000001", "first good document gets number 1");
}

#[test]
fn stock_flow_three_currencies() {
    let mut k = kernel();
    // GR 10 @ 5 USD on 5 Dec (USD->INR 84): 50 USD / 4200 INR / 50 USD.
    let gr1 = k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).unwrap();
    assert_eq!(gr1.number, "502600000001");
    assert_eq!(amounts(&gr1.lines[0]), t("50.00", "4200.00", "50.00"));
    assert_eq!(gr1.lines[0].account, "441400");
    assert_eq!(gr1.lines[1].account, "270200");
    // GR 10 @ 6 USD on 11 Dec (rate 85): 60 / 5100 / 60.
    k.execute(&receipt(DEC11, "PO2", "M-100", "P1", "10", "6", "USD")).unwrap();
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("20", "9300", "110"));
    // Issue 5 at moving average: 9300 * 5/20 = 2325.00 INR, 110 * 5/20 = 27.50 USD.
    let gi = k.execute(&issue(DEC12, "M-100", "P1", "5")).unwrap();
    assert_eq!(amounts(&gi.lines[0]), t("2325.00", "2325.00", "27.50"));
    assert_eq!(gi.lines[0].cost_center.as_deref(), Some("CC-100"));
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("15", "6975", "82.50"));
    // Invoice PO1: 10 for 52 USD on 13 Dec (rate 85) -> vendor 4420 INR.
    // Difference 220 INR (170 price + 50 exchange) and 2 USD. 15 on hand >= 10 invoiced,
    // so all of it goes to stock (rules C3, C7). Within tolerance (4%, 170 INR): no block.
    let inv = k.execute(&invoice(DEC13, "PO1", "10", "52.00")).unwrap();
    assert_eq!(
        roles(&inv),
        vec![
            (LineRole::GrIr, t("50.00", "4200.00", "50.00")),
            (LineRole::Stock, t("2.00", "220.00", "2.00")),
            (LineRole::Vendor, t("-52.00", "-4420.00", "-52.00")),
        ]
    );
    assert!(inv.lines.iter().all(|l| l.payment_block.is_empty()));
    let s = &k.state;
    assert_eq!(s.stock_of("M-100", "P1"), stock("15", "7195", "84.50"));
    assert_eq!(s.balance("441400"), bal("7195", "84.50"));
    assert_eq!(s.balance("270200"), bal("-5100", "-60"));
    assert_eq!(s.balance("510900"), bal("2325", "27.50"));
    assert_eq!(s.balance("333300"), bal("0", "0"));
    assert_eq!(s.balance("330300"), bal("0", "0"));
    assert_eq!(s.balance("220900"), bal("-4420", "-52"));
    check::audit(&k.config, &k.state).unwrap();

    // Not enough stock.
    assert!(matches!(k.execute(&issue(DEC13, "M-100", "P1", "16")), Err(Rejection::InsufficientStock { .. })));
    // Stock periods are closed from January; the general ledger is still open.
    assert_eq!(
        k.execute(&receipt(Date::new(2027, 1, 5), "PO3", "M-100", "P1", "1", "1", "USD")).unwrap_err(),
        Rejection::PeriodClosed { fiscal_year: 2026, period: 10, kind: PeriodKind::Material }
    );
    k.execute(&journal("JE", Date::new(2027, 1, 5), "INR", &[("600500", None, "1"), ("111400", None, "-1")])).unwrap();
    assert!(matches!(k.execute(&invoice(DEC13, "PO9", "1", "1")), Err(Rejection::NoOpenGoodsReceipt(_))));
}

#[test]
fn reversals_mirror_exactly_and_only_once() {
    let mut k = kernel();
    let gr1 = k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).unwrap().number;
    k.execute(&receipt(DEC11, "PO2", "M-100", "P1", "10", "6", "USD")).unwrap();
    let gi = k.execute(&issue(DEC12, "M-100", "P1", "5")).unwrap().number;
    let inv = k.execute(&invoice(DEC13, "PO1", "10", "52.00")).unwrap().number;

    // Reverse the issue: 5 pieces worth 2325 / 27.50 come back; consumption back to zero.
    // (Stock also holds the invoice's 220 / 2 difference.)
    let r = k.execute(&reverse(DEC13, &gi)).unwrap();
    assert_eq!(r.reverses.as_deref(), Some(gi.as_str()));
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("20", "9520", "112"));
    assert_eq!(k.state.balance("510900"), bal("0", "0"));
    assert_eq!(k.execute(&reverse(DEC13, &gi)), Err(Rejection::AlreadyReversed(gi.clone())));
    assert_eq!(k.execute(&reverse(DEC13, &r.number)), Err(Rejection::CannotReverseReversal(r.number.clone())));

    // A goods receipt that has been invoiced cannot be reversed...
    assert!(matches!(k.execute(&reverse(DEC13, &gr1)), Err(Rejection::ReversalBlocked { .. })));
    // ...until the invoice is reversed, which re-opens GR/IR and takes its difference out of stock.
    k.execute(&reverse(DEC13, &inv)).unwrap();
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("20", "9300", "110"));
    let o = k.state.open_receipts.get("PO1").unwrap();
    assert_eq!((o.quantity, o.doc, o.local, o.group), (dec("10"), dec("50"), dec("4200"), dec("50")));
    assert_eq!(k.state.balance("330300"), bal("0", "0"));
    k.execute(&reverse(DEC13, &gr1)).unwrap();
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("10", "5100", "60"));
    check::audit(&k.config, &k.state).unwrap();
}

#[test]
fn reversing_a_receipt_after_issues_clears_residue_to_price_difference() {
    let mut k = kernel();
    let a = k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "1", "100", "INR")).unwrap().number;
    k.execute(&receipt(DEC5, "PO2", "M-100", "P1", "1", "0.01", "INR")).unwrap(); // 2 / 100.01
    k.execute(&issue(DEC5, "M-100", "P1", "1")).unwrap(); // issues 50.01 (half, rounded up), leaves 1 / 50.00
                                                          // Reversing receipt A (1 / 100.00) would leave 0 pieces worth -50.00: stock is set to zero
                                                          // and the 50.00 goes to price differences.
    let r = k.execute(&reverse(DEC12, &a)).unwrap();
    assert!(r.lines.iter().any(|l| l.role == LineRole::PriceDifference));
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("0", "0", "0"));
    check::audit(&k.config, &k.state).unwrap();
}

#[test]
fn legal_invoice_series_is_gapless_and_credit_notes_have_their_own() {
    let mut k = kernel();
    let sale = [("180300", Some("C-1"), "1180.00"), ("860500", None, "-1180.00")];
    let a = k.execute(&journal("SI", DEC13, "INR", &sale)).unwrap();
    assert_eq!((a.number.as_str(), a.legal_numbering), ("INV260000001", true));
    assert!(k.execute(&journal("SI", DEC13, "INR", &[("180300", Some("C-1"), "1"), ("860500", None, "-2")])).is_err());
    let b = k.execute(&journal("SI", DEC13, "INR", &sale)).unwrap();
    assert_eq!(b.number, "INV260000002", "failed attempt did not use a number");
    let cn = k.execute(&reverse(DEC13, &a.number)).unwrap();
    assert_eq!((cn.number.as_str(), cn.doc_type.as_str()), ("CN260000001", "CN"));
    check::audit(&k.config, &k.state).unwrap();

    // A legal number longer than 16 characters is refused; a non-legal series may be longer.
    let mut cfg = sample::config();
    for s in cfg.series.values_mut() {
        s.prefix = "INVOICE-MUM-".into();
    }
    let mut k = Kernel::new(cfg);
    assert!(matches!(k.execute(&journal("SI", DEC13, "INR", &sale)), Err(Rejection::NumberTooLong { .. })));
    assert!(k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "1"), ("111400", None, "-1")])).is_ok());
}

#[test]
fn same_requests_give_identical_documents() {
    let run = || {
        let mut k = kernel();
        let reqs = [
            receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD"),
            issue(DEC12, "M-100", "P1", "3"),
            invoice(DEC13, "PO1", "10", "51.37"),
            journal("JE", DEC13, "EUR", &[("600500", None, "0.05"), ("600500", None, "0.05"), ("111400", None, "-0.10")]),
        ];
        reqs.iter().map(|r| k.execute(r).unwrap().hash).collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
}

#[test]
fn tampering_is_detected() {
    let mut k = kernel();
    let n = k.execute(&journal("JE", DEC13, "INR", &[("600500", None, "100"), ("111400", None, "-100")])).unwrap().number;
    check::audit(&k.config, &k.state).unwrap();
    let d = k.state.documents.get_mut(&n).unwrap();
    d.lines[0].local = dec("1000");
    d.lines[1].local = dec("-1000");
    assert!(check::audit(&k.config, &k.state).is_err());
}

#[test]
fn price_difference_split_by_stock_coverage_and_price_block() {
    let mut k = kernel();
    k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).unwrap(); // 50 / 4200 / 50
    k.execute(&issue(DEC12, "M-100", "P1", "6")).unwrap(); // leaves 4 / 1680 / 20
                                                           // Invoice 10 for 60 USD at 85 -> 5100 INR. Difference 10 USD / 900 INR / 10 USD.
                                                           // Only 4 of 10 still on hand: 40% to stock, 60% to price differences.
                                                           // Price variance 850 INR and 20% exceed the limits (500 INR, 5%): payment blocked.
    let inv = k.execute(&invoice(DEC13, "PO1", "10", "60.00")).unwrap();
    assert_eq!(
        roles(&inv),
        vec![
            (LineRole::GrIr, t("50.00", "4200.00", "50.00")),
            (LineRole::Stock, t("4.00", "360.00", "4.00")),
            (LineRole::PriceDifference, t("6.00", "540.00", "6.00")),
            (LineRole::Vendor, t("-60.00", "-5100.00", "-60.00")),
        ]
    );
    assert_eq!(vendor_blocks(&inv), vec![BlockReason::Price]);
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("4", "2040", "24"));
    check::audit(&k.config, &k.state).unwrap();
}

#[test]
fn nothing_on_hand_sends_whole_difference_to_price_differences() {
    let mut k = kernel();
    k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).unwrap();
    k.execute(&issue(DEC12, "M-100", "P1", "10")).unwrap();
    let inv = k.execute(&invoice(DEC13, "PO1", "10", "52.00")).unwrap();
    assert_eq!(
        roles(&inv),
        vec![
            (LineRole::GrIr, t("50.00", "4200.00", "50.00")),
            (LineRole::PriceDifference, t("2.00", "220.00", "2.00")),
            (LineRole::Vendor, t("-52.00", "-4420.00", "-52.00")),
        ]
    );
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("0", "0", "0"));
    check::audit(&k.config, &k.state).unwrap();
}

#[test]
fn company_setting_posts_exchange_difference_separately() {
    let mut cfg = sample::config();
    cfg.exchange_difference_separate = true;
    let mut k = Kernel::new(cfg);
    k.execute(&receipt(DEC5, "PO1", "M-100", "P1", "10", "5", "USD")).unwrap();
    // 220 INR difference = 170 price (2 USD at 85, to stock) + 50 exchange (own account).
    let inv = k.execute(&invoice(DEC13, "PO1", "10", "52.00")).unwrap();
    assert_eq!(
        roles(&inv),
        vec![
            (LineRole::GrIr, t("50.00", "4200.00", "50.00")),
            (LineRole::Stock, t("2.00", "170.00", "2.00")),
            (LineRole::ExchangeDifference, t("0.00", "50.00", "0.00")),
            (LineRole::Vendor, t("-52.00", "-4420.00", "-52.00")),
        ]
    );
    check::audit(&k.config, &k.state).unwrap();
}

#[test]
fn invoice_before_goods_blocks_payment_and_later_receipt_takes_invoice_price() {
    let mut k = kernel();
    k.execute(&receipt(DEC11, "PO2", "M-100", "P1", "10", "6", "USD")).unwrap(); // 60 / 5100 / 60
                                                                                 // GR-based order line: invoicing 12 when 10 received is refused.
    let mut strict = match invoice(DEC13, "PO2", "12", "72.00") {
        Request::VendorInvoice(v) => v,
        _ => unreachable!(),
    };
    strict.gr_based = true;
    assert_eq!(
        k.execute(&Request::VendorInvoice(strict)),
        Err(Rejection::GrBasedQuantityExceeded { po: "PO2".into(), received: dec("10"), invoiced: dec("12") })
    );
    // Normal order line: posted. 2 extra at invoice price (12 USD = 1020 INR) go to GR/IR too.
    // Quantity variance 1020 INR > 1000 and 20% > 10%: payment blocked.
    let inv = k.execute(&invoice(DEC13, "PO2", "12", "72.00")).unwrap();
    assert_eq!(roles(&inv), vec![(LineRole::GrIr, t("72.00", "6120.00", "72.00")), (LineRole::Vendor, t("-72.00", "-6120.00", "-72.00")),]);
    assert_eq!(vendor_blocks(&inv), vec![BlockReason::Quantity]);
    let o = k.state.open_receipts.get("PO2").unwrap();
    assert_eq!((o.quantity, o.doc, o.local, o.group), (dec("-2"), dec("-12"), dec("-1020"), dec("-12")));
    check::audit(&k.config, &k.state).unwrap();
    // The 2 missing pieces arrive at order price 6.50, but are valued at the invoiced 12 USD.
    let gr = k.execute(&receipt(DEC13, "PO2", "M-100", "P1", "2", "6.50", "USD")).unwrap();
    assert_eq!(amounts(&gr.lines[0]), t("12.00", "1020.00", "12.00"));
    assert_eq!(k.state.stock_of("M-100", "P1"), stock("12", "6120", "72"));
    let o = k.state.open_receipts.get("PO2").unwrap();
    assert_eq!((o.quantity, o.local), (dec("0"), dec("0")));
    // Taking that receipt back would leave more invoiced than received again.
    assert!(matches!(k.execute(&reverse(DEC13, &gr.number)), Err(Rejection::ReversalBlocked { .. })));
    check::audit(&k.config, &k.state).unwrap();
}
