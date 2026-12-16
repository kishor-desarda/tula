//! Special-ledger items (the payables and receivables spec WP1, WP2, WP10): advances on their own
//! reconciliation accounts, noted items and requests, statistical guarantees, deposits, down
//! payments with tax and their set-off against the final invoice, the payment run's special
//! items, doubtful receivables, value adjustments, write-off, the lump-sum provision and the
//! credit check at posting. Every expected number is worked out in the comment above it.

mod apar_common;

use apar_common::*;
use ledger_kernel::closing::{self, FxRun};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::payments::{self, AutoClear, AutoClearRule, Criterion, PaymentRun};
use ledger_kernel::reports::{self, ItemStatus, Selection};
use ledger_kernel::sample::dec;
use ledger_kernel::special::{
    self, AgeBand, DownPayment, DownPaymentClearing, DownPaymentTax, NotedItem, ProvisionRun, StatisticalPosting, Transfer, ValueAdjustment, WriteOff,
};
use ledger_kernel::*;

fn with_special(mut l: JournalLine, ind: &str) -> JournalLine {
    l.special = Some(s(ind));
    l
}

fn noted(date: Date, account: &str, partner: &str, ind: &str, amount: &str) -> Request {
    items(ItemRequest::NotedItem(NotedItem {
        date,
        doc_type: s("CD"),
        currency: s("INR"),
        account: s(account),
        partner: s(partner),
        indicator: s(ind),
        amount: dec(amount),
        due_date: None,
        payment_method: None,
        text: String::new(),
        reference: None,
        tax: vec![],
    }))
}

fn down_payment(date: Date, cur: &str, account: &str, partner: &str, amount: &str, bank: &str, request: Option<ItemRef>) -> DownPayment {
    DownPayment {
        date,
        doc_type: s("CR"),
        currency: s(cur),
        account: s(account),
        partner: s(partner),
        indicator: if request.is_some() { None } else { Some(s("A")) },
        amount: dec(amount),
        bank: s(bank),
        request,
        tax: vec![],
        rate: None,
        text: String::new(),
        reference: None,
    }
}

fn dp(r: DownPayment) -> Request {
    items(ItemRequest::DownPayment(r))
}

fn setoff(date: Date, partner: &str, invoice: ItemRef, advances: Vec<(ItemRef, Option<&str>)>) -> Request {
    items(ItemRequest::DownPaymentClearing(DownPaymentClearing {
        date,
        doc_type: s("AJ"),
        account: s("180300"),
        partner: s(partner),
        invoice,
        advances: advances.into_iter().map(|(a, x)| (a, x.map(dec))).collect(),
        text: String::new(),
    }))
}

// ---------------------------------------------------------------- WP1

/// APAR-024, APAR-035: a customer advance of 1,18,000 with indicator A: Dr Bank 1,18,000 /
/// Cr advances from customers (181500) 1,18,000 on C-4; receivables (180300) untouched. A line
/// typed on the advance account gets its indicator; unknown indicators and indicators on G/L
/// lines are refused.
#[test]
fn apar_024_advance_with_indicator_posts_to_the_advance_account() {
    let mut k = kernel();
    let doc =
        ok(&mut k, &jr("CR", d(2026, 6, 1), "INR", vec![jl("111400", None, "118000"), with_special(jl("180300", Some("C-4"), "-118000"), "A")]));
    assert_eq!(rows(&doc), vec![row("111400", None, "118000"), row("181500", Some("C-4"), "-118000")]);
    assert_eq!(doc.lines[1].special.as_deref(), Some("A"));
    assert!(doc.lines[1].open_item);
    assert_eq!(bal(&k, "180300"), dec("0"));
    assert_eq!(bal(&k, "181500"), dec("-118000"));
    // Typed on the advance account: the indicator is found.
    let doc = ok(&mut k, &jr("CR", d(2026, 6, 2), "INR", vec![jl("111400", None, "1000"), jl("181500", Some("C-4"), "-1000")]));
    assert_eq!(doc.lines[1].special.as_deref(), Some("A"));
    let e = refused(&mut k, &jr("CR", d(2026, 6, 2), "INR", vec![jl("111400", None, "1000"), with_special(jl("180300", Some("C-4"), "-1000"), "Z")]));
    assert_eq!(e, Rejection::UnknownSpecial { kind: AccountKind::Customer, indicator: s("Z") });
    let e = refused(&mut k, &jr("CR", d(2026, 6, 2), "INR", vec![with_special(jl("111400", None, "1000"), "A"), jl("180300", Some("C-4"), "-1000")]));
    assert!(matches!(e, Rejection::SpecialNotAllowed { .. }), "{e:?}");
}

