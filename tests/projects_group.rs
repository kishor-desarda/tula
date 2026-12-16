//! Cross-company projects and object currency (the project system spec PROJ-010, PROJ-011). The paper
//! machine PM7 is sold by PM01; its erection element PM7.3 is executed by the affiliated
//! company PM02 (each company keeps the project master; PM7.3 belongs to PM02).

mod projects_common;
use ledger_kernel::group::*;
use ledger_kernel::projects::xco::{group_values, object_values};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;

fn company(code: &str, other: &str) -> Config {
    let mut c = cfg();
    c.company = s(code);
    for (no, name) in [
        (
            match &other[2..] {
                "01" => s("272800"),
                "02" => s("273000"),
                x => panic!("no receivable account for company {x}"),
            },
            "Receivable from affiliated company",
        ),
        (
            match &other[2..] {
                "01" => s("276010"),
                "02" => s("276210"),
                x => panic!("no payable account for company {x}"),
            },
            "Payable to affiliated company",
        ),
    ] {
        c.accounts.insert(no, Account { open_items: true, ..Account::new(name, AccountKind::Gl, false) });
    }
    c.projects.elements.insert(s("PM7.3"), ElementData { company: Some(s("PM02")), ..ElementData::default() });
    c
}

fn group() -> Group {
    let pair = |c: &str, p: &str| PairAccounts {
        company: s(c),
        partner_company: s(p),
        receivable: match &p[2..] {
            "01" => s("272800"),
            "02" => s("273000"),
            x => panic!("no receivable account for company {x}"),
        },
        payable: match &p[2..] {
            "01" => s("276010"),
            "02" => s("276210"),
            x => panic!("no payable account for company {x}"),
        },
        receivable_partner: None,
        payable_partner: None,
    };
    let gc = GroupConfig {
        companies: [(s("PM01"), CompanySettings::default()), (s("PM02"), CompanySettings::default())].into_iter().collect(),
        clearing: vec![pair("PM01", "PM02"), pair("PM02", "PM01")],
        doc_type: s("JE"),
        billing: vec![],
        stock: StockSettings::default(),
    };
    let mut g = Group::new(gc, vec![Kernel::new(company("PM01", "PM02")), Kernel::new(company("PM02", "PM01"))]);
    for k in g.companies.values_mut() {
        start(k, "PM7", d(2026, 5, 2));
    }
    g
}

fn jl(account: &str, amount: &str, w: Option<&str>) -> JournalLine {
    JournalLine {
        account: s(account),
        amount: dec(amount),
        controlling: w.map(ledger_kernel::controlling::ControllingAssign::wbs),
        ..Default::default()
    }
}

/// PROJ-010: PM01 pays the erection subcontractor 1,50,000 for PM7.3, which belongs to PM02. A
/// posting to PM7.3 in PM01's books is refused; the cross-company posting puts the cost on
/// PM7.3 in PM02 (Dr 600500 on PM7.3 / Cr payable to PM01 276010) and the clearing in PM01
/// (Dr receivable from PM02 273000 / Cr bank). The group view of the project shows
/// PM7.1 20,000 in PM01 and PM7.3 1,50,000 in PM02.
#[test]
fn projects_010_cross_company_project() {
    let mut g = group();
    let e = g.companies.get_mut("PM01").map(|k| refused(k, &cost(d(2026, 6, 1), "600500", "150000", "PM7.3")));
    assert_eq!(e.map(projects_refusal), Some(ProjectsRejection::OtherCompany { element: s("PM7.3"), company: s("PM02") }));
    let docs = g
        .cross_company(&CrossCompany {
            date: d(2026, 6, 1),
            currency: s("INR"),
            text: s("Erection subcontractor for PM02"),
            reference: None,
            doc_type: None,
            parts: vec![
                CompanyLines { company: s("PM01"), lines: vec![jl("111400", "-150000", None)] },
                CompanyLines { company: s("PM02"), lines: vec![jl("600500", "150000", Some("PM7.3"))] },
            ],
        })
        .unwrap_or_else(|e| panic!("{e:?}"));
    ledger_kernel::group::audit::audit(&g).unwrap_or_else(|e| panic!("{e}"));
    let rows = |c: &str| -> Vec<(String, Decimal)> {
        let mut v: Vec<(String, Decimal)> =
            docs.iter().filter(|(x, _)| x == c).flat_map(|(_, d)| d.lines.iter().map(|l| (l.account.clone(), l.local))).collect();
        v.sort();
        v
    };
    assert_eq!(rows("PM01"), vec![(s("111400"), dec("-150000")), (s("273000"), dec("150000"))]);
    assert_eq!(rows("PM02"), vec![(s("276010"), dec("-150000")), (s("600500"), dec("150000"))]);
    if let Some(k) = g.companies.get_mut("PM01") {
        ok(k, &cost(d(2026, 6, 2), "600500", "20000", "PM7.1"));
    }
    let v = group_values(g.companies.iter(), "PM7");
    assert_eq!(v.into_iter().collect::<Vec<_>>(), vec![((s("PM01"), s("PM7.1")), dec("20000")), ((s("PM02"), s("PM7.3")), dec("150000"))]);
}

/// PROJ-011: PM7 is an export contract controlled in EUR (EUR 1 = INR 90.1234). A EUR 10,000
/// supplier cost on PM7.2 is INR 9,01,234 and keeps EUR 10,000 as object value; an INR
/// 90,123.40 cost translates to EUR 1,000; its reversal takes EUR 1,000 off again. Group
/// currency (USD) is kept beside them.
#[test]
fn projects_011_object_currency_of_the_project() {
    let mut c = cfg();
    c.projects.object_currency.insert(s("PM7"), s("EUR"));
    let mut k = Kernel::new(c);
    start(&mut k, "PM7", d(2026, 5, 2));
    let eur = Request::Journal(Journal {
        doc_type: s("JE"),
        date: d(2026, 6, 1),
        currency: s("EUR"),
        text: s("Felt supplier, EUR"),
        lines: vec![jl("510900", "10000", Some("PM7.2")), jl("111400", "-10000", None)],
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    });
    ok(&mut k, &eur);
    let inr = ok(&mut k, &cost(d(2026, 6, 2), "510900", "90123.40", "PM7.2"));
    let v = object_values(&k.config, &k.state, "PM7").unwrap_or_default();
    let x = v.get("PM7.2").cloned().unwrap_or_default();
    assert_eq!((x.local, x.object), (dec("991357.40"), dec("11000")));
    assert!(!x.group.is_zero());
    ok(&mut k, &reverse(&inr.number, d(2026, 6, 2)));
    let v = object_values(&k.config, &k.state, "PM7").unwrap_or_default();
    let x = v.get("PM7.2").cloned().unwrap_or_default();
    assert_eq!((x.local, x.object), (dec("901234"), dec("10000")));
}
