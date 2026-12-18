//! Partner variants and manual payment completeness (the payables and receivables spec WP3, WP4): netting
//! with the linked partner, head office and branches, alternative payee and payer, one-time
//! accounts, partner blocks, payment in another currency and at the bank's rate, deferred
//! exchange differences, automatic clearing in company currency, reset-only of a clearing,
//! several reason codes, post with clearing, item data on entry and after posting, document
//! date, duplicate invoices, discount base and amount, residual terms and tolerances.

mod apar_common;

use apar_common::*;
use ledger_kernel::gl::model::{Entry, GlRequest};
use ledger_kernel::items::{DuplicateCheck, FxOnPayments, ItemData, ItemExtra, ItemRequest, OneTime};
use ledger_kernel::payments::{AutoClear, AutoClearRule, Criterion};
use ledger_kernel::sample::dec;
use ledger_kernel::settle::{self, ChangeData, ClearingEx, ClearingExtra, ResetClearing};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn ex(c: Clearing, f: impl FnOnce(&mut ClearingExtra)) -> Request {
    let mut extra = ClearingExtra::default();
    f(&mut extra);
    items(ItemRequest::ClearingEx(ClearingEx { clearing: c, extra }))
}

fn with_ext(mut l: JournalLine, f: impl FnOnce(&mut ItemExtra)) -> JournalLine {
    let mut e = ItemExtra::default();
    f(&mut e);
    l.ext = Some(e);
    l
}

fn reset(date: Date, document: &str) -> Request {
    items(ItemRequest::ResetClearing(ResetClearing { date, doc_type: s("AJ"), document: s(document), text: String::new() }))
}

fn change(date: Date, item: ItemRef, data: ItemData) -> Request {
    items(ItemRequest::ChangeData(ChangeData { date, item, data, user: s("AR-CLERK") }))
}

// ---------------------------------------------------------------- WP3

/// APAR-060: C-3 owes 1,18,000, V-3 (the same business, both flagged for netting) is owed
/// 50,000: one clearing with Dr Bank 68,000, Cr C-3 1,18,000, Dr V-3 50,000; both cleared. A
/// reset of a netting clearing is refused (it is reversed instead).
#[test]
fn apar_060_netting_customer_and_vendor() {
    let mut k = kernel();
    let c = invoice(&mut k, d(2026, 6, 1), "C-3", "118000");
    let v = vendor_invoice(&mut k, d(2026, 6, 2), "V-3", "50000");
    let n = ok(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 6, 20),
            "INR",
            "180300",
            "C-3",
            vec![it(&c, 1), it(&v, 1)],
            Some(("111400", "68000")),
            ClearingMode::Full,
        )),
    );
    assert_eq!(rows(&n), vec![row("111400", None, "68000"), row("180300", Some("C-3"), "-118000"), row("220900", Some("V-3"), "50000")]);
    assert!(!is_open(&k, &it(&c, 1)) && !is_open(&k, &it(&v, 1)));
    let e = refused(&mut k, &reset(d(2026, 6, 21), &n.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
    // Without the flag on both sides: refused as before.
    k.config.apar.partner_controls.get_mut("V-3").unwrap().net_with = false;
    let c2 = invoice(&mut k, d(2026, 6, 1), "C-3", "1000");
    let v2 = vendor_invoice(&mut k, d(2026, 6, 2), "V-3", "500");
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 6, 20),
            "INR",
            "180300",
            "C-3",
            vec![it(&c2, 1), it(&v2, 1)],
            Some(("111400", "500")),
            ClearingMode::Full,
        )),
    );
    assert!(matches!(e, Rejection::ItemMismatch { reason: "other account", .. }), "{e:?}");
}

/// APAR-059: branch B-1 invoiced 50,000; the head office H-1 pays: the branch item is cleared
/// on B-1 in a clearing of H-1. A decentralised branch is not managed by the head office.
#[test]
fn apar_059_head_office_pays_branch_items() {
    let mut k = kernel();
    let b = invoice(&mut k, d(2026, 6, 1), "B-1", "50000");
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "180300", "H-1", vec![it(&b, 1)], Some(("111400", "50000")), ClearingMode::Full)),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "50000"), row("180300", Some("B-1"), "-50000")]);
    assert!(!is_open(&k, &it(&b, 1)));
    assert_eq!(partners::managing_partner(&k.config, "B-1"), "H-1");
    k.config.apar.partner_controls.get_mut("B-1").unwrap().decentral = true;
    let b2 = invoice(&mut k, d(2026, 6, 1), "B-1", "1000");
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "180300", "H-1", vec![it(&b2, 1)], Some(("111400", "1000")), ClearingMode::Full)),
    );
    assert!(matches!(e, Rejection::ItemMismatch { reason: "other account", .. } | Rejection::ItemMismatch { reason: "other partner", .. }), "{e:?}");
}

/// APAR-087: EUR invoice 10,000 at 90 (9,00,000) paid in USD 10,900 (agreed 1.09) at 84
/// (9,15,600): the EUR item is cleared, realised gain 15,600. A plain clearing still refuses
/// the other currency.
#[test]
fn apar_087_payment_in_another_currency() {
    let mut k = kernel();
    let inv = match jr("SI", d(2026, 12, 1), "EUR", vec![jl("180300", Some("C-4"), "10000"), jl("860500", None, "-10000")]) {
        Request::Journal(mut j) => {
            j.rate = Some(dec("90"));
            ok(&mut k, &Request::Journal(j))
        }
        _ => unreachable!(),
    };
    assert_eq!(inv.lines[0].local, dec("900000"));
    let c = clearing(d(2026, 12, 5), "USD", "180300", "C-4", vec![it(&inv, 1)], Some(("117010", "10900")), ClearingMode::Full);
    let e = refused(&mut k, &Request::Clearing(c.clone()));
    assert!(matches!(e, Rejection::ItemMismatch { reason: "other currency", .. }), "{e:?}");
    let p = ok(
        &mut k,
        &ex(c, |x| {
            x.other_currency = true;
            x.item_rates = vec![(s("EUR"), dec("1.09"))];
        }),
    );
    assert_eq!(rows(&p), vec![row("117010", None, "915600"), row("180300", Some("C-4"), "-900000"), row("330900", None, "-15600")]);
    assert_eq!(p.lines[1].doc, dec("-10900"));
    assert!(!is_open(&k, &it(&inv, 1)));
}