/// APAR-032, APAR-033, WP2: a USD advance of 10,000 at 84 (8,40,000) stays at 8,40,000 after
/// the month end at 85 (the valuation run proposes nothing for the advance account). Invoice
/// 25,000 at 85 = 21,25,000; the set-off moves the advance at 8,40,000 with no exchange line;
/// the remaining 15,000 (12,85,000 booked) paid at 85 = 12,75,000 realises a loss of 10,000.
#[test]
fn apar_032_usd_advance_kept_at_historical_rate_and_set_off() {
    let mut k = kernel();
    let adv = ok(&mut k, &dp(down_payment(d(2026, 12, 5), "USD", "180300", "C-4", "10000", "117010", None)));
    assert_eq!(rows(&adv), vec![row("117010", None, "840000"), row("181500", Some("C-4"), "-840000")]);
    let plan = closing::fx_plan(
        &k.config,
        &k.state,
        &FxRun {
            method: s("INDAS"),
            key_date: d(2026, 12, 31),
            posting_date: None,
            reversal_date: None,
            customers: true,
            vendors: true,
            gl_items: true,
            balances: false,
        },
    );
    assert!(plan.iter().all(|r| !matches!(r, Request::FxValuation(v) if v.account == "181500")), "{plan:?}");
    let inv = ok(&mut k, &jr("SI", d(2026, 12, 10), "USD", vec![jl("180300", Some("C-4"), "25000"), jl("860500", None, "-25000")]));
    assert_eq!(inv.lines[0].local, dec("2125000"));
    let so = ok(&mut k, &setoff(d(2026, 12, 12), "C-4", it(&inv, 1), vec![(it(&adv, 2), None)]));
    assert_eq!(rows(&so), vec![row("181500", Some("C-4"), "840000"), row("180300", Some("C-4"), "-840000")]);
    assert_eq!(so.lines[1].doc, dec("-10000"));
    assert_eq!(so.lines[1].invoice_ref, Some(it(&inv, 1)));
    assert!(!is_open(&k, &it(&adv, 2)));
    let pay = ok(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 12, 15),
            "USD",
            "180300",
            "C-4",
            vec![it(&inv, 1), it(&so, 2)],
            Some(("117010", "15000")),
            ClearingMode::Full,
        )),
    );
    assert_eq!(rows(&pay), vec![row("117010", None, "1275000"), row("180300", Some("C-4"), "-1285000"), row("330600", None, "10000")]);
}

/// APAR-042, APAR-025: a noted item of 50,000 (customer) and 20,000 (vendor) changes no
/// balance, is listed as an open item and cannot be cleared like an invoice; a journal line
/// with a noted indicator is refused.
#[test]
fn apar_042_noted_items_change_no_balance() {
    let mut k = kernel();
    let n = ok(&mut k, &noted(d(2026, 6, 1), "180300", "C-4", "F", "50000"));
    assert_eq!(rows(&n), vec![row("184200", Some("C-4"), "0")]);
    assert_eq!(n.lines[0].noted.as_ref().map(|x| x.local), Some(dec("50000")));
    let v = ok(&mut k, &noted(d(2026, 6, 1), "220900", "V-1", "F", "20000"));
    assert_eq!(v.lines[0].account, "224500");
    assert_eq!(v.lines[0].noted.as_ref().map(|x| x.doc), Some(dec("-20000")));
    for a in ["180300", "184200", "220900", "224500"] {
        assert_eq!(bal(&k, a), dec("0"));
    }
    assert!(is_open(&k, &it(&n, 1)));
    let sel = Selection {
        account: None,
        partner: Some(s("C-4")),
        kind: None,
        status: ItemStatus::Open { key_date: None },
        due_from: None,
        due_to: None,
        today: d(2026, 6, 1),
        offset: 0,
        limit: None,
    };
    let listed = reports::line_items(&k.config, &k.state, &sel).unwrap();
    assert!(listed.iter().any(|r| r.item == it(&n, 1)));
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 2), "INR", "184200", "C-4", vec![it(&n, 1)], Some(("111400", "50000")), ClearingMode::Full)),
    );
    assert!(matches!(e, Rejection::ItemMismatch { reason: "noted item: settled by its own transaction", .. }), "{e:?}");
    let e = refused(&mut k, &jr("JE", d(2026, 6, 2), "INR", vec![jl("111400", None, "1000"), with_special(jl("180300", Some("C-4"), "-1000"), "F")]));
    assert!(matches!(e, Rejection::SpecialNotAllowed { .. }), "{e:?}");
}

