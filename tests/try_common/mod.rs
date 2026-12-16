//! Shared helpers of the treasury and lease tests (tests/try_*.rs, tests/lse_*.rs).
//!
//! The sample company (INR, group currency USD; USD -> INR 83 from 1 Apr 2026, 84 from 1 Dec
//! 2026, 85 from 10 Dec 2026) with treasury products, lease accounts and periods open from
//! April 2026 to March 2030.
#![allow(dead_code)]

use ledger_kernel::lease::{LRole, LeaseConfig};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::treasury::{Kind, Product, Role, TreasuryConfig};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

pub fn s(x: &str) -> String {
    x.to_string()
}

pub fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn product(kind: Kind, roles: &[(Role, &str)]) -> Product {
    Product { kind, accounts: roles.iter().map(|(r, a)| (*r, s(a))).collect() }
}

pub fn cfg() -> Config {
    let mut c = sample::config();
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    let pl = |name: &str| Account { pl_type: Some(s("X")), ..Account::new(name, AccountKind::Gl, false) };
    for (no, name) in [
        ("112800", "Bank ICICI current account"),
        ("114200", "Bank SBI cash-credit account"),
        ("140710", "Plant and machinery"),
        ("146300", "Right-of-use assets"),
        ("147010", "Right-of-use assets: accumulated depreciation"),
        ("160610", "Inter-corporate deposits given"),
        ("161200", "Interest accrued on loans given"),
        ("161800", "Withholding tax receivable (loans given)"),
        ("162400", "Fixed deposits with banks"),
        ("163010", "Interest accrued on fixed deposits"),
        ("165400", "Tax deducted at source receivable"),
        ("166010", "Derivative assets"),
        ("167800", "Margin money: letters of credit"),
        ("168400", "Margin money: bank guarantees"),
        ("169010", "Prepaid guarantee commission"),
        ("184800", "Net investment in finance leases"),
        ("340700", "Loans payable"),
        ("341400", "Current maturities of term loans"),
        ("342800", "Interest accrued on borrowings"),
        ("343500", "Withholding tax payable on interest"),
        ("344200", "Derivative liabilities"),
        ("344900", "Acceptances under letters of credit"),
        ("346300", "Export bills negotiated with recourse"),
        ("347000", "Lease liabilities"),
        ("347700", "Lease liabilities: current"),
        ("348400", "Restoration provision"),
        ("427200", "Lease accruals"),
        ("428400", "Lease prepayments and incentives clearing"),
        ("491800", "Cash-flow hedge reserve"),
        ("496300", "Deferred grant on below-market loans"),
        ("163600", "Commercial paper and treasury bills"),
        ("164200", "Mutual fund units at cost"),
        ("164800", "Mutual fund units: fair-value adjustment"),
        ("166600", "Interest accrued on swaps"),
        ("167200", "Firm commitments: fair-value hedge adjustment"),
        ("185400", "Security deposits paid"),
    ] {
        c.accounts.insert(s(no), gl(name));
    }
    c.accounts.insert(s("117010"), Account { currency: Some(s("USD")), ..gl("EEFC bank account (USD)") });
    for (no, name) in [
        ("331800", "Gain on derivatives"),
        ("332100", "Loss on derivatives"),
        ("603500", "Short-term lease expense"),
        ("604000", "Low-value lease expense"),
        ("604500", "Variable lease payments"),
        ("625500", "Bank guarantee commission"),
        ("624400", "Loss on guarantees invoked"),
        ("628800", "Gain or loss on leases"),
        ("641600", "Depreciation"),
        ("801910", "Interest on borrowings"),
        ("803800", "Interest on lease liabilities"),
        ("805700", "Interest on cash credit"),
        ("861010", "Hedge result in revenue"),
        ("862500", "Operating lease income"),
        ("824800", "Interest income on loans given"),
        ("825600", "Interest income on deposits"),
        ("827200", "Finance lease income"),
        ("826400", "Interest income on security deposits"),
        ("332400", "Gain on investments"),
        ("332700", "Loss on investments"),
    ] {
        c.accounts.insert(s(no), pl(name));
    }
    for year in 2027..=2029 {
        for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
            c.periods.push(PeriodRule::new(kind, year, 1, 16));
        }
    }
    use Role::*;
    let products: BTreeMap<String, Product> = [
        (
            "TL",
            product(
                Kind::Loan,
                &[
                    (Principal, "340700"),
                    (Accrued, "342800"),
                    (Interest, "801910"),
                    (Current, "341400"),
                    (Withholding, "343500"),
                    (Charges, "621100"),
                    (Gain, "330900"),
                    (Loss, "330600"),
                    (Inception, "496300"),
                ],
            ),
        ),
        ("ICD", product(Kind::Loan, &[(Principal, "160610"), (Accrued, "161200"), (Interest, "824800"), (Withholding, "161800")])),
        ("FD", product(Kind::Deposit, &[(Principal, "162400"), (Accrued, "163010"), (Interest, "825600"), (Withholding, "165400")])),
        ("CP", product(Kind::Deposit, &[(Principal, "163600"), (Accrued, "163010"), (Interest, "825600"), (Gain, "332400"), (Loss, "332700")])),
        ("MF", product(Kind::Fund, &[(Principal, "164200"), (Asset, "164800"), (Gain, "332400"), (Loss, "332700"), (Charges, "621100")])),
        (
            "IRS",
            product(
                Kind::Swap,
                &[
                    (Accrued, "166600"),
                    (Interest, "801910"),
                    (Asset, "166010"),
                    (Liability, "344200"),
                    (Gain, "331800"),
                    (Loss, "332100"),
                    (Reserve, "491800"),
                ],
            ),
        ),
        (
            "FWD",
            product(
                Kind::Forward,
                &[
                    (Asset, "166010"),
                    (Liability, "344200"),
                    (Gain, "331800"),
                    (Loss, "332100"),
                    (Reserve, "491800"),
                    (Reclass, "861010"),
                    (Charges, "621100"),
                    (HedgedItem, "167200"),
                ],
            ),
        ),
        (
            "LC",
            product(
                Kind::Lc,
                &[
                    (Principal, "167800"),
                    (Charges, "621100"),
                    (Acceptance, "344900"),
                    (Interest, "801910"),
                    (Negotiated, "346300"),
                    (Gain, "330900"),
                    (Loss, "330600"),
                ],
            ),
        ),
        (
            "BG",
            product(Kind::Guarantee, &[(Principal, "168400"), (Prepaid, "169010"), (Commission, "625500"), (Charges, "621100"), (Claim, "624400")]),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (s(k), v))
    .collect();
    c.treasury = TreasuryConfig { products, ..TreasuryConfig::default() };
    let accounts: BTreeMap<LRole, String> = [
        (LRole::Rou, "146300"),
        (LRole::AccumulatedDepreciation, "147010"),
        (LRole::Depreciation, "641600"),
        (LRole::Liability, "347000"),
        (LRole::CurrentLiability, "347700"),
        (LRole::Interest, "803800"),
        (LRole::ShortTermExpense, "603500"),
        (LRole::LowValueExpense, "604000"),
        (LRole::VariableExpense, "604500"),
        (LRole::Accrued, "427200"),
        (LRole::GainLoss, "628800"),
        (LRole::Provision, "348400"),
        (LRole::Receivable, "184800"),
        (LRole::FinanceIncome, "827200"),
        (LRole::LeaseIncome, "862500"),
        (LRole::Underlying, "140710"),
        (LRole::Deposit, "185400"),
        (LRole::DepositIncome, "826400"),
        (LRole::ExchangeDifference, "330600"),
    ]
    .into_iter()
    .map(|(r, a)| (r, s(a)))
    .collect();
    c.lease = LeaseConfig { accounts, low_value_threshold: Some(dec("400000")), ..LeaseConfig::default() };
    c
}

