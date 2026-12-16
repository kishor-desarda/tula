//! Statutory S5: Schedule III (Division II) balance sheet and statement of profit and
//! loss from the ledger with the balance check, presentation rounding, the ageing schedules of
//! trade receivables and payables and the ratios with their change against the previous year
//! (the statutory spec STA-060, 063, 064, 065, 067).

mod tax_common;
use ledger_kernel::gl::model::StatementAssignment;
use ledger_kernel::gl::statements::{StatementRow, NOT_ASSIGNED};
use ledger_kernel::items::ItemRequest;
use ledger_kernel::sample::dec;
use ledger_kernel::settle::{ClearingEx, ClearingExtra};
use ledger_kernel::statutory::sch3::*;
use ledger_kernel::statutory::*;
use ledger_kernel::*;
use tax_common::*;
use rust_decimal::Decimal;

const MAR31: Date = Date::new(2027, 3, 31);

fn asg(from: &str, to: &str, debit: &str, credit: Option<&str>) -> StatementAssignment {
    StatementAssignment { from_account: s(from), to_account: s(to), debit_node: s(debit), credit_node: credit.map(s), by_partner: credit.is_some() }
}

/// The tax sample with a plant account, share capital, a term loan split into its non-current
/// part and current maturities, finished goods, salaries, depreciation and interest, and the
/// Division II statement version "DIV2".
fn kernel_sch3() -> Kernel {
    let mut k = kernel();
    for (no, name) in [
        ("101266", "Plant and machinery"),
        ("103800", "Equity share capital"),
        ("106333", "Term loan"),
        ("108866", "Term loan: current maturities"),
        ("840900", "Finished goods stock"),
        ("633066", "Salaries"),
        ("641600", "Depreciation"),
        ("646933", "Interest on term loan"),
    ] {
        k.config.accounts.insert(s(no), Account::new(name, AccountKind::Gl, false));
    }
    let v = division_ii(vec![
        asg("101266", "102533", "A.NC.PPE", None),
        asg("103800", "105066", "EL.EQ.SH", None),
        asg("106333", "107600", "EL.NCL.BORR", None),
        asg("108866", "110133", "EL.CL.BORR", None),
        asg("111400", "116305", "A.C.CASH", None),
        asg("180300", "180300", "A.C.TR", Some("EL.CL.OTH")),
        asg("220900", "220900", "A.C.OTH", Some("EL.CL.TP.OTH")),
        asg("231520", "245455", "A.C.OTH", None),
        asg("374455", "395300", "EL.CL.OTH", None),
        asg("840900", "841050", "A.C.INV", None),
        asg("510900", "512250", "PL.MAT", None),
        asg("633066", "637333", "PL.EMP", None),
        asg("641600", "645600", "PL.DEP", None),
        asg("646933", "647466", "PL.FIN", None),
        asg("860500", "861255", "PL.REV", None),
    ]);
    k.config.gl.statement_versions.insert(s("DIV2"), v);
    k
}

fn post(k: &mut Kernel, date: Date, lines: &[L]) -> Document {
    ok(k, &jr("JE", date, "INR", lines))
}

/// Fiscal year 2026:
/// share capital 10,00,000; term loan 6,00,000 (1,00,000 due within a year); machine 8,00,000;
/// finished goods bought 3,00,000 on credit from V-1, 2,00,000 consumed; sale to C-1 5,00,000 +
/// CGST / SGST 90,000; salaries 1,00,000; depreciation 80,000; interest 50,000; 2,00,000
/// received from C-1, 1,00,000 paid to V-1.
fn year(k: &mut Kernel) {
    let d = |m: u32, day: u32| Date::new(if m < 4 { 2027 } else { 2026 }, m, day);
    post(k, d(4, 1), &[("111400", None, "1000000", None), ("103800", None, "-1000000", None)]);
    post(k, d(4, 2), &[("111400", None, "600000", None), ("106333", None, "-500000", None), ("108866", None, "-100000", None)]);
    post(k, d(4, 5), &[("101266", None, "800000", None), ("111400", None, "-800000", None)]);
    post(k, d(5, 1), &[("840900", None, "300000", None), ("220900", Some("V-1"), "-300000", None)]);
    post(k, d(6, 1), &[("510900", None, "200000", None), ("840900", None, "-200000", None)]);
    ok(k, &jr("SI", d(7, 1), "INR", &[("180300", Some("C-1"), "590000", None), ("860500", None, "-500000", code_of("S1"))]));
    post(k, d(9, 30), &[("633066", None, "100000", None), ("111400", None, "-100000", None)]);
    post(k, d(3, 31), &[("641600", None, "80000", None), ("101266", None, "-80000", None)]);
    post(k, d(3, 31), &[("646933", None, "50000", None), ("111400", None, "-50000", None)]);
    post(k, d(10, 1), &[("111400", None, "200000", None), ("180300", Some("C-1"), "-200000", None)]);
    post(k, d(11, 1), &[("220900", Some("V-1"), "100000", None), ("111400", None, "-100000", None)]);
}

