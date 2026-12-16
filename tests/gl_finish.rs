//! General-ledger extension, closing rows: provisions created, used and released (GL-076,
//! the general-ledger spec).

mod gl_common;

use gl_common::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const DEC31: Date = Date::new(2026, 12, 31);
const JAN20: Date = Date::new(2027, 1, 20);
const MAR31: Date = Date::new(2027, 3, 31);

/// The provision and its expense account (standard sample chart: 498100 provision for warranty
/// claims, 777200 warranty expense).
fn provision_accounts(k: &mut Kernel) {
    k.config.accounts.insert(s("498100"), Account::new("Provision for warranty claims", AccountKind::Gl, false));
    k.config.accounts.insert(s("777200"), Account { pl_type: Some(s("X")), ..Account::new("Warranty expense", AccountKind::Gl, false) });
}

/// GL-076: a provision is created, used and the unused rest released, each by an ordinary
/// journal with exact postings in document, company (INR) and group (USD) currency. USD -> INR
/// is 85 from 10 Dec 2026, so the group amount of an INR line is the INR amount / 85:
///
/// - 31 Dec, create the warranty provision of 1,50,000: Dr 777200 / Cr 498100;
///   group 1,50,000 / 85 = 1,764.705... -> 1,764.71.
/// - 20 Jan, repairs of 40,000 paid from the bank against the provision: Dr 498100 / Cr 111400;
///   group 40,000 / 85 = 470.588... -> 470.59.
/// - 31 Mar, release of the unused 1,10,000 (1,50,000 - 40,000): Dr 498100 / Cr 777200;
///   group 1,10,000 / 85 = 1,294.117... -> 1,294.12.
///
/// The provision ends at zero in both currencies (1,764.71 - 470.59 - 1,294.12 = 0); the expense
/// left is 40,000 INR and 1,764.71 - 1,294.12 = 470.59 USD, the repairs actually paid.
///
/// A second provision in USD (a claim of a foreign customer, 2,000 USD on 31 Dec at 85 =
/// 1,70,000 INR, group 2,000 USD because the group currency is the document currency) is used
/// in full on 20 Jan from the USD bank account 117010 (2,000 USD at 85 = 1,70,000 INR).
#[test]
fn gl_076_provision_create_use_release() {
    let mut k = kernel();
    provision_accounts(&mut k);

    let create = ok(&mut k, &plain(simple("JE", DEC31, "777200", "498100", "150000")));
    assert_eq!(lines(&create), vec![l("777200", "150000", "150000", "1764.71"), l("498100", "-150000", "-150000", "-1764.71")]);
    balanced(&create);

    let used = ok(&mut k, &plain(simple("JE", JAN20, "498100", "111400", "40000")));
    assert_eq!(lines(&used), vec![l("498100", "40000", "40000", "470.59"), l("111400", "-40000", "-40000", "-470.59")]);
    balanced(&used);

    let release = ok(&mut k, &plain(simple("JE", MAR31, "498100", "777200", "110000")));
    assert_eq!(lines(&release), vec![l("498100", "110000", "110000", "1294.12"), l("777200", "-110000", "-110000", "-1294.12")]);
    balanced(&release);
    assert_eq!((release.fiscal_year, release.period), (2026, 12));

    assert_eq!((bal(&k, "498100"), gbal(&k, "498100")), (Decimal::ZERO, Decimal::ZERO));
    assert_eq!((bal(&k, "777200"), gbal(&k, "777200")), (dec("40000"), dec("470.59")));
    assert_eq!((bal(&k, "111400"), gbal(&k, "111400")), (dec("-40000"), dec("-470.59")));

    // The provision in USD.
    let usd = ok(&mut k, &plain(journal("JE", DEC31, "USD", vec![jl("777200", None, "2000"), jl("498100", None, "-2000")])));
    assert_eq!(lines(&usd), vec![l("777200", "2000", "170000", "2000"), l("498100", "-2000", "-170000", "-2000")]);
    balanced(&usd);
    let paid = ok(&mut k, &plain(journal("JE", JAN20, "USD", vec![jl("498100", None, "2000"), jl("117010", None, "-2000")])));
    assert_eq!(lines(&paid), vec![l("498100", "2000", "170000", "2000"), l("117010", "-2000", "-170000", "-2000")]);
    balanced(&paid);
    assert_eq!((bal(&k, "498100"), gbal(&k, "498100"), cbal(&k, "498100", "USD")), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    assert_eq!((bal(&k, "777200"), gbal(&k, "777200")), (dec("210000"), dec("2470.59")));
}