/// APAR-090: USD invoice 1,000 at 83 (83,000). Paid on 1 June at the bank's rate 83.50:
/// Bank 83,500, gain 500. APAR-091 (issue #252): with exchange differences on payments
/// deferred, a payment-run payment at 84 in December posts the bank at the items' book value
/// 83,000 and no exchange line; see `issue_252_manual_payments_always_post_exchange_differences`.
#[test]
fn apar_090_payment_at_bank_rate_and_deferred_differences() {
    let mut k = kernel();
    let a = ok(&mut k, &jr("SI", d(2026, 5, 1), "USD", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]));
    let p = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 1), "USD", "180300", "C-4", vec![it(&a, 1)], Some(("117010", "1000")), ClearingMode::Full), |x| {
            x.rate = Some(dec("83.5"))
        }),
    );
    assert_eq!(rows(&p), vec![row("117010", None, "83500"), row("180300", Some("C-4"), "-83000"), row("330900", None, "-500")]);
    k.config.apar.fx_on_payments = FxOnPayments::Defer;
    let b = ok(&mut k, &jr("SI", d(2026, 5, 1), "USD", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]));
    let mut run = clearing(d(2026, 12, 5), "USD", "180300", "C-4", vec![it(&b, 1)], Some(("117010", "1000")), ClearingMode::Full);
    run.payment_run = true;
    let q = ok(&mut k, &Request::Clearing(run));
    assert_eq!(rows(&q), vec![row("117010", None, "83000"), row("180300", Some("C-4"), "-83000")]);
}

/// Issue #252 (APAR-091): the deferral is a payment-run setting only. A manual payment of the
/// same USD 1,000 invoice (booked 83,000) on 5 December at 84 posts the bank at 84,000 and
/// realises the gain of 1,000, even with the setting on. (The earlier test posted a manual
/// payment at book value and asserted that.)
#[test]
fn issue_252_manual_payments_always_post_exchange_differences() {
    let mut k = kernel();
    k.config.apar.fx_on_payments = FxOnPayments::Defer;
    let b = ok(&mut k, &jr("SI", d(2026, 5, 1), "USD", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]));
    let q = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 12, 5), "USD", "180300", "C-4", vec![it(&b, 1)], Some(("117010", "1000")), ClearingMode::Full)),
    );
    assert_eq!(rows(&q), vec![row("117010", None, "84000"), row("180300", Some("C-4"), "-83000"), row("330900", None, "-1000")]);
}

/// APAR-110: a USD invoice of 1,000 at 83 (83,000) and an INR credit memo of 83,000 with the
/// same assignment clear automatically in company currency at book value.
#[test]
fn apar_110_automatic_clearing_in_company_currency() {
    let mut k = kernel();
    let mut a = jl("180300", Some("C-4"), "1000");
    a.assignment = Some(s("PO-9"));
    let mut b = jl("180300", Some("C-4"), "-83000");
    b.assignment = Some(s("PO-9"));
    let usd = ok(&mut k, &jr("SI", d(2026, 5, 1), "USD", vec![a, jl("860500", None, "-1000")]));
    let inr = ok(&mut k, &jr("JE", d(2026, 5, 2), "INR", vec![b, jl("860500", None, "83000")]));
    let rules = AutoClear {
        doc_type: s("AJ"),
        date: None,
        with_tolerance: false,
        rules: vec![AutoClearRule { from_account: s("180300"), to_account: s("180300"), criteria: vec![Criterion::Assignment] }],
    };
    let reqs = settle::auto_clear_local(&k.config, &k.state, &rules).unwrap();
    assert_eq!(reqs.len(), 1);
    ok(&mut k, &reqs[0]);
    assert!(!is_open(&k, &it(&usd, 1)) && !is_open(&k, &it(&inr, 1)));
    assert_eq!(bal(&k, "180300"), dec("0"));
}

/// APAR-110: the journal is in INR, but its receivable is USD. A USD credit in
/// a USD journal belongs to ordinary clearing, an INR credit to local clearing.
#[test]
fn apar_110_automatic_clearing_uses_line_currency() {
    for (currency, credit, offset) in [("INR", "-83000", "83000"), ("USD", "-1000", "1000")] {
        let mut k = kernel();
        let usd = JournalLine { currency: Some(s("USD")), ..jl("180300", Some("C-4"), "1000") };
        let Request::Journal(j) = jr("JE", d(2026, 5, 1), "INR", vec![usd, jl("860500", None, "-83000")]) else { unreachable!() };
        let a = ok(&mut k, &Request::Gl(GlRequest::Entry(Entry::new(j))));
        assert_eq!(a.currency, "INR");
        assert_eq!(a.line_currency(&a.lines[0]), "USD");
        assert_eq!((a.lines[0].doc, a.lines[0].local), (dec("1000"), dec("83000")));
        let b = ok(&mut k, &jr("JE", d(2026, 5, 2), currency, vec![jl("180300", Some("C-4"), credit), jl("860500", None, offset)]));
        assert_eq!(bal(&k, "180300"), dec("0"));
        let rules = AutoClear {
            doc_type: s("AJ"),
            date: None,
            with_tolerance: false,
            rules: vec![AutoClearRule { from_account: s("180300"), to_account: s("180300"), criteria: vec![] }],
        };
        let reqs = settle::auto_clear_local(&k.config, &k.state, &rules).unwrap();
        if currency == "USD" {
            assert!(reqs.is_empty());
            assert!(is_open(&k, &it(&a, 1)) && is_open(&k, &it(&b, 1)));
            continue;
        }
        assert_eq!(reqs.len(), 1);
        let cleared = ok(&mut k, &reqs[0]);
        assert_eq!(cleared.currency, "INR");
        assert!(cleared.lines.is_empty());
        assert_eq!(cleared.clears, vec![it(&a, 1), it(&b, 1)]);
        assert!(!is_open(&k, &it(&a, 1)) && !is_open(&k, &it(&b, 1)));
    }
}

