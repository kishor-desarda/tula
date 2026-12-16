//! Small payables/receivables rows (the payables and receivables spec APAR-009, APAR-065, APAR-101,
//! APAR-178): terms that block payment, payment history, a batch of incoming payments and
//! balance confirmations with replies. Every expected number is worked out in the comment
//! above it.
mod apar_common;
use apar_common::*;
use ledger_kernel::partner_reports::{balance_confirmations, payment_history, reply_status, ConfirmationReply, ReplyStatus};
use ledger_kernel::payments::{self, ExceptionReason, PaymentRun};
use ledger_kernel::sample::dec;
use ledger_kernel::*;

/// Account and group-currency amount of a line without company-currency amount.
type GroupOnly = (String, rust_decimal::Decimal);
type LocalRow = (String, Option<String>, rust_decimal::Decimal);

/// Lines in company currency. A line with no company-currency amount is the realised exchange
/// difference in group currency only (the USD rate moved between invoice and payment: 83 in
/// November, 85 from 10 December); it is returned apart, as (account, group amount).
fn local_rows(doc: &Document) -> (Vec<LocalRow>, Vec<GroupOnly>) {
    let (local, group): (Vec<&Line>, Vec<&Line>) = doc.lines.iter().partition(|l| !l.local.is_zero());
    assert!(group.iter().all(|l| l.role == LineRole::ExchangeRealised));
    let mut r: Vec<_> = local.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect();
    r.sort();
    (r, group.iter().map(|l| (l.account.clone(), l.group)).collect())
}

fn net30(k: &mut Kernel, partner: &str) {
    if let Some(p) = k.config.partners.get_mut(partner) {
        p.payment_terms = Some(s("N30"));
    }
}

fn receipt(date: Date, partner: &str, items: Vec<ItemRef>, amount: &str) -> Request {
    Request::Clearing(clearing(date, "INR", "180300", partner, items, Some(("111400", amount)), ClearingMode::Full))
}

/// APAR-009: terms "pay against documents" (net 30, payment block). V-1's bill of 8,000 dated
/// 1 Nov is due on 1 Dec but the run of 10 Dec lists it as blocked, not paid. Released by a
/// person, the next run pays it: Dr V-1 8,000 / Cr bank 8,000.
#[test]
fn apar_009_terms_block_the_item_until_released() {
    let mut k = kernel();
    let pad = PaymentTerm { description: s("Pay against documents"), payment_block: true, ..k.config.payment_terms["N30"].clone() };
    k.config.payment_terms.insert(s("PAD"), pad);
    if let Some(p) = k.config.partners.get_mut("V-1") {
        p.payment_terms = Some(s("PAD"));
    }
    let b = vendor_invoice(&mut k, d(2026, 11, 1), "V-1", "8000");
    let run = PaymentRun {
        date: d(2026, 12, 10),
        next_date: d(2026, 12, 20),
        methods: vec![s("NEFT")],
        doc_type: s("PY"),
        accounts: vec![],
        user_group: None,
    };
    let p = payments::proposal(&k.config, &k.state, &run).expect("proposal");
    assert!(p.payments.is_empty());
    assert_eq!(p.exceptions.len(), 1);
    assert_eq!((p.exceptions[0].items.clone(), p.exceptions[0].reason), (vec![it(&b, 1)], ExceptionReason::Blocked { discount_lost: false }));
    ok(
        &mut k,
        &Request::ChangeItem(ChangeItem {
            date: d(2026, 12, 10),
            item: it(&b, 1),
            release: vec![BlockReason::Manual],
            block: vec![],
            baseline: None,
            user: s("AP-CLERK"),
        }),
    );
    let p = payments::proposal(&k.config, &k.state, &run).expect("proposal");
    assert_eq!((p.payments.len(), p.payments[0].amount), (1, dec("8000")));
    let reqs = payments::payment_requests(&k.config, &run, &p);
    let paid = ok(&mut k, &reqs[0]);
    let (r, fx) = local_rows(&paid);
    assert_eq!(r, vec![row("111400", None, "-8000"), row("220900", Some("V-1"), "8000")]);
    // 8,000 at 83 = 96.39 USD on the invoice, at 85 = 94.12 USD on the payment.
    assert_eq!(fx, vec![(s("330900"), dec("-2.27"))]);
    assert!(!is_open(&k, &it(&b, 1)));
}

