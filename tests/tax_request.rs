//! Tax on down-payment requests (the tax spec TAX-082): the request posts the tax of the
//! advance asked for against the down-payment tax clearing account; the down payment that pays
//! it takes the tax over (the request's lines reversed, the same amounts posted as the down
//! payment's own tax), in proportion when paid in part; the set-off against the final invoice
//! reverses it as for any taxed advance. Company currency INR; USD 1 = INR 83 until 30 Nov
//! 2026, 84 from 1 Dec 2026.

mod apar_common;

use apar_common::*;
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::special::{DownPayment, DownPaymentClearing, DownPaymentTax, NotedItem};
use ledger_kernel::tax::{Calc, ItemKind, Supply, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRounding};
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Output tax 18 % on advances (key OUT-ADV), known to the tax module so it calculates the tax.
fn with_code(k: &mut Kernel) {
    let comp = TaxComponent {
        key: s("OUT-ADV"),
        head: None,
        calc: Calc::Percent,
        rates: vec![(Date::new(2017, 7, 1), dec("18"))],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    };
    k.config.tax.codes.insert(
        s("GST18"),
        TaxCode {
            description: s("Output tax 18 %"),
            kind: TaxKind::Output,
            country: None,
            supply: Supply::Taxable,
            components: vec![comp],
            tolerance_abs: None,
            tolerance_pct: None,
            deferred: false,
            gst: false,
            reverse_charge: false,
            lut_required: false,
            common_credit: false,
            valid_from: None,
            valid_to: None,
        },
    );
}

fn tax() -> Vec<DownPaymentTax> {
    vec![DownPaymentTax { code: s("GST18"), amount: None, tax_account: s("237500"), clearing_account: s("234500") }]
}

fn request(date: Date, cur: &str, indicator: &str, amount: &str, tax: Vec<DownPaymentTax>) -> Request {
    Request::Items(ItemRequest::NotedItem(NotedItem {
        date,
        doc_type: s("CD"),
        currency: s(cur),
        account: s("180300"),
        partner: s("C-4"),
        indicator: s(indicator),
        amount: dec(amount),
        due_date: None,
        payment_method: None,
        text: String::new(),
        reference: None,
        tax,
    }))
}

fn pay(date: Date, cur: &str, amount: &str, req: ItemRef) -> DownPayment {
    DownPayment {
        date,
        doc_type: s("CR"),
        currency: s(cur),
        account: s("180300"),
        partner: s("C-4"),
        indicator: None,
        amount: dec(amount),
        bank: s("111400"),
        request: Some(req),
        tax: vec![],
        rate: None,
        text: String::new(),
        reference: None,
    }
}

fn dp(r: DownPayment) -> Request {
    Request::Items(ItemRequest::DownPayment(r))
}

