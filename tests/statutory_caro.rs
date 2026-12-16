//! Statutory, part 2 of the registers: supplier MSME classification, disputed dues,
//! quarterly statements to banks, loans and guarantees given, defaults in repayment of
//! borrowings (the statutory spec STA-080, 091, 094, 095, 096).

mod tax_common;
use ledger_kernel::sample::dec;
use ledger_kernel::statutory::registers::*;
use ledger_kernel::statutory::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use tax_common::*;

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn post(k: &mut Kernel, date: Date, dr: (&str, Option<&str>), cr: (&str, Option<&str>), amt: &str) {
    let neg = format!("-{amt}");
    ok(k, &jr("JE", date, "INR", &[(dr.0, dr.1, amt, None), (cr.0, cr.1, &neg, None)]));
}

/// The registers read the ledger, not the tax engine: these postings carry no tax code, so the
/// accounts they touch are kept outside the tax categories of the shared tax fixture (which
/// requires a code on revenue and office expenses).
fn ledger_only(k: &mut Kernel, accounts: &[&str]) {
    for a in accounts {
        k.config.tax.accounts.remove(*a);
    }
}

/// Opens fiscal year 2025 (balances brought forward are posted in March 2026) with a group
/// currency rate valid from its start.
fn open_previous_year(k: &mut Kernel) {
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2025, 1, 16));
    }
    let usd = k.config.rates.iter().find(|r| r.from == "USD" && r.to == "INR").cloned();
    if let Some(r) = usd {
        k.config.rates.push(Rate { valid_from: Date::new(2025, 4, 1), ..r });
    }
}

fn gl(k: &mut Kernel, no: &str, name: &str) {
    k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
}

/// STA-080: V-1 micro with registration and 30 days agreed (owed 50,000), V-2 small without
/// registration (15 days), V-3 medium, V-4 a micro trader: the payment rules cover V-1 and V-2
/// only; the missing registration of V-2 and V-4 is flagged.
#[test]
fn sta_080_msme_classification_register() {
    let mut k = kernel();
    let m = |category, registration: Option<&str>, trader, agreed_days| MsmeData { category, registration: registration.map(s), trader, agreed_days };
    k.config.statutory.msme.insert(s("V-1"), m(MsmeCategory::Micro, Some("UDYAM-MH-01-0000001"), false, Some(30)));
    k.config.statutory.msme.insert(s("V-2"), m(MsmeCategory::Small, None, false, None));
    k.config.statutory.msme.insert(s("V-3"), m(MsmeCategory::Medium, Some("UDYAM-MH-01-0000003"), false, Some(60)));
    k.config.statutory.msme.insert(s("V-4"), m(MsmeCategory::Micro, None, true, None));
    ledger_only(&mut k, &["600500"]);
    post(&mut k, d(2027, 3, 1), ("600500", None), ("220900", Some("V-1")), "50000");
    let rows = registers::msme_register(&k.config, &k.state, d(2027, 3, 31));
    let got: Vec<(String, bool, i64, bool, Decimal)> =
        rows.iter().map(|r| (r.supplier.clone(), r.covered, r.allowed_days, r.registration_missing, r.outstanding)).collect();
    assert_eq!(
        got,
        vec![
            (s("V-1"), true, 30, false, dec("50000")),
            (s("V-2"), true, 15, true, Decimal::ZERO),
            (s("V-3"), false, 45, false, Decimal::ZERO),
            (s("V-4"), false, 15, true, Decimal::ZERO),
        ]
    );
}

/// STA-091: an income-tax demand of 5,00,000 with 1,00,000 deposited (4,00,000 not
/// deposited); a GST demand of 2,00,000 with 20,000 paid under protest on the deposit account
/// (1,80,000); a customs demand fully deposited and a dispute resolved before the key date are
/// not listed.
#[test]
fn sta_091_disputed_dues_not_deposited() {
    let mut k = kernel();
    gl(&mut k, "179000", "Deposits under protest");
    let dispute = |statute: &str, forum: &str, amount: &str, deposited: &str| Dispute {
        statute: s(statute),
        nature: s("Tax"),
        forum: s(forum),
        period: s("2022-23"),
        amount: dec(amount),
        deposited: dec(deposited),
        ..Dispute::default()
    };
    k.config.statutory.disputes = vec![
        dispute("Income-tax Act", "Commissioner (Appeals)", "500000", "100000"),
        Dispute { deposit_account: Some(s("179000")), ..dispute("CGST Act", "Appellate Authority", "200000", "0") },
        dispute("Customs Act", "Tribunal", "50000", "50000"),
        Dispute { resolved: Some(d(2027, 1, 15)), ..dispute("Income-tax Act", "Tribunal", "70000", "0") },
    ];
    post(&mut k, d(2026, 9, 1), ("179000", None), ("111400", None), "20000");
    let rows = disputed_dues(&k.config, &k.state, d(2027, 3, 31));
    let got: Vec<(String, String, Decimal, Decimal, Decimal)> =
        rows.iter().map(|r| (r.statute.clone(), r.forum.clone(), r.amount, r.deposited, r.not_deposited)).collect();
    assert_eq!(
        got,
        vec![
            (s("Income-tax Act"), s("Commissioner (Appeals)"), dec("500000"), dec("100000"), dec("400000")),
            (s("CGST Act"), s("Appellate Authority"), dec("200000"), dec("20000"), dec("180000")),
        ]
    );
    // A refund of 5,000 from the deposit account reduces the deposit; a second open dispute on
    // the same account shares it (list order), so the 15,000 left is counted once.
    post(&mut k, d(2027, 2, 1), ("111400", None), ("179000", None), "5000");
    k.config.statutory.disputes.push(Dispute { deposit_account: Some(s("179000")), ..dispute("CGST Act", "Commissioner (Appeals)", "30000", "0") });
    let rows = disputed_dues(&k.config, &k.state, d(2027, 3, 31));
    let got: Vec<(String, Decimal, Decimal)> = rows.iter().map(|r| (r.forum.clone(), r.deposited, r.not_deposited)).collect();
    assert_eq!(
        got,
        vec![
            (s("Commissioner (Appeals)"), dec("100000"), dec("400000")),
            (s("Appellate Authority"), dec("15000"), dec("185000")),
            (s("Commissioner (Appeals)"), Decimal::ZERO, dec("30000")),
        ]
    );
}

