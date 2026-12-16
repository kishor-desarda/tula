//! Employee expenses (the expenses spec): advances, claims with receipts and allowances,
//! corporate cards, foreign trips, cost assignment, reversal and correction, payment run.
//!
//! Test company EX01 (fictional): company currency LCU, group currency GCU, translated from the
//! company-currency amount at 1 LCU = 0.50 GCU. FCU = 2.00 LCU from 1 Apr 2026, 2.20 LCU from
//! 1 Oct 2026. XCU has no decimals. Input tax code V1: 10 % recoverable (account 204000).
//! Employees E-1 (cost centre CC-SALES) and E-2 (CC-SERV) on reconciliation account 165000;
//! advances on the special-ledger account 165100 (indicator E). Corporate card programme CORP
//! billed in LCU by card company CARD-controlling (220900), clearing account 114600; programme INTL
//! billed in FCU, clearing account 114610. Per diem PD is reduced for meals provided:
//! breakfast 20 % and lunch 40 % of the full-day rate, dinner 15.00, snack 25 % of the day's
//! rate. Mileage KMT: 0.60 per km (0.50 tax free) up to 1,000 km in the fiscal year (from
//! April), 0.40 (all tax free) above.

use ledger_kernel::controlling::ControllingAssign;
use ledger_kernel::expenses::*;
use ledger_kernel::items::{SpecialClass, SpecialLedger};
use ledger_kernel::payments::{self, PaymentRun};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::tax::*;
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(m: u32, day: u32) -> Date {
    Date::new(2026, m, day)
}

fn rate(from: &str, to: &str, valid_from: Date, r: &str) -> Rate {
    Rate {
        rate_type: s("M"),
        from: s(from),
        to: s(to),
        valid_from,
        rate: dec(r),
        from_units: Decimal::ONE,
        to_units: Decimal::ONE,
        quotation: Quotation::Direct,
    }
}

fn employee_partner(name: &str, bank: &str) -> Partner {
    Partner {
        name: s(name),
        kind: AccountKind::Vendor,
        account: Some(s("165000")),
        tolerance_group: None,
        payment_terms: Some(s("IMM")),
        bank_account: Some(s(bank)),
        credit: None,
        interest: None,
    }
}

fn tier(min_hours: u32, amount: &str, tax_free: Option<&str>) -> Tier {
    Tier { min_hours, amount: dec(amount), tax_free: tax_free.map(dec), from_units: None }
}

fn allowance(account: &str, per_unit: bool, cumulate: bool) -> Allowance {
    Allowance { account: s(account), excess_account: Some(s("474400")), per_unit, reductions: BTreeMap::new(), cumulate }
}

fn expense_config() -> ExpenseConfig {
    let et = |account: &str, code: Option<&str>, recoverable: bool| ExpenseType { account: s(account), tax_code: code.map(s), recoverable };
    let mut x = ExpenseConfig { doc_type: s("TE"), advance_account: Some(s("165100")), ..ExpenseConfig::default() };
    x.employees.insert(s("E-1"), Employee { cost_center: Some(s("CC-SALES")) });
    x.employees.insert(s("E-2"), Employee { cost_center: Some(s("CC-SERV")) });
    x.expense_types.insert(s("HOTEL"), et("605000", Some("IN1"), true));
    x.expense_types.insert(s("MEALS"), et("605500", Some("IN1"), false));
    x.expense_types.insert(s("AIR"), et("474200", None, true));
    x.expense_types.insert(s("LOCAL"), et("474200", None, true));
    x.allowances.insert(s("PD"), allowance("474300", false, false));
    x.allowances.insert(s("KM"), allowance("474500", true, false));
    x.rates = vec![
        AllowanceRate {
            allowance: s("PD"),
            region: s("HOME"),
            valid_from: d(4, 1),
            currency: s("LCU"),
            tiers: vec![tier(8, "40", Some("30")), tier(24, "80", Some("60"))],
        },
        AllowanceRate {
            allowance: s("PD"),
            region: s("ABROAD"),
            valid_from: d(4, 1),
            currency: s("FCU"),
            tiers: vec![tier(8, "30", None), tier(24, "60", None)],
        },
        AllowanceRate { allowance: s("KM"), region: s("HOME"), valid_from: d(4, 1), currency: s("LCU"), tiers: vec![tier(0, "0.60", Some("0.50"))] },
    ];
    x.cards.insert(s("CORP"), CardProgram { company: s("CARD-CO"), clearing_account: s("114600"), currency: s("LCU") });
    // Reductions of the per diem for meals provided; mileage with distance tiers.
    if let Some(pd) = x.allowances.get_mut("PD") {
        let pct = |p: &str, base: ReductionBase| Reduction { percent: Some(dec(p)), amount: None, base };
        pd.reductions.insert(s("BREAKFAST"), pct("20", ReductionBase::FullDayRate));
        pd.reductions.insert(s("LUNCH"), pct("40", ReductionBase::FullDayRate));
        pd.reductions.insert(s("DINNER"), Reduction { percent: None, amount: Some(dec("15")), base: ReductionBase::DayRate });
        pd.reductions.insert(s("SNACK"), pct("25", ReductionBase::DayRate));
    }
    x.allowances.insert(s("KMT"), allowance("474500", true, true));
    x.rates.push(AllowanceRate {
        allowance: s("KMT"),
        region: s("HOME"),
        valid_from: d(4, 1),
        currency: s("LCU"),
        tiers: vec![tier(0, "0.60", Some("0.50")), Tier { from_units: Some(dec("1000")), ..tier(0, "0.40", None) }],
    });
    x.cards.insert(s("INTL"), CardProgram { company: s("CARD-CO"), clearing_account: s("114610"), currency: s("FCU") });
    x
}