// ---------------------------------------------------------------- WP2

/// APAR-025, 027, 030, 033, 034, 054: request 5,90,000 (noted); payment 5,90,000 clears the
/// request: Dr Bank / Cr advances 5,90,000. Final invoice 11,80,000 warns of the open advance.
/// Set-off: Dr advances 5,90,000 / Cr C-4 5,90,000 referring to the invoice; the customer pays
/// 5,90,000 and both items clear with no discount.
#[test]
fn apar_027_request_payment_invoice_and_set_off() {
    let mut k = kernel();
    let req = ok(&mut k, &noted(d(2026, 6, 1), "180300", "C-4", "F", "590000"));
    let pay = ok(&mut k, &dp(down_payment(d(2026, 6, 5), "INR", "180300", "C-4", "590000", "111400", Some(it(&req, 1)))));
    assert_eq!(rows(&pay), vec![row("111400", None, "590000"), row("181500", Some("C-4"), "-590000")]);
    assert_eq!(pay.lines[1].special.as_deref(), Some("A"));
    assert!(!is_open(&k, &it(&req, 1)));
    assert_eq!(k.state.cleared.get(&it(&req, 1)).map(|x| x.0.clone()), Some(pay.number.clone()));
    let (inv, msgs) = ok_msgs(&mut k, &jr("SI", d(2026, 7, 1), "INR", vec![jl("180300", Some("C-4"), "1180000"), jl("860500", None, "-1180000")]));
    assert!(msgs.iter().any(|m| m == "APAR-034"), "{msgs:?}");
    let so = ok(&mut k, &setoff(d(2026, 7, 1), "C-4", it(&inv, 1), vec![(it(&pay, 2), None)]));
    assert_eq!(rows(&so), vec![row("181500", Some("C-4"), "590000"), row("180300", Some("C-4"), "-590000")]);
    assert_eq!(bal(&k, "181500"), dec("0"));
    assert_eq!(bal(&k, "180300"), dec("590000"));
    let fin = ok(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 7, 20),
            "INR",
            "180300",
            "C-4",
            vec![it(&inv, 1), it(&so, 2)],
            Some(("111400", "590000")),
            ClearingMode::Full,
        )),
    );
    assert_eq!(rows(&fin), vec![row("111400", None, "590000"), row("180300", Some("C-4"), "-590000")]);
    assert_eq!(bal(&k, "180300"), dec("0"));
    // A request cannot be set off as if it were an advance.
    let req2 = ok(&mut k, &noted(d(2026, 7, 21), "180300", "C-4", "F", "1000"));
    let inv2 = invoice(&mut k, d(2026, 7, 21), "C-4", "1000");
    let e = refused(&mut k, &setoff(d(2026, 7, 21), "C-4", it(&inv2, 1), vec![(it(&req2, 1), None)]));
    assert!(matches!(e, Rejection::ItemMismatch { .. }), "{e:?}");
}

