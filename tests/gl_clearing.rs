//! General-ledger extension, package 4: G/L open items - tolerance profiles per G/L account,
//! difference reasons, clearing with a bank line, residual and partial clearing, realised
//! exchange differences on own accounts, clearing across currencies and on accounts managed
//! in company currency, translation differences, automatic clearing by fields, sort key and
//! open-item valuation (the general-ledger spec WP4).

mod gl_common;

use gl_common::*;
use ledger_kernel::gl::glclear::{self, AutoClearRule, MatchField};
use ledger_kernel::gl::model::*;
use ledger_kernel::gl::runs;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC7: Date = Date::new(2026, 12, 7);
const DEC8: Date = Date::new(2026, 12, 8);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC31: Date = Date::new(2026, 12, 31);
const JAN1: Date = Date::new(2027, 1, 1);

fn tolerance(k: &mut Kernel, loss: &str) {
    k.config.gl.gl_tolerances.insert(s("GLT"), ToleranceGroup { loss_abs: Some(dec(loss)), gain_abs: Some(dec(loss)), ..Default::default() });
    if let Some(a) = k.config.accounts.get_mut("118400") {
        a.tolerance_group = Some(s("GLT"));
    }
}

fn glclear(date: Date, account: &str, items: Vec<ItemRef>, bank: Option<(&str, &str)>, reason: Option<&str>) -> Request {
    gl(GlRequest::Clear(GlClear {
        date,
        doc_type: s("AJ"),
        account: s(account),
        items,
        bank: bank.map(|(b, a)| (s(b), dec(a))),
        user_group: None,
        reason: reason.map(s),
        text: String::new(),
    }))
}

fn clear(date: Date, cur: &str, items: Vec<ItemRef>, bank: Option<&str>, mode: ClearingMode) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("AJ"),
        currency: s(cur),
        account: s("118400"),
        partner: None,
        items,
        bank: bank.map(|a| (s("111400"), dec(a))),
        mode,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

fn usd_item(k: &mut Kernel, date: Date, account: &str, amount: &str) -> Document {
    let neg = format!("-{amount}");
    ok(k, &plain(journal("JE", date, "USD", vec![jl(account, None, amount), jl("111400", None, &neg)])))
}

/// GL-135, GL-136: 118400 sends 2,00,000 and receives 1,99,950; the G/L tolerance profile of the
/// account allows 100, the difference of 50 goes to the reason's own account (bank charges);
/// with a tolerance of 10 the clearing is refused.
#[test]
fn gl_135_gl_tolerance_and_difference_reason() {
    let mut k = kernel();
    tolerance(&mut k, "10");
    let a = ok(&mut k, &plain(simple("JE", DEC5, "118400", "111400", "200000")));
    let b = ok(&mut k, &plain(simple("JE", DEC7, "111400", "118400", "199950")));
    let items = vec![item(&a, 1), item(&b, 2)];
    assert_eq!(
        refuse(&mut k, &glclear(DEC8, "118400", items.clone(), None, Some("BC"))),
        Rejection::OutsideTolerance { difference: dec("50"), limit: dec("10") }
    );
    assert!(
        matches!(refuse(&mut k, &clear(DEC8, "INR", items.clone(), None, ClearingMode::Full)), Rejection::OutsideTolerance { limit, .. } if limit == dec("10"))
    );
    tolerance(&mut k, "100");
    let c = ok(&mut k, &glclear(DEC8, "118400", items, None, Some("BC")));
    let diff = c.lines.iter().find(|l| l.role == LineRole::PaymentDifference).map(|l| (l.account.clone(), l.local, l.reason.clone()));
    assert_eq!(diff, Some((s("621100"), dec("50"), Some(s("BC")))));
    assert_eq!(bal(&k, "118400"), Decimal::ZERO);
    assert!(k.state.open.iter().all(|i| i.document != a.number && i.document != b.number));
    // An unknown G/L tolerance profile is an error, not a silent default.
    if let Some(acc) = k.config.accounts.get_mut("118400") {
        acc.tolerance_group = Some(s("NONE"));
    }
    let x = ok(&mut k, &plain(simple("JE", DEC8, "118400", "111400", "10")));
    let y = ok(&mut k, &plain(simple("JE", DEC8, "111400", "118400", "10")));
    assert_eq!(
        refuse(&mut k, &glclear(DEC8, "118400", vec![item(&x, 1), item(&y, 2)], None, None)),
        Rejection::NoToleranceGroup(s("G/L group 'NONE'"))
    );
}

