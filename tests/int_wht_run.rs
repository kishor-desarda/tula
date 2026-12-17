//! Withholding at payment in the payment run (the tax spec TAX-162, the payables and receivables spec
//! APAR-134): the proposal shows the tax the payment will deduct and the run's payment posts
//! it. Every expected number is worked out in the comment above it.
#[path = "tax_common/mod.rs"]
mod tax_common;

use ledger_kernel::payments::{self, PaymentRun, RunOptions};
use ledger_kernel::sample::dec;
use ledger_kernel::withholding::{WhtTime, WhtType};
use ledger_kernel::*;
use tax_common::*;

const NOV10: Date = Date::new(2026, 11, 10);
const DEC10: Date = Date::new(2026, 12, 10);
const DEC20: Date = Date::new(2026, 12, 20);

/// V-1 has TDS 194J 10 % at payment. Invoice 11,800 (fees 10,000 + IGST 1,800), due 10 Dec.
/// The run on 10 Dec proposes 11,800 with withholding 1,000 (10 % of the net 10,000), so the
/// bank pays 10,800. The run's payment posts Dr V-1 11,800 / Cr TDS payable 1,000 / Cr bank
/// 10,800 with one withholding item, and the payment medium carries 10,800.
#[test]
fn tax_162_withholding_shown_in_the_proposal_and_taken_by_the_run() {
    let mut k = kernel();
    k.config.tax.withholding.types.insert(s("194J"), WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw("194J")];
    }
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let run = PaymentRun { date: DEC10, next_date: DEC20, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None };
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run, &RunOptions::default()).expect("run");
    assert_eq!(p.payments.len(), 1);
    let x = &p.payments[0];
    assert_eq!((x.amount, x.withholding, x.paid()), (dec("11800"), dec("1000"), dec("10800")));
    assert_eq!(x.items.iter().map(|i| i.0.clone()).collect::<Vec<_>>(), vec![partner_item(&inv, "220900")]);
    assert_eq!(reqs.len(), 1);
    let pay = ok(&mut k, &reqs[0]);
    assert_eq!((on(&pay, "220900"), on(&pay, "387200"), on(&pay, "111400")), (dec("11800"), dec("-1000"), dec("-10800")));
    assert_eq!(pay.wht_items.len(), 1);
    let medium = payments::payment_medium(&k.config, &k.state, &run, &p, std::slice::from_ref(&pay)).expect("medium");
    assert_eq!(medium[0].amount, dec("10800"));
    assert!(!k.state.open.contains(&partner_item(&inv, "220900")));
}

/// Without withholding types the proposal shows none and the run pays by plain clearing.
#[test]
fn tax_162_no_withholding_without_types() {
    let mut k = kernel();
    ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let run = PaymentRun { date: DEC10, next_date: DEC20, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None };
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run, &RunOptions::default()).expect("run");
    assert_eq!((p.payments[0].withholding, p.payments[0].paid()), (dec("0"), dec("11800")));
    assert!(matches!(reqs[0], Request::Clearing(_)));
    let pay = ok(&mut k, &reqs[0]);
    assert_eq!(on(&pay, "111400"), dec("-11800"));
}