/// APAR-031, APAR-054: advance 5,90,000 used for 3,00,000: Dr advances 5,90,000, Cr advances
/// 2,90,000 (rest, open), Cr C-4 3,00,000; later the rest is used in full. A request paid in
/// part (3,00,000 of 5,90,000) leaves 2,90,000 requested.
#[test]
fn apar_031_partial_use_of_an_advance_and_partly_paid_request() {
    let mut k = kernel();
    let adv = ok(&mut k, &dp(down_payment(d(2026, 6, 5), "INR", "180300", "C-4", "590000", "111400", None)));
    let inv = invoice(&mut k, d(2026, 7, 1), "C-4", "1180000");
    let so = ok(&mut k, &setoff(d(2026, 7, 1), "C-4", it(&inv, 1), vec![(it(&adv, 2), Some("300000"))]));
    assert_eq!(rows(&so), vec![row("181500", Some("C-4"), "590000"), row("181500", Some("C-4"), "-290000"), row("180300", Some("C-4"), "-300000")]);
    assert!(is_open(&k, &it(&so, 2)));
    assert_eq!(bal(&k, "181500"), dec("-290000"));
    let e = refused(&mut k, &setoff(d(2026, 7, 2), "C-4", it(&inv, 1), vec![(it(&so, 2), Some("290001"))]));
    assert!(matches!(e, Rejection::ItemMismatch { reason: "more than the down payment", .. }), "{e:?}");
    let so2 = ok(&mut k, &setoff(d(2026, 7, 2), "C-4", it(&inv, 1), vec![(it(&so, 2), None)]));
    assert_eq!(rows(&so2), vec![row("181500", Some("C-4"), "290000"), row("180300", Some("C-4"), "-290000")]);
    assert_eq!(bal(&k, "181500"), dec("0"));
    assert_eq!(bal(&k, "180300"), dec("590000"));

    let req = ok(&mut k, &noted(d(2026, 8, 1), "180300", "C-4", "F", "590000"));
    let pay = ok(&mut k, &dp(down_payment(d(2026, 8, 5), "INR", "180300", "C-4", "300000", "111400", Some(it(&req, 1)))));
    assert_eq!(rows(&pay), vec![row("111400", None, "300000"), row("181500", Some("C-4"), "-300000"), row("184200", Some("C-4"), "0")]);
    assert_eq!(pay.lines[2].noted.as_ref().map(|x| x.doc), Some(dec("290000")));
    assert!(is_open(&k, &it(&pay, 3)));
    let e = refused(&mut k, &dp(down_payment(d(2026, 8, 6), "INR", "180300", "C-4", "290001", "111400", Some(it(&pay, 3)))));
    assert!(matches!(e, Rejection::ItemMismatch { reason: "more than requested", .. }), "{e:?}");
}

/// APAR-029: advance 5,90,000 with GST 90,000 typed: Dr Bank 5,90,000 / Cr advances
/// 5,90,000; Dr GST-on-advances clearing 90,000 / Cr output GST 90,000. Used for 3,00,000:
/// 90,000 x 3,00,000 / 5,90,000 = 45,762.71 reversed; the rest used: 44,237.29 reversed. Tax
/// left to the tax area's calculation is refused until the hook is filled.
#[test]
fn apar_029_down_payment_tax_and_its_reversal() {
    let mut k = kernel();
    let mut r = down_payment(d(2026, 6, 5), "INR", "180300", "C-4", "590000", "111400", None);
    r.tax = vec![DownPaymentTax { code: s("GST18"), amount: Some(dec("90000")), tax_account: s("237500"), clearing_account: s("234500") }];
    let adv = ok(&mut k, &dp(r.clone()));
    assert_eq!(
        rows(&adv),
        vec![row("111400", None, "590000"), row("181500", Some("C-4"), "-590000"), row("234500", None, "90000"), row("237500", None, "-90000")]
    );
    let inv = invoice(&mut k, d(2026, 7, 1), "C-4", "1180000");
    let so = ok(&mut k, &setoff(d(2026, 7, 1), "C-4", it(&inv, 1), vec![(it(&adv, 2), Some("300000"))]));
    assert_eq!(
        rows(&so),
        vec![
            row("181500", Some("C-4"), "590000"),
            row("181500", Some("C-4"), "-290000"),
            row("180300", Some("C-4"), "-300000"),
            row("234500", None, "-45762.71"),
            row("237500", None, "45762.71"),
        ]
    );
    let so2 = ok(&mut k, &setoff(d(2026, 7, 2), "C-4", it(&inv, 1), vec![(it(&so, 2), None)]));
    assert_eq!(
        rows(&so2),
        vec![
            row("181500", Some("C-4"), "290000"),
            row("180300", Some("C-4"), "-290000"),
            row("234500", None, "-44237.29"),
            row("237500", None, "44237.29")
        ]
    );
    assert_eq!(bal(&k, "234500"), dec("0"));
    assert_eq!(bal(&k, "237500"), dec("0"));
    r.tax[0].amount = None;
    let e = refused(&mut k, &dp(r));
    assert_eq!(e, Rejection::NoTaxCalculation(s("GST18")));
}