fn amt(rows: &[StatementRow], node: &str) -> Decimal {
    rows.iter().find(|r| r.node == node).map_or(Decimal::ZERO, |r| r.amount)
}

/// STA-060: the year in the Division II layout. Assets 19,60,000 (plant 7,20,000; inventories
/// 1,00,000, receivables 3,90,000, cash 7,50,000); equity and liabilities 18,90,000 (share
/// capital 10,00,000, term loan 5,00,000, current maturities 1,00,000, trade payables to others
/// 2,00,000, GST payable 90,000); profit 70,000 (revenue 5,00,000 less materials 2,00,000,
/// salaries 1,00,000, depreciation 80,000, finance costs 50,000). An account without a node
/// makes the check fail and is named.
#[test]
fn sta_060_division_ii_balance_sheet_and_check() {
    let mut k = kernel_sch3();
    year(&mut k);
    let (rows, check) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    let got: Vec<(&str, Decimal)> = [
        "A",
        "A.NC",
        "A.NC.PPE",
        "A.C",
        "A.C.INV",
        "A.C.TR",
        "A.C.CASH",
        "EL",
        "EL.EQ.SH",
        "EL.NCL.BORR",
        "EL.CL",
        "EL.CL.BORR",
        "EL.CL.TP",
        "EL.CL.TP.OTH",
        "EL.CL.TP.MSME",
        "EL.CL.OTH",
        "PL",
        "PL.REV",
        "PL.MAT",
        "PL.EMP",
        "PL.DEP",
        "PL.FIN",
    ]
    .iter()
    .map(|n| (*n, amt(&rows, n)))
    .collect();
    let want: Vec<(&str, Decimal)> = [
        ("A", "1960000"),
        ("A.NC", "720000"),
        ("A.NC.PPE", "720000"),
        ("A.C", "1240000"),
        ("A.C.INV", "100000"),
        ("A.C.TR", "390000"),
        ("A.C.CASH", "750000"),
        ("EL", "-1890000"),
        ("EL.EQ.SH", "-1000000"),
        ("EL.NCL.BORR", "-500000"),
        ("EL.CL", "-390000"),
        ("EL.CL.BORR", "-100000"),
        ("EL.CL.TP", "-200000"),
        ("EL.CL.TP.OTH", "-200000"),
        ("EL.CL.TP.MSME", "0"),
        ("EL.CL.OTH", "-90000"),
        ("PL", "-70000"),
        ("PL.REV", "-500000"),
        ("PL.MAT", "200000"),
        ("PL.EMP", "100000"),
        ("PL.DEP", "80000"),
        ("PL.FIN", "50000"),
    ]
    .iter()
    .map(|(n, a)| (*n, dec(a)))
    .collect();
    assert_eq!(got, want);
    assert_eq!(
        check,
        BalanceCheck {
            assets: dec("1960000"),
            equity_liabilities: dec("1890000"),
            profit: dec("70000"),
            not_assigned: Decimal::ZERO,
            not_assigned_accounts: vec![],
            balanced: true,
        }
    );
    // Without the finance-cost assignment the interest has no node.
    if let Some(v) = k.config.gl.statement_versions.get_mut("DIV2") {
        v.assignments.retain(|a| a.debit_node != "PL.FIN");
    }
    let (rows, check) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(amt(&rows, NOT_ASSIGNED), dec("50000"));
    assert_eq!((check.not_assigned, check.not_assigned_accounts, check.balanced), (dec("50000"), vec![s("646933")], false));
}