/// APAR-056, 057, 058, 127: the transporter V-4 has the factoring company V-5 as alternative
/// payee; V-6 allows a payee entered on the document from its list; other payees are refused.
/// A customer payment received from another party (payer) is recorded on the bank line.
#[test]
fn apar_056_alternative_payee_and_payer() {
    let mut k = kernel();
    let a = vendor_invoice(&mut k, d(2026, 6, 1), "V-4", "10000");
    assert_eq!(partners::payee_for(&k.config, &k.state, &it(&a, 1)).unwrap(), Some(s("V-5")));
    let b = ok(
        &mut k,
        &jr("PI", d(2026, 6, 1), "INR", vec![with_ext(jl("220900", Some("V-6"), "-5000"), |e| e.payee = Some(s("V-5"))), jl("600500", None, "5000")]),
    );
    assert_eq!(partners::payee_for(&k.config, &k.state, &it(&b, 1)).unwrap(), Some(s("V-5")));
    let e = refused(
        &mut k,
        &jr("PI", d(2026, 6, 1), "INR", vec![with_ext(jl("220900", Some("V-6"), "-5000"), |e| e.payee = Some(s("V-1"))), jl("600500", None, "5000")]),
    );
    assert_eq!(e, Rejection::PayeeNotAllowed(s("V-1")));
    let e = refused(
        &mut k,
        &jr("PI", d(2026, 6, 1), "INR", vec![with_ext(jl("220900", Some("V-1"), "-5000"), |e| e.payee = Some(s("V-5"))), jl("600500", None, "5000")]),
    );
    assert_eq!(e, Rejection::PayeeNotAllowed(s("V-5")));
    // Manual payment of V-4's invoice to V-5.
    let p = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 20), "INR", "220900", "V-4", vec![it(&a, 1)], Some(("111400", "10000")), ClearingMode::Full), |x| {
            x.payee = Some(s("V-5"))
        }),
    );
    assert_eq!(p.lines[0].ext.as_ref().and_then(|e| e.payee.clone()), Some(s("V-5")));
    // Customer C-4 paid by H-1 (allowed payer).
    k.config.apar.partner_controls.entry(s("C-4")).or_default().permitted_payees = vec![s("H-1")];
    k.config.apar.partner_controls.get_mut("C-4").unwrap().payee_in_document = true;
    let c = invoice(&mut k, d(2026, 6, 1), "C-4", "7000");
    let q = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&c, 1)], Some(("111400", "7000")), ClearingMode::Full), |x| {
            x.payee = Some(s("H-1"))
        }),
    );
    assert_eq!(q.lines[0].ext.as_ref().and_then(|e| e.payee.clone()), Some(s("H-1")));
}

/// APAR-055, APAR-128: a one-time customer needs name and address on the invoice; the data
/// stays on the item (the run pays each one-time document separately); one-time data on a
/// normal partner is refused.
#[test]
fn apar_055_one_time_accounts() {
    let mut k = kernel();
    let e = refused(&mut k, &jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-9"), "5000"), jl("860500", None, "-5000")]));
    assert!(matches!(e, Rejection::OneTimeData { .. }), "{e:?}");
    let ot = OneTime { name: s("Walk-in buyer"), address: s("Pune"), bank_account: Some(s("999/SBIN0000009")), tax_id: None };
    let inv = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 6, 1),
            "INR",
            vec![with_ext(jl("180300", Some("C-9"), "5000"), |e| e.one_time = Some(ot.clone())), jl("860500", None, "-5000")],
        ),
    );
    assert_eq!(partners::one_time_of(&k.state, &it(&inv, 1)), Some(ot.clone()));
    let e = refused(
        &mut k,
        &jr(
            "SI",
            d(2026, 6, 1),
            "INR",
            vec![with_ext(jl("180300", Some("C-4"), "5000"), |e| e.one_time = Some(ot.clone())), jl("860500", None, "-5000")],
        ),
    );
    assert!(matches!(e, Rejection::OneTimeData { .. }), "{e:?}");
    ok(&mut k, &Request::Clearing(clearing(d(2026, 6, 5), "INR", "180300", "C-9", vec![it(&inv, 1)], Some(("111400", "5000")), ClearingMode::Full)));
}

/// APAR-063: a posting block on the partner stops every posting to it; a payment block on the
/// master stops paying it (manually and by the run) but not invoices.
#[test]
fn apar_063_partner_posting_and_payment_block() {
    let mut k = kernel();
    let a = vendor_invoice(&mut k, d(2026, 6, 1), "V-1", "10000");
    k.config.apar.partner_controls.entry(s("V-1")).or_default().payment_block = true;
    vendor_invoice(&mut k, d(2026, 6, 2), "V-1", "100");
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "220900", "V-1", vec![it(&a, 1)], Some(("111400", "10000")), ClearingMode::Full)),
    );
    assert_eq!(e, Rejection::PaymentBlocked(it(&a, 1)));
    k.config.apar.partner_controls.get_mut("V-1").unwrap().posting_block = true;
    let e = refused(&mut k, &jr("PI", d(2026, 6, 3), "INR", vec![jl("220900", Some("V-1"), "-100"), jl("600500", None, "100")]));
    assert_eq!(e, Rejection::PartnerBlocked(s("V-1")));
}

// ---------------------------------------------------------------- WP4

/// APAR-104 (issue #247): invoice 1,00,000 (2 % in 10 days) paid with 98,000 + 2,000
/// discount; reset only posts nothing: the invoice (+1,00,000) and the clearing's own partner
/// line (-1,00,000) are open again, the partner balance is 0 and the discount stays in P&L.
/// (This test used to assert a reset document that reversed the discount and left 98,000 on
/// account, partner balance +2,000.)
#[test]
fn apar_104_reset_clearing_keeps_the_payment() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-1", "100000");
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 5), "INR", "180300", "C-1", vec![it(&inv, 1)], Some(("111400", "98000")), ClearingMode::Full)),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "98000"), row("180300", Some("C-1"), "-100000"), row("564900", None, "2000")]);
    let r = ok(&mut k, &reset(d(2026, 6, 10), &p.number));
    assert!(r.lines.is_empty(), "reset only posts nothing");
    assert!(is_open(&k, &it(&inv, 1)));
    assert!(is_open(&k, &it(&p, 2)));
    assert_eq!(bal(&k, "180300"), dec("0"));
    assert_eq!(bal(&k, "564900"), dec("2000"));
    assert_eq!(bal(&k, "111400"), dec("98000"));
    // APAR-105: a clearing cannot be reset twice, and a clearing with typed lines is reversed.
    let e = refused(&mut k, &reset(d(2026, 6, 11), &p.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. } | Rejection::ItemCleared { .. }), "{e:?}");
    let inv2 = invoice(&mut k, d(2026, 6, 1), "C-4", "1000");
    let q = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 5), "INR", "180300", "C-4", vec![it(&inv2, 1)], Some(("111400", "900")), ClearingMode::Full), |x| {
            x.extra_lines = vec![jl("621100", None, "100")]
        }),
    );
    let e = refused(&mut k, &reset(d(2026, 6, 6), &q.number));
    assert!(matches!(e, Rejection::ReversalBlocked { .. }), "{e:?}");
}