/// The test company with employee expenses switched on.
fn cfg() -> Config {
    let mut c = sample::config();
    c.company = s("EX01");
    c.local_currency = s("LCU");
    c.group_currency = s("GCU");
    c.currency_decimals = [("LCU", 2), ("GCU", 2), ("FCU", 2), ("XCU", 0)].into_iter().map(|(k, v)| (s(k), v)).collect();
    c.rates = vec![
        rate("FCU", "LCU", d(4, 1), "2.00"),
        rate("FCU", "LCU", d(10, 1), "2.20"),
        rate("XCU", "LCU", d(4, 1), "0.05"),
        rate("LCU", "GCU", d(4, 1), "0.50"),
    ];
    c.group_translation.source = GroupSource::Local;
    let gl = |name: &str| Account::new(name, AccountKind::Gl, false);
    for (no, a) in [
        ("114600", Account { open_items: true, ..gl("Corporate card clearing") }),
        ("114610", Account { open_items: true, ..gl("Corporate card clearing, billed in FCU") }),
        ("204000", gl("Input tax")),
        ("165000", Account::new("Employees (reconciliation)", AccountKind::Vendor, false)),
        ("165100", Account::new("Advances to employees", AccountKind::Vendor, false)),
        ("274000", gl("Payroll clearing")),
        ("605000", gl("Travel: hotels")),
        ("605500", gl("Travel: meals")),
        ("474200", gl("Travel: fares")),
        ("474300", gl("Travel: allowances")),
        ("474400", gl("Taxable allowances")),
        ("474500", gl("Travel: mileage")),
    ] {
        c.accounts.insert(s(no), a);
    }
    c.partners.clear();
    c.partners.insert(s("E-1"), employee_partner("Employee one", "111/BANK01"));
    c.partners.insert(s("E-2"), employee_partner("Employee two", "222/BANK01"));
    c.partners.insert(
        s("CARD-CO"),
        Partner { name: s("Card company"), payment_terms: Some(s("N30")), account: Some(s("220900")), ..employee_partner("", "333/BANK02") },
    );
    c.payment_terms.insert(
        s("IMM"),
        PaymentTerm {
            description: s("Due at once"),
            baseline: BaselineRule::DocumentDate,
            entries: vec![TermEntry { up_to_day: 31, fixed_day: None, add_months: 0, discount1: None, discount2: None, net_days: 0 }],
            customers_only: false,
            vendors_only: false,
            payment_block: false,
        },
    );
    c.payment_methods = vec![PaymentMethod {
        code: s("TRF"),
        bank_account: s("111400"),
        currencies: vec![s("LCU"), s("FCU")],
        min_amount: None,
        max_amount: None,
        needs_bank_details: true,
    }];
    c.series.insert(s("TE"), Series::new("70", 8, false, None));
    c.apar.special_ledger.push(SpecialLedger {
        kind: AccountKind::Vendor,
        indicator: s("E"),
        description: s("Advances to employees"),
        class: SpecialClass::DownPayment,
        accounts: [(s("165000"), s("165100"))].into_iter().collect(),
        noted: false,
        credit_relevant: false,
        targets: vec![],
        offset_account: None,
    });
    // Input tax V1: 10 %.
    c.account_determination.push(AccountRule {
        key: AutoKey::Tax,
        valuation_class: None,
        account: s("204000"),
        credit_account: None,
        modifier: Some(s("INPUT")),
    });
    c.tax.accounts.insert(s("204000"), AccountTax { category: TaxCategory::InputTax, code_optional: false });
    for a in ["605000", "605500"] {
        c.tax.accounts.insert(s(a), AccountTax { category: TaxCategory::InputOnly, code_optional: true });
    }
    c.tax.codes.insert(
        s("IN1"),
        TaxCode {
            description: s("Input tax 10 %"),
            kind: TaxKind::Input,
            country: None,
            supply: Supply::Taxable,
            components: vec![TaxComponent {
                key: s("INPUT"),
                head: None,
                calc: Calc::Percent,
                rates: vec![(Date::new(2020, 1, 1), dec("10"))],
                on_steps: vec![],
                with_net: false,
                posting: TaxPosting::Separate,
                negative: false,
                rounding: TaxRounding::Commercial,
                unit: None,
                discount_relevant: true,
                itc_2b: false,
            }],
            tolerance_abs: None,
            tolerance_pct: None,
            deferred: false,
            gst: false,
            reverse_charge: false,
            lut_required: false,
            common_credit: false,
            valid_from: None,
            valid_to: None,
        },
    );
    c.expenses = Some(Box::new(expense_config()));
    c
}

fn kernel() -> Kernel {
    Kernel::new(cfg())
}

