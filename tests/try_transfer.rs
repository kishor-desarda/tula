//! Treasury: bank-to-bank transfers with cash in transit (TRY-010,
//! the treasury spec).

mod try_common;

use ledger_kernel::sample::dec;
use ledger_kernel::treasury::cash;
use ledger_kernel::treasury::transfer::{self, TransferIn, TransferOut};
use ledger_kernel::treasury::BankAccountInfo;
use ledger_kernel::*;
use rust_decimal::Decimal;
use try_common::*;

type L = (String, Decimal, Decimal, Decimal);

/// (account, document, company, group amount) of every line, sorted.
fn lines3(doc: &Document) -> Vec<L> {
    let mut v: Vec<L> = doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect();
    v.sort();
    v
}

fn l3(account: &str, doc: &str, local: &str, group: &str) -> L {
    (s(account), dec(doc), dec(local), dec(group))
}

/// 118400 cash in transit (open items) is a clearing account of the receiving bank 112800.
fn setup(k: &mut Kernel) {
    k.config.accounts.insert(s("118400"), Account { open_items: true, ..Account::new("Cash in transit", AccountKind::Gl, false) });
    k.config.treasury.bank_accounts.insert(s("112800"), BankAccountInfo { clearing_accounts: vec![s("118400")], ..Default::default() });
}

fn out(id: &str, date: Date, from: &str, cur: &str, amount: &str) -> TransferOut {
    TransferOut { id: s(id), date, from_bank: s(from), transit: s("118400"), currency: s(cur), amount: dec(amount) }
}

fn inn(id: &str, date: Date, amount: &str) -> TransferIn {
    TransferIn { id: s(id), date, transit: s("118400"), to_bank: s("112800"), amount: dec(amount) }
}

fn post_send(k: &mut Kernel, x: TransferOut) -> Document {
    let r = transfer::send(&k.config, &x).unwrap();
    ok(k, &r)
}

fn post_receive(k: &mut Kernel, x: TransferIn) -> Document {
    let r = transfer::receive(&k.config, &k.state, &x).unwrap();
    ok(k, &r)
}

/// TRY-010, same currency: 5,00,000 leaves bank 111400 on 1 Jun and reaches 112800 on 2 Jun.
/// USD -> INR is 83 (group currency USD): 5,00,000 / 83 = 6,024.096... -> 6,024.10.
///
/// - 1 Jun: Dr 118400 5,00,000 / Cr 111400 5,00,000 (group 6,024.10 each), an open item on
///   118400 marked T-1; the cash position of 112800 shows it as expected: balance 0, expected
///   5,00,000, projected 5,00,000.
/// - 2 Jun: the transit item is cleared against 112800: Dr 112800 5,00,000 / Cr 118400
///   5,00,000 (group 6,024.10); 118400 ends at zero, 112800 at 5,00,000 with nothing expected.
/// - Receiving it again is refused: nothing of T-1 is in transit any more.
#[test]
fn try_010_transfer_with_cash_in_transit() {
    let mut k = kernel();
    setup(&mut k);
    let jun1 = d(2026, 6, 1);
    let jun2 = d(2026, 6, 2);
    let sent = post_send(&mut k, out("T-1", jun1, "111400", "INR", "500000"));
    assert_eq!(lines3(&sent), vec![l3("111400", "-500000", "-500000", "-6024.10"), l3("118400", "500000", "500000", "6024.10")]);
    assert_eq!(transfer::in_transit(&k.state, "118400", "T-1", jun1).len(), 1);
    let p = cash::cash_position(&k.config, &k.state, jun1);
    assert_eq!((p[0].account.as_str(), p[0].balance, p[0].expected, p[0].projected), ("112800", Decimal::ZERO, dec("500000"), dec("500000")));

    // Not received before it was sent.
    assert!(matches!(transfer::receive(&k.config, &k.state, &inn("T-1", d(2026, 5, 31), "500000")), Err(Rejection::TreasuryInvalid(_))));
    let got = post_receive(&mut k, inn("T-1", jun2, "500000"));
    assert_eq!(lines3(&got), vec![l3("112800", "500000", "500000", "6024.10"), l3("118400", "-500000", "-500000", "-6024.10")]);
    assert_eq!((bal(&k, "118400"), bal(&k, "112800"), bal(&k, "111400")), (Decimal::ZERO, dec("500000"), dec("-500000")));
    assert!(transfer::in_transit(&k.state, "118400", "T-1", jun2).is_empty());
    let p = cash::cash_position(&k.config, &k.state, jun2);
    assert_eq!((p[0].balance, p[0].expected, p[0].projected), (dec("500000"), Decimal::ZERO, dec("500000")));
    assert!(matches!(transfer::receive(&k.config, &k.state, &inn("T-1", jun2, "500000")), Err(Rejection::TreasuryInvalid(_))));
}

/// TRY-010, between currencies: 1,000 USD leave the USD account 117010 on 5 Dec (rate 84:
/// 84,000 INR, group 1,000 USD) and the bank credits 85,000 INR to 112800 on 11 Dec (the rate
/// is 85 from 10 Dec). The transit item is cleared in company currency at what the bank
/// booked, so the exchange gain of 85,000 - 84,000 = 1,000 INR is realised (group: 85,000 / 85
/// = 1,000 USD, no difference):
///
/// - 5 Dec: Dr 118400 1,000 USD / 84,000 INR / 1,000 USD; Cr 117010 the same.
/// - 11 Dec: Dr 112800 85,000 INR (group 1,000); Cr 118400 1,000 USD / 84,000 INR / 1,000 USD;
///   Cr 330900 realised exchange gain 1,000 INR (group 0).
///
/// The receiving account must keep company currency or the items' currency: a USD item cannot
/// be received in a EUR account.
#[test]
fn try_010_transfer_between_currencies_realises_the_difference() {
    let mut k = kernel();
    setup(&mut k);
    let sent = post_send(&mut k, out("T-2", d(2026, 12, 5), "117010", "USD", "1000"));
    assert_eq!(lines3(&sent), vec![l3("117010", "-1000", "-84000", "-1000"), l3("118400", "1000", "84000", "1000")]);
    let got = post_receive(&mut k, inn("T-2", d(2026, 12, 11), "85000"));
    assert_eq!(
        lines3(&got),
        vec![l3("112800", "85000", "85000", "1000"), l3("118400", "-1000", "-84000", "-1000"), l3("330900", "-1000", "-1000", "0")]
    );
    assert_eq!((bal(&k, "118400"), bal(&k, "112800"), bal(&k, "330900")), (Decimal::ZERO, dec("85000"), dec("-1000")));

    let x = post_send(&mut k, out("T-3", d(2026, 12, 12), "117010", "USD", "10"));
    assert_eq!(x.lines.len(), 2);
    if let Some(a) = k.config.accounts.get_mut("112800") {
        a.currency = Some(s("EUR"));
    }
    assert!(matches!(transfer::receive(&k.config, &k.state, &inn("T-3", d(2026, 12, 13), "9")), Err(Rejection::TreasuryInvalid(_))));
}