/// APAR-077: invoice 1,18,000 paid 1,12,000: freight 4,000 (reason FR, charged to freight) and
/// quality 2,000 (reason QD, disputed, stays open on the customer); a senior clerk's tolerance.
#[test]
fn apar_077_difference_split_over_reason_codes() {
    let mut k = kernel();
    k.config.user_tolerances.insert(s("SENIOR"), ToleranceGroup { loss_abs: Some(dec("10000")), loss_pct: Some(dec("5")), ..Default::default() });
    k.config.partners.get_mut("C-4").unwrap().tolerance_group = Some(s("WIDE"));
    k.config.partner_tolerances.insert(s("WIDE"), ToleranceGroup { loss_abs: Some(dec("10000")), loss_pct: Some(dec("5")), ..Default::default() });
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "118000");
    let mut c = clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv, 1)], Some(("111400", "112000")), ClearingMode::Full);
    c.user_group = Some(s("SENIOR"));
    let p = ok(&mut k, &ex(c.clone(), |x| x.differences = vec![(s("FR"), dec("4000")), (s("QD"), dec("2000"))]));
    assert_eq!(
        rows(&p),
        vec![row("111400", None, "112000"), row("180300", Some("C-4"), "-118000"), row("677200", None, "4000"), row("180300", Some("C-4"), "2000")]
    );
    assert_eq!(p.lines[3].reason.as_deref(), Some("QD"));
    assert!(is_open(&k, &it(&p, 4)));
    // The charged-off part counts against the tolerance: the default clerk may not.
    let inv2 = invoice(&mut k, d(2026, 6, 1), "C-4", "118000");
    let mut c2 = clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv2, 1)], Some(("111400", "112000")), ClearingMode::Full);
    c2.user_group = None;
    let e = refused(&mut k, &ex(c2, |x| x.differences = vec![(s("FR"), dec("4000")), (s("QD"), dec("2000"))]));
    assert!(matches!(e, Rejection::OutsideTolerance { .. }), "{e:?}");
}

/// APAR-085: post with clearing: invoice 1,18,000 paid 1,17,500 with the bank charge 500 typed
/// as a line of the clearing.
#[test]
fn apar_085_post_with_clearing_extra_lines() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "118000");
    let p = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv, 1)], Some(("111400", "117500")), ClearingMode::Full), |x| {
            x.extra_lines = vec![jl("621100", None, "500")]
        }),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "117500"), row("180300", Some("C-4"), "-118000"), row("621100", None, "500")]);
}

/// APAR-020, APAR-021: discount on the net value: invoice 1,18,000 (1,00,000 + GST 18,000),
/// 2 % of 1,00,000 = 2,000, bank 1,16,000; a fixed discount amount of 1,500 on the item
/// overrides the percentage.
#[test]
fn apar_020_discount_base_net_of_tax_and_fixed_amount() {
    let mut k = kernel();
    k.config.apar.discount_on_net = true;
    let inv = ok(
        &mut k,
        &jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-1"), "118000"), jl("860500", None, "-100000"), jl("237500", None, "-18000")]),
    );
    assert_eq!(inv.lines[0].ext.as_ref().and_then(|e| e.discount_base), Some(dec("100000")));
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 5), "INR", "180300", "C-1", vec![it(&inv, 1)], Some(("111400", "116000")), ClearingMode::Full)),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "116000"), row("180300", Some("C-1"), "-118000"), row("564900", None, "2000")]);
    k.config.apar.discount_on_net = false;
    let inv2 = ok(
        &mut k,
        &jr(
            "SI",
            d(2026, 6, 1),
            "INR",
            vec![with_ext(jl("180300", Some("C-1"), "118000"), |e| e.discount_amount = Some(dec("1500"))), jl("860500", None, "-118000")],
        ),
    );
    let q = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 5), "INR", "180300", "C-1", vec![it(&inv2, 1)], Some(("111400", "116500")), ClearingMode::Full)),
    );
    assert_eq!(rows(&q), vec![row("111400", None, "116500"), row("180300", Some("C-1"), "-118000"), row("564900", None, "1500")]);
}

/// Issue 132: with the discount on the net amount a credit memo is reduced by its tax like
/// the invoice it refers to. Invoice 1,18,000 (tax 18,000): base 1,00,000; credit memo 59,000
/// (tax 9,000): base -50,000. Clearing both on 5 June: discount 2 % x (1,00,000 - 50,000) =
/// 1,000, payment 59,000 - 1,000 = 58,000, no payment difference.
#[test]
fn issue_132_net_discount_base_on_credit_memo() {
    let mut k = kernel();
    k.config.apar.discount_on_net = true;
    let inv = ok(
        &mut k,
        &jr("SI", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-1"), "118000"), jl("860500", None, "-100000"), jl("237500", None, "-18000")]),
    );
    let cm = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 2),
            "INR",
            vec![
                JournalLine { invoice_ref: Some(it(&inv, 1)), ..jl("180300", Some("C-1"), "-59000") },
                jl("860500", None, "50000"),
                jl("237500", None, "9000"),
            ],
        ),
    );
    assert_eq!(cm.lines[0].ext.as_ref().and_then(|e| e.discount_base), Some(dec("-50000")));
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 6, 5),
            "INR",
            "180300",
            "C-1",
            vec![it(&inv, 1), it(&cm, 1)],
            Some(("111400", "58000")),
            ClearingMode::Full,
        )),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "58000"), row("180300", Some("C-1"), "-59000"), row("564900", None, "1000")]);
}