fn ok(k: &mut Kernel, r: ExpenseRequest) -> Document {
    let doc = k.execute(&Request::Expenses(Box::new(r))).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn refused(k: &Kernel, r: ExpenseRequest) -> Rejection {
    match engine::post(&k.config, &k.state, &Request::Expenses(Box::new(r))) {
        Ok(p) => panic!("posted {:?}", p.document.lines),
        Err(e) => e,
    }
}

/// Sum of an account's lines in a document: (document, company, group currency).
fn sum(doc: &Document, account: &str) -> (Decimal, Decimal, Decimal) {
    doc.lines
        .iter()
        .filter(|l| l.account == account)
        .fold((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO), |a, l| (a.0 + l.doc, a.1 + l.local, a.2 + l.group))
}

fn t3(a: &str, b: &str, c: &str) -> (Decimal, Decimal, Decimal) {
    (dec(a), dec(b), dec(c))
}

fn item(doc: &Document, account: &str) -> ItemRef {
    let l = doc.lines.iter().find(|l| l.account == account && l.open_item).unwrap_or_else(|| panic!("no item on {account}"));
    ItemRef { document: doc.number.clone(), line: l.no }
}

fn receipt(t: &str, date: Date, amount: &str) -> Receipt {
    Receipt {
        expense_type: s(t),
        date,
        amount: dec(amount),
        currency: None,
        rate: None,
        card: None,
        no_tax_invoice: false,
        assign: vec![],
        text: None,
    }
}

fn claim(id: &str, emp: &str, date: Date, trip: Option<&str>, receipts: Vec<Receipt>, allowances: Vec<AllowanceClaim>) -> Claim {
    Claim {
        id: s(id),
        employee: s(emp),
        date,
        currency: None,
        trip: trip.map(s),
        receipts,
        allowances,
        private_card: vec![],
        advance_settlement: AdvanceSettlement::Full,
    }
}

fn advance(emp: &str, date: Date, amount: &str, currency: Option<&str>, trip: &str) -> ExpenseRequest {
    ExpenseRequest::Advance(Advance {
        employee: s(emp),
        date,
        amount: dec(amount),
        currency: currency.map(s),
        trip: Some(s(trip)),
        account: s("111400"),
    })
}

fn per_diem(region: &str, date: Date, days: &[u32]) -> AllowanceClaim {
    AllowanceClaim { allowance: s("PD"), region: s(region), date, days: days.to_vec(), units: None, assign: vec![], provided: vec![] }
}

fn card(txn: &str) -> Option<CardUse> {
    Some(CardUse { txn: s(txn), program: None, billed: None })
}

fn statement(date: Date, reference: &str, txns: &[(&str, &str, &str)]) -> ExpenseRequest {
    ExpenseRequest::CardStatement(CardStatement {
        program: s("CORP"),
        date,
        reference: Some(s(reference)),
        transactions: txns.iter().map(|(id, e, a)| CardTransaction { id: s(id), employee: s(e), date, amount: dec(a), text: None }).collect(),
    })
}

/// Pays the employees' open items (account 165000) due by `date`; returns the amounts paid.
fn pay_employees(k: &mut Kernel, date: Date) -> Vec<Decimal> {
    let run = PaymentRun { date, next_date: date, methods: vec![s("TRF")], doc_type: s("PY"), accounts: vec![s("165000")], user_group: None };
    let prop = payments::proposal(&k.config, &k.state, &run).unwrap_or_else(|e| panic!("{e:?}"));
    for r in payments::payment_requests(&k.config, &run, &prop) {
        k.execute(&r).unwrap_or_else(|e| panic!("{e:?}"));
        check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    }
    prop.payments.iter().map(|p| p.amount).collect()
}

/// The hotel / meals / fare claim of E-1 used by EXP-003 and EXP-016.
fn hotel_claim() -> Claim {
    let mut hotel = receipt("HOTEL", d(6, 8), "220");
    hotel.assign = vec![
        CostShare { cost_center: Some(s("CC-SALES")), controlling: None, percent: dec("60") },
        CostShare { cost_center: None, controlling: Some(ControllingAssign::order("ORD-7")), percent: dec("40") },
    ];
    let mut air = receipt("AIR", d(6, 7), "300");
    air.assign = vec![CostShare { cost_center: None, controlling: Some(ControllingAssign::wbs("P-100.1")), percent: dec("100") }];
    claim("CL-2", "E-1", d(6, 10), None, vec![hotel, receipt("MEALS", d(6, 9), "55"), air], vec![])
}

/// EXP-001, EXP-003, EXP-004, EXP-005, EXP-012, EXP-013: claim of E-1 on 10 Jun 2026 in LCU.
/// Hotel 220.00 gross with tax V1, split 60 % to cost centre CC-SALES (132.00 = 120.00 net +
/// 12.00 tax) and 40 % to order ORD-7 (88.00 = 80.00 + 8.00). Meals 55.00: tax not
/// recoverable for the type, so 55.00 gross is the cost (employee's cost centre). Fare 300.00
/// to project element P-100.1. Employee 165000: credit 575.00 (group 287.50). Paid by the
/// payment run on 15 Jun: 575.00.
#[test]
fn exp_claim_tax_split_and_payment_run() {
    let mut k = kernel();
    let c = ok(&mut k, ExpenseRequest::Claim(hotel_claim()));
    assert_eq!(c.doc_type, "TE");
    assert_eq!(sum(&c, "605000"), t3("200", "200", "100"));
    assert_eq!(sum(&c, "204000"), t3("20", "20", "10"));
    assert_eq!(sum(&c, "605500"), t3("55", "55", "27.5"));
    assert_eq!(sum(&c, "474200"), t3("300", "300", "150"));
    assert_eq!(sum(&c, "165000"), t3("-575", "-575", "-287.5"));
    let hotel: Vec<(Decimal, Option<String>, Option<ControllingAssign>)> =
        c.lines.iter().filter(|l| l.account == "605000").map(|l| (l.doc, l.cost_center.clone(), l.controlling.clone())).collect();
    assert_eq!(hotel, vec![(dec("120"), Some(s("CC-SALES")), None), (dec("80"), None, Some(ControllingAssign::order("ORD-7")))]);
    let meals = c.lines.iter().find(|l| l.account == "605500").expect("meals");
    assert_eq!((meals.cost_center.as_deref(), meals.tax_code.as_deref()), (Some("CC-SALES"), None));
    let air = c.lines.iter().find(|l| l.account == "474200").expect("fare");
    assert_eq!(air.controlling, Some(ControllingAssign::wbs("P-100.1")));
    let tax: Decimal = c.tax_items.iter().map(|t| t.tax_doc).sum();
    assert_eq!(tax, dec("20"));
    let it = item(&c, "165000");
    assert_eq!(pay_employees(&mut k, d(6, 15)), vec![dec("575")]);
    assert!(k.state.cleared.contains_key(&it));
    assert_eq!(k.state.balance("165000").local, Decimal::ZERO);
}

/// EXP-002, EXP-006, EXP-007, EXP-013: advance 500.00 to E-1 for trip T-1 on 1 Jul (special
/// ledger E: account 165100), then the claim on 20 Jul: fare 360.00; per diem at home for
/// days of 24, 24 and 10 hours = 80 + 80 + 40 = 200.00, of which 60 + 60 + 30 = 150.00 tax
/// free (474300) and 50.00 taxable excess (474400). Advance cleared (165100 -500.00); the
/// employee is owed 560.00 - 500.00 = 60.00, paid by the run on 25 Jul.
#[test]
fn exp_advance_settled_by_claim() {
    let mut k = kernel();
    let a = ok(&mut k, advance("E-1", d(7, 1), "500", None, "T-1"));
    assert_eq!(sum(&a, "165100"), t3("500", "500", "250"));
    assert_eq!(sum(&a, "111400"), t3("-500", "-500", "-250"));
    let adv = item(&a, "165100");
    assert_eq!(a.lines.iter().find(|l| l.account == "165100").and_then(|l| l.special.clone()), Some(s("E")));
    // The run does not pay or collect the advance (special-ledger item).
    assert!(pay_employees(&mut k, d(7, 2)).is_empty());
    let c = ok(
        &mut k,
        ExpenseRequest::Claim(claim(
            "CL-3",
            "E-1",
            d(7, 20),
            Some("T-1"),
            vec![receipt("AIR", d(7, 5), "360")],
            vec![per_diem("HOME", d(7, 5), &[24, 24, 10])],
        )),
    );
    assert_eq!(sum(&c, "474200"), t3("360", "360", "180"));
    assert_eq!(sum(&c, "474300"), t3("150", "150", "75"));
    assert_eq!(sum(&c, "474400"), t3("50", "50", "25"));
    assert_eq!(sum(&c, "165100"), t3("-500", "-500", "-250"));
    assert_eq!(sum(&c, "165000"), t3("-60", "-60", "-30"));
    assert!(k.state.cleared.contains_key(&adv));
    assert_eq!(pay_employees(&mut k, d(7, 25)), vec![dec("60")]);
    assert_eq!(k.state.balance("165100").local, Decimal::ZERO);
    assert_eq!(k.state.balance("165000").local, Decimal::ZERO);
}

/// EXP-008, EXP-011, EXP-018: advance 400.00 for trip T-2 on 1 Aug; claim on 3 Aug: meals
/// 55.00 and 100 km at 0.60 = 60.00, of which 0.50 x 100 = 50.00 tax free (474500) and 10.00
/// taxable (474400). Claim 115.00 against the advance 400.00: the employee owes 285.00 (debit
/// 165000), deducted through payroll clearing 274000 on 31 Aug. The employee ledger shows four
/// items, none open.
#[test]
fn exp_advance_above_claim_recovered() {
    let mut k = kernel();
    ok(&mut k, advance("E-1", d(8, 1), "400", None, "T-2"));
    let km = AllowanceClaim {
        allowance: s("KM"),
        region: s("HOME"),
        date: d(8, 2),
        days: vec![],
        units: Some(dec("100")),
        assign: vec![],
        provided: vec![],
    };
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-4", "E-1", d(8, 3), Some("T-2"), vec![receipt("MEALS", d(8, 2), "55")], vec![km])));
    assert_eq!(sum(&c, "605500"), t3("55", "55", "27.5"));
    assert_eq!(sum(&c, "474500"), t3("50", "50", "25"));
    assert_eq!(sum(&c, "474400"), t3("10", "10", "5"));
    assert_eq!(sum(&c, "165100"), t3("-400", "-400", "-200"));
    assert_eq!(sum(&c, "165000"), t3("285", "285", "142.5"));
    let owed = item(&c, "165000");
    let r = ok(&mut k, ExpenseRequest::Recover(Recovery { employee: s("E-1"), date: d(8, 31), account: s("274000"), items: vec![owed.clone()] }));
    assert_eq!(sum(&r, "274000"), t3("285", "285", "142.5"));
    assert_eq!(sum(&r, "165000"), t3("-285", "-285", "-142.5"));
    assert!(k.state.cleared.contains_key(&owed));
    let rows = employee_ledger(&k.config, &k.state, "E-1").expect("ledger");
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|r| !r.open));
    assert_eq!(rows.iter().map(|r| r.local).sum::<Decimal>(), Decimal::ZERO);
}

