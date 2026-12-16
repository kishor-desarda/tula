//! Capital projects (the project system spec, section M and PROJ-014): investment profile and assets
//! under construction, periodic settlement to them (prior-year costs, book-only interest),
//! final and partial capitalisation to the final assets with the put-to-use date. The project
//! test company is joined with the asset-accounting sample (areas 01 book, 15 income tax).

mod projects_common;
use ledger_kernel::assets::sample as ax;
use ledger_kernel::assets::{entries, report as areport, AssetValue, Column};
use ledger_kernel::controlling::*;
use ledger_kernel::projects::master::{generate_rules, RuleStrategy};
use ledger_kernel::projects::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;

fn capital_cfg() -> Config {
    let mut c = cfg();
    let a = ax::config();
    for (k, v) in a.accounts {
        c.accounts.entry(k).or_insert(v);
    }
    for (k, v) in a.series {
        c.series.entry(k).or_insert(v);
    }
    for r in a.rates {
        if !c.rates.contains(&r) {
            c.rates.push(r);
        }
    }
    c.rates.sort_by_key(|r| (r.rate_type.clone(), r.from.clone(), r.to.clone(), r.valid_from));
    c.periods = a.periods;
    c.assets = a.assets;
    for sl in a.apar.special_ledger {
        if !c.apar.special_ledger.iter().any(|x| x.kind == sl.kind && x.indicator == sl.indicator) {
            c.apar.special_ledger.push(sl);
        }
    }
    c.assets.assets.insert(s("M1"), ax::machine("Coating machine"));
    c.assets.assets.insert(s("M2"), ax::machine("Drying section"));
    c.projects.investment.insert(
        s("CAP"),
        InvestmentProfile {
            cwip_class: s("CWIP"),
            summarise: false,
            asset_prefix: s("AUC-"),
            book_only_elements: [s("606500")].into_iter().collect(),
            excluded_areas: [s("15")].into_iter().collect(),
        },
    );
    c
}

/// Generate and store the assets under construction and the CWIP settlement rules of CAP; the
/// full-settlement rule of CAP.1 capitalises into machine M1.
fn prepared() -> Kernel {
    let mut c = capital_cfg();
    for (id, m) in cwip_masters(&c, "CAP") {
        c.assets.assets.insert(id, m);
    }
    for (w, rules) in generate_rules(&c, "CAP", RuleStrategy::Cwip) {
        if let Some(m) = c.controlling.projects.get_mut(&w) {
            m.settlement = rules;
        }
    }
    if let Some(m) = c.controlling.projects.get_mut("CAP.1") {
        m.settlement.push(Distribution {
            receiver: Receiver::Asset(s("M1")),
            share: SettleShare::Percent(dec("100")),
            kind: RuleKind::Full,
            from: None,
            to: None,
        });
    }
    Kernel::new(c)
}

use ledger_kernel::projects::invest::{cwip_created, cwip_masters};

fn settle(w: &str, date: Date) -> Request {
    ctrl_req(ControllingRequest::Settle(Settle { sender: wbs_obj(w), date, full: false }))
}

fn interest(date: Date, amount: &str, w: &str) -> Request {
    let neg = (-dec(amount)).to_string();
    projects_common::ctrlfx::journal(date, vec![projects_common::ctrlfx::l("606500", amount).wbs(w), projects_common::ctrlfx::l("751100", &neg)])
}

fn lines(doc: &Document) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = doc.lines.iter().map(|l| (l.account.clone(), l.local)).collect();
    v.sort();
    v
}

fn want(x: &[(&str, &str)]) -> Vec<(String, Decimal)> {
    let mut v: Vec<(String, Decimal)> = x.iter().map(|(a, b)| (s(a), dec(b))).collect();
    v.sort();
    v
}

fn values(doc: &Document) -> Vec<AssetValue> {
    doc.assets.as_ref().map(|a| a.values.clone()).unwrap_or_default()
}

fn cost_of(k: &Kernel, asset: &str, area: &str) -> Decimal {
    areport::register(&k.config, &k.state, asset, area).map(|t| t.cost).unwrap_or_default()
}

fn capitalise(element: &str, date: Date, put_to_use: Date, lines: Vec<ItemRef>) -> Request {
    proj_req(ProjectsRequest::Capitalise(CwipCapitalisation { element: s(element), date, put_to_use, lines, rules: vec![] }))
}