/// STA-094: June quarter: stock 4,00,000 and receivables 3,00,000 as stated; September
/// quarter: 1,00,000 consumed and 1,20,000 received leave stock 3,00,000 and receivables
/// 1,80,000 in the books against 3,50,000 and 1,80,000 stated: stock differs by 50,000.
#[test]
fn sta_094_quarterly_statements_to_banks_against_the_books() {
    let mut k = kernel();
    gl(&mut k, "840900", "Finished goods stock");
    k.config.statutory.stock_accounts.insert(s("840900"));
    ledger_only(&mut k, &["860500"]);
    let st = |q: Date, stock: &str, rec: &str| BankStatement { bank: s("State bank"), quarter_end: q, stock: dec(stock), receivables: dec(rec) };
    k.config.statutory.bank_statements = vec![st(d(2026, 6, 30), "400000", "300000"), st(d(2026, 9, 30), "350000", "180000")];
    post(&mut k, d(2026, 6, 1), ("840900", None), ("111400", None), "400000");
    post(&mut k, d(2026, 6, 10), ("180300", Some("C-1")), ("860500", None), "300000");
    post(&mut k, d(2026, 7, 15), ("510900", None), ("840900", None), "100000");
    post(&mut k, d(2026, 8, 20), ("111400", None), ("180300", Some("C-1")), "120000");
    let rows = bank_statements(&k.config, &k.state);
    let got: Vec<(Date, Decimal, Decimal, Decimal, Decimal, bool)> =
        rows.iter().map(|r| (r.quarter_end, r.stock_books, r.receivables_books, r.stock_difference, r.receivables_difference, r.agrees)).collect();
    assert_eq!(
        got,
        vec![
            (d(2026, 6, 30), dec("400000"), dec("300000"), Decimal::ZERO, Decimal::ZERO, true),
            (d(2026, 9, 30), dec("300000"), dec("180000"), dec("50000"), Decimal::ZERO, false),
        ]
    );
}

/// STA-095: loans to C-1 (a related party): 2,00,000 from the previous year, 3,00,000 granted
/// and 1,00,000 repaid in the year, balance 4,00,000; to C-2: 50,000 granted; guarantees: a
/// 10,00,000 guarantee for C-2 given in the year and outstanding, a 5,00,000 guarantee for C-1
/// from the previous year released in December.
#[test]
fn sta_095_loans_and_guarantees_given() {
    let mut k = kernel();
    k.config.accounts.insert(s("187200"), Account::new("Loans given", AccountKind::Customer, false));
    open_previous_year(&mut k);
    let c1 = k.config.partners.get("C-1").cloned().unwrap_or_else(|| panic!("no C-1"));
    k.config.partners.insert(s("C-2"), c1);
    k.config.statutory.loan_accounts.insert(s("187200"));
    k.config.statutory.related_parties.insert(s("C-1"));
    k.config.statutory.guarantees = vec![
        GuaranteeGiven { partner: s("C-2"), given: d(2026, 8, 1), amount: dec("1000000"), released: None },
        GuaranteeGiven { partner: s("C-1"), given: d(2025, 6, 1), amount: dec("500000"), released: Some(d(2026, 12, 1)) },
    ];
    post(&mut k, d(2026, 3, 1), ("187200", Some("C-1")), ("111400", None), "200000");
    post(&mut k, d(2026, 6, 1), ("187200", Some("C-1")), ("111400", None), "300000");
    post(&mut k, d(2026, 9, 1), ("111400", None), ("187200", Some("C-1")), "100000");
    post(&mut k, d(2026, 7, 1), ("187200", Some("C-2")), ("111400", None), "50000");
    let rows = loans_given(&k.config, &k.state, d(2026, 4, 1));
    let got: Vec<(String, bool, Decimal, Decimal, Decimal, Decimal, Decimal)> =
        rows.iter().map(|r| (r.partner.clone(), r.related, r.granted, r.repaid, r.balance, r.guarantees_given, r.guarantees_outstanding)).collect();
    assert_eq!(
        got,
        vec![
            (s("C-1"), true, dec("300000"), dec("100000"), dec("400000"), Decimal::ZERO, Decimal::ZERO),
            (s("C-2"), false, dec("50000"), Decimal::ZERO, dec("50000"), dec("1000000"), dec("1000000")),
        ]
    );
}