/// EXP-009, EXP-010, EXP-007: trip T-3 of E-2 in FCU. Advance FCU 300.00 on 1 Sep at 2.00 =
/// 600.00 LCU (group 300.00). Claim on 5 Oct in FCU, translated at 2.20: hotel FCU 150.00 (no
/// tax invoice: gross cost) = 330.00 LCU; taxi XCU 4,000 at the receipt's rate 0.025 = FCU
/// 100.00 = 220.00 LCU; per diem abroad one full day FCU 60.00 = 132.00 LCU. Total FCU
/// 310.00; advance cleared at its own 600.00 LCU; employee owed FCU 10.00 = 22.00 LCU.
/// Company currency: 330 + 220 + 132 - 600 - 22 = 60.00 realised exchange gain (330900),
/// group 165 + 110 + 66 - 300 - 11 = 30.00. The run pays FCU 10.00 on 10 Oct.
#[test]
fn exp_foreign_trip_with_advance_exchange_difference() {
    let mut k = kernel();
    let a = ok(&mut k, advance("E-2", d(9, 1), "300", Some("FCU"), "T-3"));
    assert_eq!(sum(&a, "165100"), t3("300", "600", "300"));
    let mut hotel = receipt("HOTEL", d(10, 2), "150");
    hotel.no_tax_invoice = true;
    let mut taxi = receipt("LOCAL", d(10, 3), "4000");
    (taxi.currency, taxi.rate) = (Some(s("XCU")), Some(dec("0.025")));
    let mut c = claim("CL-5", "E-2", d(10, 5), Some("T-3"), vec![hotel, taxi], vec![per_diem("ABROAD", d(10, 2), &[24])]);
    c.currency = Some(s("FCU"));
    let doc = ok(&mut k, ExpenseRequest::Claim(c));
    assert_eq!(doc.currency, "FCU");
    assert_eq!(sum(&doc, "605000"), t3("150", "330", "165"));
    assert_eq!(sum(&doc, "204000"), t3("0", "0", "0"));
    assert_eq!(sum(&doc, "474200"), t3("100", "220", "110"));
    assert_eq!(sum(&doc, "474300"), t3("60", "132", "66"));
    assert_eq!(sum(&doc, "165100"), t3("-300", "-600", "-300"));
    assert_eq!(sum(&doc, "165000"), t3("-10", "-22", "-11"));
    assert_eq!(sum(&doc, "330900"), t3("0", "-60", "-30"));
    assert!(doc.lines.iter().filter(|l| l.account == "605000").all(|l| l.cost_center.as_deref() == Some("CC-SERV")));
    assert_eq!(pay_employees(&mut k, d(10, 10)), vec![dec("10")]);
    assert_eq!(k.state.balance("165000").local, Decimal::ZERO);
    assert_eq!(k.state.balance("165100").local, Decimal::ZERO);
}

/// EXP-014, EXP-015, EXP-008: statement of 30 Jun: C-1 E-1 330.00, C-2 E-1 44.00, C-3 E-2
/// 120.00; card company 220900 credit 494.00, clearing 114600 debit per transaction. Claim of
/// E-1 on 5 Jul: hotel paid with C-1, 330.00 gross = 300.00 + tax 30.00, credits the clearing
/// account (clears C-1); C-2 was private: clearing credit 44.00 and the employee owes 44.00
/// (165000 debit), recovered through payroll on 31 Jul. C-3 stays open.
#[test]
fn exp_card_statement_then_claim_with_private_use() {
    let mut k = kernel();
    let st = ok(&mut k, statement(d(6, 30), "ST-1", &[("C-1", "E-1", "330"), ("C-2", "E-1", "44"), ("C-3", "E-2", "120")]));
    assert_eq!(sum(&st, "114600"), t3("494", "494", "247"));
    assert_eq!(sum(&st, "220900"), t3("-494", "-494", "-247"));
    let mut hotel = receipt("HOTEL", d(6, 20), "330");
    hotel.card = card("C-1");
    let mut c = claim("CL-6", "E-1", d(7, 5), None, vec![hotel], vec![]);
    c.private_card = vec![CardUse { txn: s("C-2"), program: None, billed: None }];
    let doc = ok(&mut k, ExpenseRequest::Claim(c));
    assert_eq!(sum(&doc, "605000"), t3("300", "300", "150"));
    assert_eq!(sum(&doc, "204000"), t3("30", "30", "15"));
    assert_eq!(sum(&doc, "114600"), t3("-374", "-374", "-187"));
    assert_eq!(sum(&doc, "165000"), t3("44", "44", "22"));
    let open_card: Vec<String> = k
        .state
        .open
        .iter()
        .filter_map(|r| k.state.documents.get(&r.document).and_then(|d| d.lines.iter().find(|l| l.no == r.line)))
        .filter(|l| l.account == "114600")
        .filter_map(|l| l.assignment.clone())
        .collect();
    assert_eq!(open_card, vec![s("C-3")]);
    let owed = item(&doc, "165000");
    ok(&mut k, ExpenseRequest::Recover(Recovery { employee: s("E-1"), date: d(7, 31), account: s("274000"), items: vec![owed] }));
    assert_eq!(k.state.balance("165000").local, Decimal::ZERO);
    assert_eq!(k.state.balance("114600").local, dec("120"));
}