/// APAR-026, 028, 036, 053, 126: vendor requests are left out of the normal proposal; the
/// run's special part pays the down-payment request (Dr advances to vendors 1,00,000 / Cr Bank)
/// and the payment request (to the normal account); a manual vendor down payment 50,000:
/// Dr advances to vendors / Cr Bank.
#[test]
fn apar_126_vendor_requests_paid_by_the_run() {
    let mut k = kernel();
    k.config.apar.run_special = vec![s("F"), s("P")];
    let mut r = NotedItem {
        date: d(2026, 5, 1),
        doc_type: s("CD"),
        currency: s("INR"),
        account: s("220900"),
        partner: s("V-1"),
        indicator: s("F"),
        amount: dec("100000"),
        due_date: Some(d(2026, 5, 10)),
        payment_method: None,
        text: String::new(),
        reference: None,
        tax: vec![],
    };
    let req = ok(&mut k, &items(ItemRequest::NotedItem(r.clone())));
    r.indicator = s("P");
    r.amount = dec("25000");
    let preq = ok(&mut k, &items(ItemRequest::NotedItem(r)));
    let run = PaymentRun {
        date: d(2026, 5, 15),
        next_date: d(2026, 5, 20),
        methods: vec![s("NEFT")],
        doc_type: s("PY"),
        accounts: vec![],
        user_group: None,
    };
    let prop = payments::proposal(&k.config, &k.state, &run).unwrap();
    assert!(prop.payments.iter().all(|p| p.items.iter().all(|(i, _)| *i != it(&req, 1) && *i != it(&preq, 1))));
    let reqs = special::run_requests(&k.config, &k.state, &run).unwrap();
    assert_eq!(reqs.len(), 2);
    let docs: Vec<Document> = reqs.iter().map(|r| ok(&mut k, r)).collect();
    let all: Vec<_> = docs.iter().map(rows).collect();
    assert!(all.contains(&vec![row("111400", None, "-100000"), row("223600", Some("V-1"), "100000")]), "{all:?}");
    assert!(all.contains(&vec![row("111400", None, "-25000"), row("220900", Some("V-1"), "25000")]), "{all:?}");
    assert!(!is_open(&k, &it(&req, 1)) && !is_open(&k, &it(&preq, 1)));
    let mut m = down_payment(d(2026, 5, 16), "INR", "220900", "V-1", "50000", "111400", None);
    m.doc_type = s("PY");
    let man = ok(&mut k, &dp(m));
    assert_eq!(rows(&man), vec![row("111400", None, "-50000"), row("223600", Some("V-1"), "50000")]);
}

/// APAR-037, APAR-038: guarantee received 10,00,000: Dr guarantees (C-4) / Cr offsetting
/// account; a journal cannot post the statistical indicator; the guarantee is released by
/// reversal (item cleared, account back to zero).
#[test]
fn apar_037_guarantee_as_statistical_item() {
    let mut k = kernel();
    let g = ok(
        &mut k,
        &items(ItemRequest::Statistical(StatisticalPosting {
            date: d(2026, 6, 1),
            doc_type: s("CD"),
            currency: s("INR"),
            account: s("180300"),
            partner: s("C-4"),
            indicator: s("G"),
            amount: dec("1000000"),
            due_date: Some(d(2027, 3, 31)),
            text: String::new(),
            reference: None,
        })),
    );
    assert_eq!(rows(&g), vec![row("182700", Some("C-4"), "1000000"), row("277800", None, "-1000000")]);
    let e = refused(&mut k, &jr("JE", d(2026, 6, 2), "INR", vec![jl("277800", None, "-1000"), with_special(jl("180300", Some("C-4"), "1000"), "G")]));
    assert!(matches!(e, Rejection::SpecialNotAllowed { .. }), "{e:?}");
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 9, 1), document: g.number.clone(), reason: s("02") }));
    assert!(!is_open(&k, &it(&g, 1)));
    assert_eq!(bal(&k, "182700"), dec("0"));
}

