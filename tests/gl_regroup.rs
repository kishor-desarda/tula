//! General-ledger extension, package 6: regrouping of receivables and payables at a key date -
//! customers with credit balances, vendors with debit balances, remaining term, affiliated
//! companies - each reversed on its planned date (the general-ledger spec WP6).

mod gl_common;

use ledger_kernel::gl::model::*;
use ledger_kernel::gl::regroup;
use ledger_kernel::gl::runs;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use gl_common::*;
use rust_decimal::Decimal;

const MAR1: Date = Date::new(2027, 3, 1);
const MAR15: Date = Date::new(2027, 3, 15);
const MAR31: Date = Date::new(2027, 3, 31);
const APR1: Date = Date::new(2027, 4, 1);
const APR2: Date = Date::new(2027, 4, 2);

fn rule(account: &str, scope: RegroupScope, adjustment: &str, target: &str) -> RegroupRule {
    RegroupRule { account: s(account), scope, adjustment: s(adjustment), target: s(target) }
}

fn setup(rules: Vec<RegroupRule>) -> Kernel {
    let mut k = kernel();
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    let mut c2 = k.config.partners["C-1"].clone();
    c2.name = s("Group company PM02");
    k.config.partners.insert(s("C-2"), c2);
    k.config.gl.regroup = Some(RegroupSettings { doc_type: s("JE"), rules });
    k
}

fn regroup_at(key: Date) -> Request {
    gl(GlRequest::Regroup(Regroup { key_date: key, reversal_date: None }))
}

/// GL-152: a customer with a credit balance of 50,000 at 31 March is shown as a liability
/// (Dr 180900 / Cr 422400), a vendor paid in advance as an asset; reversed on 1 April.
#[test]
fn gl_152_credit_customers_and_debit_vendors() {
    let mut k = setup(vec![
        rule("180300", RegroupScope::CreditBalances, "180900", "422400"),
        rule("220900", RegroupScope::DebitBalances, "222700", "200800"),
    ]);
    ok(&mut k, &plain(journal("JE", MAR15, "INR", vec![jl("111400", None, "50000"), jl("180300", Some("C-1"), "-50000")])));
    ok(&mut k, &plain(journal("JE", MAR15, "INR", vec![jl("180300", Some("C-2"), "30000"), jl("860500", None, "-30000")])));
    ok(&mut k, &plain(journal("JE", MAR15, "INR", vec![jl("220900", Some("V-1"), "20000"), jl("111400", None, "-20000")])));
    let r = ok(&mut k, &regroup_at(MAR31));
    let ls: Vec<(String, Decimal, Option<String>)> = r.lines.iter().map(|l| (l.account.clone(), l.local, l.assignment.clone())).collect();
    assert_eq!(
        ls,
        vec![
            (s("422400"), dec("-50000"), Some(s("C-1"))),
            (s("180900"), dec("50000"), Some(s("C-1"))),
            (s("200800"), dec("20000"), Some(s("V-1"))),
            (s("222700"), dec("-20000"), Some(s("V-1"))),
        ]
    );
    balanced(&r);
    assert_eq!((r.reverse_on, r.period), (Some(APR1), 12));
    // The reconciliation account itself is untouched; the presentation moves.
    assert_eq!(bal(&k, "180300"), dec("-20000"));
    assert_eq!(refuse(&mut k, &rev(APR2, &r.number, "02")), Rejection::PlannedReversalDate { planned: APR1 });
    let run = {
        let plan = runs::accrual_reversals(&k.state, APR1, "02");
        runs::execute_run(&mut k, &plan, &ctx("ACCT"))
    };
    assert!(run.iter().all(|x| x.result.is_ok()));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((bal(&k, "422400"), bal(&k, "200800")), (Decimal::ZERO, Decimal::ZERO));
    // Nothing to regroup: refused.
    let mut empty = setup(vec![rule("180300", RegroupScope::CreditBalances, "180900", "422400")]);
    assert_eq!(refuse(&mut empty, &regroup_at(MAR31)), Rejection::NothingToValue);
}

