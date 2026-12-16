//! Bills of exchange on the special ledger (the payables and receivables spec WP8): bill received for an
//! invoice (and for a bill request), discounted at the bank with a contingent liability,
//! liability reversed after due date plus protest days, sent for collection, forfaited,
//! protested and returned with charges, and bills payable paid by the run.

mod apar_common;

use apar_common::*;
use ledger_kernel::bills::{self, BillLiabilityReversal, BillReceived, BillReturned, BillUsage, Usage};
use ledger_kernel::items::{BillUse, ItemRequest};
use ledger_kernel::payments::PaymentRun;
use ledger_kernel::sample::dec;
use ledger_kernel::special::{self, NotedItem};
use ledger_kernel::*;

fn bk() -> Kernel {
    let mut k = kernel();
    k.config.apar.bill_return_reasons.insert(s("01"), s("Not paid at maturity"));
    k
}

fn received(date: Date, partner: &str, items_: Vec<ItemRef>, amount: &str, due: Date) -> BillReceived {
    BillReceived {
        date,
        doc_type: s("AJ"),
        account: s("180300"),
        partner: s(partner),
        indicator: s("W"),
        items: items_,
        request: None,
        currency: s("INR"),
        amount: dec(amount),
        due_date: due,
        bill_number: Some(s("BE-0001")),
        text: String::new(),
    }
}

fn usage(date: Date, bill: ItemRef, u: Usage) -> Request {
    items(ItemRequest::BillUsage(BillUsage { date, doc_type: s("AJ"), bill, usage: u, text: String::new() }))
}

fn discounting() -> Usage {
    Usage::Discounting { bank: s("111400"), charges: dec("10000"), charges_account: s("622200"), liability_account: s("345600") }
}

/// APAR-043, 045, 047: invoice 5,00,000; bill accepted at 90 days: the invoice is cleared and
/// the bill item 5,00,000 opens (due 30 Aug). Discounted: Dr Bank 4,90,000, Dr charges 10,000,
/// Cr liability from discounting 5,00,000. At due date + 3 protest days: Dr liability / Cr
/// bill item; refused before the due date.
#[test]
fn apar_045_bill_discounted_and_liability_reversed() {
    let mut k = bk();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "500000");
    let b = ok(&mut k, &items(ItemRequest::BillReceived(received(d(2026, 6, 1), "C-4", vec![it(&inv, 1)], "500000", d(2026, 8, 30)))));
    assert_eq!(rows(&b), vec![row("180300", Some("C-4"), "-500000"), row("182400", Some("C-4"), "500000")]);
    assert_eq!(b.lines[1].special.as_deref(), Some("W"));
    assert_eq!(terms::item_due(&k.config, &k.state, &it(&b, 2)).unwrap().net, d(2026, 8, 30));
    let u = ok(&mut k, &usage(d(2026, 6, 5), it(&b, 2), discounting()));
    // The group-currency rounding of three translated lines (local 0) closes the document.
    assert_eq!(
        rows(&u),
        vec![row("111400", None, "490000"), row("622200", None, "10000"), row("345600", Some("C-4"), "-500000"), row("337200", None, "0")]
    );
    let used = &k.state.apar.bills[&it(&b, 2)];
    assert_eq!((used.usage, used.liability.clone()), (BillUse::Discounted, Some(it(&u, 3))));
    assert!(matches!(
        refused(&mut k, &usage(d(2026, 6, 6), it(&b, 2), discounting())),
        Rejection::ItemMismatch { reason: "bill already in use", .. }
    ));
    let early = items(ItemRequest::BillLiabilityReversal(BillLiabilityReversal {
        date: d(2026, 8, 29),
        doc_type: s("AJ"),
        bill: it(&b, 2),
        text: String::new(),
    }));
    assert!(matches!(refused(&mut k, &early), Rejection::ItemMismatch { reason: "bill not yet due", .. }));
    assert!(bills::liability_due(&k.config, &k.state, d(2026, 9, 1), 3, "AJ").unwrap().is_empty());
    let due = bills::liability_due(&k.config, &k.state, d(2026, 9, 2), 3, "AJ").unwrap();
    assert_eq!(due.len(), 1);
    let r = ok(&mut k, &due[0]);
    assert_eq!(rows(&r), vec![row("345600", Some("C-4"), "500000"), row("182400", Some("C-4"), "-500000")]);
    for a in ["180300", "182400", "345600"] {
        assert_eq!(bal(&k, a), dec("0"));
    }
    assert_eq!(bal(&k, "111400"), dec("490000"));
}

/// APAR-048: a discounted bill protested: the liability goes, the bill is settled, the customer
/// is debited 5,00,000 again plus protest charges 1,500, and the bank takes back 5,01,500.
#[test]
fn apar_048_bill_protested() {
    let mut k = bk();
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "500000");
    let b = ok(&mut k, &items(ItemRequest::BillReceived(received(d(2026, 6, 1), "C-4", vec![it(&inv, 1)], "500000", d(2026, 8, 30)))));
    ok(&mut k, &usage(d(2026, 6, 5), it(&b, 2), discounting()));
    let ret = |reason: &str| {
        items(ItemRequest::BillReturned(BillReturned {
            date: d(2026, 8, 31),
            doc_type: s("AJ"),
            bill: it(&b, 2),
            reason: s(reason),
            bank: s("111400"),
            charges: dec("1500"),
            charges_to_customer: true,
            charges_account: None,
            text: String::new(),
        }))
    };
    assert_eq!(refused(&mut k, &ret("99")), Rejection::UnknownBillReason(s("99")));
    let r = ok(&mut k, &ret("01"));
    assert_eq!(
        rows(&r),
        vec![
            row("345600", Some("C-4"), "500000"),
            row("182400", Some("C-4"), "-500000"),
            row("180300", Some("C-4"), "500000"),
            row("180300", Some("C-4"), "1500"),
            row("111400", None, "-501500"),
        ]
    );
    assert!(is_open(&k, &it(&r, 3)) && is_open(&k, &it(&r, 4)));
    assert_eq!(r.lines[2].invoice_ref, Some(it(&inv, 1)));
    assert_eq!(bal(&k, "180300"), dec("501500"));
    assert_eq!(bal(&k, "345600"), dec("0"));
}