/// APAR-039, 040, 041, 052, 111: security deposit 50,000 received (indicator H, its own
/// account); it counts in the credit exposure (credit relevant); it is set off against an
/// invoice of 50,000 in one clearing of 180300 (clearing lines Cr 180300 / Dr 183010); a
/// second deposit is cleared by the automatic clearing of the deposit account by assignment.
#[test]
fn apar_039_security_deposit_and_set_off() {
    let mut k = kernel();
    let dep = ok(&mut k, &jr("CR", d(2026, 6, 1), "INR", vec![jl("111400", None, "50000"), with_special(jl("180300", Some("C-4"), "-50000"), "H")]));
    assert_eq!(rows(&dep), vec![row("111400", None, "50000"), row("183010", Some("C-4"), "-50000")]);
    let inv = invoice(&mut k, d(2026, 6, 2), "C-4", "50000");
    assert_eq!(credit::receivables(&k.config, &k.state, "C-4").unwrap(), dec("0"));
    let set =
        ok(&mut k, &Request::Clearing(clearing(d(2026, 6, 3), "INR", "180300", "C-4", vec![it(&inv, 1), it(&dep, 2)], None, ClearingMode::Full)));
    assert_eq!(rows(&set), vec![row("180300", Some("C-4"), "-50000"), row("183010", Some("C-4"), "50000")]);
    assert!(!is_open(&k, &it(&inv, 1)) && !is_open(&k, &it(&dep, 2)));
    // A down payment (its own transaction) is not cleared this way.
    let adv = ok(&mut k, &dp(down_payment(d(2026, 6, 4), "INR", "180300", "C-4", "1000", "111400", None)));
    let inv2 = invoice(&mut k, d(2026, 6, 4), "C-4", "1000");
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 4), "INR", "180300", "C-4", vec![it(&inv2, 1), it(&adv, 2)], None, ClearingMode::Full)),
    );
    assert!(matches!(e, Rejection::ItemMismatch { reason: "other account", .. }), "{e:?}");
    // Automatic clearing of the deposit account (refund of a second deposit).
    let mut a = with_special(jl("180300", Some("C-4"), "-20000"), "H");
    a.assignment = Some(s("DEP-2"));
    let mut b = with_special(jl("180300", Some("C-4"), "20000"), "H");
    b.assignment = Some(s("DEP-2"));
    let d1 = ok(&mut k, &jr("CR", d(2026, 6, 10), "INR", vec![jl("111400", None, "20000"), a]));
    let d2 = ok(&mut k, &jr("CR", d(2026, 7, 10), "INR", vec![jl("111400", None, "-20000"), b]));
    let rules = AutoClear {
        doc_type: s("AJ"),
        date: None,
        with_tolerance: false,
        rules: vec![AutoClearRule { from_account: s("183010"), to_account: s("183010"), criteria: vec![Criterion::Assignment] }],
    };
    let (reqs, _) = payments::auto_clear(&k.state, &rules).unwrap();
    assert_eq!(reqs.len(), 1);
    ok(&mut k, &reqs[0]);
    assert!(!is_open(&k, &it(&d1, 2)) && !is_open(&k, &it(&d2, 2)));
}