/// STA-063: shown in lakhs with two decimals, each node rounded on its own, liabilities and
/// income positive: assets 19.60, equity and liabilities 18.90, profit 0.70, cash 7.50; in
/// crores 0.20 / 0.19 / 0.01 (allowed only from a turnover of 100 crore: this test used
/// crores for the company's own 5,00,000 before issue 245); unit zero shows the amounts
/// unrounded in rupees.
#[test]
fn sta_063_presentation_rounding() {
    let mut k = kernel_sch3();
    year(&mut k);
    let (rows, _) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    let pick = |p: &[(String, Decimal)], n: &str| p.iter().find(|x| x.0 == n).map(|x| x.1).unwrap_or_else(|| panic!("{n}"));
    let turnover = dec("500000");
    let lakhs = present(&rows, turnover, dec("100000"), 2).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        ["A", "EL", "PL", "A.C.CASH", "PL.REV", "PL.FIN"].map(|n| pick(&lakhs, n)),
        [dec("19.60"), dec("18.90"), dec("0.70"), dec("7.50"), dec("5.00"), dec("-0.50")]
    );
    assert!(present(&rows, turnover, dec("10000000"), 2).is_err());
    let crores = present(&rows, dec("1500000000"), dec("10000000"), 2).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(["A", "EL", "PL"].map(|n| pick(&crores, n)), [dec("0.20"), dec("0.19"), dec("0.01")]);
    let rupees = present(&rows, turnover, Decimal::ZERO, 0).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(pick(&rupees, "A.C.TR"), dec("390000"));
}

/// STA-067: ratios this year against hand-set figures of the previous year.
/// This year: current ratio 12,40,000 / 3,90,000 = 3.18; debt-equity 6,00,000 / 10,70,000 =
/// 0.56; debt service coverage (70,000 + 80,000 + 50,000) / (50,000 + 1,00,000) = 1.33; return
/// on equity 70,000 / 10,70,000 = 6.54 %; inventory turnover 2,00,000 / 1,00,000 = 2.00;
/// receivables turnover 5,00,000 / 3,90,000 = 1.28; payables turnover 2,00,000 over the
/// average of 2,00,000 and last year's nil = 2,00,000 / 1,00,000 = 2.00 (this test asserted
/// closing payables, 1.00, before issue 244); net capital turnover 5,00,000 / 8,50,000 = 0.59; net profit 14.00 %; return on capital
/// employed 1,20,000 / 16,70,000 = 7.19 %; return on investment: no investment figures, none.
/// Previous year: current assets 10,00,000, current liabilities 5,00,000 (2.00), borrowings
/// 5,00,000, share capital 10,00,000, revenue 4,00,000, profit 40,000: current ratio +59.00 %,
/// net profit (10.00) +40.00 %, return on equity (3.85) +69.87 % to explain; debt-equity (0.48)
/// +16.67 % not; no inventory last year: no change.
#[test]
fn sta_067_ratios_with_change_and_explanation_flag() {
    let mut k = kernel_sch3();
    year(&mut k);
    let (rows, _) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    let row = |node: &str, amount: &str| StatementRow { node: s(node), text: String::new(), level: 0, amount: dec(amount), items: vec![] };
    let prev = vec![
        row("A.C", "1000000"),
        row("EL.CL", "-500000"),
        row("EL.EQ", "-1000000"),
        row("EL.NCL.BORR", "-500000"),
        row("PL", "-40000"),
        row("PL.REV", "-400000"),
    ];
    let got = ratios(&rows, &prev);
    let cur: Vec<(&str, Option<Decimal>)> = got.iter().map(|r| (r.name, r.current)).collect();
    let want: Vec<(&str, Option<Decimal>)> = [
        ("Current ratio", "3.18"),
        ("Debt-equity ratio", "0.56"),
        ("Debt service coverage ratio", "1.33"),
        ("Return on equity", "6.54"),
        ("Inventory turnover ratio", "2.00"),
        ("Trade receivables turnover ratio", "1.28"),
        ("Trade payables turnover ratio", "2.00"),
        ("Net capital turnover ratio", "0.59"),
        ("Net profit ratio", "14.00"),
        ("Return on capital employed", "7.19"),
    ]
    .iter()
    .map(|(n, v)| (*n, Some(dec(v))))
    .chain([("Return on investment", None)])
    .collect();
    assert_eq!(cur, want);
    let by = |n: &str| got.iter().find(|r| r.name == n).cloned().unwrap_or_else(|| panic!("{n}"));
    let c = by("Current ratio");
    assert_eq!((c.previous, c.change_pct, c.explain), (Some(dec("2.00")), Some(dec("59.00")), true));
    let np = by("Net profit ratio");
    assert_eq!((np.previous, np.change_pct, np.explain), (Some(dec("10.00")), Some(dec("40.00")), true));
    let roe = by("Return on equity");
    assert_eq!((roe.previous, roe.change_pct, roe.explain), (Some(dec("3.85")), Some(dec("69.87")), true));
    let de = by("Debt-equity ratio");
    assert_eq!((de.previous, de.change_pct, de.explain), (Some(dec("0.48")), Some(dec("16.67")), false));
    let inv = by("Inventory turnover ratio");
    assert_eq!((inv.previous, inv.change_pct, inv.explain), (None, None, false));
}