/// Issue #158: the same payment by cheque. The proposal shows 11,800 with withholding 1,000
/// (10 % of the net 10,000). The run's cheque payment posts Dr V-1 11,800 / Cr TDS payable
/// 1,000 / Cr bank 10,800 with one withholding item, and the cheque is written for 10,800
/// (11,800 - 1,000), the amount of the payment medium.
#[test]
fn issue_158_cheque_payment_deducts_payment_time_withholding() {
    use ledger_kernel::banking::{ChequeLot, MethodControls};
    use ledger_kernel::cheques::{ChequeEvent, ChequeRequest};
    let mut k = kernel();
    k.config.tax.withholding.types.insert(s("194J"), WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
    if let Some(p) = k.config.tax.partners.get_mut("V-1") {
        p.wht = vec![pw("194J")];
    }
    k.config.payment_methods.push(PaymentMethod {
        code: s("CHQ"),
        bank_account: s("111400"),
        currencies: vec![s("INR")],
        min_amount: None,
        max_amount: None,
        needs_bank_details: false,
    });
    k.config.banking.methods.insert(s("CHQ"), MethodControls { cheque: true, ..Default::default() });
    k.config.banking.cheque_lots.push(ChequeLot { id: s("L1"), bank_account: s("111400"), from: 1, to: 50, digits: 6 });
    let inv = ok(&mut k, &jr("PI", NOV10, "INR", &[("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))]));
    let run = PaymentRun { date: DEC10, next_date: DEC20, methods: vec![s("CHQ")], doc_type: s("PY"), accounts: vec![], user_group: None };
    let (p, reqs) = payments::run_requests(&k.config, &k.state, &run, &RunOptions::default()).expect("run");
    assert_eq!((p.payments[0].amount, p.payments[0].withholding, p.payments[0].paid()), (dec("11800"), dec("1000"), dec("10800")));
    assert!(matches!(&reqs[0], Request::Cheque(ChequeRequest::Pay { withholding: true, .. })));
    let pay = ok(&mut k, &reqs[0]);
    assert_eq!((on(&pay, "220900"), on(&pay, "387200"), on(&pay, "111400")), (dec("11800"), dec("-1000"), dec("-10800")));
    assert_eq!(pay.wht_items.len(), 1);
    assert!(matches!(&pay.cheques[..], [ChequeEvent::Issued { amount, .. }] if *amount == dec("10800")));
    let medium = payments::payment_medium(&k.config, &k.state, &run, &p, std::slice::from_ref(&pay)).expect("medium");
    assert_eq!(medium[0].amount, dec("10800"));
    assert!(!k.state.open.contains(&partner_item(&inv, "220900")));
}

#[test]
fn edited_proposal_recomputes_withholding_for_the_remaining_invoice() {
    use ledger_kernel::payments::ProposalEdit;
    for block in [false, true] {
        let mut k = kernel();
        k.config.tax.withholding.types.insert(s("194J"), WhtType { at: WhtTime::Payment, ..wtype("194J", "10") });
        k.config.tax.partners.get_mut("V-1").expect("vendor").wht = vec![pw("194J")];
        let lines = [("220900", Some("V-1"), "-11800", None), ("607500", None, "10000", code_of("P2"))];
        let first = ok(&mut k, &jr("PI", NOV10, "INR", &lines));
        let second = ok(&mut k, &jr("PI", NOV10, "INR", &lines));
        let run = PaymentRun { date: DEC10, next_date: DEC20, methods: vec![s("NEFT")], doc_type: s("PY"), accounts: vec![], user_group: None };
        let p = payments::proposal(&k.config, &k.state, &run).expect("proposal");
        assert_eq!(p.payments.len(), 1);
        assert_eq!(p.payments[0].withholding, dec("2000"));
        let removed = partner_item(&first, "220900");
        let edit = if block { ProposalEdit::Block(removed.clone()) } else { ProposalEdit::RemoveItem(removed.clone()) };
        let edited = payments::edit_proposal(&k.config, &k.state, &run, &p, &[edit], "treasurer").expect("edit");
        for change in &edited.blocks {
            ok(&mut k, change);
        }
        // One fee of 10,000 remains. Deduct 1,000 and transfer 11,800 - 1,000 = 10,800.
        let x = &edited.proposal.payments[0];
        assert_eq!((x.amount, x.withholding, x.paid()), (dec("11800"), dec("1000"), dec("10800")));
        let requests = payments::payment_requests(&k.config, &run, &edited.proposal);
        let pay = ok(&mut k, &requests[0]);
        assert_eq!(on(&pay, "111400"), dec("-10800"));
        let records = payments::posted_payment_medium(&k.config, &k.state, &run, &edited.proposal, &[pay]).expect("posted payment");
        assert_eq!(records[0].amount, dec("10800"));
        assert!(k.state.open.contains(&removed));
        assert!(!k.state.open.contains(&partner_item(&second, "220900")));
    }
}