/// APAR-180, 051, 182, 052: a receivable of 1,00,000 moved to doubtful receivables (keeps its
/// terms and invoice link); individual value adjustment 50,000: Dr bad-debt provision expense /
/// Cr value adjustment (C-4); write-off: Cr C-4 1,00,000, Dr value adjustment 50,000, Dr bad
/// debts 50,000. Doubtful items (not credit relevant) leave the exposure.
#[test]
fn apar_182_doubtful_value_adjustment_and_write_off() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "100000");
    let tr = ok(
        &mut k,
        &items(ItemRequest::Transfer(Transfer {
            date: d(2026, 9, 1),
            doc_type: s("AJ"),
            items: vec![it(&inv, 1)],
            to_indicator: Some(s("E")),
            text: String::new(),
        })),
    );
    assert_eq!(rows(&tr), vec![row("180300", Some("C-4"), "-100000"), row("183300", Some("C-4"), "100000")]);
    assert_eq!(tr.lines[1].invoice_ref, Some(it(&inv, 1)));
    assert_eq!(credit::receivables(&k.config, &k.state, "C-4").unwrap(), dec("0"));
    let va = ok(
        &mut k,
        &items(ItemRequest::ValueAdjustment(ValueAdjustment {
            date: d(2026, 9, 30),
            doc_type: s("WX"),
            account: s("180300"),
            partner: s("C-4"),
            indicator: s("V"),
            invoice: it(&tr, 2),
            amount: dec("50000"),
            expense_account: s("784800"),
            text: String::new(),
        })),
    );
    assert_eq!(rows(&va), vec![row("784800", None, "50000"), row("183600", Some("C-4"), "-50000")]);
    let wo = ok(
        &mut k,
        &items(ItemRequest::WriteOff(WriteOff {
            date: d(2026, 12, 1),
            doc_type: s("WX"),
            items: vec![it(&tr, 2)],
            loss_account: s("782400"),
            reason: None,
            tax_lines: vec![],
            text: String::new(),
        })),
    );
    assert_eq!(rows(&wo), vec![row("183300", Some("C-4"), "-100000"), row("183600", Some("C-4"), "50000"), row("782400", None, "50000")]);
    for a in ["180300", "183300", "183600"] {
        assert_eq!(bal(&k, a), dec("0"));
    }
}

/// APAR-182 with tax: an invoice of 1,18,000 (1,00,000 + GST 18,000) written off with the tax
/// recovered: Cr C-4 1,18,000, Dr output GST 18,000, Dr bad debts 1,00,000.
#[test]
fn apar_182_write_off_with_tax_correction() {
    let mut k = kernel();
    let inv = ok(
        &mut k,
        &jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-4"), "118000"), jl("860500", None, "-100000"), jl("237500", None, "-18000")]),
    );
    let wo = ok(
        &mut k,
        &items(ItemRequest::WriteOff(WriteOff {
            date: d(2026, 12, 1),
            doc_type: s("WX"),
            items: vec![it(&inv, 1)],
            loss_account: s("782400"),
            reason: None,
            tax_lines: vec![jl("237500", None, "18000")],
            text: String::new(),
        })),
    );
    assert_eq!(rows(&wo), vec![row("180300", Some("C-4"), "-118000"), row("237500", None, "18000"), row("782400", None, "100000")]);
}

/// APAR-181: receivables 10,00,000 not overdue (0 %), 2,00,000 139 days overdue (10 %),
/// 1,00,000 235 days overdue (50 %), and 40,000 overdue but individually adjusted (left out):
/// provision 20,000 + 50,000 = 70,000, Dr expense / Cr provision, reversed on 1 Jan.
#[test]
fn apar_181_lump_sum_provision_by_ageing() {
    let mut k = kernel();
    invoice(&mut k, d(2026, 12, 1), "C-4", "1000000");
    invoice(&mut k, d(2026, 7, 15), "C-4", "200000");
    invoice(&mut k, d(2026, 4, 10), "C-4", "100000");
    let ind = invoice(&mut k, d(2026, 4, 10), "C-3", "40000");
    ok(
        &mut k,
        &items(ItemRequest::ValueAdjustment(ValueAdjustment {
            date: d(2026, 11, 30),
            doc_type: s("WX"),
            account: s("180300"),
            partner: s("C-3"),
            indicator: s("V"),
            invoice: it(&ind, 1),
            amount: dec("40000"),
            expense_account: s("784800"),
            text: String::new(),
        })),
    );
    let run = ProvisionRun {
        key_date: d(2026, 12, 31),
        doc_type: s("WX"),
        bands: vec![AgeBand { from_days: 0, pct: dec("0") }, AgeBand { from_days: 91, pct: dec("10") }, AgeBand { from_days: 181, pct: dec("50") }],
        expense_account: s("784800"),
        provision_account: s("185100"),
        reversal_date: None,
    };
    let plan = special::provision_plan(&k.config, &k.state, &run).unwrap();
    assert_eq!(
        plan,
        vec![(0, dec("1000000"), dec("0"), dec("0")), (91, dec("200000"), dec("10"), dec("20000")), (181, dec("100000"), dec("50"), dec("50000"))]
    );
    let doc = ok(&mut k, &items(ItemRequest::Provision(run)));
    assert_eq!(rows(&doc), vec![row("784800", None, "70000"), row("185100", None, "-70000")]);
    assert_eq!(doc.reverse_on, Some(d(2027, 1, 1)));
    let due = closing::due_reversals(&k.state, d(2027, 1, 1), "02");
    assert_eq!(due.len(), 1);
    ok(&mut k, &due[0]);
    assert_eq!(bal(&k, "185100"), dec("0"));
}