/// GL-153: receivables of 3,00,000 of which 1,20,000 fall due after 31 March 2028 (more than
/// twelve months after the key date) are reclassified as non-current.
#[test]
fn gl_153_remaining_term() {
    let mut k = setup(vec![rule("180300", RegroupScope::DueAfterMonths(12), "186010", "185700")]);
    let inv = |amount: &str, baseline: Option<Date>| {
        let neg = format!("-{amount}");
        let mut j = journal("JE", MAR1, "INR", vec![jl("180300", Some("C-1"), amount), jl("860500", None, &neg)]);
        j.lines[0].baseline = baseline;
        plain(j)
    };
    ok(&mut k, &inv("180000", None));
    ok(&mut k, &inv("120000", Some(Date::new(2028, 4, 15))));
    assert_eq!(regroup::partner_balances(&k.state, "180300", MAR31).get("C-1").map(|b| b.0), Some(dec("300000")));
    let r = ok(&mut k, &regroup_at(MAR31));
    let ls: Vec<(String, Decimal)> = r.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(ls, vec![(s("185700"), dec("120000")), (s("186010"), dec("-120000"))]);
    // Remaining term needs items: a G/L account without open items is refused.
    k.config.gl.regroup =
        Some(RegroupSettings { doc_type: s("JE"), rules: vec![rule("421200", RegroupScope::DueAfterMonths(12), "186010", "185700")] });
    assert_eq!(refuse(&mut k, &regroup_at(MAR31)), Rejection::NotOpenItemAccount(s("421200")));
}

/// GL-154: receivables from an affiliated company (trading partner) shown apart.
#[test]
fn gl_154_affiliated_companies() {
    let mut k = setup(vec![rule("180300", RegroupScope::Affiliated, "182100", "181800")]);
    k.config.gl.trading_partners.insert(s("C-2"), s("PM02"));
    ok(&mut k, &plain(journal("JE", MAR15, "INR", vec![jl("180300", Some("C-1"), "10000"), jl("860500", None, "-10000")])));
    ok(&mut k, &plain(journal("JE", MAR15, "INR", vec![jl("180300", Some("C-2"), "25000"), jl("860500", None, "-25000")])));
    let r = ok(&mut k, &regroup_at(MAR31));
    let ls: Vec<(String, Decimal, Option<String>)> = r.lines.iter().map(|l| (l.account.clone(), l.local, l.assignment.clone())).collect();
    assert_eq!(ls, vec![(s("181800"), dec("25000"), Some(s("C-2"))), (s("182100"), dec("-25000"), Some(s("C-2")))]);
    assert!(r.lines[0].text.as_deref().is_some_and(|t| t.starts_with("Affiliated 180300 C-2")));
}