/// EXP-016: claim before statement. E-2 claims a fare of 120.00 paid with card transaction C-9
/// (programme and billed amount from the receipt) on 2 Jul: 474200 120.00 against an open
/// credit on 114600; nothing owed to the employee. The statement of 31 Jul with C-9 at 125.00
/// is refused; at 120.00 it clears the claim's item: 114600 nets to zero, card company 120.00.
#[test]
fn exp_claim_before_statement_matched() {
    let mut k = kernel();
    let mut air = receipt("AIR", d(7, 1), "120");
    air.card = Some(CardUse { txn: s("C-9"), program: Some(s("CORP")), billed: Some(dec("120")) });
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-7", "E-2", d(7, 2), None, vec![air], vec![])));
    assert_eq!(sum(&c, "474200"), t3("120", "120", "60"));
    assert_eq!(sum(&c, "114600"), t3("-120", "-120", "-60"));
    assert_eq!(sum(&c, "165000"), t3("0", "0", "0"));
    let claimed = item(&c, "114600");
    assert!(matches!(refused(&k, statement(d(7, 31), "ST-2", &[("C-9", "E-2", "125")])), Rejection::ExpenseInvalid(_)));
    let st = ok(&mut k, statement(d(7, 31), "ST-2", &[("C-9", "E-2", "120")]));
    assert_eq!(sum(&st, "114600"), t3("120", "120", "60"));
    assert_eq!(sum(&st, "220900"), t3("-120", "-120", "-60"));
    assert!(k.state.cleared.contains_key(&claimed));
    assert_eq!(k.state.balance("114600").local, Decimal::ZERO);
}

/// EXP-017: the settled claim of EXP-006 (advance 500.00, claim 560.00, 60.00 paid) reversed on
/// 10 Aug: fare -360.00, allowance -150.00, taxable excess -50.00; the employee owes back
/// everything received, 500.00 + 60.00 = 560.00 (165000 debit). The ordinary reversal of the
/// claim document, a second claim with the same number and a correction of the reversed claim
/// are refused.
#[test]
fn exp_reverse_settled_claim() {
    let mut k = kernel();
    ok(&mut k, advance("E-1", d(7, 1), "500", None, "T-1"));
    let c = ok(
        &mut k,
        ExpenseRequest::Claim(claim(
            "CL-3",
            "E-1",
            d(7, 20),
            Some("T-1"),
            vec![receipt("AIR", d(7, 5), "360")],
            vec![per_diem("HOME", d(7, 5), &[24, 24, 10])],
        )),
    );
    assert_eq!(pay_employees(&mut k, d(7, 25)), vec![dec("60")]);
    let blocked = k.execute(&sample::reverse(d(8, 10), &c.number));
    assert!(matches!(blocked, Err(Rejection::ReversalBlocked { .. })), "{blocked:?}");
    let r = ok(&mut k, ExpenseRequest::Reverse(ClaimReversal { claim: s("CL-3"), date: d(8, 10) }));
    assert_eq!(sum(&r, "474200"), t3("-360", "-360", "-180"));
    assert_eq!(sum(&r, "474300"), t3("-150", "-150", "-75"));
    assert_eq!(sum(&r, "474400"), t3("-50", "-50", "-25"));
    assert_eq!(sum(&r, "165000"), t3("560", "560", "280"));
    assert!(k.state.expenses.claims.get("CL-3").is_some_and(|c| c.reversed && c.documents.len() == 2));
    for a in ["474200", "474300", "474400"] {
        assert_eq!(k.state.balance(a).local, Decimal::ZERO);
    }
    let again = claim("CL-3", "E-1", d(8, 11), Some("T-1"), vec![receipt("AIR", d(7, 5), "360")], vec![]);
    assert!(matches!(refused(&k, ExpenseRequest::Claim(again.clone())), Rejection::ExpenseInvalid(_)));
    assert!(matches!(refused(&k, ExpenseRequest::Correct(again)), Rejection::ExpenseInvalid(_)));
}

/// EXP-017: the paid claim of EXP-003 corrected on 20 Jun: the fare was 250.00, not 300.00.
/// The correction negates the claim (hotel -120.00 / -80.00, tax -20.00, meals -55.00, fare
/// -300.00) and posts the new version (120.00 / 80.00, 20.00, 55.00, 250.00): net fare -50.00
/// and the employee owes 50.00 (165000 debit, group 25.00). Tax items net to zero.
#[test]
fn exp_correct_settled_claim() {
    let mut k = kernel();
    ok(&mut k, ExpenseRequest::Claim(hotel_claim()));
    assert_eq!(pay_employees(&mut k, d(6, 15)), vec![dec("575")]);
    let mut c = hotel_claim();
    c.date = d(6, 20);
    if let Some(r) = c.receipts.iter_mut().find(|r| r.expense_type == "AIR") {
        r.amount = dec("250");
    }
    let x = ok(&mut k, ExpenseRequest::Correct(c));
    assert_eq!(sum(&x, "605000"), t3("0", "0", "0"));
    assert_eq!(sum(&x, "204000"), t3("0", "0", "0"));
    assert_eq!(sum(&x, "605500"), t3("0", "0", "0"));
    assert_eq!(sum(&x, "474200"), t3("-50", "-50", "-25"));
    assert_eq!(sum(&x, "165000"), t3("50", "50", "25"));
    assert_eq!(x.lines.iter().filter(|l| l.account == "474200").map(|l| l.doc).collect::<Vec<_>>(), vec![dec("250"), dec("-300")]);
    assert_eq!(x.tax_items.iter().map(|t| t.tax_local).sum::<Decimal>(), Decimal::ZERO);
    assert_eq!(k.state.balance("474200").local, dec("250"));
    assert_eq!(k.state.balance("165000").local, dec("50"));
}

