//! GL-169: balance interest on a general-ledger loan without a partner.
mod gl_common;

use gl_common::*;
use ledger_kernel::dunning::{balance_interest, BalanceInterestPosting, InterestDateBasis};
use ledger_kernel::items::{ItemExtra, ItemRequest};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn run(from: Date, to: Date) -> BalanceInterestPosting {
    BalanceInterestPosting {
        date: to,
        doc_type: s("JE"),
        account: s("181800"),
        partner: None,
        from,
        to,
        debit_rate: dec("10"),
        credit_rate: dec("5"),
        day_count: DayCount::Actual365,
        income_account: s("820800"),
        expense_account: s("821600"),
        basis: InterestDateBasis::ValueDate,
    }
}

fn post_interest(r: BalanceInterestPosting) -> Request {
    Request::Items(ItemRequest::BalanceInterest(r))
}

#[test]
fn gl_169_balance_changes_sides() {
    let mut k = kernel();
    let start = d(2026, 6, 1);
    let change = d(2026, 6, 16);
    let end = d(2026, 6, 30);
    // The daily index holds separate currency buckets. INR 28,200 plus USD 100 at 83.
    ok(&mut k, &plain(simple("JE", start, "181800", "111400", "28200")));
    ok(&mut k, &plain(journal("JE", start, "USD", vec![jl("181800", None, "100"), jl("111400", None, "-100")])));
    ok(&mut k, &plain(simple("JE", change, "111400", "181800", "73000")));
    // A repayment on the last day changes the closing balance only.
    ok(&mut k, &plain(simple("JE", end, "181800", "111400", "36500")));
    let r = run(start, end);
    assert_eq!(
        balance_interest(&k.config, &k.state, &r).unwrap(),
        vec![(start, change, dec("36500"), dec("150")), (change, end, dec("-36500"), dec("-70"))]
    );
    let doc = ok(&mut k, &post_interest(r));
    assert_eq!(lines(&doc), vec![l("181800", "80", "80", "0.96"), l("820800", "-80", "-80", "-0.96")]);
    assert!(doc.lines.iter().all(|line| line.partner.is_none()));
    assert_eq!(bal(&k, "181800"), dec("80"));
}

#[test]
fn gl_169_month_end_zero_net_movement() {
    let mut k = kernel();
    k.config.accounts.insert(s("821600"), Account::new("Interest expense", AccountKind::Gl, false));
    let mut r = run(d(2027, 1, 1), d(2027, 2, 28));
    r.day_count = DayCount::Thirty360;
    ok(&mut k, &plain(simple("JE", d(2026, 12, 31), "111400", "181800", "36000")));
    let jan31 = d(2027, 1, 31);
    ok(&mut k, &plain(simple("JE", jan31, "181800", "111400", "500")));
    ok(&mut k, &plain(simple("JE", jan31, "111400", "181800", "500")));
    // 30E with the end-of-February rule (issue #249): 1 Jan to 28 Feb 2027 is 30 + (30 - 1)
    // = 59 days, the same with or without a split at 31 January (29 + 30). At 5% on a 36,000
    // credit: 36,000 x 59 x 5 / 36,000 = 295; group 295 / 85 = 3.47. The old US rule gave 57
    // days (285); this test asserted that output.
    let doc = ok(&mut k, &post_interest(r));
    assert_eq!(lines(&doc), vec![l("181800", "-295", "-295", "-3.47"), l("821600", "295", "295", "3.47")]);
}

#[test]
fn gl_169_rejects_invalid_intervals_and_overflow() {
    let mut k = kernel();
    let start = d(2026, 6, 1);
    let end = d(2026, 6, 30);
    let first = ok(&mut k, &plain(simple("JE", start, "181800", "111400", "36500")));
    assert_eq!(refuse(&mut k, &post_interest(run(start, start))), Rejection::NothingToPost);
    assert_eq!(refuse(&mut k, &post_interest(run(end, start))), Rejection::BadDate(start));
    let invalid = d(2026, 6, 31);
    assert_eq!(refuse(&mut k, &post_interest(run(invalid, end))), Rejection::BadDate(invalid));
    let mut r = run(start, end);
    r.debit_rate = Decimal::MAX;
    assert_eq!(refuse(&mut k, &post_interest(r)), Rejection::Overflow);

    // Two postings on one day can overflow the day's total before interest is calculated.
    let mut big = first.clone();
    for line in &mut big.lines {
        line.local = Decimal::MAX;
    }
    for n in ["X1", "X2"] {
        k.state.documents.insert(s(n), Document { number: s(n), ..big.clone() });
        k.state.order.push(s(n));
    }
    assert_eq!(balance_interest(&k.config, &k.state, &run(start, end)), Err(Rejection::Overflow));
}

