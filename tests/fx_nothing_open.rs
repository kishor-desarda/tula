//! Foreign-currency valuation of an item-managed account that has no valuation accounts: with
//! nothing open at the key date there is nothing to value (the run plans every account and
//! currency it saw posted, so a payroll payables account whose items were all paid must not stop
//! the run); with an item open the missing valuation accounts are still reported.
//!
//! Found by the sample company's year with every module (compliance/india/tests/
//! company_year_modules.rs): the month-end run planned the employees' account in company
//! currency, whose salaries had all been paid, and was refused for missing valuation accounts.

use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;

fn s(x: &str) -> String {
    x.to_string()
}

fn kernel() -> Kernel {
    let mut c = sample::config();
    c.accounts.insert(s("227200"), Account::new("Employees (reconciliation)", AccountKind::Vendor, false));
    c.partners.insert(
        s("E-1"),
        Partner {
            name: s("Employee one"),
            kind: AccountKind::Vendor,
            account: Some(s("227200")),
            tolerance_group: None,
            payment_terms: None,
            bank_account: None,
            credit: None,
            interest: None,
        },
    );
    Kernel::new(c)
}

fn value(account: &str, key: Date) -> Request {
    Request::FxValuation(FxValuation {
        method: s("INDAS"),
        key_date: key,
        posting_date: None,
        reversal_date: None,
        account: s(account),
        currency: s("INR"),
    })
}

/// Salary 50,000 to employee one on 30 April, paid the same day: at 30 April nothing is open on
/// 227200, so the valuation has nothing to value. A salary of 52,000 on 31 May stays open: the
/// valuation at 31 May needs valuation accounts and says so.
#[test]
fn fx_valuation_of_an_account_with_nothing_open_has_nothing_to_value() {
    let mut k = kernel();
    let apr30 = Date::new(2026, 4, 30);
    let sal = k.execute(&sample::journal("JE", apr30, "INR", &[("600500", None, "50000"), ("227200", Some("E-1"), "-50000")])).unwrap();
    let item = sal.lines.iter().find(|l| l.account == "227200").map(|l| ItemRef { document: sal.number.clone(), line: l.no }).unwrap();
    let pay = Clearing {
        date: apr30,
        doc_type: s("PY"),
        currency: s("INR"),
        account: s("227200"),
        partner: Some(s("E-1")),
        items: vec![item],
        bank: Some((s("111400"), dec("50000"))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    };
    k.execute(&Request::Clearing(pay)).unwrap();
    // The run plans the account (it saw it posted), and the valuation has nothing to value.
    let run = closing::FxRun {
        method: s("INDAS"),
        key_date: apr30,
        posting_date: None,
        reversal_date: None,
        customers: true,
        vendors: true,
        gl_items: false,
        balances: false,
    };
    assert!(closing::fx_plan(&k.config, &k.state, &run).contains(&value("227200", apr30)));
    assert_eq!(k.execute(&value("227200", apr30)).err(), Some(Rejection::NothingToValue));

    let may31 = Date::new(2026, 5, 31);
    k.execute(&sample::journal("JE", may31, "INR", &[("600500", None, "52000"), ("227200", Some("E-1"), "-52000")])).unwrap();
    assert_eq!(k.execute(&value("227200", may31)).err(), Some(Rejection::NoFxAccounts { account: s("227200"), currency: s("INR") }));
    check::audit(&k.config, &k.state).unwrap();
}
