//! Accrual objects (the general-ledger spec GL-195 to GL-199): totals spread over the months of a
//! term, straight-line or by plan; periodic run with catch-up of a changed total, of skipped
//! months and of reversed runs; completion; register and reconciliation with the account.
//! Sample company (INR, group currency USD). Amounts worked out by hand in each test.

use ledger_kernel::accrual_objects::{self as ao, AccrualObject, AccrualObjects, AccrualVersion, PlanWeight, Spread};
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;
use rust_decimal::Decimal;

fn s(x: &str) -> String {
    x.to_string()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::new(y, m, day)
}

fn version(from: Date, total: &str) -> AccrualVersion {
    AccrualVersion { from, total: dec(total), plan: Vec::new() }
}

fn object(currency: &str, credit: &str, versions: Vec<AccrualVersion>) -> AccrualObject {
    AccrualObject {
        description: String::new(),
        currency: s(currency),
        start: d(2026, 4, 1),
        end: d(2027, 3, 31),
        spread: Spread::StraightLine,
        versions,
        debit_account: s("600500"),
        credit_account: s(credit),
        cost_center: None,
    }
}

/// Sample company with accrued expenses 421200 and prepaid expenses 253800 and the objects.
fn kernel(objects: Vec<(&str, AccrualObject)>) -> Kernel {
    let mut c = sample::config();
    c.accounts.insert(s("421200"), Account::new("Accrued expenses", AccountKind::Gl, false));
    c.accounts.insert(s("253800"), Account::new("Prepaid expenses", AccountKind::Gl, false));
    c.accrual_objects = Some(AccrualObjects { doc_type: s("JE"), objects: objects.into_iter().map(|(id, o)| (s(id), o)).collect() });
    Kernel::new(c)
}

fn ok(k: &mut Kernel, r: &Request) -> Document {
    let doc = k.execute(r).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

fn run(k: &mut Kernel, id: &str, date: Date) -> Document {
    let r = ao::run(&k.config, &k.state, id, date).unwrap_or_else(|e| panic!("{e:?}")).unwrap_or_else(|| panic!("nothing to post"));
    ok(k, &r)
}

/// (account, document-currency amount, company-currency amount, group amount).
fn lines(doc: &Document) -> Vec<(String, Decimal, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local, l.group)).collect()
}

fn pair(debit: &str, credit: &str, amount: &str) -> Vec<(String, Decimal, Decimal)> {
    vec![(s(debit), dec(amount), dec(amount)), (s(credit), -dec(amount), -dec(amount))]
}

fn doc_local(doc: &Document) -> Vec<(String, Decimal, Decimal)> {
    doc.lines.iter().map(|l| (l.account.clone(), l.doc, l.local)).collect()
}