fn srow(node: &str, amount: &str) -> StatementRow {
    StatementRow { node: s(node), text: String::new(), level: 0, amount: dec(amount), items: vec![] }
}

/// Issue 244 (STA-067): return on investment and trade payables turnover on average payables.
/// Statements: this year trade payables 3,00,000, materials 9,00,000, other expenses
/// 1,00,000; last year payables 1,00,000, materials 4,00,000; the year before payables 60,000.
/// * From the statements alone: payables turnover 10,00,000 / ((3,00,000 + 1,00,000) / 2)
///   = 5.00; last year 4,00,000 / 1,00,000 (closing alone) = 4.00; change +25.00 %, not over
///   25 %; no return on investment.
/// * With net credit purchases 8,40,000 and 3,20,000 and the year before: 8,40,000 /
///   2,00,000 = 4.20 against 3,20,000 / 80,000 = 4.00, +5.00 %. Return on investment: income
///   45,000 over average funds (4,00,000 + 5,00,000) / 2 = 10.00 %; last year 21,000 over
///   (2,00,000 + 4,00,000) / 2 = 7.00 %; change 3 / 7 = +42.86 %: to explain.
#[test]
fn issue_244_return_on_investment_and_average_payables() {
    let cur = vec![srow("EL.CL.TP", "-300000"), srow("PL.MAT", "900000"), srow("PL.OTH", "100000")];
    let prev = vec![srow("EL.CL.TP", "-100000"), srow("PL.MAT", "400000")];
    let before = vec![srow("EL.CL.TP", "-60000")];
    let by = |got: &[Ratio], n: &str| got.iter().find(|r| r.name == n).cloned().unwrap_or_else(|| panic!("{n}"));
    let got = ratios(&cur, &prev);
    assert_eq!(got.len(), 11);
    let tp = by(&got, "Trade payables turnover ratio");
    assert_eq!((tp.current, tp.previous, tp.change_pct, tp.explain), (Some(dec("5.00")), Some(dec("4.00")), Some(dec("25.00")), false));
    let roi = by(&got, "Return on investment");
    assert_eq!((roi.current, roi.previous), (None, None));

    let cy = RatioYear {
        credit_purchases: Some(dec("840000")),
        investment: Some(InvestmentReturn { income: dec("45000"), opening: dec("400000"), closing: dec("500000") }),
        opening: Some(prev.as_slice()),
    };
    let py = RatioYear {
        credit_purchases: Some(dec("320000")),
        investment: Some(InvestmentReturn { income: dec("21000"), opening: dec("200000"), closing: dec("400000") }),
        opening: Some(before.as_slice()),
    };
    let got = ratios_with(&cur, &prev, &cy, &py);
    let tp = by(&got, "Trade payables turnover ratio");
    assert_eq!((tp.current, tp.previous, tp.change_pct, tp.explain), (Some(dec("4.20")), Some(dec("4.00")), Some(dec("5.00")), false));
    let roi = by(&got, "Return on investment");
    assert_eq!((roi.current, roi.previous, roi.change_pct, roi.explain), (Some(dec("10.00")), Some(dec("7.00")), Some(dec("42.86")), true));
}

