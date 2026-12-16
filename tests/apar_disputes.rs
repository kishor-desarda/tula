//! Dispute cases on customer items (the payables and receivables spec APAR-183 to APAR-187): a case on part
//! of an item holds the item for dunning; it is resolved by a write-off to the reason's
//! account, a credit memo, payment or withdrawal; a case whose items are paid closes on its
//! own; the register and the ageing of disputed amounts are read from the documents. Amounts
//! worked out by hand in each test.

mod apar_common;

use apar_common::*;
use ledger_kernel::dispute::{self, CaseStatus, DisputeRequest, DisputeSettings, DisputedItem, OpenCase, Resolution, ResolutionKind, ResolveCase};
use ledger_kernel::dunning::{self, DunningLevel, DunningProcedure, PartnerDunning};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Customer C-4 dunned by procedure P15 (level 1 from 1 day in arrears); dunning block "D";
/// reasons QL (quality claim, written off to sales deductions 862000) and PR (price
/// dispute, no account); dispute cases hold their items with block "D".
fn kernel_with_disputes() -> Kernel {
    let mut k = kernel();
    k.config.accounts.insert(s("862000"), Account { pl_type: Some(s("X")), ..Account::new("Sales deductions", AccountKind::Gl, false) });
    k.config.apar.dunning_procedures.insert(
        s("P15"),
        DunningProcedure {
            interval_days: 15,
            levels: vec![DunningLevel { days_in_arrears: 1, payment_deadline_days: 7, ..Default::default() }],
            ..Default::default()
        },
    );
    k.config.apar.partner_controls.entry(s("C-4")).or_default().dunning = Some(PartnerDunning { procedure: s("P15"), ..Default::default() });
    k.config.apar.dunning_block_reasons.insert(s("D"), s("Disputed"));
    k.config.difference_reasons.insert(s("QL"), DifferenceReason { text: s("Quality claim"), account: Some(s("862000")), disputed: false });
    k.config.difference_reasons.insert(s("PR"), DifferenceReason { text: s("Price dispute"), account: None, disputed: false });
    k.config.apar.disputes = Some(DisputeSettings { dunning_block: Some(s("D")) });
    k
}

fn open_case(case: &str, date: Date, items: Vec<(ItemRef, Option<&str>)>, reason: &str) -> Request {
    Request::Items(ItemRequest::Dispute(DisputeRequest::Open(OpenCase {
        case: s(case),
        date,
        items: items.into_iter().map(|(item, a)| DisputedItem { item, amount: a.map(dec) }).collect(),
        reason: s(reason),
        user: s("CLERK"),
        text: String::new(),
    })))
}

fn resolve(case: &str, date: Date, how: Resolution) -> Request {
    Request::Items(ItemRequest::Dispute(DisputeRequest::Resolve(ResolveCase { case: s(case), date, how, user: s("CLERK"), text: String::new() })))
}

fn status(k: &Kernel, case: &str) -> CaseStatus {
    dispute::cases(&k.state)[case].status
}

fn dunned_items(k: &Kernel, date: Date) -> Vec<ItemRef> {
    let p = dunning::proposal(&k.config, &k.state, date, &[]).unwrap_or_else(|e| panic!("{e:?}"));
    p.letters.iter().flat_map(|l| l.items.iter().map(|x| x.item.clone())).collect()
}