/// GL-195, 196, 197, 198, 199: audit fee 1,20,000 for April 2026 to March 2027, straight-line
/// 10,000 a month (Dr expense 600500 / Cr accrued expenses 421200). April and May post 10,000
/// each. From 1 June the fee is 1,50,000: June catches up to 3/12 x 1,50,000 = 37,500, posting
/// 17,500. July 50,000 - 37,500 = 12,500; reversed and run again: 12,500. August skipped;
/// September 6/12 = 75,000, posting 25,000; a second September run posts nothing. Register at
/// 30 September: total 1,50,000, target and accrued 75,000, remaining 75,000. With a manual
/// accrual of 5,000 on 421200 the account shows 80,000: 75,000 from the object, 5,000 other.
/// Completion on 15 October reverses the 75,000; the object takes no further run.
#[test]
fn gl_195_to_199_straight_line_true_up_reversal_completion() {
    let mut k = kernel(vec![("AUDIT", object("INR", "421200", vec![version(d(2026, 4, 1), "120000")]))]);
    let apr = run(&mut k, "AUDIT", d(2026, 4, 30));
    assert_eq!(doc_local(&apr), pair("600500", "421200", "10000"));
    assert!(apr.lines.iter().all(|l| l.assignment.as_deref() == Some("AO:AUDIT")));
    run(&mut k, "AUDIT", d(2026, 5, 31));
    if let Some(o) = k.config.accrual_objects.as_mut().and_then(|a| a.objects.get_mut("AUDIT")) {
        o.versions.push(version(d(2026, 6, 1), "150000"));
    }
    assert_eq!(doc_local(&run(&mut k, "AUDIT", d(2026, 6, 30))), pair("600500", "421200", "17500"));
    let jul = run(&mut k, "AUDIT", d(2026, 7, 31));
    assert_eq!(doc_local(&jul), pair("600500", "421200", "12500"));
    ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 7, 31), document: jul.number.clone(), reason: s("01") }));
    assert_eq!(doc_local(&run(&mut k, "AUDIT", d(2026, 7, 31))), pair("600500", "421200", "12500"));
    assert_eq!(doc_local(&run(&mut k, "AUDIT", d(2026, 9, 30))), pair("600500", "421200", "25000"));
    assert_eq!(ao::run(&k.config, &k.state, "AUDIT", d(2026, 9, 30)), Ok(None));

    let reg = ao::register(&k.config, &k.state, d(2026, 9, 30)).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        reg.iter().map(|r| (r.id.as_str(), r.total, r.target, r.accrued, r.accrued_local, r.remaining, r.completed)).collect::<Vec<_>>(),
        vec![("AUDIT", dec("150000"), dec("75000"), dec("75000"), dec("75000"), dec("75000"), false)]
    );
    let manual = Journal {
        doc_type: s("JE"),
        date: d(2026, 9, 30),
        currency: s("INR"),
        text: s("Other accrual"),
        lines: vec![
            JournalLine { account: s("600500"), amount: dec("5000"), ..Default::default() },
            JournalLine { account: s("421200"), amount: dec("-5000"), ..Default::default() },
        ],
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    };
    ok(&mut k, &Request::Journal(manual));
    let rec = ao::reconcile(&k.config, &k.state, "421200").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((rec.balance, rec.objects, rec.other), (dec("80000"), dec("75000"), dec("5000")));

    let end = ao::complete(&k.config, &k.state, "AUDIT", d(2026, 10, 15)).unwrap_or_else(|e| panic!("{e:?}"));
    let end = ok(&mut k, &end);
    assert_eq!(doc_local(&end), pair("421200", "600500", "75000"));
    assert_eq!(ao::run(&k.config, &k.state, "AUDIT", d(2026, 10, 31)), Err(Rejection::Accrual(s("the accrual object is completed"))));
    assert_eq!(ao::accrued(&k.config, &k.state, "AUDIT"), Ok((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)));
    assert!(ao::register(&k.config, &k.state, d(2026, 10, 31)).unwrap_or_default()[0].completed);
}