/// GL-007: material lines inside a G/L journal. M-100 at P1 holds 10 units worth 1,000
/// (received at 100). A journal of 5 Dec: line 1 = M-100, quantity 10, Dr 500; line 2 = rent
/// Dr 300; line 3 = bank Cr 800 (the typed account of a material line is ignored). The 500 goes to stock in full (10 of 10 on stock). A second
/// journal: line 1 = M-100, quantity 20, Dr 400 against the bank: only 10 of 20 units are on
/// stock, so stock takes 200 and price differences 200. Stock value 1,000 + 500 + 200 = 1,700,
/// equal to the stock account.
#[test]
fn gl_007_material_lines_in_a_journal() {
    use ledger_kernel::gl::material_entry::{MaterialAssign, MaterialEntry};
    use ledger_kernel::sample::receipt;
    let mut k = kernel();
    ok(&mut k, &receipt(d(2026, 11, 2), "PO-007", "M-100", "P1", "10", "100", "INR"));
    let m = |line: u32, q: &str| MaterialAssign { line, material: s("M-100"), plant: s("P1"), quantity: dec(q) };
    let j1 = journal("JE", d(2026, 12, 5), "INR", vec![jl("441400", None, "500"), jl("603000", None, "300"), jl("111400", None, "-800")]);
    let a = ok(&mut k, &gl(GlRequest::MaterialEntry(MaterialEntry { journal: j1, materials: vec![m(1, "10")] })));
    let got: Vec<(String, Decimal)> = a.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(got, vec![(s("441400"), dec("500")), (s("603000"), dec("300")), (s("111400"), dec("-800"))]);
    assert_eq!(a.lines[0].material.as_deref(), Some("M-100"));
    assert_eq!(k.state.stock_of("M-100", "P1").local, dec("1500"));

    let j2 = journal("JE", d(2026, 12, 5), "INR", vec![jl("441400", None, "400"), jl("111400", None, "-400")]);
    let b = ok(&mut k, &gl(GlRequest::MaterialEntry(MaterialEntry { journal: j2, materials: vec![m(1, "20")] })));
    let got: Vec<(String, Decimal)> = b.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(got, vec![(s("441400"), dec("200")), (s("333300"), dec("200")), (s("111400"), dec("-400"))]);
    let st = k.state.stock_of("M-100", "P1");
    assert_eq!((st.quantity, st.local), (dec("10"), dec("1700")));
    assert_eq!(bal(&k, "441400"), dec("1700"));

    // A line number outside the journal is refused.
    let j3 = journal("JE", d(2026, 12, 5), "INR", vec![jl("441400", None, "1"), jl("111400", None, "-1")]);
    assert!(matches!(
        refuse(&mut k, &gl(GlRequest::MaterialEntry(MaterialEntry { journal: j3, materials: vec![m(3, "1")] }))),
        Rejection::GlInvalid(_)
    ));
}

/// GL-170: inflation adjustment by price index (index Apr 2026 = 100, Jul = 110, Dec = 121,
/// Mar 2027 = 133.1). Plant 140710 bought for 10,00,000 on 10 Apr and 5,00,000 on 5 Jul.
/// 31 Dec: 10,00,000 x 121/100 + 5,00,000 x 121/110 = 17,60,000 -> adjustment 2,60,000.
/// 31 Mar: 13,31,000 + 6,05,000 = 19,36,000 less 15,00,000 less 2,60,000 already posted ->
/// 1,76,000. A repeated run has nothing to post.
#[test]
fn gl_170_inflation_adjustment_by_price_index() {
    use ledger_kernel::gl::inflation::{InflationAccount, InflationRun, InflationSettings};
    let mut k = kernel();
    k.config.accounts.insert(s("896500"), Account { pl_type: Some(s("X")), ..Account::new("Inflation result", AccountKind::Gl, false) });
    k.config.gl.inflation = Some(InflationSettings {
        doc_type: s("JE"),
        index: [("2026-04", "100"), ("2026-07", "110"), ("2026-12", "121"), ("2027-03", "133.1")].into_iter().map(|(m, x)| (s(m), dec(x))).collect(),
        accounts: vec![InflationAccount { account: s("140710"), adjustment: None, result: s("896500") }],
    });
    ok(&mut k, &plain(simple("JE", d(2026, 4, 10), "140710", "111400", "1000000")));
    ok(&mut k, &plain(simple("JE", d(2026, 7, 5), "140710", "111400", "500000")));
    let run = |key| gl(GlRequest::Inflation(InflationRun { key_date: key }));
    let a = ok(&mut k, &run(d(2026, 12, 31)));
    let got: Vec<(String, Decimal)> = a.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(got, vec![(s("140710"), dec("260000")), (s("896500"), dec("-260000"))]);
    assert_eq!(a.reverse_on, None);
    ok(&mut k, &run(MAR31));
    assert_eq!(bal(&k, "140710"), dec("1936000"));
    assert_eq!(bal(&k, "896500"), dec("-436000"));
    assert!(matches!(refuse(&mut k, &run(MAR31)), Rejection::NothingToChange));
}