/// APAR-179, APAR-059: credit check inside posting for the listed document types: a refusing
/// risk category stops the invoice (exposure 1,50,000 > limit 1,00,000); a warning category
/// posts with the message; a branch invoice is checked at its head office.
#[test]
fn apar_179_credit_check_at_posting() {
    let mut k = kernel();
    k.config.apar.credit_check_doc_types = vec![s("SI")];
    let credit = |limit: &str, risk: &str| {
        Some(CreditData { limit: dec(limit), risk_category: Some(s(risk)), blocked: false, next_review: None, seasonal: None })
    };
    k.config.partners.get_mut("C-4").unwrap().credit = credit("111400", "HIGH");
    k.config.partners.get_mut("H-1").unwrap().credit = credit("111400", "LOW");
    invoice(&mut k, d(2026, 6, 1), "C-4", "90000");
    let e = refused(&mut k, &jr("SI", d(2026, 6, 2), "INR", vec![jl("180300", Some("C-4"), "60000"), jl("860500", None, "-60000")]));
    assert!(matches!(&e, Rejection::Validation(m) if m.iter().any(|x| x.rule == "CR5")), "{e:?}");
    invoice(&mut k, d(2026, 6, 1), "H-1", "90000");
    let (_, msgs) = ok_msgs(&mut k, &jr("SI", d(2026, 6, 2), "INR", vec![jl("180300", Some("B-1"), "60000"), jl("860500", None, "-60000")]));
    assert!(msgs.iter().any(|m| m == "CR5"), "{msgs:?}");
    assert_eq!(credit::receivables(&k.config, &k.state, "H-1").unwrap(), dec("150000"));
    // Other document types are not checked.
    ok(&mut k, &jr("JE", d(2026, 6, 3), "INR", vec![jl("180300", Some("C-4"), "60000"), jl("860500", None, "-60000")]));
}

/// Issue 149: individual value adjustments of an invoice of 1,000 stay within it: 600, then
/// another 600 is refused (only 400 is unprovided), 400 is accepted; an adjustment naming
/// another reconciliation account than the invoice's is refused.
#[test]
fn issue_149_value_adjustments_within_the_receivable() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "1000");
    let va = |amount: &str, account: &str| {
        items(ItemRequest::ValueAdjustment(ValueAdjustment {
            date: d(2026, 9, 30),
            doc_type: s("WX"),
            account: s(account),
            partner: s("C-4"),
            indicator: s("V"),
            invoice: it(&inv, 1),
            amount: dec(amount),
            expense_account: s("784800"),
            text: String::new(),
        }))
    };
    let first = ok(&mut k, &va("600", "180300"));
    assert_eq!(rows(&first), vec![row("784800", None, "600"), row("183600", Some("C-4"), "-600")]);
    assert!(matches!(refused(&mut k, &va("600", "180300")), Rejection::ItemMismatch { reason: "more than the item", .. }));
    assert!(matches!(refused(&mut k, &va("100", "183300")), Rejection::ItemMismatch { reason: "other account", .. }));
    ok(&mut k, &va("400", "180300"));
    assert_eq!(bal(&k, "183600"), dec("-1000"));
    assert!(matches!(refused(&mut k, &va("1", "180300")), Rejection::ItemMismatch { reason: "more than the item", .. }));
}