/// GL-195, 196: 1,00,000 straight-line over twelve months rounds the cumulative target:
/// 8,333.33, then 16,666.67 - 8,333.33 = 8,333.34, then 25,000 - 16,666.67 = 8,333.33. Prepaid
/// insurance 40,000 released April to June by plan weights 1, 1, 2: 10,000, 10,000, 20,000
/// (Dr expense / Cr prepaid 253800); after its term the run has nothing for it.
#[test]
fn gl_195_196_rounding_and_plan_weights_in_the_periodic_run() {
    let mut ins = object(
        "INR",
        "253800",
        vec![AccrualVersion {
            from: d(2026, 4, 1),
            total: dec("40000"),
            plan: vec![
                PlanWeight { year: 2026, month: 4, weight: dec("1") },
                PlanWeight { year: 2026, month: 5, weight: dec("1") },
                PlanWeight { year: 2026, month: 6, weight: dec("2") },
            ],
        }],
    );
    ins.spread = Spread::Plan;
    ins.end = d(2026, 6, 30);
    let mut k = kernel(vec![("INS", ins), ("R", object("INR", "421200", vec![version(d(2026, 4, 1), "100000")]))]);
    let expected = [
        (d(2026, 4, 30), vec![("INS", "10000"), ("R", "8333.33")]),
        (d(2026, 5, 31), vec![("INS", "10000"), ("R", "8333.34")]),
        (d(2026, 6, 30), vec![("INS", "20000"), ("R", "8333.33")]),
        (d(2026, 7, 31), vec![("R", "8333.33")]),
    ];
    for (date, want) in expected {
        let plans = ao::run_all(&k.config, &k.state, date).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(plans.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), want.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        for ((id, r), (_, amount)) in plans.iter().zip(&want) {
            let doc = ok(&mut k, r);
            let credit = if id == "INS" { "253800" } else { "421200" };
            assert_eq!(doc_local(&doc), pair("600500", credit, amount), "{id} {date:?}");
        }
    }
    assert_eq!(ao::accrued(&k.config, &k.state, "INS").map(|a| a.0), Ok(dec("40000")));
    assert_eq!(ao::accrued(&k.config, &k.state, "R").map(|a| a.0), Ok(dec("33333.33")));
}

/// GL-197, 198 in another currency: service fee USD 1,200 over April 2026 to March 2027. First
/// run 30 November: 8/12 = USD 800 at 83 = INR 66,400 (group USD 800). 31 December: USD 900 -
/// 800 = USD 100 at 85 = INR 8,500. Completion on 15 January 2027 reverses USD 900 at the
/// booked INR 74,900 (not 900 x 85), leaving 421200 at zero in every currency.
#[test]
fn gl_197_198_object_in_another_currency() {
    let mut k = kernel(vec![("FEE", object("USD", "421200", vec![version(d(2026, 4, 1), "1200")]))]);
    let nov = run(&mut k, "FEE", d(2026, 11, 30));
    assert_eq!(lines(&nov), vec![(s("600500"), dec("800"), dec("66400"), dec("800")), (s("421200"), dec("-800"), dec("-66400"), dec("-800"))]);
    let dec_run = run(&mut k, "FEE", d(2026, 12, 31));
    assert_eq!(lines(&dec_run), vec![(s("600500"), dec("100"), dec("8500"), dec("100")), (s("421200"), dec("-100"), dec("-8500"), dec("-100"))]);
    let end = ao::complete(&k.config, &k.state, "FEE", d(2027, 1, 15)).unwrap_or_else(|e| panic!("{e:?}"));
    let end = ok(&mut k, &end);
    assert_eq!(lines(&end), vec![(s("421200"), dec("900"), dec("74900"), dec("900")), (s("600500"), dec("-900"), dec("-74900"), dec("-900"))]);
    assert_eq!(k.state.balance("421200").local, Decimal::ZERO);
    assert_eq!(k.state.balance("421200").group, Decimal::ZERO);
}

/// Refusals: not configured, unknown object, no valid version, completion with nothing
/// accrued; a company without accrual objects is unchanged.
#[test]
fn gl_195_refusals() {
    let mut k = kernel(vec![("LATE", object("INR", "421200", vec![version(d(2026, 6, 1), "1000")]))]);
    assert_eq!(ao::run(&k.config, &k.state, "LATE", d(2026, 4, 30)), Err(Rejection::Accrual(s("no total valid at the date"))));
    assert_eq!(ao::run(&k.config, &k.state, "NONE", d(2026, 4, 30)), Err(Rejection::Accrual(s("unknown accrual object"))));
    assert_eq!(ao::complete(&k.config, &k.state, "LATE", d(2026, 4, 30)), Err(Rejection::NothingToPost));
    k.config.accrual_objects = None;
    assert_eq!(ao::run_all(&k.config, &k.state, d(2026, 4, 30)), Err(Rejection::Accrual(s("accrual objects are not configured"))));
}