/// APAR-006: a credit memo without invoice reference is due at once; marked "follows its own
/// terms" it is due by its terms (2-10N30: net 30 days) and earns discount like an invoice.
#[test]
fn apar_006_credit_memo_following_its_own_terms() {
    let mut k = kernel();
    let a = ok(&mut k, &jr("CN", d(2026, 6, 1), "INR", vec![jl("180300", Some("C-1"), "-5000"), jl("860500", None, "5000")]));
    let b = ok(
        &mut k,
        &jr(
            "CN",
            d(2026, 6, 1),
            "INR",
            vec![with_ext(jl("180300", Some("C-1"), "-5000"), |e| e.credit_follows_terms = true), jl("860500", None, "5000")],
        ),
    );
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&a, 1)).unwrap().net, d(2026, 6, 1));
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&b, 1)).unwrap().net, d(2026, 7, 1));
    assert_eq!(terms::item_discount_pct(&k.config, &k.state, &it(&b, 1), d(2026, 6, 5), 0).unwrap(), dec("2"));
}

/// APAR-010, APAR-011: payment block, method, house bank and partner bank chosen on the
/// invoice line; the block stops manual payment; a bank account the vendor does not have is
/// refused. The supplier's invoice date (1 June) is the baseline of an invoice posted 10 June.
#[test]
fn apar_010_payment_data_and_document_date_on_the_invoice() {
    let mut k = kernel();
    let mut l = with_ext(jl("220900", Some("V-1"), "-10000"), |e| {
        e.payment_block = true;
        e.house_bank = Some(s("111400"));
        e.partner_bank = Some(s("00012345678/SBIN0000001"));
        e.document_date = Some(d(2026, 6, 1));
    });
    l.payment_method = Some(s("NEFT"));
    let inv = ok(&mut k, &jr("PI", d(2026, 6, 10), "INR", vec![l, jl("600500", None, "10000")]));
    assert!(inv.lines[0].payment_block.contains(&BlockReason::Manual));
    assert_eq!(inv.lines[0].baseline, Some(d(2026, 6, 1)));
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&inv, 1)).unwrap().net, d(2026, 7, 1));
    let e = refused(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "220900", "V-1", vec![it(&inv, 1)], Some(("111400", "10000")), ClearingMode::Full)),
    );
    assert_eq!(e, Rejection::PaymentBlocked(it(&inv, 1)));
    let e = refused(
        &mut k,
        &jr(
            "PI",
            d(2026, 6, 10),
            "INR",
            vec![with_ext(jl("220900", Some("V-1"), "-10000"), |e| e.partner_bank = Some(s("1/XXXX0000001"))), jl("600500", None, "10000")],
        ),
    );
    assert!(matches!(e, Rejection::PayeeNotAllowed(_)), "{e:?}");
}

/// APAR-012: duplicate invoice check (same vendor, reference, invoice date, amount): warned or
/// refused by the company setting; after the first is reversed the invoice may be posted.
#[test]
fn apar_012_duplicate_invoice_check() {
    let mut k = kernel();
    k.config.apar.partner_controls.entry(s("V-1")).or_default().check_duplicates = true;
    k.config.apar.duplicate_check = DuplicateCheck::Warn;
    let req = jr_ref("PI", d(2026, 6, 10), "INR", "SS/77", vec![jl("220900", Some("V-1"), "-10000"), jl("600500", None, "10000")]);
    let (a, m1) = ok_msgs(&mut k, &req);
    assert!(m1.iter().all(|m| m != "APAR-012"));
    let (b, m2) = ok_msgs(&mut k, &req);
    assert!(m2.iter().any(|m| m == "APAR-012"), "{m2:?}");
    k.config.apar.duplicate_check = DuplicateCheck::Refuse;
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 10), document: b.number.clone(), reason: s("01") }));
    let e = refused(&mut k, &req);
    assert_eq!(e, Rejection::DuplicateInvoice(a.number.clone()));
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 10), document: a.number.clone(), reason: s("01") }));
    ok(&mut k, &req);
    // Another reference is no duplicate.
    ok(&mut k, &jr_ref("PI", d(2026, 6, 10), "INR", "SS/78", vec![jl("220900", Some("V-1"), "-10000"), jl("600500", None, "10000")]));
}

/// APAR-023: terms, method, house bank, dunning block and assignment changed on a posted item,
/// recorded with the user; the due date follows the new terms; unknown values are refused.
#[test]
fn apar_023_change_item_data_after_posting() {
    let mut k = kernel();
    k.config.apar.dunning_block_reasons.insert(s("D"), s("Disputed"));
    let inv = invoice(&mut k, d(2026, 6, 1), "C-1", "10000");
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&inv, 1)).unwrap().net, d(2026, 7, 1));
    let data = ItemData { terms: Some(s("IMM")), dunning_block: Some(s("D")), assignment: Some(s("PO-1")), ..Default::default() };
    let c = ok(&mut k, &change(d(2026, 6, 2), it(&inv, 1), data.clone()));
    assert!(c.lines.is_empty());
    assert_eq!(k.state.apar.data.get(&it(&inv, 1)), Some(&data));
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&inv, 1)).unwrap().net, d(2026, 6, 1));
    assert_eq!(terms::item_discount_pct(&k.config, &k.state, &it(&inv, 1), d(2026, 6, 5), 0).unwrap(), dec("0"));
    // Removing the block again.
    ok(&mut k, &change(d(2026, 6, 3), it(&inv, 1), ItemData { dunning_block: Some(String::new()), ..Default::default() }));
    assert_eq!(k.state.apar.data.get(&it(&inv, 1)).and_then(|x| x.dunning_block.clone()), Some(String::new()));
    let e = refused(&mut k, &change(d(2026, 6, 3), it(&inv, 1), ItemData { dunning_block: Some(s("ZZ")), ..Default::default() }));
    assert_eq!(e, Rejection::UnknownReason(s("ZZ")));
    let e = refused(&mut k, &change(d(2026, 6, 3), it(&inv, 1), ItemData { terms: Some(s("NOPE")), ..Default::default() }));
    assert_eq!(e, Rejection::UnknownTerms(s("NOPE")));
    let e = refused(&mut k, &change(d(2026, 6, 3), it(&inv, 1), ItemData::default()));
    assert_eq!(e, Rejection::NothingToChange);
}