/// (account, doc, local, group) of every line.
fn rows4(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

/// Request 1,18,000 on 1 Aug 2026 with output tax 18 % included: 1,18,000 x 18 / 118 =
/// 18,000: Dr 234500 / Cr 237500 18,000; the request line itself is noted (no balance).
/// Paid 59,000 on 5 Aug: half the tax (9,000) taken over: 237500 Dr 9,000 / 234500 Cr 9,000
/// reversing the request's share, posted again as the down payment's tax 234500 Dr / 237500
/// Cr 9,000; the rest 59,000 stays requested. The rest paid on 10 Aug takes the other 9,000.
/// The final invoice 1,18,000 on 1 Sep uses both advances: their tax (9,000 + 9,000) is
/// reversed, 234500 and 237500 end at zero. Tax items: request -18,000 (tax date 1 Aug); each
/// payment +9,000 taken over and -9,000 its own.
/// Rows: TAX-082.
#[test]
fn tax_082_request_posts_tax_taken_over_by_the_down_payment() {
    let mut k = kernel();
    with_code(&mut k);
    let req = ok(&mut k, &request(d(2026, 8, 1), "INR", "F", "118000", tax()));
    assert_eq!(rows(&req), vec![row("184200", Some("C-4"), "0"), row("234500", None, "18000"), row("237500", None, "-18000")]);
    assert_eq!(req.tax_items.len(), 1);
    assert_eq!(
        (req.tax_items[0].item, req.tax_items[0].tax_local, req.tax_items[0].base_local),
        (ItemKind::DownPayment, dec("-18000"), dec("-100000"))
    );

    let p1 = ok(&mut k, &dp(pay(d(2026, 8, 5), "INR", "59000", it(&req, 1))));
    assert_eq!(
        rows(&p1),
        vec![
            row("111400", None, "59000"),
            row("181500", Some("C-4"), "-59000"),
            row("184200", Some("C-4"), "0"),
            row("237500", None, "9000"),
            row("234500", None, "-9000"),
            row("237500", None, "-9000"),
            row("234500", None, "9000"),
        ]
    );
    let t: Vec<_> = p1.tax_items.iter().map(|x| (x.item, x.tax_local)).collect();
    assert_eq!(t, vec![(ItemKind::AdvanceReversal, dec("9000")), (ItemKind::DownPayment, dec("-9000"))]);
    let p2 = ok(&mut k, &dp(pay(d(2026, 8, 10), "INR", "59000", it(&p1, 3))));
    let on_175500: Vec<Decimal> = p2.lines.iter().filter(|l| l.account == "237500").map(|l| l.local).collect();
    assert_eq!(on_175500, vec![dec("9000"), dec("-9000")]);
    assert_eq!((bal(&k, "237500"), bal(&k, "234500")), (dec("-18000"), dec("18000")));

    let inv = invoice(&mut k, d(2026, 9, 1), "C-4", "118000");
    ok(
        &mut k,
        &Request::Items(ItemRequest::DownPaymentClearing(DownPaymentClearing {
            date: d(2026, 9, 1),
            doc_type: s("AJ"),
            account: s("180300"),
            partner: s("C-4"),
            invoice: it(&inv, 1),
            advances: vec![(it(&p1, 2), None), (it(&p2, 2), None)],
            text: String::new(),
        })),
    );
    assert_eq!((bal(&k, "237500"), bal(&k, "234500")), (Decimal::ZERO, Decimal::ZERO));
}

/// Foreign currency: request USD 1,180 on 1 Aug 2026 (rate 83): tax USD 180 = INR 14,940,
/// group USD 180. Paid in full on 5 Dec 2026 (rate 84: bank INR 99,120): the tax is taken over
/// at the request's amounts (USD 180 / INR 14,940), not translated again.
/// Rows: TAX-082.
#[test]
fn tax_082_request_tax_in_foreign_currency() {
    let mut k = kernel();
    with_code(&mut k);
    let req = ok(&mut k, &request(d(2026, 8, 1), "USD", "F", "1180", tax()));
    let r = rows4(&req);
    assert_eq!(r[1], (s("234500"), dec("180"), dec("14940"), dec("180")));
    assert_eq!(r[2], (s("237500"), dec("-180"), dec("-14940"), dec("-180")));
    let p = ok(&mut k, &dp(pay(d(2026, 12, 5), "USD", "1180", it(&req, 1))));
    let r = rows4(&p);
    assert_eq!(r[0], (s("111400"), dec("1180"), dec("99120"), dec("1180")));
    assert_eq!(
        r[2..].to_vec(),
        vec![
            (s("237500"), dec("180"), dec("14940"), dec("180")),
            (s("234500"), dec("-180"), dec("-14940"), dec("-180")),
            (s("237500"), dec("-180"), dec("-14940"), dec("-180")),
            (s("234500"), dec("180"), dec("14940"), dec("180")),
        ]
    );
}

/// Refusals and reversal: tax typed again on the down payment of a taxed request is refused
/// (the tax would be posted twice); tax on a noted item that is not a down-payment request is
/// refused; an unpaid taxed request reversed takes its tax back (Dr 237500 / Cr 234500
/// 18,000). A request without tax posts only its noted line, as before.
/// Rows: TAX-082.
#[test]
fn tax_082_refusals_reversal_and_untaxed_request() {
    let mut k = kernel();
    with_code(&mut k);
    let req = ok(&mut k, &request(d(2026, 8, 1), "INR", "F", "118000", tax()));
    let mut twice = pay(d(2026, 8, 5), "INR", "118000", it(&req, 1));
    twice.tax = tax();
    let e = refused(&mut k, &dp(twice));
    assert!(matches!(e, Rejection::ItemMismatch { reason: "the request already carries the tax", .. }), "{e:?}");
    let e = refused(&mut k, &request(d(2026, 8, 1), "INR", "R", "118000", tax()));
    assert!(matches!(e, Rejection::SpecialNotAllowed { .. }), "{e:?}");
    let rev = ok(&mut k, &sample::reverse(d(2026, 8, 2), &req.number));
    assert_eq!(rows(&rev)[1..].to_vec(), vec![row("234500", None, "-18000"), row("237500", None, "18000")]);
    assert_eq!((bal(&k, "237500"), bal(&k, "234500")), (Decimal::ZERO, Decimal::ZERO));
    let plain = ok(&mut k, &request(d(2026, 8, 3), "INR", "F", "118000", vec![]));
    assert_eq!(rows(&plain), vec![row("184200", Some("C-4"), "0")]);
    assert!(plain.tax_items.is_empty());
}