/// PROJ-014, PROJ-113: the investment profile needs an asset under construction per
/// account-assignment element before release; `cwip_masters` generates AUC-CAP and AUC-CAP.1
/// in the CWIP class, the CWIP strategy generates 100 % rules to them, and the element then
/// shows "asset under construction created".
#[test]
fn projects_014_113_investment_profile_creates_cwip_assets() {
    let mut k = Kernel::new(capital_cfg());
    let e = projects_refusal(refused(&mut k, &status(wbs_obj("CAP"), d(2026, 4, 1), StatusAction::Release)));
    assert_eq!(e, ProjectsRejection::CwipMissing(s("CAP")));
    let masters = cwip_masters(&k.config, "CAP");
    assert_eq!(masters.keys().cloned().collect::<Vec<_>>(), vec![s("AUC-CAP"), s("AUC-CAP.1")]);
    assert!(masters.values().all(|m| m.class == "CWIP"));
    assert_eq!(masters.get("AUC-CAP.1").map(|m| m.description.clone()), Some(s("Civil and machines")));
    let rules = generate_rules(&k.config, "CAP", RuleStrategy::Cwip);
    assert_eq!(rules.get("CAP.1").map(|r| r[0].receiver.clone()), Some(Receiver::Asset(s("AUC-CAP.1"))));
    assert!(!cwip_created(&k.config, "CAP.1"));
    let mut k = prepared();
    assert!(cwip_created(&k.config, "CAP.1"));
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
}

/// PROJ-117: costs of the prior year not yet settled are capitalised in the asset under
/// construction as prior-year acquisitions. CAP.1: 30,00,000 in Feb 2027 (year 2026), not
/// settled; 10,00,000 in May 2027. Settlement 31 May 2027: Dr CWIP 30,00,000 (value date
/// 31 Mar 2027, prior-year type) + 10,00,000 (31 May 2027, acquisition), Cr settlement
/// 40,00,000 on CAP.1. A second settlement in July after 5,00,000 more takes only the
/// current-year cost.
#[test]
fn projects_117_periodic_settlement_to_cwip_with_prior_year_costs() {
    let mut k = prepared();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2027, 2, 10), "510900", "3000000", "CAP.1"));
    ok(&mut k, &cost(d(2027, 5, 10), "510900", "1000000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2027, 5, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "3000000"), ("148400", "1000000"), ("736600", "-4000000")]));
    assert!(doc.lines.iter().filter(|l| l.account == "736600").all(|l| l.controlling.as_ref().and_then(|c| c.wbs.clone()) == Some(s("CAP.1"))));
    let book: Vec<(String, Date, Decimal, Column)> =
        values(&doc).into_iter().filter(|v| v.area == "01").map(|v| (v.ttype, v.value_date, v.amount, v.column)).collect();
    assert_eq!(
        book,
        vec![
            (s("ACQ-PY"), d(2027, 3, 31), dec("3000000"), Column::PostCapitalisation),
            (s("ACQ"), d(2027, 5, 31), dec("1000000"), Column::Acquisition)
        ]
    );
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4000000"));
    assert_eq!(obj_bal(&k, &wbs_obj("CAP.1")), Decimal::ZERO);
    ok(&mut k, &cost(d(2027, 7, 5), "510900", "500000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2027, 7, 31)));
    let book: Vec<(String, Decimal)> = values(&doc).into_iter().filter(|v| v.area == "01").map(|v| (v.ttype, v.amount)).collect();
    assert_eq!(book, vec![(s("ACQ"), dec("500000"))]);
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4500000"));
    // The reversal takes the value out of the asset under construction again.
    let r = ok(&mut k, &reverse(&doc.number, d(2027, 7, 31)));
    assert_eq!(lines(&r), want(&[("148400", "-500000"), ("736600", "500000")]));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4000000"));
}

/// PROJ-120: interest during construction (cost type 606500) is capitalised in the book area
/// only. CAP.1: machines 10,00,000 and interest 2,00,000; settled to CWIP: book 12,00,000,
/// income-tax area 10,00,000 (the interest is deducted as finance cost for tax).
#[test]
fn projects_120_capitalised_interest_only_in_book_area() {
    let mut k = prepared();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 10), "510900", "1000000", "CAP.1"));
    ok(&mut k, &interest(d(2026, 5, 31), "200000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2026, 5, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "1200000"), ("736600", "-1200000")]));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("1200000"));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "15"), dec("1000000"));
}

/// PROJ-118: final settlement. CWIP of CAP.1 holds 12,00,000 (book; tax 10,00,000). Before
/// technical completion: refused; with 50,000 of cost not yet settled to CWIP: refused; after
/// the settlement of it: Dr machine M1 12,50,000 / Cr CWIP 12,50,000 with value date = put to
/// use 15 Jun 2026; tax area 10,50,000; CWIP empty.
#[test]
fn projects_118_final_capitalisation_with_put_to_use_date() {
    let mut k = prepared();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 10), "510900", "1000000", "CAP.1"));
    ok(&mut k, &interest(d(2026, 5, 31), "200000", "CAP.1"));
    ok(&mut k, &settle("CAP.1", d(2026, 5, 31)));
    let e = projects_refusal(refused(&mut k, &capitalise("CAP.1", d(2026, 6, 30), d(2026, 6, 15), vec![])));
    assert!(matches!(e, ProjectsRejection::SystemStatusForbids { status: "released", .. }));
    ok(&mut k, &cost(d(2026, 6, 10), "510900", "50000", "CAP.1"));
    ok(&mut k, &status(wbs_obj("CAP.1"), d(2026, 6, 20), StatusAction::TechnicallyComplete));
    let e = projects_refusal(refused(&mut k, &capitalise("CAP.1", d(2026, 6, 30), d(2026, 6, 15), vec![])));
    assert_eq!(e, ProjectsRejection::NotSettledToCwip { element: s("CAP.1"), amount: dec("50000") });
    ok(&mut k, &settle("CAP.1", d(2026, 6, 30)));
    let doc = ok(&mut k, &capitalise("CAP.1", d(2026, 6, 30), d(2026, 6, 15), vec![]));
    assert_eq!(lines(&doc), want(&[("148400", "-1250000"), ("140710", "1250000")]));
    assert!(values(&doc).iter().filter(|v| v.asset == "M1").all(|v| v.value_date == d(2026, 6, 15)));
    assert_eq!(cost_of(&k, "M1", "01"), dec("1250000"));
    assert_eq!(cost_of(&k, "M1", "15"), dec("1050000"));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), Decimal::ZERO);
    assert_eq!(doc.projects.as_ref().map(|r| r.capitalisations.len()), Some(1));
}