/// EXP-015, EXP-017: card transaction C-5 (E-1, 80.00, statement of 30 Sep) claimed as meals
/// on 2 Oct; corrected on 5 Oct to private use (meals -80.00, employee owes 80.00; the card
/// item stays matched); the claim reversed on 6 Oct: the card transaction is open again
/// (114600 debit 80.00) and the employee no longer owes (165000 credit 80.00). A new claim on
/// 7 Oct takes C-5 as business meals and clears it.
#[test]
fn exp_card_claim_corrected_and_reversed() {
    let mut k = kernel();
    ok(&mut k, statement(d(9, 30), "ST-3", &[("C-5", "E-1", "80")]));
    let mut meals = receipt("MEALS", d(9, 28), "80");
    meals.card = card("C-5");
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-10", "E-1", d(10, 2), None, vec![meals.clone()], vec![])));
    assert_eq!(sum(&c, "605500"), t3("80", "80", "40"));
    assert_eq!(sum(&c, "114600"), t3("-80", "-80", "-40"));
    assert_eq!(sum(&c, "165000"), t3("0", "0", "0"));
    let mut private = claim("CL-10", "E-1", d(10, 5), None, vec![], vec![]);
    private.private_card = vec![CardUse { txn: s("C-5"), program: None, billed: None }];
    let x = ok(&mut k, ExpenseRequest::Correct(private));
    assert_eq!(sum(&x, "605500"), t3("-80", "-80", "-40"));
    assert_eq!(sum(&x, "114600"), t3("0", "0", "0"));
    assert_eq!(sum(&x, "165000"), t3("80", "80", "40"));
    let r = ok(&mut k, ExpenseRequest::Reverse(ClaimReversal { claim: s("CL-10"), date: d(10, 6) }));
    assert_eq!(sum(&r, "605500"), t3("0", "0", "0"));
    assert_eq!(sum(&r, "114600"), t3("80", "80", "40"));
    assert_eq!(sum(&r, "165000"), t3("-80", "-80", "-40"));
    assert_eq!(k.state.balance("114600").local, dec("80"));
    let again = ok(&mut k, ExpenseRequest::Claim(claim("CL-11", "E-1", d(10, 7), None, vec![meals], vec![])));
    assert_eq!(sum(&again, "114600"), t3("-80", "-80", "-40"));
    assert_eq!(k.state.balance("114600").local, Decimal::ZERO);
    assert_eq!(k.state.balance("605500").local, dec("80"));
}

/// EXP-019, EXP-020: off unless configured; refusals of bad input.
#[test]
fn exp_off_unless_configured_and_refusals() {
    let off = Kernel::new(sample::config());
    let r = refused(&off, ExpenseRequest::Claim(claim("CL-1", "E-1", d(6, 1), None, vec![receipt("AIR", d(6, 1), "10")], vec![])));
    assert!(matches!(r, Rejection::ExpenseInvalid(ref m) if m.contains("not configured")), "{r:?}");

    let mut k = kernel();
    let bad = |e: Rejection| matches!(e, Rejection::ExpenseInvalid(_));
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "X-9", d(6, 1), None, vec![receipt("AIR", d(6, 1), "10")], vec![])))));
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-1", d(6, 1), None, vec![receipt("TAXI?", d(6, 1), "10")], vec![])))));
    let mut split = receipt("AIR", d(6, 1), "10");
    split.assign = vec![
        CostShare { cost_center: Some(s("CC-SALES")), controlling: None, percent: dec("60") },
        CostShare { cost_center: Some(s("CC-SERV")), controlling: None, percent: dec("30") },
    ];
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-1", d(6, 1), None, vec![split], vec![])))));
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-1", d(6, 1), None, vec![], vec![per_diem("HOME", d(6, 1), &[25])])))));
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-1", d(6, 1), None, vec![], vec![])))));
    ok(&mut k, statement(d(6, 30), "ST-1", &[("C-3", "E-2", "120")]));
    let mut other = receipt("AIR", d(6, 20), "120");
    other.card = card("C-3");
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-1", d(7, 1), None, vec![other], vec![])))));
    let mut unbilled = receipt("AIR", d(6, 20), "120");
    unbilled.card = Some(CardUse { txn: s("C-99"), program: Some(s("CORP")), billed: None });
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-2", d(7, 1), None, vec![unbilled], vec![])))));
    let mut unknown = receipt("AIR", d(6, 20), "120");
    unknown.card = Some(CardUse { txn: s("C-98"), program: Some(s("NONE")), billed: Some(dec("120")) });
    assert!(bad(refused(&k, ExpenseRequest::Claim(claim("CL-1", "E-2", d(7, 1), None, vec![unknown], vec![])))));
    assert!(bad(refused(&k, statement(d(7, 1), "ST-9", &[("C-3", "E-2", "120")]))));
    assert!(matches!(refused(&k, advance("E-1", d(7, 1), "0", None, "T")), Rejection::NotPositive(_)));
}

// ---------------------------------------------------------------- reductions, tiers, currencies

fn kernel_with(f: impl FnOnce(&mut ExpenseConfig)) -> Kernel {
    let mut c = cfg();
    if let Some(x) = c.expenses.as_deref_mut() {
        f(x);
    }
    Kernel::new(c)
}

fn provided(day: u32, item: &str) -> Provided {
    Provided { day, item: s(item) }
}

fn km(allowance: &str, date: Date, units: &str) -> AllowanceClaim {
    AllowanceClaim { allowance: s(allowance), region: s("HOME"), date, days: vec![], units: Some(dec(units)), assign: vec![], provided: vec![] }
}

/// Open items on an account: (document amount, company amount, special-ledger indicator).
fn open_items(k: &Kernel, account: &str) -> Vec<(Decimal, Decimal, Option<String>)> {
    k.state
        .open
        .iter()
        .filter_map(|r| k.state.documents.get(&r.document).and_then(|d| d.lines.iter().find(|l| l.no == r.line)))
        .filter(|l| l.account == account)
        .map(|l| (l.doc, l.local, l.special.clone()))
        .collect()
}

/// EXP-021, EXP-022: per diem at home for days of 24, 24 and 10 hours (rates 80 / 60 tax free,
/// 40 / 30 tax free) with meals provided. Day 1 breakfast: 20 % of the full-day rate 80 =
/// 16.00, paid 64.00, tax free 60 - 16 = 44.00. Day 2 breakfast, lunch (40 % = 32.00) and
/// dinner (15.00): reduction 63.00, paid 17.00, tax free max(60 - 63, 0) = 0. Day 3 breakfast
/// 16.00 and snack 25 % of the day's rate 40 = 10.00: paid 14.00, tax free 30 - 26 = 4.00. Paid
/// 95.00: 48.00 tax free (474300), 47.00 taxable excess (474400). Unknown items, days outside
/// the claim, an item given twice and reductions on an allowance per unit are refused.
#[test]
fn exp_per_diem_reduced_for_meals_provided() {
    let mut k = kernel();
    let mut pd = per_diem("HOME", d(7, 5), &[24, 24, 10]);
    pd.provided = vec![
        provided(1, "BREAKFAST"),
        provided(2, "BREAKFAST"),
        provided(2, "LUNCH"),
        provided(2, "DINNER"),
        provided(3, "BREAKFAST"),
        provided(3, "SNACK"),
    ];
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-21", "E-1", d(7, 10), None, vec![], vec![pd.clone()])));
    assert_eq!(sum(&c, "474300"), t3("48", "48", "24"));
    assert_eq!(sum(&c, "474400"), t3("47", "47", "23.5"));
    assert_eq!(sum(&c, "165000"), t3("-95", "-95", "-47.5"));
    let bad = |p: Vec<Provided>| {
        let mut a = pd.clone();
        a.provided = p;
        ExpenseRequest::Claim(claim("CL-22", "E-1", d(7, 10), None, vec![], vec![a]))
    };
    for p in [vec![provided(1, "TEA")], vec![provided(4, "LUNCH")], vec![provided(0, "LUNCH")], vec![provided(2, "LUNCH"), provided(2, "LUNCH")]] {
        assert!(matches!(refused(&k, bad(p)), Rejection::ExpenseInvalid(_)));
    }
    let mut m = km("KM", d(7, 5), "10");
    m.provided = vec![provided(1, "LUNCH")];
    assert!(matches!(refused(&k, ExpenseRequest::Claim(claim("CL-22", "E-1", d(7, 10), None, vec![], vec![m]))), Rejection::ExpenseInvalid(_)));
}