/// APAR-183, 184, 187: invoice 1,18,000 (2 May, due 1 June) of which the customer disputes
/// 18,000 for quality on 10 June, and a second invoice 10,000. The case holds the first item:
/// the dunning run on 17 June takes only the second. Ageing on 30 June: 20 days, bucket "up
/// to 30", 18,000. Write-off on 1 July: Cr customer 1,18,000 (item cleared), Dr sales
/// deductions 18,000 (the reason's account), Dr customer 1,00,000 (the undisputed rest as a
/// new item, not held). Reversing the write-off reopens the case and the invoice.
#[test]
fn apar_183_184_dispute_on_part_of_an_item_held_and_written_off() {
    let mut k = kernel_with_disputes();
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "118000");
    let other = invoice(&mut k, d(2026, 5, 2), "C-4", "10000");
    let opened = ok(&mut k, &open_case("DC-1", d(2026, 6, 10), vec![(it(&inv, 1), Some("18000"))], "QL"));
    assert!(opened.lines.is_empty());
    assert_eq!(k.state.apar.data[&it(&inv, 1)].dunning_block.as_deref(), Some("D"));
    assert_eq!(dunned_items(&k, d(2026, 6, 17)), vec![it(&other, 1)]);

    let c = &dispute::cases(&k.state)["DC-1"];
    assert_eq!((c.status, c.disputed, c.partner.as_deref(), c.opened), (CaseStatus::Open, dec("18000"), Some("C-4"), d(2026, 6, 10)));
    let age = dispute::ageing(&k.config, &k.state, d(2026, 6, 30), &[30, 60]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        age.iter().map(|r| (r.up_to_days, r.cases.len(), r.disputed_local)).collect::<Vec<_>>(),
        vec![(Some(30), 1, dec("18000")), (Some(60), 0, Decimal::ZERO), (None, 0, Decimal::ZERO)]
    );

    let w = ok(&mut k, &resolve("DC-1", d(2026, 7, 1), Resolution::WriteOff { doc_type: s("PY"), amount: None }));
    assert_eq!(rows(&w), vec![row("180300", Some("C-4"), "-118000"), row("862000", None, "18000"), row("180300", Some("C-4"), "100000")]);
    assert!(!is_open(&k, &it(&inv, 1)));
    let rest = it(&w, 3);
    assert!(is_open(&k, &rest));
    assert!(!k.state.apar.data.contains_key(&rest), "the undisputed rest is not held");
    assert_eq!(status(&k, "DC-1"), CaseStatus::Resolved(ResolutionKind::WriteOff));
    assert_eq!(dispute::cases(&k.state)["DC-1"].resolved, Some((d(2026, 7, 1), w.number.clone(), dec("18000"))));
    assert_eq!(bal(&k, "862000"), dec("18000"));
    // A resolved case is not resolved twice.
    let e = refused(&mut k, &resolve("DC-1", d(2026, 7, 2), Resolution::Paid));
    assert_eq!(e, Rejection::Dispute(s("the case is not open")));

    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 7, 1), document: w.number.clone(), reason: s("01") }));
    assert_eq!(status(&k, "DC-1"), CaseStatus::Open);
    assert!(is_open(&k, &it(&inv, 1)));
    assert_eq!(bal(&k, "862000"), Decimal::ZERO);
}

/// APAR-185, 186: invoices of 50,000, 20,000 and 30,000 (2 May). Case A disputes 5,000 of the
/// first (price) and is settled by a credit memo of 4,000 to sales deductions: Cr customer
/// 50,000, Dr 862000 4,000, Dr customer 46,000 (rest). Case B (the 20,000, whole item) is
/// paid after all: no posting, the dunning hold is released. Case C (the 30,000) is closed by
/// an ordinary payment of 30,000 clearing the item.
#[test]
fn apar_185_186_credit_memo_payment_and_closing_by_clearing() {
    let mut k = kernel_with_disputes();
    let a = invoice(&mut k, d(2026, 5, 2), "C-4", "50000");
    let b = invoice(&mut k, d(2026, 5, 2), "C-4", "20000");
    let c = invoice(&mut k, d(2026, 5, 2), "C-4", "30000");
    ok(&mut k, &open_case("A", d(2026, 6, 5), vec![(it(&a, 1), Some("5000"))], "PR"));
    ok(&mut k, &open_case("B", d(2026, 6, 5), vec![(it(&b, 1), None)], "PR"));
    ok(&mut k, &open_case("C", d(2026, 6, 5), vec![(it(&c, 1), None)], "PR"));
    assert_eq!(dispute::cases(&k.state)["B"].disputed, dec("20000"));
    assert!(dunned_items(&k, d(2026, 6, 17)).is_empty(), "every item is held");

    let cm = ok(&mut k, &resolve("A", d(2026, 6, 20), Resolution::CreditMemo { doc_type: s("PY"), lines: vec![jl("862000", None, "4000")] }));
    assert_eq!(rows(&cm), vec![row("180300", Some("C-4"), "-50000"), row("862000", None, "4000"), row("180300", Some("C-4"), "46000")]);
    assert_eq!(status(&k, "A"), CaseStatus::Resolved(ResolutionKind::CreditMemo));

    let paid = ok(&mut k, &resolve("B", d(2026, 6, 20), Resolution::Paid));
    assert!(paid.lines.is_empty());
    assert_eq!(k.state.apar.data[&it(&b, 1)].dunning_block.as_deref(), Some(""));
    assert_eq!(status(&k, "B"), CaseStatus::Resolved(ResolutionKind::Paid));

    ok(&mut k, &Request::Clearing(clearing(d(2026, 6, 25), "INR", "180300", "C-4", vec![it(&c, 1)], Some(("111400", "30000")), ClearingMode::Full)));
    assert_eq!(status(&k, "C"), CaseStatus::Cleared);
    let e = refused(&mut k, &resolve("C", d(2026, 6, 26), Resolution::Withdrawn));
    assert_eq!(e, Rejection::Dispute(s("the case is not open")));
    // The rest of A (46,000) and the released B (20,000) are dunned again.
    let mut dunned = dunned_items(&k, d(2026, 7, 2));
    dunned.sort();
    let mut expected = vec![it(&cm, 3), it(&b, 1)];
    expected.sort();
    assert_eq!(dunned, expected);
    // Price disputes have no write-off account.
    ok(&mut k, &open_case("D", d(2026, 7, 2), vec![(it(&cm, 3), Some("1000"))], "PR"));
    let e = refused(&mut k, &resolve("D", d(2026, 7, 3), Resolution::WriteOff { doc_type: s("PY"), amount: None }));
    assert_eq!(e, Rejection::Dispute(s("the case's reason has no write-off account")));
    ok(&mut k, &resolve("D", d(2026, 7, 3), Resolution::Withdrawn));
    assert_eq!(status(&k, "D"), CaseStatus::Resolved(ResolutionKind::Withdrawn));
}