/// GL-133, GL-134: post with clearing on a G/L account (a bank line settles the item);
/// residual clearing leaves the rest as a new item; partial clearing clears nothing.
#[test]
fn gl_133_clearing_with_bank_line_residual_and_partial() {
    let mut k = kernel();
    let a = ok(&mut k, &plain(simple("JE", DEC5, "118400", "112800", "5000")));
    let c = ok(&mut k, &clear(DEC8, "INR", vec![item(&a, 1)], Some("5000"), ClearingMode::Full));
    assert!(c.lines.iter().any(|l| l.account == "111400" && l.local == dec("5000")));
    assert_eq!(bal(&k, "118400"), Decimal::ZERO);

    let b = ok(&mut k, &plain(simple("JE", DEC5, "118400", "112800", "8000")));
    let r = ok(&mut k, &clear(DEC8, "INR", vec![item(&b, 1)], Some("6000"), ClearingMode::Residual));
    assert!(!k.state.open.contains(&item(&b, 1)));
    let rest: Vec<Decimal> =
        k.state.open.iter().filter(|i| i.document == r.number).filter_map(|i| r.lines.iter().find(|l| l.no == i.line).map(|l| l.local)).collect();
    assert_eq!(rest, vec![dec("2000")], "the residual item");
    assert_eq!(bal(&k, "118400"), dec("2000"));

    let e = ok(&mut k, &plain(simple("JE", DEC5, "118400", "112800", "3000")));
    let p = ok(&mut k, &clear(DEC8, "INR", vec![item(&e, 1)], Some("1000"), ClearingMode::Partial));
    assert!(k.state.open.contains(&item(&e, 1)), "partial: the item stays open");
    assert!(k.state.open.iter().any(|i| i.document == p.number));
    assert_eq!(bal(&k, "118400"), dec("4000"));
}

/// GL-097, GL-191: a USD item on 118400 booked at 84 and settled at 85 - realised gain 1,000
/// on the account's own gain account (or the company-wide one), group value unchanged; the
/// same through the standard clearing in USD.
#[test]
fn gl_097_realised_difference_on_gl_items() {
    let mut k = kernel();
    k.config.accounts.insert(s("230520"), Account { pl_type: Some(s("X")), ..Account::new("Realised gain cash in transit", AccountKind::Gl, true) });
    k.config.accounts.insert(s("230521"), Account { pl_type: Some(s("X")), ..Account::new("Realised loss cash in transit", AccountKind::Gl, true) });
    let a = usd_item(&mut k, DEC1, "118400", "1000");
    let c = ok(&mut k, &glclear(DEC12, "118400", vec![item(&a, 1)], Some(("111400", "85000")), None));
    assert_eq!(lines(&c), vec![l("118400", "-1000", "-84000", "-1000"), l("111400", "85000", "85000", "1000"), l("330900", "-1000", "-1000", "0")]);
    assert_eq!(c.lines[0].currency, Some(s("USD")));
    balanced(&c);

    k.config.gl.realised_fx_accounts.push(FxAccountRule {
        account: s("118400"),
        currency: Some(s("USD")),
        adjustment: None,
        gain: s("230520"),
        loss: s("230521"),
    });
    let b = usd_item(&mut k, DEC1, "118400", "1000");
    let c2 = ok(&mut k, &glclear(DEC12, "118400", vec![item(&b, 1)], Some(("111400", "85000")), None));
    assert_eq!(c2.lines[2].account, "230520");
    // The standard clearing in the item currency uses the account's accounts too.
    let e = usd_item(&mut k, DEC1, "118400", "1000");
    let c3 = ok(&mut k, &clear(DEC12, "USD", vec![item(&e, 1)], Some("1000"), ClearingMode::Full));
    let fx: Vec<(String, Decimal)> = c3.lines.iter().filter(|l| l.role == LineRole::ExchangeRealised).map(|l| (l.account.clone(), l.local)).collect();
    assert_eq!(fx, vec![(s("230520"), dec("-1000"))]);
    assert_eq!(bal(&k, "230520"), dec("-2000"));
}

/// GL-137: a USD item and an INR item on 118400 cleared together in company currency; the USD
/// item is valued at today's rate, the difference is realised.
#[test]
fn gl_137_clearing_across_currencies() {
    let mut k = kernel();
    let a = usd_item(&mut k, DEC1, "118400", "1000");
    let b = ok(&mut k, &plain(simple("JE", DEC12, "111400", "118400", "85000")));
    let c = ok(&mut k, &glclear(DEC12, "118400", vec![item(&a, 1), item(&b, 2)], None, None));
    assert_eq!(lines(&c), vec![l("118400", "85000", "85000", "1000"), l("118400", "-1000", "-84000", "-1000"), l("330900", "-1000", "-1000", "0")]);
    balanced(&c);
    assert_eq!((bal(&k, "118400"), gbal(&k, "118400")), (Decimal::ZERO, Decimal::ZERO));
    assert!(k.state.open.is_empty());
    // The standard clearing keeps one currency.
    let x = usd_item(&mut k, DEC1, "118400", "10");
    let y = ok(&mut k, &plain(simple("JE", DEC12, "111400", "118400", "850")));
    assert_eq!(
        refuse(&mut k, &clear(DEC12, "USD", vec![item(&x, 1), item(&y, 2)], None, ClearingMode::Full)),
        Rejection::ItemMismatch { item: item(&y, 2), reason: "other currency" }
    );
}