/// Issue 245 (STA-063): the unit must be one Schedule III allows for the turnover. Cash
/// 7,50,000: below 100 crore (99,99,99,999) in thousands 750.00, in millions 0.75, crores
/// refused; from 100 crore in lakhs 7.50 and crores 0.08, hundreds and thousands refused; a
/// unit of 50 is never allowed.
#[test]
fn issue_245_presentation_unit_by_turnover() {
    let rows = vec![srow("A.C.CASH", "750000")];
    let small = dec("999999999");
    let large = dec("1000000000");
    let cash = |turnover: Decimal, unit: &str| present(&rows, turnover, dec(unit), 2).map(|p| p.first().map(|x| x.1));
    assert_eq!(cash(small, "1000"), Ok(Some(dec("750.00"))));
    assert_eq!(cash(small, "1000000"), Ok(Some(dec("0.75"))));
    assert!(cash(small, "100").is_ok());
    assert!(cash(small, "100000").is_ok());
    assert!(cash(small, "10000000").is_err());
    assert_eq!(cash(large, "100000"), Ok(Some(dec("7.50"))));
    assert_eq!(cash(large, "10000000"), Ok(Some(dec("0.08"))));
    assert!(cash(large, "1000000").is_ok());
    assert!(cash(large, "100").is_err());
    assert!(cash(large, "1000").is_err());
    assert!(cash(small, "50").is_err());
    assert_eq!(allowed_units(large), &[100_000, 1_000_000, 10_000_000]);
}

/// Customer or vendor line with a baseline date (due 30 days later under N30).
fn jl(account: &str, partner: Option<&str>, amount: &str, baseline: Option<Date>) -> JournalLine {
    JournalLine {
        account: s(account),
        partner: partner.map(s),
        amount: dec(amount),
        baseline,
        terms: partner.map(|_| s("N30")),
        ..Default::default()
    }
}

fn open_item(k: &mut Kernel, date: Date, account: &str, partner: &str, amount: &str, baseline: Date) -> Document {
    let mut j = journal("JE", date, "INR", &[]);
    let contra = if account == "180300" { "111400" } else { "510900" };
    let neg = format!("-{amount}").replace("--", "");
    j.lines = vec![jl(account, Some(partner), amount, Some(baseline)), jl(contra, None, &neg, None)];
    ok(k, &Request::Journal(j))
}

/// Partners for the ageing schedules: C-2 (credit impaired) besides C-1; V-2 (other), V-3
/// (medium), V-4 (micro trader) besides V-1 (micro); next fiscal year open.
fn kernel_ageing() -> Kernel {
    let mut k = kernel_sch3();
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    for (new, from) in [("C-2", "C-1"), ("V-2", "V-1"), ("V-3", "V-1"), ("V-4", "V-1")] {
        let p = k.config.partners[from].clone();
        k.config.partners.insert(s(new), p);
    }
    k.config.statutory.receivable_class.insert(s("C-2"), CreditClass::Impaired);
    let m = &mut k.config.statutory.msme;
    m.insert(s("V-1"), MsmeData { category: MsmeCategory::Micro, agreed_days: Some(45), ..Default::default() });
    m.insert(s("V-3"), MsmeData { category: MsmeCategory::Medium, ..Default::default() });
    m.insert(s("V-4"), MsmeData { category: MsmeCategory::Micro, trader: true, ..Default::default() });
    k
}

fn ageing(not_due: &str, buckets: &[&str]) -> Ageing {
    let buckets: Vec<Decimal> = buckets.iter().map(|b| dec(b)).collect();
    let total = dec(not_due) + buckets.iter().copied().sum::<Decimal>();
    Ageing { not_due: dec(not_due), buckets, total }
}