/// STA-096: term loan of 6,00,000 repayable 1,00,000 on 30 June, 30 September and 31
/// December; interest 15,000 due 30 June. June principal paid on 28 June (in time);
/// September paid 20 October (20 days late); December unpaid at 28 February (59 days);
/// interest: 10,000 paid on 10 July, so the whole 15,000 was not paid by the due date and is
/// still in default (243 days).
#[test]
fn sta_096_default_in_repayment_of_borrowings() {
    let mut k = kernel();
    gl(&mut k, "061000", "Term loan");
    gl(&mut k, "342800", "Interest accrued on borrowings");
    gl(&mut k, "495000", "Interest on term loan");
    let inst = |account: &str, due: Date, amount: &str, interest: bool| Instalment {
        lender: s("Bank A"),
        account: s(account),
        due,
        amount: dec(amount),
        interest,
    };
    k.config.statutory.instalments = vec![
        inst("061000", d(2026, 6, 30), "100000", false),
        inst("061000", d(2026, 9, 30), "100000", false),
        inst("061000", d(2026, 12, 31), "100000", false),
        inst("342800", d(2026, 6, 30), "15000", true),
    ];
    post(&mut k, d(2026, 4, 1), ("111400", None), ("061000", None), "600000");
    post(&mut k, d(2026, 6, 28), ("061000", None), ("111400", None), "100000");
    post(&mut k, d(2026, 6, 30), ("495000", None), ("342800", None), "15000");
    post(&mut k, d(2026, 7, 10), ("342800", None), ("111400", None), "10000");
    post(&mut k, d(2026, 10, 20), ("061000", None), ("111400", None), "100000");
    let rows = borrowing_defaults(&k.config, &k.state, d(2027, 2, 28));
    let got: Vec<(String, Date, Decimal, Option<Date>, i64)> = rows.iter().map(|r| (r.account.clone(), r.due, r.amount, r.paid_on, r.days)).collect();
    assert_eq!(
        got,
        vec![
            (s("061000"), d(2026, 9, 30), dec("100000"), Some(d(2026, 10, 20)), 20),
            (s("061000"), d(2026, 12, 31), dec("100000"), None, 59),
            (s("342800"), d(2026, 6, 30), dec("15000"), None, 243),
        ]
    );
    assert!(rows[2].interest);
}

mod materials_common;

/// STA-093: counted on 28 November: steel plates 18 of 20 (1,200 each) and bearings 10 of 10
/// (500 each) in class 3000: book 29,000, counted 26,600, difference 2,400 = 8.28 % (below
/// 10 %); gearbox housings 4 of 5 (2,000 each) in class 7900: 20 % (reported).
#[test]
fn sta_093_inventory_count_discrepancies_per_class() {
    use ledger_kernel::logistics::*;
    use ledger_kernel::phys_inventory::*;
    let mut k = materials_common::kernel();
    let nov = |day: u32| Date::new(2026, 11, day);
    materials_common::initial(&mut k, nov(1), "M-100", "20", "24000");
    materials_common::initial(&mut k, nov(1), "M-200", "10", "5000");
    materials_common::initial(&mut k, nov(1), "M-300", "5", "10000");
    let own = |m: &str| StockKey::new(m, "P1", "", StockType::Unrestricted);
    let create = CreateCount { date: nov(28), items: vec![own("M-100"), own("M-200"), own("M-300")], freeze: true, posting_block: false };
    let c = materials_common::ok(&mut k, &Request::Logistics(LogisticsRequest::CountCreate(Box::new(create))));
    let enter = EnterCount {
        document: c.number.clone(),
        date: nov(28),
        counts: vec![(1, dec("18")), (2, dec("10")), (3, dec("4"))],
        recount: vec![],
        skip: vec![],
    };
    materials_common::ok(&mut k, &Request::Logistics(LogisticsRequest::CountEnter(Box::new(enter))));
    let rows = inventory_discrepancies(&k.config, &k.state, nov(1), nov(30));
    let got: Vec<(String, Decimal, Decimal, Decimal, Decimal, bool)> =
        rows.iter().map(|r| (r.class.clone(), r.book, r.counted, r.difference, r.pct, r.material)).collect();
    assert_eq!(
        got,
        vec![
            (s("RAW"), dec("29000"), dec("26600"), dec("-2400"), dec("8.28"), false),
            (s("SEMI"), dec("10000"), dec("8000"), dec("-2000"), dec("20"), true),
        ]
    );
    // Outside the dates: nothing.
    assert!(inventory_discrepancies(&k.config, &k.state, nov(29), nov(30)).is_empty());
}