fn value_dated(posted: Date, value: Date, amount: &str) -> Request {
    let mut j = simple("JE", posted, "181800", "111400", amount);
    j.lines[0].ext = Some(ItemExtra { value_date: Some(value), ..Default::default() });
    plain(j)
}

fn locals(doc: &Document) -> Vec<(String, Decimal)> {
    doc.lines.iter().map(|x| (x.account.clone(), x.local)).collect()
}

/// Issue #253 (GL-169): interest runs from the value date (posting date when none), and a
/// back-valued posting entered after the last run makes the next run recalculate from it.
#[test]
fn issue_253_value_date_basis_and_back_values() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", d(2026, 6, 1), "181800", "111400", "36500")));
    // Run 1, (1 Jun, 30 Jun]: 36,500 x 29 x 10 % / 365 = 290, posted on the loan on 30 Jun.
    let run1 = ok(&mut k, &post_interest(run(d(2026, 6, 1), d(2026, 6, 30))));
    assert_eq!(locals(&run1), vec![(s("181800"), dec("290")), (s("820800"), dec("-290"))]);
    // Posted 5 Jul, value date 10 Jun: a back value for the run from 30 Jun.
    ok(&mut k, &value_dated(d(2026, 7, 5), d(2026, 6, 10), "36500"));
    let r = run(d(2026, 6, 30), d(2026, 7, 31));
    // Taken back: (10 Jun, 30 Jun] at 36,500, 20 days = -200. Recalculated: (10 Jun, 30 Jun]
    // at 73,000 = 400; (30 Jun, 31 Jul] at 73,290 (with the 290 interest), 31 days =
    // 73,290 x 31 x 10 % / 365 = 622.4630. Total 822.4630 -> 822.46 (= 200 for the back
    // value up to 30 Jun + 622.46 for July).
    let segs = balance_interest(&k.config, &k.state, &r).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        segs.iter().map(|x| (x.0, x.1, x.2, x.3.round_dp(4))).collect::<Vec<_>>(),
        vec![
            (d(2026, 6, 10), d(2026, 6, 30), dec("36500"), dec("-200")),
            (d(2026, 6, 10), d(2026, 6, 30), dec("73000"), dec("400")),
            (d(2026, 6, 30), d(2026, 7, 31), dec("73290"), dec("622.4630")),
        ]
    );
    let mut by_posting = r.clone();
    by_posting.basis = InterestDateBasis::PostingDate;
    let doc = ok(&mut k, &post_interest(r));
    assert_eq!(locals(&doc), vec![(s("181800"), dec("822.46")), (s("820800"), dec("-822.46"))]);
    // On the posting-date basis the same posting counts from 5 Jul and is no back value:
    // (30 Jun, 5 Jul] at 36,790 = 36,790 x 5 x 10 % / 365 = 50.3973; (5 Jul, 31 Jul] at
    // 73,290 = 73,290 x 26 x 10 % / 365 = 522.0658. (Computed on the state before run 2.)
    let mut before = kernel();
    ok(&mut before, &plain(simple("JE", d(2026, 6, 1), "181800", "111400", "36500")));
    ok(&mut before, &post_interest(run(d(2026, 6, 1), d(2026, 6, 30))));
    ok(&mut before, &value_dated(d(2026, 7, 5), d(2026, 6, 10), "36500"));
    let segs = balance_interest(&before.config, &before.state, &by_posting).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        segs.iter().map(|x| (x.0, x.1, x.2, x.3.round_dp(4))).collect::<Vec<_>>(),
        vec![(d(2026, 6, 30), d(2026, 7, 5), dec("36790"), dec("50.3973")), (d(2026, 7, 5), d(2026, 7, 31), dec("73290"), dec("522.0658"))]
    );
    // A run after run 2 finds no new back value.
    let r3 = run(d(2026, 7, 31), d(2026, 8, 31));
    assert_eq!(balance_interest(&k.config, &k.state, &r3).unwrap_or_else(|e| panic!("{e:?}")).len(), 1);
}