/// APAR-071: a residual of 40,000 (invoice 1,00,000 paid 60,000) takes the invoice's terms and
/// baseline, or the partner tolerance profile's residual terms when set.
#[test]
fn apar_071_residual_item_terms() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "100000");
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv, 1)], Some(("111400", "60000")), ClearingMode::Residual)),
    );
    let res = &p.lines[2];
    assert_eq!(res.local, dec("40000"));
    assert_eq!((res.terms.clone(), res.baseline), (inv.lines[0].terms.clone(), inv.lines[0].baseline));
    k.config.partner_tolerances.get_mut("").unwrap().residual_terms = Some(s("IMM"));
    let inv2 = invoice(&mut k, d(2026, 6, 1), "C-4", "100000");
    let q = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv2, 1)], Some(("111400", "60000")), ClearingMode::Residual)),
    );
    assert_eq!(q.lines[2].terms.as_deref(), Some("IMM"));
}

/// APAR-079: user limits per item and per document refuse; the partner group's grace days keep
/// the 2 % discount two days after the tier (paid on day 12 with 3 grace days).
#[test]
fn apar_079_tolerance_limits_and_grace_days() {
    let mut k = kernel();
    k.config
        .user_tolerances
        .insert(s("JUNIOR"), ToleranceGroup { max_per_item: Some(dec("50000")), max_per_document: Some(dec("80000")), ..Default::default() });
    let big = invoice(&mut k, d(2026, 6, 1), "C-4", "60000");
    let mut c = clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&big, 1)], Some(("111400", "60000")), ClearingMode::Full);
    c.user_group = Some(s("JUNIOR"));
    assert_eq!(refused(&mut k, &Request::Clearing(c)), Rejection::AmountAboveUserLimit { amount: dec("60000"), max: dec("50000") });
    let a = invoice(&mut k, d(2026, 6, 1), "C-4", "45000");
    let b = invoice(&mut k, d(2026, 6, 1), "C-4", "45000");
    let mut c = clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&a, 1), it(&b, 1)], Some(("111400", "90000")), ClearingMode::Full);
    c.user_group = Some(s("JUNIOR"));
    assert_eq!(refused(&mut k, &Request::Clearing(c)), Rejection::AmountAboveUserLimit { amount: dec("90000"), max: dec("80000") });
    k.config.partner_tolerances.get_mut("").unwrap().grace_days = 3;
    let inv = invoice(&mut k, d(2026, 6, 1), "C-1", "10000");
    let p = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 6, 13), "INR", "180300", "C-1", vec![it(&inv, 1)], Some(("111400", "9800")), ClearingMode::Full)),
    );
    assert_eq!(rows(&p), vec![row("111400", None, "9800"), row("180300", Some("C-1"), "-10000"), row("564900", None, "200")]);
}

/// APAR-145, APAR-153: a statement typed by hand (no file) with a line quoting the customer's
/// own reference (their invoice number) is matched to that invoice by reference.
#[test]
fn apar_145_manual_statement_with_partner_reference() {
    use ledger_kernel::bank::{self, Match, Statement, StatementLine};
    let mut k = kernel();
    let inv = ok(&mut k, &jr_ref("SI", d(2026, 6, 1), "INR", "ABM4471", vec![jl("180300", Some("C-4"), "59000"), jl("860500", None, "-59000")]));
    let manual = Statement {
        id: s("MANUAL-1"),
        bank_account: s("111400"),
        currency: s("INR"),
        date: d(2026, 6, 20),
        opening: dec("0"),
        closing: dec("59000"),
        lines: vec![StatementLine { code: s("NEFT"), amount: dec("59000"), note: s("AGAINST ABM4471"), partner_bank: None, ..Default::default() }],
        user_group: None,
    };
    let out = bank::interpret(&k.config, &k.state, &manual, Some(dec("0"))).unwrap();
    assert_eq!(out.iter().map(|x| x.matched).collect::<Vec<_>>(), [Match::Reference]);
    for x in &out {
        ok(&mut k, &x.bank_posting);
        if let Some(c) = &x.clearing {
            ok(&mut k, c);
        }
    }
    assert!(!is_open(&k, &it(&inv, 1)));
}

/// Issue #247 (APAR-104/105): reset only is refused when the clearing realised an exchange
/// difference; reset and reverse takes it back. USD 1,000 invoice at 83 (83,000) paid at 83.50
/// (83,500): gain 500. Reset and reverse: the gain and the bank go back, the invoice is open.
#[test]
fn issue_247_reset_only_refused_with_exchange_difference() {
    let mut k = kernel();
    let a = ok(&mut k, &jr("SI", d(2026, 5, 1), "USD", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]));
    let p = ok(
        &mut k,
        &ex(clearing(d(2026, 6, 1), "USD", "180300", "C-4", vec![it(&a, 1)], Some(("117010", "1000")), ClearingMode::Full), |x| {
            x.rate = Some(dec("83.5"))
        }),
    );
    assert_eq!(rows(&p), vec![row("117010", None, "83500"), row("180300", Some("C-4"), "-83000"), row("330900", None, "-500")]);
    let e = refused(&mut k, &reset(d(2026, 6, 10), &p.number));
    assert!(matches!(&e, Rejection::GlInvalid(m) if m.contains("reset and reverse it")), "{e:?}");
    let gl_reset = |reason: Option<&str>| {
        Request::Gl(ledger_kernel::gl::model::GlRequest::ResetClearing(ledger_kernel::gl::model::ResetClearing {
            date: d(2026, 6, 10),
            document: p.number.clone(),
            reverse_reason: reason.map(s),
        }))
    };
    assert!(matches!(refused(&mut k, &gl_reset(None)), Rejection::GlInvalid(_)));
    let r = ok(&mut k, &gl_reset(Some("02")));
    assert_eq!(r.reverses.as_deref(), Some(p.number.as_str()));
    assert!(is_open(&k, &it(&a, 1)));
    assert_eq!((bal(&k, "330900"), bal(&k, "117010"), bal(&k, "180300")), (dec("0"), dec("0"), dec("83000")));
}