/// STA-064: trade receivables at 31 March 2027 by the due date (baseline + 30 days):
/// * C-1: baseline 15 Mar 2027 (due 14 Apr) 11,800 not due; 1 Dec 2026 (due 31 Dec) 23,600
///   under 6 months (paid 10 April 2027, after the key date); 1 Jun 2026 (due 1 Jul) 35,400
///   6-12 months; 1 Jan 2025 (due 31 Jan 2025) 47,200 2-3 years; 1 Dec 2023 (due 31 Dec 2023)
///   59,000 over 3 years.
/// * C-1 invoice 1 Feb 2027 1,18,000 paid 1 March with a quality deduction of 18,000 kept
///   open: disputed, under 6 months.
/// * C-2 (credit impaired): baseline 1 Oct 2025 (due 31 Oct 2025) 11,800, 1-2 years.
#[test]
fn sta_064_trade_receivables_ageing() {
    let mut k = kernel_ageing();
    let posted = Date::new(2026, 12, 1);
    open_item(&mut k, Date::new(2027, 3, 15), "180300", "C-1", "11800", Date::new(2027, 3, 15));
    let r2 = open_item(&mut k, posted, "180300", "C-1", "23600", posted);
    open_item(&mut k, posted, "180300", "C-1", "35400", Date::new(2026, 6, 1));
    open_item(&mut k, posted, "180300", "C-1", "47200", Date::new(2025, 1, 1));
    open_item(&mut k, posted, "180300", "C-1", "59000", Date::new(2023, 12, 1));
    open_item(&mut k, posted, "180300", "C-2", "11800", Date::new(2025, 10, 1));
    let inv = open_item(&mut k, Date::new(2027, 2, 1), "180300", "C-1", "118000", Date::new(2027, 2, 1));
    ok(
        &mut k,
        &Request::Items(ItemRequest::ClearingEx(ClearingEx {
            clearing: clearing(Date::new(2027, 3, 1), "INR", "180300", "C-1", vec![partner_item(&inv, "180300")], "100000", ClearingMode::Full),
            extra: ClearingExtra { differences: vec![(s("QD"), dec("18000"))], ..Default::default() },
        })),
    );
    ok(&mut k, &pay(clearing(Date::new(2027, 4, 10), "INR", "180300", "C-1", vec![partner_item(&r2, "180300")], "23600", ClearingMode::Full)));
    let got = receivables_ageing(&k.config, &k.state, MAR31);
    let good = ReceivableClass { disputed: false, credit: CreditClass::Good };
    let disputed = ReceivableClass { disputed: true, credit: CreditClass::Good };
    let impaired = ReceivableClass { disputed: false, credit: CreditClass::Impaired };
    assert_eq!(got.len(), 3);
    assert_eq!(got.get(&good), Some(&ageing("11800", &["23600", "35400", "0", "47200", "59000"])));
    assert_eq!(got.get(&disputed), Some(&ageing("0", &["18000", "0", "0", "0", "0"])));
    assert_eq!(got.get(&impaired), Some(&ageing("0", &["0", "0", "11800", "0", "0"])));
    // At 30 April the item paid on 10 April is gone and the one due 14 April is overdue.
    let later = receivables_ageing(&k.config, &k.state, Date::new(2027, 4, 30));
    assert_eq!(later.get(&good), Some(&ageing("0", &["11800", "35400", "0", "47200", "59000"])));
}