/// PROJ-119: partial capitalisation. CAP.1 spends 6,00,000 on the coating machine (settled to
/// CWIP in May) and 4,00,000 on the drying section (settled in June). The coating machine is
/// put to use on 1 Jul 2026 while the project goes on: its CWIP line goes to M1 (Dr 140710
/// 6,00,000 / Cr 148400 6,00,000); CWIP keeps 4,00,000, which goes to M2 on 1 Sep 2026.
#[test]
fn projects_119_partial_capitalisation_by_line_items() {
    let mut k = prepared();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 10), "510900", "600000", "CAP.1"));
    let first = ok(&mut k, &settle("CAP.1", d(2026, 5, 31)));
    ok(&mut k, &cost(d(2026, 6, 10), "510900", "400000", "CAP.1"));
    let second = ok(&mut k, &settle("CAP.1", d(2026, 6, 30)));
    let item = |doc: &Document| {
        entries(&k.state, "AUC-CAP.1").iter().find(|e| e.document == doc.number && e.value.area == "01").map(|e| e.item()).expect("line item")
    };
    let (i1, i2) = (item(&first), item(&second));
    let p = |lines: Vec<ItemRef>, asset: &str, date: Date| {
        proj_req(ProjectsRequest::Capitalise(CwipCapitalisation {
            element: s("CAP.1"),
            date,
            put_to_use: date,
            lines,
            rules: vec![ledger_kernel::assets::SettleRule {
                receiver: ledger_kernel::assets::Receiver::Asset(s(asset)),
                pct: Some(dec("100")),
                equivalence: None,
                amount: None,
            }],
        }))
    };
    let doc = ok(&mut k, &p(vec![i1], "M1", d(2026, 7, 1)));
    assert_eq!(lines(&doc), want(&[("148400", "-600000"), ("140710", "600000")]));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("400000"));
    assert_eq!(cost_of(&k, "M1", "01"), dec("600000"));
    ok(&mut k, &p(vec![i2], "M2", d(2026, 9, 1)));
    assert_eq!(cost_of(&k, "M2", "01"), dec("400000"));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), Decimal::ZERO);
}