/// APAR-017: installment terms. A machine sold to C-3 for 11,80,000.03 on 5 Dec with term
/// INST = 40% net 0, 35% net 30, 25% net 60. The customer line becomes three open items:
/// 40% = 4,72,000.012 -> 4,72,000.01 due 5 Dec; 35% = 4,13,000.0105 -> 4,13,000.01 due
/// 4 Jan; the last takes the rest 2,95,000.01 (not 25% = 2,95,000.0075) due 3 Feb.
/// Paying the first installment clears only that item. A fixed discount on the item is
/// split once across the installments.
#[test]
fn apar_017_installment_terms_split_the_customer_item() {
    use ledger_kernel::installments::Installment;
    let mut k = kernel();
    // The installment term is a payment term of its own (its due date is never used: the
    // installments carry their own terms).
    for (code, days) in [("N0", 0), ("N60", 60), ("INST", 0)] {
        let mut t = k.config.payment_terms.get("N30").cloned().unwrap_or_else(|| panic!("N30"));
        for e in &mut t.entries {
            e.net_days = days;
        }
        k.config.payment_terms.insert(s(code), t);
    }
    k.config.apar.installment_terms.insert(
        s("INST"),
        vec![
            Installment { percent: dec("40"), terms: s("N0") },
            Installment { percent: dec("35"), terms: s("N30") },
            Installment { percent: dec("25"), terms: s("N60") },
        ],
    );
    let dec5 = d(2026, 12, 5);
    let line = JournalLine { terms: Some(s("INST")), ..jl("180300", Some("C-3"), "1180000.03") };
    let inv = ok(&mut k, &jr("SI", dec5, "INR", vec![line, jl("860500", None, "-1180000.03")]));
    assert_eq!(
        rows(&inv),
        vec![
            row("180300", Some("C-3"), "472000.01"),
            row("180300", Some("C-3"), "413000.01"),
            row("180300", Some("C-3"), "295000.01"),
            row("860500", None, "-1180000.03"),
        ]
    );
    let terms: Vec<Option<String>> = inv.lines.iter().take(3).map(|l| l.terms.clone()).collect();
    assert_eq!(terms, vec![Some(s("N0")), Some(s("N30")), Some(s("N60"))]);
    let due = |n: u32| terms::item_due(&k.config, &k.state, &it(&inv, n)).unwrap_or_else(|e| panic!("{e:?}")).net;
    assert_eq!((due(1), due(2), due(3)), (dec5, d(2027, 1, 4), d(2027, 2, 3)));
    assert!((1..=3).all(|n| is_open(&k, &it(&inv, n))));

    ok(&mut k, &Request::Clearing(clearing(dec5, "INR", "180300", "C-3", vec![it(&inv, 1)], Some(("111400", "472000.01")), ClearingMode::Full)));
    assert!(!is_open(&k, &it(&inv, 1)));
    assert!(is_open(&k, &it(&inv, 2)) && is_open(&k, &it(&inv, 3)));
    assert_eq!(bal(&k, "180300"), dec("708000.02"));

    // A fixed discount of 1,000 on the item is split once: 400 / 350 / the rest 250.
    let line = JournalLine {
        terms: Some(s("INST")),
        ext: Some(ItemExtra { discount_amount: Some(dec("1000")), ..Default::default() }),
        ..jl("180300", Some("C-3"), "100000")
    };
    let inv2 = ok(&mut k, &jr("SI", dec5, "INR", vec![line, jl("860500", None, "-100000")]));
    let fixed: Vec<Option<Decimal>> = inv2.lines.iter().take(3).map(|l| l.ext.as_ref().and_then(|e| e.discount_amount)).collect();
    assert_eq!(fixed, vec![Some(dec("400")), Some(dec("350")), Some(dec("250"))]);

    // Shares that do not add up to 100% are refused.
    if let Some(p) = k.config.apar.installment_terms.get_mut("INST") {
        p[2].percent = dec("20");
    }
    let line = JournalLine { terms: Some(s("INST")), ..jl("180300", Some("C-3"), "1000") };
    assert!(matches!(refused(&mut k, &jr("SI", dec5, "INR", vec![line, jl("860500", None, "-1000")])), Rejection::UnknownTerms(_)));
}

/// APAR-017: each installment share is at least 1% and has at most three decimals. Shares of
/// 99.5% / 0.5% and of 33.3335% / 33.3335% / 33.333% add up to 100% but are refused. Shares
/// of 33.333% / 33.333% / 33.334% on 1,000 are accepted: 333.33, 333.33 and the rest 333.34.
/// A share of exactly 1% is accepted: 990 and 10.
#[test]
fn apar_017_installment_share_at_least_one_percent_three_decimals() {
    use ledger_kernel::installments::Installment;
    let mut k = kernel();
    for (code, days) in [("N0", 0), ("N60", 60), ("INST", 0)] {
        let mut t = k.config.payment_terms.get("N30").cloned().unwrap_or_else(|| panic!("N30"));
        for e in &mut t.entries {
            e.net_days = days;
        }
        k.config.payment_terms.insert(s(code), t);
    }
    let dec5 = d(2026, 12, 5);
    let post = |k: &mut Kernel, shares: &[&str]| {
        let terms = ["N0", "N30", "N60"];
        let plan = shares.iter().zip(terms).map(|(p, t)| Installment { percent: dec(p), terms: s(t) }).collect();
        k.config.apar.installment_terms.insert(s("INST"), plan);
        let line = JournalLine { terms: Some(s("INST")), ..jl("180300", Some("C-3"), "1000") };
        jr("SI", dec5, "INR", vec![line, jl("860500", None, "-1000")])
    };
    for shares in [&["99.5", "0.5"][..], &["33.3335", "33.3335", "33.333"][..], &["99.9", "0.1"][..]] {
        let r = post(&mut k, shares);
        assert!(matches!(refused(&mut k, &r), Rejection::UnknownTerms(_)), "{shares:?}");
    }
    let r = post(&mut k, &["33.333", "33.333", "33.334"]);
    let inv = ok(&mut k, &r);
    assert_eq!(
        rows(&inv),
        vec![
            row("180300", Some("C-3"), "333.33"),
            row("180300", Some("C-3"), "333.33"),
            row("180300", Some("C-3"), "333.34"),
            row("860500", None, "-1000"),
        ]
    );
    let r = post(&mut k, &["99", "1"]);
    let inv = ok(&mut k, &r);
    assert_eq!(rows(&inv), vec![row("180300", Some("C-3"), "990"), row("180300", Some("C-3"), "10"), row("860500", None, "-1000")]);
}

