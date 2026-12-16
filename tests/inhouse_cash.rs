//! In-house cash (the in-house cash spec): PM01 is the group's in-house bank; PM02 and
//! PM03 hold current accounts with it (INR, and PM02 also USD). Member side 276400 "Current
//! account at in-house bank", bank side 276600 "Current accounts of group companies"; interest
//! 820800 / 821600 on both sides. Amounts worked out by hand in each test.

mod group_common;

use group_common::*;
use ledger_kernel::group::*;
use ledger_kernel::inhouse::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const MEMBER_CA: &str = "276400";
const BANK_CA: &str = "276600";

fn with_inhouse_accounts(mut c: Config, partners: &[(&str, &str, AccountKind)]) -> Config {
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    c.accounts.insert(s(MEMBER_CA), gl("Current account at in-house bank"));
    c.accounts.insert(s(BANK_CA), gl("Current accounts of group companies (in-house bank)"));
    c.accounts.insert(s("820800"), pl("Interest income"));
    c.accounts.insert(s("821600"), pl("Interest expense"));
    for (id, company, kind) in partners {
        let account = if *kind == AccountKind::Vendor { "220900" } else { "180300" };
        c.partners.insert(
            s(id),
            Partner {
                name: format!("{company} (group company)"),
                kind: *kind,
                account: Some(s(account)),
                tolerance_group: None,
                payment_terms: Some(s("N30")),
                bank_account: None,
                credit: None,
                interest: None,
            },
        );
        c.gl.trading_partners.insert(s(id), s(company));
    }
    c
}

/// The group: in-house bank PM01, members PM02 (buys from PM03: vendor V-PM03) and PM03
/// (customer C-PM02). Current accounts: pair accounts member -> bank 276400 and bank ->
/// member 276600, receivable and payable alike.
fn group3() -> Group {
    let mut gc = group_config();
    gc.companies.insert(s("PM03"), CompanySettings::default());
    gc.billing.clear();
    let pair = |c: &str, p: &str, acc: &str| PairAccounts {
        company: s(c),
        partner_company: s(p),
        receivable: s(acc),
        payable: s(acc),
        receivable_partner: None,
        payable_partner: None,
    };
    gc.clearing =
        vec![pair("PM02", "PM01", MEMBER_CA), pair("PM03", "PM01", MEMBER_CA), pair("PM01", "PM02", BANK_CA), pair("PM01", "PM03", BANK_CA)];
    let pm01 = with_inhouse_accounts(company("PM01", "PM02", None), &[]);
    let pm02 = with_inhouse_accounts(company("PM02", "PM01", None), &[("V-PM03", "PM03", AccountKind::Vendor)]);
    let pm03 = with_inhouse_accounts(company("PM03", "PM01", None), &[("C-PM02", "PM02", AccountKind::Customer)]);
    Group::new(gc, vec![Kernel::new(pm01), Kernel::new(pm02), Kernel::new(pm03)])
}

fn interest_accounts() -> Option<InterestAccounts> {
    Some(InterestAccounts { bank_expense: s("821600"), bank_income: s("820800"), member_income: s("820800"), member_expense: s("821600") })
}

fn account(id: &str, member: &str, currency: &str, credit: &str, debit: &str, basis: u32) -> CurrentAccount {
    CurrentAccount {
        id: s(id),
        member: s(member),
        currency: s(currency),
        rates: vec![RateStep { from: d(2026, 4, 1), credit: dec(credit), debit: dec(debit) }],
        day_basis: basis,
        interest: interest_accounts(),
    }
}

/// PM02 INR: 6 % credit, 9 % debit; PM02 USD: 3 % / 5 % on a 360-day year; PM03 INR as PM02.
fn ihb() -> InHouseBank {
    InHouseBank {
        bank_company: s("PM01"),
        bank_account: s("111400"),
        doc_type: None,
        accounts: vec![
            account("PM02-INR", "PM02", "INR", "6", "9", 365),
            account("PM02-USD", "PM02", "USD", "3", "5", 360),
            account("PM03-INR", "PM03", "INR", "6", "9", 365),
        ],
    }
}