/// APAR-183 refusals: not configured, unknown reason, an item already in an open case, an
/// amount above the item, a vendor item, a taken case id; a company without dispute settings
/// is unchanged.
#[test]
fn apar_183_refusals() {
    let mut k = kernel_with_disputes();
    let inv = invoice(&mut k, d(2026, 5, 2), "C-4", "10000");
    let vend = vendor_invoice(&mut k, d(2026, 5, 2), "V-1", "5000");
    assert_eq!(refused(&mut k, &open_case("X", d(2026, 6, 1), vec![(it(&inv, 1), None)], "ZZ")), Rejection::UnknownReason(s("ZZ")));
    assert_eq!(
        refused(&mut k, &open_case("X", d(2026, 6, 1), vec![(it(&inv, 1), Some("10000.01"))], "QL")),
        Rejection::Dispute(s("the disputed amount must be positive and at most the item"))
    );
    assert!(matches!(refused(&mut k, &open_case("X", d(2026, 6, 1), vec![(it(&vend, 1), None)], "QL")), Rejection::ItemMismatch { .. }));
    ok(&mut k, &open_case("X", d(2026, 6, 1), vec![(it(&inv, 1), Some("1000"))], "QL"));
    assert!(matches!(
        refused(&mut k, &open_case("Y", d(2026, 6, 1), vec![(it(&inv, 1), None)], "QL")),
        Rejection::ItemMismatch { reason: "already in an open dispute case", .. }
    ));
    assert_eq!(refused(&mut k, &open_case("X", d(2026, 6, 1), vec![(it(&inv, 1), None)], "QL")), Rejection::Dispute(s("the case id is taken")));
    let e = refused(&mut k, &resolve("X", d(2026, 6, 2), Resolution::WriteOff { doc_type: s("PY"), amount: Some(dec("10000.50")) }));
    assert_eq!(e, Rejection::Dispute(s("the amount must be positive and at most the open items")));
    k.config.apar.disputes = None;
    assert_eq!(refused(&mut k, &resolve("X", d(2026, 6, 2), Resolution::Paid)), Rejection::Dispute(s("dispute cases are not configured")));
}

/// APAR-184 in another currency: invoice USD 1,000 on 10 November at 83 (INR 83,000); USD 200
/// disputed. Ageing on 15 December (35 days, bucket "up to 60"): 200 x 83,000 / 1,000 = INR
/// 16,600. Write-off on 15 December at 85: customer Cr USD 1,000 / INR 83,000; sales deductions
/// Dr USD 200 / INR 17,000; rest Dr USD 800 / INR 68,000; the company-currency remainder
/// 83,000 - 17,000 - 68,000 = -2,000 is a realised exchange gain (credit 2,000). Group
/// currency USD: the USD amounts.
#[test]
fn apar_184_write_off_in_another_currency() {
    let mut k = kernel_with_disputes();
    let inv = ok(&mut k, &jr("SI", d(2026, 11, 10), "USD", vec![jl("180300", Some("C-4"), "1000"), jl("860500", None, "-1000")]));
    assert_eq!(inv.lines[0].local, dec("83000"));
    ok(&mut k, &open_case("FX", d(2026, 11, 10), vec![(it(&inv, 1), Some("200"))], "QL"));
    let age = dispute::ageing(&k.config, &k.state, d(2026, 12, 15), &[30, 60]).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(age[1].disputed_local, dec("16600"));
    assert_eq!(age[1].cases, vec![s("FX")]);
    let w = ok(&mut k, &resolve("FX", d(2026, 12, 15), Resolution::WriteOff { doc_type: s("PY"), amount: None }));
    let main: Vec<(String, Decimal, Decimal, Decimal)> = w.lines.iter().take(3).map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    assert_eq!(
        main,
        vec![
            (s("180300"), dec("-1000"), dec("-83000"), dec("-1000")),
            (s("862000"), dec("200"), dec("17000"), dec("200")),
            (s("180300"), dec("800"), dec("68000"), dec("800")),
        ]
    );
    let fx: Decimal = w.lines.iter().skip(3).map(|l| l.local).sum();
    assert_eq!(fx, dec("-2000"));
    assert_eq!(w.lines.iter().map(|l| l.local).sum::<Decimal>(), Decimal::ZERO);
}