/// APAR-022: net method for vendor cash discount. Document type PI posts net; terms 2% in
/// 10 days, net 30. Invoice A 1,00,000 (5 Dec): expense 98,000, discount clearing 2,000,
/// vendor 1,00,000 gross. Paid 10 Dec with 98,000: the 2,000 discount taken releases the
/// clearing account (no discount income). Invoice B 50,000 (5 Dec): expense 49,000,
/// clearing 1,000; paid 4 Jan in full (discount period over): discount lost 1,000. A
/// netting clearing moves only the vendor's discount to the clearing account.
#[test]
fn apar_022_net_method_vendor_discount() {
    use ledger_kernel::net_discount::NetMethod;
    let mut k = kernel();
    k.config.accounts.insert(s("169500"), Account::new("Cash discount clearing (net method)", AccountKind::Gl, false));
    k.config.accounts.insert(s("473500"), Account { pl_type: Some(s("X")), ..Account::new("Cash discount lost", AccountKind::Gl, false) });
    k.config.apar.net_method = Some(NetMethod { doc_types: vec![s("PI")], clearing_account: s("169500"), lost_account: s("473500") });
    let dec5 = d(2026, 12, 5);
    let vend = |amount: &str| JournalLine { terms: Some(s("2-10N30")), ..jl("220900", Some("V-3"), &format!("-{amount}")) };
    let a = ok(&mut k, &jr("PI", dec5, "INR", vec![vend("100000"), jl("600500", None, "100000")]));
    assert_eq!(rows(&a), vec![row("220900", Some("V-3"), "-100000"), row("600500", None, "98000"), row("169500", None, "2000")]);
    let b = ok(&mut k, &jr("PI", dec5, "INR", vec![vend("50000"), jl("600500", None, "50000")]));
    assert_eq!(rows(&b), vec![row("220900", Some("V-3"), "-50000"), row("600500", None, "49000"), row("169500", None, "1000")]);
    assert_eq!(bal(&k, "169500"), dec("3000"));

    let pa = ok(
        &mut k,
        &Request::Clearing(clearing(d(2026, 12, 10), "INR", "220900", "V-3", vec![it(&a, 1)], Some(("111400", "98000")), ClearingMode::Full)),
    );
    let discount: Vec<_> = pa.lines.iter().filter(|l| l.role == LineRole::Discount).map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(discount, vec![(s("169500"), dec("-2000"))], "discount taken releases the clearing account");
    assert_eq!(bal(&k, "169500"), dec("1000"));
    assert_eq!(bal(&k, "473500"), Decimal::ZERO);

    let pb = ok(
        &mut k,
        &Request::Clearing(clearing(d(2027, 1, 4), "INR", "220900", "V-3", vec![it(&b, 1)], Some(("111400", "50000")), ClearingMode::Full)),
    );
    assert!(pb.lines.iter().any(|l| l.account == "473500" && l.local == dec("1000")));
    assert_eq!(bal(&k, "169500"), Decimal::ZERO);
    assert_eq!(bal(&k, "473500"), dec("1000"));
    assert_eq!(bal(&k, "600500"), dec("147000"));
    assert_eq!(bal(&k, "111400"), dec("-148000"));

    // Netting: invoice C 1,00,000 to V-3 (net: clearing 2,000) and C-3's invoice of 10,000 on
    // 2% / 10 days are cleared together on 10 Dec: V-3 takes 2,000 discount, C-3 is granted
    // 200; the bank pays 98,000 - 9,800 = 88,200. Only V-3's 2,000 releases the clearing
    // account; C-3's 200 stays a discount line of its own.
    let c = ok(&mut k, &jr("PI", dec5, "INR", vec![vend("100000"), jl("600500", None, "100000")]));
    let cust = JournalLine { terms: Some(s("2-10N30")), ..jl("180300", Some("C-3"), "10000") };
    let ci = ok(&mut k, &jr("SI", dec5, "INR", vec![cust, jl("860500", None, "-10000")]));
    let before = bal(&k, "473500");
    let n = ok(
        &mut k,
        &Request::Clearing(clearing(
            d(2026, 12, 10),
            "INR",
            "220900",
            "V-3",
            vec![it(&c, 1), it(&ci, 1)],
            Some(("111400", "88200")),
            ClearingMode::Full,
        )),
    );
    assert_eq!(bal(&k, "169500"), Decimal::ZERO, "the expected 2,000 is released, nothing more");
    assert_eq!(bal(&k, "473500"), before, "no discount lost");
    let other: Decimal = n.lines.iter().filter(|l| l.role == LineRole::Discount && l.account != "169500").map(|l| l.local).sum();
    assert_eq!(other, dec("200"), "the customer's discount is not moved");
}

#[test]
fn residual_payment_never_charges_a_difference_to_expense() {
    let mut k = kernel();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "118000");
    let c = clearing(d(2026, 6, 20), "INR", "180300", "C-4", vec![it(&inv, 1)], Some(("111400", "112000")), ClearingMode::Residual);
    let charge = ex(c.clone(), |x| x.differences = vec![(s("FR"), dec("4000"))]);
    // The default clerk's tolerance (1,000) is less than the 4,000 charged off: refused, as in a
    // full clearing. A residual clearing is no way around the tolerance.
    assert!(matches!(refused(&mut k, &charge), Rejection::OutsideTolerance { difference, .. } if difference == dec("4000")));
    // The customer still owes all 118,000 - 112,000 = 6,000.
    let doc = ok(&mut k, &Request::Clearing(c));
    assert_eq!(k.state.balance("180300").local, dec("6000"));
    assert!(doc.lines.iter().all(|l| l.role != LineRole::PaymentDifference));
}