/// APAR-065: C-1 (net 30) invoice A 10,000 of 1 Nov (due 1 Dec) paid on 11 Dec (10 days
/// late, 40 days to pay); invoice B 5,000 of 10 Nov (due 10 Dec) paid on 5 Dec (5 days early,
/// 25 days to pay). History for December: 2 invoices, 15,000, 1 on time, 1 late, average days
/// late (10 x 10,000 - 5 x 5,000) / 15,000 = 5, average days to pay (40 x 10,000 + 25 x
/// 5,000) / 15,000 = 35, worst 10. A reversed invoice does not count. November has none.
#[test]
fn apar_065_payment_history_from_cleared_items() {
    let mut k = kernel();
    net30(&mut k, "C-1");
    let a = invoice(&mut k, d(2026, 11, 1), "C-1", "10000");
    let b = invoice(&mut k, d(2026, 11, 10), "C-1", "5000");
    let x = invoice(&mut k, d(2026, 11, 12), "C-1", "700");
    ok(&mut k, &ledger_kernel::sample::reverse(d(2026, 12, 2), &x.number));
    ok(&mut k, &receipt(d(2026, 12, 5), "C-1", vec![it(&b, 1)], "5000"));
    ok(&mut k, &receipt(d(2026, 12, 11), "C-1", vec![it(&a, 1)], "10000"));
    let h = payment_history(&k.config, &k.state, "C-1", d(2026, 12, 1), d(2026, 12, 31)).expect("history");
    assert_eq!((h.invoices, h.amount, h.on_time, h.late), (2, dec("15000"), 1, 1));
    assert_eq!((h.average_days_late, h.average_days_to_pay, h.max_days_late), (dec("5"), dec("35"), 10));
    let nov = payment_history(&k.config, &k.state, "C-1", d(2026, 11, 1), d(2026, 11, 30)).expect("history");
    assert_eq!((nov.invoices, nov.amount), (0, dec("0")));
}

/// APAR-101: a batch of incoming payments (one clearing per customer) posted in one go: C-1
/// 1,000, C-3 2,000, C-4 3,000. The bank receives 6,000 and every invoice is cleared.
#[test]
fn apar_101_batch_of_incoming_payments() {
    let mut k = kernel();
    let invs: Vec<(&str, &str, Document)> =
        [("C-1", "1000"), ("C-3", "2000"), ("C-4", "3000")].into_iter().map(|(p, a)| (p, a, invoice(&mut k, d(2026, 11, 1), p, a))).collect();
    let batch: Vec<Request> = invs.iter().map(|(p, a, doc)| receipt(d(2026, 11, 20), p, vec![it(doc, 1)], a)).collect();
    let before = bal(&k, "111400");
    let posted: Vec<Document> = batch.iter().map(|r| ok(&mut k, r)).collect();
    assert_eq!(posted.len(), 3);
    assert_eq!(bal(&k, "111400") - before, dec("6000"));
    assert!(invs.iter().all(|(_, _, doc)| !is_open(&k, &it(doc, 1))));
}

/// APAR-178: balance confirmations at 6 Dec. C-1: invoice A 10,000 open (paid only on 11 Dec),
/// invoice B 5,000 paid on 5 Dec: balance 10,000, one item. V-1: bill 4,000 open: balance
/// -4,000. Replies: C-1 confirms (no figure), V-1 holds -3,500 (difference +500), C-3 not
/// asked; C-4 asked (balance 0) and silent: no reply. An unknown partner is refused.
#[test]
fn apar_178_balance_confirmation_and_replies() {
    let mut k = kernel();
    net30(&mut k, "C-1");
    let a = invoice(&mut k, d(2026, 11, 1), "C-1", "10000");
    let b = invoice(&mut k, d(2026, 11, 10), "C-1", "5000");
    let v = vendor_invoice(&mut k, d(2026, 11, 20), "V-1", "4000");
    ok(&mut k, &receipt(d(2026, 12, 5), "C-1", vec![it(&b, 1)], "5000"));
    ok(&mut k, &receipt(d(2026, 12, 11), "C-1", vec![it(&a, 1)], "10000"));
    let key = d(2026, 12, 6);
    let c = balance_confirmations(&k.config, &k.state, &[s("C-1"), s("V-1"), s("C-4")], key).expect("confirmations");
    let got: Vec<_> = c.iter().map(|x| (x.partner.clone(), x.balance, x.items.clone())).collect();
    assert_eq!(got, vec![(s("C-1"), dec("10000"), vec![it(&a, 1)]), (s("V-1"), dec("-4000"), vec![it(&v, 1)]), (s("C-4"), dec("0"), vec![])]);
    let replies = vec![
        ConfirmationReply { partner: s("C-1"), key_date: key, balance: None },
        ConfirmationReply { partner: s("V-1"), key_date: key, balance: Some(dec("-3500")) },
    ];
    assert_eq!(
        reply_status(&c, &replies),
        vec![(s("C-1"), ReplyStatus::Agreed), (s("V-1"), ReplyStatus::Differs(dec("500"))), (s("C-4"), ReplyStatus::NoReply)]
    );
    assert!(balance_confirmations(&k.config, &k.state, &[s("X-9")], key).is_err());
}