/// EXP-023: mileage KMT with distance tiers counted per employee over the fiscal year. E-1:
/// 9 Jun 800 km = 480.00 (400.00 tax free, 80.00 taxable). 20 Jun 300 km and 100 km: from
/// 800 km, 200 km at 0.60 (100.00 tax free) and 100 km at 0.40, then 100 km at 0.40: 200.00,
/// of which 180.00 tax free and 20.00 taxable. E-2 on 20 Jun, 500 km: 300.00 (250.00 / 50.00),
/// its own count. E-1 on 25 Jun, 100 km from 1,200 km: 40.00. After the 9 Jun claim is
/// reversed, 100 km on 30 Jun count from 500 km: 60.00 (50.00 / 10.00).
#[test]
fn exp_mileage_distance_tiers_over_the_year() {
    let mut k = kernel();
    let a = ok(&mut k, ExpenseRequest::Claim(claim("CL-23", "E-1", d(6, 9), None, vec![], vec![km("KMT", d(6, 8), "800")])));
    assert_eq!(sum(&a, "474500"), t3("400", "400", "200"));
    assert_eq!(sum(&a, "474400"), t3("80", "80", "40"));
    assert_eq!(sum(&a, "165000"), t3("-480", "-480", "-240"));
    let b = ok(
        &mut k,
        ExpenseRequest::Claim(claim("CL-24", "E-1", d(6, 20), None, vec![], vec![km("KMT", d(6, 15), "300"), km("KMT", d(6, 18), "100")])),
    );
    assert_eq!(sum(&b, "474500"), t3("180", "180", "90"));
    assert_eq!(sum(&b, "474400"), t3("20", "20", "10"));
    assert_eq!(sum(&b, "165000"), t3("-200", "-200", "-100"));
    let e2 = ok(&mut k, ExpenseRequest::Claim(claim("CL-25", "E-2", d(6, 20), None, vec![], vec![km("KMT", d(6, 19), "500")])));
    assert_eq!(sum(&e2, "474500"), t3("250", "250", "125"));
    assert_eq!(sum(&e2, "474400"), t3("50", "50", "25"));
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-26", "E-1", d(6, 25), None, vec![], vec![km("KMT", d(6, 24), "100")])));
    assert_eq!(sum(&c, "474500"), t3("40", "40", "20"));
    assert_eq!(sum(&c, "474400"), t3("0", "0", "0"));
    ok(&mut k, ExpenseRequest::Reverse(ClaimReversal { claim: s("CL-23"), date: d(6, 26) }));
    let e = ok(&mut k, ExpenseRequest::Claim(claim("CL-27", "E-1", d(6, 30), None, vec![], vec![km("KMT", d(6, 29), "100")])));
    assert_eq!(sum(&e, "474500"), t3("50", "50", "25"));
    assert_eq!(sum(&e, "474400"), t3("10", "10", "5"));
}

/// EXP-024: advance LCU 440.00 to E-2 for trip T-7 on 1 Sep; claim in FCU on 5 Oct (2.20):
/// fare FCU 250.00 = 550.00 LCU. At the advance's own rate (default) the advance counts FCU
/// 440 / 2.20 = 200.00 and is cleared at its 440.00 LCU; the employee is owed FCU 50.00 =
/// 110.00 LCU. No exchange difference. The run pays FCU 50.00.
#[test]
fn exp_advance_in_other_currency_at_advance_rate() {
    let mut k = kernel();
    ok(&mut k, advance("E-2", d(9, 1), "440", None, "T-7"));
    let mut c = claim("CL-28", "E-2", d(10, 5), Some("T-7"), vec![receipt("AIR", d(10, 2), "250")], vec![]);
    c.currency = Some(s("FCU"));
    let doc = ok(&mut k, ExpenseRequest::Claim(c));
    assert_eq!(sum(&doc, "474200"), t3("250", "550", "275"));
    assert_eq!(sum(&doc, "165100"), t3("-200", "-440", "-220"));
    assert_eq!(sum(&doc, "165000"), t3("-50", "-110", "-55"));
    assert_eq!(sum(&doc, "330600"), t3("0", "0", "0"));
    assert_eq!(sum(&doc, "330900"), t3("0", "0", "0"));
    assert_eq!(pay_employees(&mut k, d(10, 10)), vec![dec("50")]);
    assert_eq!(k.state.balance("165100").local, Decimal::ZERO);
}

/// EXP-025: advance FCU 100.00 to E-1 for trip T-9 on 1 Sep (2.00: 200.00 LCU); claim in LCU on
/// 5 Oct: fare 330.00. At the claim date's rate the advance counts 220.00: cleared at its
/// 200.00 LCU (group 100.00), the employee is owed 110.00 and the gain of 20.00 (group 10.00)
/// is realised (330900). At the advance's own rate the advance counts 200.00 and the employee
/// is owed 130.00, with no exchange difference.
#[test]
fn exp_advance_in_other_currency_at_claim_date_rate() {
    let fare = || ExpenseRequest::Claim(claim("CL-29", "E-1", d(10, 5), Some("T-9"), vec![receipt("AIR", d(10, 2), "330")], vec![]));
    let mut k = kernel_with(|x| x.advance_rate = AdvanceRate::ClaimDate);
    let a = ok(&mut k, advance("E-1", d(9, 1), "100", Some("FCU"), "T-9"));
    assert_eq!(sum(&a, "165100"), t3("100", "200", "100"));
    let doc = ok(&mut k, fare());
    assert_eq!(sum(&doc, "474200"), t3("330", "330", "165"));
    assert_eq!(sum(&doc, "165100"), t3("-220", "-200", "-100"));
    assert_eq!(sum(&doc, "165000"), t3("-110", "-110", "-55"));
    assert_eq!(sum(&doc, "330900"), t3("0", "-20", "-10"));
    assert_eq!(k.state.balance("165100").local, Decimal::ZERO);
    let mut k = kernel();
    ok(&mut k, advance("E-1", d(9, 1), "100", Some("FCU"), "T-9"));
    let doc = ok(&mut k, fare());
    assert_eq!(sum(&doc, "165100"), t3("-200", "-200", "-100"));
    assert_eq!(sum(&doc, "165000"), t3("-130", "-130", "-65"));
    assert_eq!(sum(&doc, "330900"), t3("0", "0", "0"));
}