/// APAR-046, APAR-044: a bill request (noted) answered by a bill; the bill is sent for
/// collection (Dr bills at bank / Cr liability) and its liability reversed at maturity; another
/// bill is forfaited without recourse: Dr Bank 4,90,000, Dr charges 10,000, Cr bill 5,00,000.
/// A smaller bill (3,00,000 for 5,00,000) leaves 2,00,000 open on the invoice.
#[test]
fn apar_046_collection_forfaiting_request_and_partial_bill() {
    let mut k = bk();
    let req = ok(
        &mut k,
        &items(ItemRequest::NotedItem(NotedItem {
            date: d(2026, 6, 1),
            doc_type: s("CD"),
            currency: s("INR"),
            account: s("180300"),
            partner: s("C-4"),
            indicator: s("R"),
            amount: dec("500000"),
            due_date: None,
            payment_method: None,
            text: String::new(),
            reference: None,
            tax: vec![],
        })),
    );
    let inv = invoice(&mut k, d(2026, 6, 1), "C-4", "500000");
    let mut r = received(d(2026, 6, 2), "C-4", vec![it(&inv, 1)], "500000", d(2026, 8, 30));
    r.request = Some(it(&req, 1));
    let b = ok(&mut k, &items(ItemRequest::BillReceived(r)));
    assert!(!is_open(&k, &it(&req, 1)));
    let u = ok(&mut k, &usage(d(2026, 6, 5), it(&b, 2), Usage::Collection { collection_account: s("126010"), liability_account: s("345600") }));
    assert_eq!(rows(&u), vec![row("126010", None, "500000"), row("345600", Some("C-4"), "-500000")]);
    ok(
        &mut k,
        &items(ItemRequest::BillLiabilityReversal(BillLiabilityReversal {
            date: d(2026, 8, 30),
            doc_type: s("AJ"),
            bill: it(&b, 2),
            text: String::new(),
        })),
    );
    assert_eq!(bal(&k, "182400"), dec("0"));

    let inv2 = invoice(&mut k, d(2026, 6, 1), "C-4", "500000");
    let b2 = ok(&mut k, &items(ItemRequest::BillReceived(received(d(2026, 6, 2), "C-4", vec![it(&inv2, 1)], "500000", d(2026, 8, 30)))));
    let f =
        ok(&mut k, &usage(d(2026, 6, 5), it(&b2, 2), Usage::Forfaiting { bank: s("111400"), charges: dec("10000"), charges_account: s("622200") }));
    assert_eq!(
        rows(&f),
        vec![row("111400", None, "490000"), row("622200", None, "10000"), row("182400", Some("C-4"), "-500000"), row("337200", None, "0")]
    );
    assert!(!is_open(&k, &it(&b2, 2)));

    let inv3 = invoice(&mut k, d(2026, 6, 1), "C-4", "500000");
    let b3 = ok(&mut k, &items(ItemRequest::BillReceived(received(d(2026, 6, 2), "C-4", vec![it(&inv3, 1)], "300000", d(2026, 8, 30)))));
    assert_eq!(rows(&b3), vec![row("180300", Some("C-4"), "-500000"), row("182400", Some("C-4"), "300000"), row("180300", Some("C-4"), "200000")]);
    assert_eq!(b3.lines[2].invoice_ref, Some(it(&inv3, 1)));
    assert!(matches!(
        refused(&mut k, &items(ItemRequest::BillReceived(received(d(2026, 6, 2), "C-4", vec![it(&b3, 3)], "200001", d(2026, 8, 30))))),
        Rejection::ItemMismatch { reason: "bill larger than the invoices", .. }
    ));
}

/// APAR-049, APAR-133: a bill payable issued to V-1 for its invoice 1,00,000: Dr V-1 / Cr bills
/// payable (V-1); the run pays it at maturity: Dr bills payable / Cr Bank.
#[test]
fn apar_049_bill_payable_paid_by_the_run() {
    let mut k = bk();
    k.config.apar.run_special = vec![s("W")];
    let inv = vendor_invoice(&mut k, d(2026, 6, 1), "V-1", "100000");
    let mut r = received(d(2026, 6, 2), "V-1", vec![it(&inv, 1)], "100000", d(2026, 9, 1));
    r.account = s("220900");
    let b = ok(&mut k, &items(ItemRequest::BillIssued(r)));
    assert_eq!(rows(&b), vec![row("220900", Some("V-1"), "100000"), row("225400", Some("V-1"), "-100000")]);
    let run = |date: Date| PaymentRun {
        date,
        next_date: date.add_days(7),
        methods: vec![s("NEFT")],
        doc_type: s("PY"),
        accounts: vec![],
        user_group: None,
    };
    assert!(special::run_requests(&k.config, &k.state, &run(d(2026, 8, 1))).unwrap().is_empty());
    let reqs = special::run_requests(&k.config, &k.state, &run(d(2026, 8, 28))).unwrap();
    assert_eq!(reqs.len(), 1);
    let p = ok(&mut k, &reqs[0]);
    assert_eq!(rows(&p), vec![row("111400", None, "-100000"), row("225400", Some("V-1"), "100000")]);
    assert_eq!(bal(&k, "225400"), dec("0"));
}