fn vendor_invoice(g: &mut Group, company: &str, vendor: &str, date: Date, amount: &str) -> Document {
    let v = JournalLine { terms: Some(s("N30")), ..jl("220900", Some(vendor), &format!("-{amount}")) };
    ok(g, |g| g.execute(company, &jr("JE", date, vec![v, jl("600500", None, amount)])))
}

fn deposit(id: &str, date: Date, amount: &str) -> Transfer {
    Transfer { date, account: s(id), member_bank: s("111400"), amount: dec(amount), text: s("Cash concentration"), reference: None }
}

fn pay_vendor(member: &str, item: ItemRef, date: Date, amount: &str) -> OnBehalf {
    OnBehalf {
        date,
        currency: s("INR"),
        member: s(member),
        account: s("220900"),
        partner: Some(s("V-1")),
        items: vec![item],
        amount: dec(amount),
        mode: ClearingMode::Full,
        doc_type: s("PY"),
        reason: None,
        text: s("Payment by the in-house bank"),
        reference: None,
    }
}

/// INH-001, 002, 004, 005: PM02 deposits 10,00,000 on 1 November (bank: Dr bank / Cr 276600;
/// member: Dr 276400 / Cr bank) and the in-house bank pays its vendor invoice of 3,00,000 on 20
/// November (member: Dr vendor / Cr 276400; bank: Dr 276600 / Cr bank). Interest 1-30
/// November at 6 % on 365 days: 19 days x 10,00,000 + 11 days x 7,00,000 = 2,67,00,000 day
/// sums x 6 / 36,500 = 4,389.04 (4,389.0410...). Posted on 30 November: bank Dr interest
/// expense / Cr 276600; member Dr 276400 / Cr interest income. Statement: opening 0, +10,00,000,
/// -3,00,000, +4,389.04, closing 7,04,389.04, agreeing with the member's books.
#[test]
fn inh_001_002_004_005_deposit_payment_on_behalf_interest_and_statement() {
    let mut g = group3();
    let bank = ihb();
    let docs = ok(&mut g, |g| bank.transfer(g, &deposit("PM02-INR", d(2026, 11, 1), "1000000")));
    assert_eq!(lines(doc_of(&docs, "PM01", 0)), vec![row("111400", None, None, "1000000.00"), row(BANK_CA, None, Some("PM02"), "-1000000.00")]);
    assert_eq!(lines(doc_of(&docs, "PM02", 0)), vec![row("111400", None, None, "-1000000.00"), row(MEMBER_CA, None, Some("PM01"), "1000000.00")]);

    let inv = vendor_invoice(&mut g, "PM02", "V-1", d(2026, 11, 10), "300000");
    let item = ItemRef { document: inv.number.clone(), line: 1 };
    let docs = ok(&mut g, |g| bank.on_behalf(g, &pay_vendor("PM02", item.clone(), d(2026, 11, 20), "300000")));
    assert_eq!(
        lines(doc_of(&docs, "PM02", 0)),
        vec![row(MEMBER_CA, None, Some("PM01"), "-300000.00"), row("220900", Some("V-1"), None, "300000.00")]
    );
    assert_eq!(lines(doc_of(&docs, "PM01", 0)), vec![row("111400", None, None, "-300000.00"), row(BANK_CA, None, Some("PM02"), "300000.00")]);
    assert!(!g.companies["PM02"].state.open.contains(&item));
    assert_eq!(bank.balance(&g, "PM02-INR", d(2026, 11, 20)).unwrap_or_default(), dec("700000"));

    let calc = bank.calculate(&g, "PM02-INR", d(2026, 11, 1), d(2026, 11, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(calc, InterestCalc { credit: dec("4389.04"), debit: Decimal::ZERO, credit_numbers: dec("26700000"), debit_numbers: Decimal::ZERO });
    let run = InterestRun { account: s("PM02-INR"), from: d(2026, 11, 1), to: d(2026, 11, 30), date: d(2026, 11, 30) };
    let docs = ok(&mut g, |g| bank.post_interest(g, &run));
    assert_eq!(lines(doc_of(&docs, "PM01", 0)), vec![row("821600", None, Some("PM02"), "4389.04"), row(BANK_CA, None, Some("PM02"), "-4389.04")]);
    assert_eq!(lines(doc_of(&docs, "PM02", 0)), vec![row("820800", None, Some("PM01"), "-4389.04"), row(MEMBER_CA, None, Some("PM01"), "4389.04")]);
    assert_eq!(doc_of(&docs, "PM01", 0).reference.as_deref(), Some("INT PM02-INR 2026-11-30"));
    assert_eq!(bank.interest_to(&g, "PM02-INR").unwrap_or_default(), Some(d(2026, 11, 30)));
    // The same days again are refused.
    let again = InterestRun { from: d(2026, 11, 15), ..run.clone() };
    assert_eq!(refused(&mut g, |g| bank.post_interest(g, &again)), GroupRejection::Invalid("interest already posted for part of the period"));

    let st = bank.statement(&g, "PM02-INR", d(2026, 11, 1), d(2026, 11, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(st.opening, Decimal::ZERO);
    assert_eq!(
        st.rows.iter().map(|r| (r.date, r.amount, r.balance, r.interest)).collect::<Vec<_>>(),
        vec![
            (d(2026, 11, 1), dec("1000000"), dec("1000000"), false),
            (d(2026, 11, 20), dec("-300000"), dec("700000"), false),
            (d(2026, 11, 30), dec("4389.04"), dec("704389.04"), true),
        ]
    );
    assert_eq!((st.closing, st.interest, st.member_books, st.difference), (dec("704389.04"), dec("4389.04"), dec("704389.04"), Decimal::ZERO));
    assert!(st.rows.iter().all(|r| r.transaction.is_some()));
    assert!(g.reconcile(d(2026, 11, 30)).iter().all(|p| p.differences().is_empty()));

    // Reversing the interest transaction allows the run again.
    let t = link(doc_of(&docs, "PM01", 0)).transaction.clone();
    ok(&mut g, |g| g.reverse(&t, d(2026, 11, 30), "01"));
    assert_eq!(bank.interest_to(&g, "PM02-INR").unwrap_or_default(), None);
    ok(&mut g, |g| bank.post_interest(g, &run));
}

/// INH-004 debit interest: the in-house bank pays 1,00,000 for PM03 on 21 November with
/// nothing deposited, so PM03 owes 1,00,000 for 10 days (21-30 November) at 9 %: 10,00,000
/// day sums x 9 / 36,500 = 246.58 (246.5753...). Bank Dr 276600 / Cr interest income; PM03
/// Dr interest expense / Cr 276400. Closing balance -1,00,246.58 on both sides.
#[test]
fn inh_004_debit_interest_on_an_overdrawn_account() {
    let mut g = group3();
    let bank = ihb();
    let inv = vendor_invoice(&mut g, "PM03", "V-1", d(2026, 11, 10), "100000");
    ok(&mut g, |g| bank.on_behalf(g, &pay_vendor("PM03", ItemRef { document: inv.number.clone(), line: 1 }, d(2026, 11, 21), "100000")));
    let run = InterestRun { account: s("PM03-INR"), from: d(2026, 11, 1), to: d(2026, 11, 30), date: d(2026, 11, 30) };
    let docs = ok(&mut g, |g| bank.post_interest(g, &run));
    assert_eq!(lines(doc_of(&docs, "PM01", 0)), vec![row("820800", None, Some("PM03"), "-246.58"), row(BANK_CA, None, Some("PM03"), "246.58")]);
    assert_eq!(lines(doc_of(&docs, "PM03", 0)), vec![row("821600", None, Some("PM01"), "246.58"), row(MEMBER_CA, None, Some("PM01"), "-246.58")]);
    let st = bank.statement(&g, "PM03-INR", d(2026, 11, 1), d(2026, 11, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.closing, st.interest, st.difference), (dec("-100246.58"), dec("-246.58"), Decimal::ZERO));
}

/// INH-003: PM02 owes PM03 50,000 (PM02 vendor V-PM03, PM03 customer C-PM02); paid on 2
/// December through the in-house bank: PM02 Dr vendor / Cr 276400; PM03 Dr 276400 / Cr
/// customer; bank Dr 276600 (PM02) / Cr 276600 (PM03). No external bank line. Balances: PM02
/// -50,000, PM03 +50,000.
#[test]
fn inh_003_payment_between_members_through_current_accounts() {
    let mut g = group3();
    let bank = ihb();
    let v = JournalLine { terms: Some(s("N30")), ..jl("220900", Some("V-PM03"), "-50000") };
    let pinv = ok(&mut g, |g| g.execute("PM02", &jr("JE", d(2026, 11, 10), vec![v, jl("600500", None, "50000")])));
    let c = JournalLine { terms: Some(s("N30")), ..jl("180300", Some("C-PM02"), "50000") };
    let sinv = ok(&mut g, |g| g.execute("PM03", &jr("JE", d(2026, 11, 10), vec![c, jl("860500", None, "-50000")])));
    let mi = |member: &str, account: &str, partner: &str, doc: &Document| MemberItems {
        member: s(member),
        account: s(account),
        partner: Some(s(partner)),
        items: vec![ItemRef { document: doc.number.clone(), line: 1 }],
        mode: ClearingMode::Full,
        doc_type: s("PY"),
        reason: None,
    };
    let p = InternalPayment {
        date: d(2026, 12, 2),
        currency: s("INR"),
        payer: mi("PM02", "220900", "V-PM03", &pinv),
        payee: mi("PM03", "180300", "C-PM02", &sinv),
        amount: dec("50000"),
        text: s("Internal payment"),
        reference: None,
    };
    let docs = ok(&mut g, |g| bank.internal_payment(g, &p));
    assert_eq!(docs.len(), 3);
    // Lines with a value in the document currency (a group-currency-only exchange difference
    // of the clearings, rate 83 on 10 November against 84 on 2 December, is left out).
    let valued = |doc: &Document| lines(doc).into_iter().filter(|l| !l.3.is_zero()).collect::<Vec<_>>();
    assert_eq!(
        valued(doc_of(&docs, "PM02", 0)),
        vec![row(MEMBER_CA, None, Some("PM01"), "-50000.00"), row("220900", Some("V-PM03"), Some("PM03"), "50000.00")]
    );
    assert_eq!(
        valued(doc_of(&docs, "PM03", 0)),
        vec![row(MEMBER_CA, None, Some("PM01"), "50000.00"), row("180300", Some("C-PM02"), Some("PM02"), "-50000.00")]
    );
    assert_eq!(lines(doc_of(&docs, "PM01", 0)), vec![row(BANK_CA, None, Some("PM02"), "50000.00"), row(BANK_CA, None, Some("PM03"), "-50000.00")]);
    assert_eq!(bank.balance(&g, "PM02-INR", d(2026, 12, 2)).unwrap_or_default(), dec("-50000"));
    assert_eq!(bank.balance(&g, "PM03-INR", d(2026, 12, 2)).unwrap_or_default(), dec("50000"));
    assert_eq!(bal(&g, "PM01", "111400"), Decimal::ZERO);
    for id in ["PM02-INR", "PM03-INR"] {
        let st = bank.statement(&g, id, d(2026, 12, 1), d(2026, 12, 31)).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(st.difference, Decimal::ZERO);
    }
}

/// INH-001, 004 in another currency: PM02 deposits USD 10,000 on 10 November (USD 83 INR:
/// INR 8,30,000) into its USD account; the INR account does not move. Interest 10-30 November
/// at 3 % on a 360-day year: 21 days x 10,000 x 3 / 36,000 = USD 17.50, INR 1,452.50 at 83;
/// group currency USD 17.50.
#[test]
fn inh_004_usd_current_account() {
    let mut g = group3();
    let bank = ihb();
    let tr = Transfer {
        date: d(2026, 11, 10),
        account: s("PM02-USD"),
        member_bank: s("111400"),
        amount: dec("10000"),
        text: String::new(),
        reference: None,
    };
    let docs = ok(&mut g, |g| bank.transfer(g, &tr));
    let pm01 = doc_of(&docs, "PM01", 0);
    assert_eq!(pm01.currency, "USD");
    assert_eq!(
        pm01.lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect::<Vec<_>>(),
        vec![(s("111400"), dec("10000"), dec("830000")), (s(BANK_CA), dec("-10000"), dec("-830000"))]
    );
    assert_eq!(bank.balance(&g, "PM02-INR", d(2026, 11, 30)).unwrap_or_default(), Decimal::ZERO);
    assert_eq!(bank.balance(&g, "PM02-USD", d(2026, 11, 30)).unwrap_or_default(), dec("10000"));
    let run = InterestRun { account: s("PM02-USD"), from: d(2026, 11, 10), to: d(2026, 11, 30), date: d(2026, 11, 30) };
    let docs = ok(&mut g, |g| bank.post_interest(g, &run));
    let m = doc_of(&docs, "PM02", 0);
    assert_eq!(
        m.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect::<Vec<_>>(),
        vec![(s("820800"), dec("-17.50"), dec("-1452.50"), dec("-17.50")), (s(MEMBER_CA), dec("17.50"), dec("1452.50"), dec("17.50"))]
    );
    let st = bank.statement(&g, "PM02-USD", d(2026, 4, 1), d(2027, 3, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((st.closing, st.member_books, st.difference), (dec("10017.50"), dec("10017.50"), Decimal::ZERO));
}

/// Refusals: no account of the member in the currency, unknown account, bank company as a
/// member, missing pair accounts, nothing to transfer; nothing changes.
#[test]
fn inh_refusals() {
    let mut g = group3();
    let bank = ihb();
    let inv = vendor_invoice(&mut g, "PM02", "V-1", d(2026, 11, 10), "1000");
    let mut p = pay_vendor("PM02", ItemRef { document: inv.number.clone(), line: 1 }, d(2026, 11, 20), "1000");
    p.currency = s("EUR");
    assert_eq!(refused(&mut g, |g| bank.on_behalf(g, &p)), GroupRejection::Invalid("no current account of the member in this currency"));
    assert_eq!(refused(&mut g, |g| bank.transfer(g, &deposit("NONE", d(2026, 11, 1), "1"))), GroupRejection::Invalid("unknown current account"));
    assert_eq!(refused(&mut g, |g| bank.transfer(g, &deposit("PM02-INR", d(2026, 11, 1), "0"))), GroupRejection::Invalid("nothing to transfer"));
    let mut wrong = ihb();
    wrong.accounts.push(account("PM01-INR", "PM01", "INR", "1", "1", 365));
    assert_eq!(refused(&mut g, |g| wrong.transfer(g, &deposit("PM02-INR", d(2026, 11, 1), "1"))), GroupRejection::SameCompany(s("PM01")));
    g.config.clearing.retain(|p| p.company != "PM03");
    assert_eq!(
        refused(&mut g, |g| bank.transfer(g, &deposit("PM02-INR", d(2026, 11, 1), "1"))),
        GroupRejection::NoPairAccounts { company: s("PM03"), partner: s("PM01") }
    );
    let no_interest = InterestRun { account: s("PM02-INR"), from: d(2026, 11, 1), to: d(2026, 11, 30), date: d(2026, 11, 30) };
    let mut g = group3();
    assert_eq!(refused(&mut g, |g| bank.post_interest(g, &no_interest)), GroupRejection::Invalid("no interest for the period"));
}