/// PROJ-114: source assignment. CAP.1 settles by cost type (profile SPE); its non-capitalisable
/// office costs (600500) go 100 % to trial-run expense 646400, everything else to its asset
/// under construction. Material 6,00,000 and office costs 1,00,000 in May: the project
/// settlement run posts Dr CWIP 148400 6,00,000 / Cr 510900 6,00,000 on CAP.1 and Dr 646400
/// 1,00,000 / Cr 600500 1,00,000 on CAP.1.
#[test]
fn projects_114_source_assignment_in_settlement() {
    let mut k = prepared();
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.settlement_profile = Some(s("SPE"));
    }
    k.config.projects.source_assignments.insert(
        s("CAP.1"),
        vec![SourceRule {
            elements: [s("600500")].into_iter().collect(),
            rules: vec![Distribution {
                receiver: Receiver::Account(s("646400")),
                share: SettleShare::Percent(dec("100")),
                kind: RuleKind::Periodic,
                from: None,
                to: None,
            }],
        }],
    );
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2026, 5, 10), "510900", "600000", "CAP.1"));
    ok(&mut k, &cost(d(2026, 5, 12), "600500", "100000", "CAP.1"));
    let doc = ok(&mut k, &proj_req(ProjectsRequest::Settle(ProjectSettlement { project: s("CAP"), date: d(2026, 5, 31), full: false })));
    assert_eq!(lines(&doc), want(&[("148400", "600000"), ("510900", "-600000"), ("646400", "100000"), ("600500", "-100000")]));
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("600000"));
    assert_eq!(obj_bal(&k, &wbs_obj("CAP.1")), Decimal::ZERO);
}

/// PROJ-104: a supplier down payment of 2,00,000 for the coating machine on CAP.1 goes to the
/// capital advances of its asset under construction: Dr 147700 (special item of vendor V-1,
/// carrying CAP.1) / Cr bank 111400; the asset register shows the down payment on AUC-CAP.1.
#[test]
fn projects_104_vendor_down_payment_on_capital_project() {
    let mut k = prepared();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    let doc = ok(
        &mut k,
        &proj_req(ProjectsRequest::CwipDownPayment(CwipDownPayment {
            element: s("CAP.1"),
            date: d(2026, 5, 5),
            vendor_account: s("220900"),
            vendor: s("V-1"),
            amount: dec("200000"),
            bank_account: s("111400"),
            text: String::new(),
        })),
    );
    assert_eq!(lines(&doc), want(&[("147700", "200000"), ("111400", "-200000")]));
    let adv = doc.lines.iter().find(|l| l.account == "147700");
    assert_eq!(adv.and_then(|l| l.controlling.as_ref()).and_then(|c| c.wbs.clone()), Some(s("CAP.1")));
    assert_eq!(areport::register(&k.config, &k.state, "AUC-CAP.1", "01").map(|t| t.down_payment).unwrap_or_default(), dec("200000"));
}

fn by_cost_element(k: &mut Kernel) {
    if let Some(m) = k.config.controlling.projects.get_mut("CAP.1") {
        m.settlement_profile = Some(s("SPE"));
    }
}

fn office_costs_to_expense(k: &mut Kernel) {
    k.config.projects.source_assignments.insert(
        s("CAP.1"),
        vec![SourceRule {
            elements: [s("600500")].into_iter().collect(),
            rules: vec![Distribution {
                receiver: Receiver::Account(s("646400")),
                share: SettleShare::Percent(dec("100")),
                kind: RuleKind::Periodic,
                from: None,
                to: None,
            }],
        }],
    );
}

fn book_values(doc: &Document) -> Vec<(String, Date, Decimal)> {
    values(doc).into_iter().filter(|v| v.area == "01").map(|v| (v.ttype, v.value_date, v.amount)).collect()
}