/// GL-038, GL-098: an account managed in company currency clears at booked amounts (no
/// exchange difference) and is not valued; with translation-difference accounts the group
/// remainder goes there.
#[test]
fn gl_038_local_only_account_and_translation_difference() {
    let mut k = kernel();
    k.config
        .accounts
        .insert(s("109100"), Account { open_items: true, local_only: true, ..Account::new("Clearing in company currency", AccountKind::Gl, false) });
    k.config.accounts.insert(s("331800"), Account { pl_type: Some(s("X")), ..Account::new("Translation difference loss", AccountKind::Gl, true) });
    k.config.accounts.insert(s("332100"), Account { pl_type: Some(s("X")), ..Account::new("Translation difference gain", AccountKind::Gl, true) });
    k.config.fx_accounts.push(FxAccountRule { account: s("109100"), currency: None, adjustment: None, gain: s("331500"), loss: s("331200") });
    let a = usd_item(&mut k, DEC1, "109100", "1000");
    let b = ok(&mut k, &plain(simple("JE", DEC12, "111400", "109100", "84000")));
    let valuation = Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: DEC31,
        posting_date: None,
        reversal_date: None,
        account: s("109100"),
        currency: s("USD"),
    });
    assert_eq!(refuse(&mut k, &valuation), Rejection::NothingToValue);
    let c = ok(&mut k, &glclear(DEC12, "109100", vec![item(&a, 1), item(&b, 2)], None, None));
    assert!(c.lines.iter().all(|l| l.local.is_zero() || l.role == LineRole::Clearing), "no realised difference");
    // Group: 1,000.00 against 84,000 / 85 = 988.24 - a group-currency loss of 11.76.
    let rem: Vec<L> = c.lines.iter().filter(|l| l.role == LineRole::ExchangeRealised).map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    assert_eq!(rem, vec![l("330600", "0", "0", "11.76")]);
    assert_eq!((bal(&k, "109100"), gbal(&k, "109100")), (Decimal::ZERO, Decimal::ZERO));

    // Same clearing with translation-difference accounts and on 118400 with the company
    // option "no exchange difference when clearing in company currency".
    k.config.gl.translation_difference = Some(GainLoss { gain: s("332100"), loss: s("331800") });
    k.config.gl.no_exchange_difference_local_clearing = true;
    let x = usd_item(&mut k, DEC1, "118400", "1000");
    let y = ok(&mut k, &plain(simple("JE", DEC12, "111400", "118400", "84000")));
    let c = ok(&mut k, &glclear(DEC12, "118400", vec![item(&x, 1), item(&y, 2)], None, None));
    let fx: Vec<L> = c.lines.iter().filter(|l| l.role == LineRole::ExchangeRealised).map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    assert_eq!(fx, vec![l("331800", "0", "0", "11.76")]);
    balanced(&c);
}