pub fn kernel() -> Kernel {
    Kernel::new(cfg())
}

/// Post, apply and audit.
pub fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// A refusal: returns the rejection and checks that nothing changed.
pub fn refuse(k: &mut Kernel, r: &Request) -> Rejection {
    let before = k.state.clone();
    let e = k.execute(r).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

pub fn tr(r: ledger_kernel::treasury::TreasuryRequest) -> Request {
    Request::Treasury(Box::new(r))
}

pub fn ls(r: ledger_kernel::lease::LeaseRequest) -> Request {
    Request::Lease(Box::new(r))
}

/// (account, document amount, local amount) of each line, in line order.
pub fn lines(doc: &Document) -> Vec<(String, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect()
}

/// Net document-currency amount per account of a document (debit positive), accounts sorted.
pub fn net(doc: &Document) -> BTreeMap<String, Decimal> {
    let mut m: BTreeMap<String, Decimal> = BTreeMap::new();
    for l in &doc.lines {
        *m.entry(l.account.clone()).or_default() += l.doc;
    }
    m.retain(|_, v| !v.is_zero());
    m
}

/// Expected net amounts per account.
pub fn want(x: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    x.iter().map(|(a, v)| (s(a), dec(v))).collect()
}

/// Company-currency balance of an account over all documents.
pub fn bal(k: &Kernel, account: &str) -> Decimal {
    k.state.documents.values().flat_map(|d| d.lines.iter()).filter(|l| l.account == account).map(|l| l.local).sum()
}

/// Document-currency balance of an account over all documents.
pub fn bal_doc(k: &Kernel, account: &str) -> Decimal {
    k.state.documents.values().flat_map(|d| d.lines.iter()).filter(|l| l.account == account).map(|l| l.doc).sum()
}

pub fn reverse(date: Date, number: &str) -> Request {
    sample::reverse(date, number)
}