/// PROJ-117 with a profile that credits the original cost types (SPE): the settlement credit
/// lands on 510900 itself, and a second settlement in the same year still knows that the
/// prior-year costs are gone. CAP.1: 30,00,000 in Feb 2027 (year 2026), 10,00,000 in May 2027;
/// settlement 31 May 2027: prior-year 30,00,000 (31 Mar 2027) + 10,00,000, Cr 510900
/// 40,00,000. 5,00,000 more in July; settlement 31 Jul 2027: acquisition 5,00,000 only (no
/// prior-year part), Cr 510900 5,00,000.
#[test]
fn projects_117_second_settlement_in_year_by_cost_element() {
    let mut k = prepared();
    by_cost_element(&mut k);
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2027, 2, 10), "510900", "3000000", "CAP.1"));
    ok(&mut k, &cost(d(2027, 5, 10), "510900", "1000000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2027, 5, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "3000000"), ("148400", "1000000"), ("510900", "-4000000")]));
    assert_eq!(book_values(&doc), vec![(s("ACQ-PY"), d(2027, 3, 31), dec("3000000")), (s("ACQ"), d(2027, 5, 31), dec("1000000"))]);
    ok(&mut k, &cost(d(2027, 7, 5), "510900", "500000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2027, 7, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "500000"), ("510900", "-500000")]));
    assert_eq!(book_values(&doc), vec![(s("ACQ"), d(2027, 7, 31), dec("500000"))]);
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4500000"));
    assert_eq!(obj_bal(&k, &wbs_obj("CAP.1")), Decimal::ZERO);
}

/// PROJ-114 with PROJ-117: a source-assigned part does not change the prior-year split of the
/// rest. CAP.1 (SPE, office costs 600500 to expense 646400): Feb 2027 (year 2026) material
/// 30,00,000 and office costs 1,00,000, May 2027 material 10,00,000. The project run of
/// 31 May 2027: Dr 646400 1,00,000 / Cr 600500 1,00,000; Dr CWIP 30,00,000 prior-year
/// (31 Mar 2027) + 10,00,000 / Cr 510900 40,00,000. The office costs are not capitalised. A
/// second run in July after 5,00,000 material takes acquisition 5,00,000 only.
#[test]
fn projects_117_source_assigned_part_with_prior_year_costs() {
    let mut k = prepared();
    by_cost_element(&mut k);
    office_costs_to_expense(&mut k);
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2027, 2, 10), "510900", "3000000", "CAP.1"));
    ok(&mut k, &cost(d(2027, 2, 12), "600500", "100000", "CAP.1"));
    ok(&mut k, &cost(d(2027, 5, 10), "510900", "1000000", "CAP.1"));
    let run = |date: Date| proj_req(ProjectsRequest::Settle(ProjectSettlement { project: s("CAP"), date, full: false }));
    let doc = ok(&mut k, &run(d(2027, 5, 31)));
    assert_eq!(
        lines(&doc),
        want(&[("148400", "3000000"), ("148400", "1000000"), ("510900", "-4000000"), ("646400", "100000"), ("600500", "-100000")])
    );
    assert_eq!(book_values(&doc), vec![(s("ACQ-PY"), d(2027, 3, 31), dec("3000000")), (s("ACQ"), d(2027, 5, 31), dec("1000000"))]);
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4000000"));
    ok(&mut k, &cost(d(2027, 7, 5), "510900", "500000", "CAP.1"));
    let doc = ok(&mut k, &run(d(2027, 7, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "500000"), ("510900", "-500000")]));
    assert_eq!(book_values(&doc), vec![(s("ACQ"), d(2027, 7, 31), dec("500000"))]);
    assert_eq!(obj_bal(&k, &wbs_obj("CAP.1")), Decimal::ZERO);
}

/// Without an investment profile the settlement to an asset keeps the single acquisition at the
/// settlement date, prior-year costs included (companies that do not set up capital projects
/// post as before). CAP.1 without the profile: 30,00,000 in Feb 2027 (year 2026), 10,00,000 in
/// May 2027; settlement 31 May 2027 to its asset: one acquisition of 40,00,000 on 31 May 2027,
/// Cr settlement 40,00,000.
#[test]
fn projects_117_no_prior_year_split_outside_capital_projects() {
    let mut k = prepared();
    k.config.projects.investment.clear();
    release(&mut k, wbs_obj("CAP"), d(2026, 4, 1));
    ok(&mut k, &cost(d(2027, 2, 10), "510900", "3000000", "CAP.1"));
    ok(&mut k, &cost(d(2027, 5, 10), "510900", "1000000", "CAP.1"));
    let doc = ok(&mut k, &settle("CAP.1", d(2027, 5, 31)));
    assert_eq!(lines(&doc), want(&[("148400", "4000000"), ("736600", "-4000000")]));
    assert_eq!(book_values(&doc), vec![(s("ACQ"), d(2027, 5, 31), dec("4000000"))]);
    assert_eq!(cost_of(&k, "AUC-CAP.1", "01"), dec("4000000"));
}