/// STA-065: trade payables at 31 March 2027 (credit positive):
/// * V-1 (micro, 45 days): baseline 20 Mar 2027 (due 19 Apr) 10,000 not due; 1 Jan 2026 (due
///   31 Jan 2026) 20,000 1-2 years.
/// * V-2 (no MSME data): 1 Jan 2027 (due 31 Jan) 30,000 under 1 year; 1 Jun 2023 (due 1 Jul
///   2023) 40,000 over 3 years.
/// * V-3 (medium): 1 Dec 2024 (due 31 Dec 2024) 50,000 2-3 years; V-4 (micro trader): 1 Mar
///   2027 due 31 Mar, the key date: 5,000 not due. Medium enterprises and traders are others.
#[test]
fn sta_065_trade_payables_ageing() {
    let mut k = kernel_ageing();
    let posted = Date::new(2026, 12, 1);
    open_item(&mut k, Date::new(2027, 3, 20), "220900", "V-1", "-10000", Date::new(2027, 3, 20));
    open_item(&mut k, posted, "220900", "V-1", "-20000", Date::new(2026, 1, 1));
    open_item(&mut k, posted, "220900", "V-2", "-30000", Date::new(2027, 1, 1));
    open_item(&mut k, posted, "220900", "V-2", "-40000", Date::new(2023, 6, 1));
    open_item(&mut k, posted, "220900", "V-3", "-50000", Date::new(2024, 12, 1));
    open_item(&mut k, Date::new(2027, 3, 1), "220900", "V-4", "-5000", Date::new(2027, 3, 1));
    let got = payables_ageing(&k.config, &k.state, MAR31);
    assert_eq!(got.len(), 2);
    assert_eq!(got.get(&PayableClass { msme: true, disputed: false }), Some(&ageing("10000", &["0", "20000", "0", "0"])));
    assert_eq!(got.get(&PayableClass { msme: false, disputed: false }), Some(&ageing("5000", &["30000", "0", "50000", "40000"])));
}

/// STA-062: comparative figures. Share capital of 5,00,000 paid in on 1 March 2026 (fiscal
/// year 2025), then the year 2026 as above: at 31 March 2027 share capital 15,00,000 and cash
/// 12,50,000 against 5,00,000 and 5,00,000 a year before; profit 70,000 against nothing; plant
/// 7,20,000 against nothing. The ratios take the two columns.
#[test]
fn sta_062_comparative_figures_of_the_previous_year() {
    let mut k = kernel_sch3();
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        k.config.periods.push(PeriodRule::new(kind, 2025, 1, 16));
    }
    let usd = k.config.rates.iter().find(|r| r.from == "USD" && r.to == "INR").cloned();
    if let Some(r) = usd {
        k.config.rates.push(Rate { valid_from: Date::new(2025, 4, 1), ..r });
    }
    post(&mut k, Date::new(2026, 3, 1), &[("111400", None, "500000", None), ("103800", None, "-500000", None)]);
    year(&mut k);
    let rows = comparative(&k.config, &k.state, "DIV2", (2026, MAR31), (2025, Date::new(2026, 3, 31))).unwrap_or_else(|e| panic!("{e:?}"));
    let get = |n: &str| rows.iter().find(|r| r.node == n).map(|r| (r.current, r.previous)).unwrap_or_else(|| panic!("{n}"));
    assert_eq!(get("EL.EQ.SH"), (dec("-1500000"), dec("-500000")));
    assert_eq!(get("A.C.CASH"), (dec("1250000"), dec("500000")));
    assert_eq!(get("A.NC.PPE"), (dec("720000"), Decimal::ZERO));
    assert_eq!(get("PL"), (dec("-70000"), Decimal::ZERO));
    assert_eq!(get("A"), (dec("2460000"), dec("500000")));
    assert_eq!(rows.first().map(|r| (r.node.as_str(), r.level)), Some(("A", 0)));
    assert!(rows.iter().all(|r| r.node != NOT_ASSIGNED));
    // Current ratio: 17,40,000 / 3,90,000 = 4.46 this year; no current liabilities last year.
    let (cur, _) = statement(&k.config, &k.state, "DIV2", 2026, MAR31).unwrap_or_else(|e| panic!("{e:?}"));
    let (prev, check) = statement(&k.config, &k.state, "DIV2", 2025, Date::new(2026, 3, 31)).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(check.balanced);
    let cr = ratios(&cur, &prev).into_iter().find(|r| r.name == "Current ratio").unwrap_or_else(|| panic!("ratio"));
    assert_eq!((cr.current, cr.previous, cr.change_pct), (Some(dec("4.46")), None, None));
    // An unknown version is refused, not a panic.
    assert!(comparative(&k.config, &k.state, "NONE", (2026, MAR31), (2025, Date::new(2026, 3, 31))).is_err());
}