/// EXP-026: card programme INTL billed in FCU, claim in LCU. Statement of 30 Sep (2.00): C-21
/// FCU 100.00, C-22 FCU 50.00, C-23 FCU 10.00 for E-1: 114610 debit FCU 160.00 = 320.00 LCU.
/// Claim of E-1 on 5 Oct (2.20): fare with receipt FCU 100.00 on C-21 (receipt in the billing
/// currency: at the table rate of 28 Sep, 200.00); local fare with receipt LCU 104.00 on C-22
/// (the card's rate); C-23 FCU 10.00 private at the claim date = 22.00 owed by the employee.
/// The card items are cleared at their own 200.00, 100.00 and 20.00 LCU: 114610 credit
/// 326.00 LCU in the document, 320.00 in company currency; exchange gain 6.00 (group 3.00).
/// Claim first: E-2 on 5 Oct, fare LCU 63.00 on C-24 billed FCU 30.00, an open credit of 63.00
/// on 114610; the statement of 31 Oct (2.20: 66.00 LCU) clears it at 63.00, loss 3.00.
#[test]
fn exp_card_billed_in_other_currency() {
    let mut k = kernel();
    let intl = |date: Date, reference: &str, txns: &[(&str, &str, &str)]| match statement(date, reference, txns) {
        ExpenseRequest::CardStatement(mut x) => {
            x.program = s("INTL");
            ExpenseRequest::CardStatement(x)
        }
        other => other,
    };
    let st = ok(&mut k, intl(d(9, 30), "ST-21", &[("C-21", "E-1", "100"), ("C-22", "E-1", "50"), ("C-23", "E-1", "10")]));
    assert_eq!(st.currency, "FCU");
    assert_eq!(sum(&st, "114610"), t3("160", "320", "160"));
    assert_eq!(sum(&st, "220900"), t3("-160", "-320", "-160"));
    let mut air = receipt("AIR", d(9, 28), "100");
    (air.currency, air.card) = (Some(s("FCU")), card("C-21"));
    let mut taxi = receipt("LOCAL", d(9, 29), "104");
    taxi.card = card("C-22");
    let mut c = claim("CL-30", "E-1", d(10, 5), None, vec![air, taxi], vec![]);
    c.private_card = vec![CardUse { txn: s("C-23"), program: None, billed: None }];
    let doc = ok(&mut k, ExpenseRequest::Claim(c));
    assert_eq!(doc.currency, "LCU");
    assert_eq!(sum(&doc, "474200"), t3("304", "304", "152"));
    assert_eq!(sum(&doc, "114610"), t3("-326", "-320", "-160"));
    assert_eq!(sum(&doc, "165000"), t3("22", "22", "11"));
    assert_eq!(sum(&doc, "330900"), t3("0", "-6", "-3"));
    assert_eq!(k.state.balance("114610").local, Decimal::ZERO);
    let mut fare = receipt("AIR", d(10, 4), "63");
    fare.card = Some(CardUse { txn: s("C-24"), program: Some(s("INTL")), billed: Some(dec("30")) });
    let c = ok(&mut k, ExpenseRequest::Claim(claim("CL-31", "E-2", d(10, 5), None, vec![fare], vec![])));
    assert_eq!(sum(&c, "474200"), t3("63", "63", "31.5"));
    assert_eq!(sum(&c, "114610"), t3("-63", "-63", "-31.5"));
    assert_eq!(sum(&c, "165000"), t3("0", "0", "0"));
    assert!(matches!(refused(&k, intl(d(10, 31), "ST-22", &[("C-24", "E-2", "31")])), Rejection::ExpenseInvalid(_)));
    let st = ok(&mut k, intl(d(10, 31), "ST-22", &[("C-24", "E-2", "30")]));
    assert_eq!(sum(&st, "114610"), t3("30", "63", "31.5"));
    assert_eq!(sum(&st, "220900"), t3("-30", "-66", "-33"));
    assert_eq!(sum(&st, "330600"), t3("0", "3", "1.5"));
    assert_eq!(k.state.balance("114610").local, Decimal::ZERO);
}

/// EXP-027: advances 500.00 (1 Jul) and 300.00 (2 Jul) to E-1 for trip T-8. Claim of 10 Jul,
/// settling up to the claim: fare 360.00; the first advance is cleared and its unused 140.00
/// stays open on 165100 (special ledger E), the second is not touched; nothing is owed. The
/// run pays nothing. Claim of 20 Jul (in full): fare 600.00 clears 140.00 and 300.00; the
/// employee is owed 160.00, paid by the run.
#[test]
fn exp_advance_settled_up_to_claim() {
    let mut k = kernel();
    ok(&mut k, advance("E-1", d(7, 1), "500", None, "T-8"));
    ok(&mut k, advance("E-1", d(7, 2), "300", None, "T-8"));
    let mut c = claim("CL-32", "E-1", d(7, 10), Some("T-8"), vec![receipt("AIR", d(7, 8), "360")], vec![]);
    c.advance_settlement = AdvanceSettlement::UpToClaim;
    let doc = ok(&mut k, ExpenseRequest::Claim(c));
    assert_eq!(sum(&doc, "474200"), t3("360", "360", "180"));
    assert_eq!(sum(&doc, "165100"), t3("-360", "-360", "-180"));
    assert_eq!(sum(&doc, "165000"), t3("0", "0", "0"));
    let mut open = open_items(&k, "165100");
    open.sort();
    assert_eq!(open, vec![(dec("140"), dec("140"), Some(s("E"))), (dec("300"), dec("300"), Some(s("E")))]);
    assert!(pay_employees(&mut k, d(7, 11)).is_empty());
    let doc = ok(&mut k, ExpenseRequest::Claim(claim("CL-33", "E-1", d(7, 20), Some("T-8"), vec![receipt("AIR", d(7, 18), "600")], vec![])));
    assert_eq!(sum(&doc, "165100"), t3("-440", "-440", "-220"));
    assert_eq!(sum(&doc, "165000"), t3("-160", "-160", "-80"));
    assert_eq!(pay_employees(&mut k, d(7, 25)), vec![dec("160")]);
    assert_eq!(k.state.balance("165100").local, Decimal::ZERO);
    assert_eq!(k.state.balance("165000").local, Decimal::ZERO);
}