/// GL-139: automatic clearing by line fields: items with the same assignment that net to zero
/// clear together; a rule with more than five fields is reported.
#[test]
fn gl_139_automatic_clearing_by_fields() {
    let mut k = kernel();
    let with_assignment = |date: Date, debit: &str, credit: &str, amount: &str, asg: &str| {
        let mut j = simple("JE", date, debit, credit, amount);
        for l in &mut j.lines {
            if l.account == "118400" {
                l.assignment = Some(s(asg));
            }
        }
        plain(j)
    };
    let a = ok(&mut k, &with_assignment(DEC5, "118400", "111400", "5000", "CHQ-1"));
    let b = ok(&mut k, &with_assignment(DEC7, "111400", "118400", "5000", "CHQ-1"));
    let c = ok(&mut k, &with_assignment(DEC7, "118400", "111400", "3000", "CHQ-2"));
    let rule = AutoClearRule { from_account: s("118400"), to_account: s("121197"), fields: vec![MatchField::Assignment], local_currency: false };
    let (plan, problems) = glclear::auto_clear_plan(&k.config, &k.state, std::slice::from_ref(&rule), DEC8, "AJ");
    assert!(problems.is_empty());
    assert_eq!(plan.len(), 1);
    let run = runs::execute_run(&mut k, &plan, &ctx("BATCH"));
    assert!(run[0].result.is_ok());
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert!(!k.state.open.contains(&item(&a, 1)) && !k.state.open.contains(&item(&b, 2)));
    assert!(k.state.open.contains(&item(&c, 1)));
    let six = AutoClearRule {
        fields: vec![
            MatchField::Assignment,
            MatchField::Reference,
            MatchField::Text,
            MatchField::CostCenter,
            MatchField::Partner,
            MatchField::DocType,
        ],
        ..rule
    };
    let (plan, problems) = glclear::auto_clear_plan(&k.config, &k.state, &[six], DEC8, "AJ");
    assert!(plan.is_empty());
    assert_eq!(problems, vec![s("rule 118400-121197: at most five fields")]);
    // In company currency across currencies (accounts kept at booked values).
    ok(&mut k, &rev(DEC7, &c.number, "01"));
    k.config.gl.no_exchange_difference_local_clearing = true;
    let x = usd_item(&mut k, DEC1, "118400", "1000");
    let y = ok(&mut k, &plain(simple("JE", DEC12, "111400", "118400", "84000")));
    let local = AutoClearRule { from_account: s("118400"), to_account: s("118400"), fields: vec![], local_currency: true };
    let (plan, _) = glclear::auto_clear_plan(&k.config, &k.state, &[local], DEC12, "AJ");
    let run = runs::execute_run(&mut k, &plan, &ctx("BATCH"));
    assert!(run.iter().all(|r| r.result.is_ok()), "{run:?}");
    assert!(!k.state.open.contains(&item(&x, 1)) && !k.state.open.contains(&item(&y, 2)));
}

/// GL-037: the assignment is filled from the account's sort key.
#[test]
fn gl_037_sort_key() {
    let mut k = kernel();
    let key = |k: &mut Kernel, sk: SortKey| {
        if let Some(a) = k.config.accounts.get_mut("118400") {
            a.sort_key = Some(sk);
        }
    };
    key(&mut k, SortKey::DocumentNumber);
    let a = ok(&mut k, &plain(simple("JE", DEC5, "118400", "111400", "10")));
    assert_eq!(a.lines[0].assignment, Some(a.number.clone()));
    assert_eq!(a.lines[1].assignment, None);
    key(&mut k, SortKey::PostingDate);
    assert_eq!(ok(&mut k, &plain(simple("JE", DEC5, "118400", "111400", "10"))).lines[0].assignment, Some(s("20261205")));
    key(&mut k, SortKey::DocumentDate);
    let e = Entry { document_date: Some(DEC1), ..Entry::new(simple("JE", DEC5, "118400", "111400", "10")) };
    assert_eq!(ok(&mut k, &entry(e)).lines[0].assignment, Some(s("20261201")));
    key(&mut k, SortKey::Reference);
    let mut j = simple("JE", DEC5, "118400", "111400", "10");
    j.reference = Some(s("UTR-123"));
    j.lines[0].assignment = None;
    assert_eq!(ok(&mut k, &plain(j)).lines[0].assignment, Some(s("UTR-123")));
    // A typed assignment wins.
    let mut j = simple("JE", DEC5, "118400", "111400", "10");
    j.lines[0].assignment = Some(s("MINE"));
    assert_eq!(ok(&mut k, &plain(j)).lines[0].assignment, Some(s("MINE")));
}

/// GL-142: open-item valuation of a G/L open-item account (USD item at 84, closing rate 85):
/// unrealised gain 1,000 on the adjustment account, reversed on the planned date.
#[test]
fn gl_142_valuation_of_gl_open_items() {
    let mut k = kernel();
    k.config.accounts.insert(s("109090"), Account::new("Cash in transit: valuation", AccountKind::Gl, true));
    k.config.fx_accounts.push(FxAccountRule {
        account: s("118400"),
        currency: None,
        adjustment: Some(s("109090")),
        gain: s("331500"),
        loss: s("331200"),
    });
    usd_item(&mut k, DEC1, "118400", "1000");
    let v = ok(
        &mut k,
        &Request::FxValuation(FxValuation {
            method: s("INDAS"),
            key_date: DEC31,
            posting_date: None,
            reversal_date: None,
            account: s("118400"),
            currency: s("USD"),
        }),
    );
    assert_eq!(bal(&k, "331500"), dec("-1000"));
    assert_eq!(bal(&k, "109090"), dec("1000"));
    assert_eq!(v.reverse_on, Some(JAN1));
    let rv = {
        let plan = runs::accrual_reversals(&k.state, JAN1, "02");
        runs::execute_run(&mut k, &plan, &ctx("ACCT"))
    };
    assert!(rv.iter().all(|r| r.result.is_ok()));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bal(&k, "109090"), Decimal::ZERO);
}
