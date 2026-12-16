//! Encumbrance accounting and budgetary control on any ledger account (the general-ledger spec
//! GL-220 to GL-227), in the project test company (INR; April-March year, so May 2026 is
//! period 2 of 2026 and February 2027 period 11). Budgets and encumbrances are documents of
//! type EN without ledger lines. Every amount is worked out by hand in the comments; the
//! audit runs after each step.

mod projects_common;
use ledger_kernel::controlling::order_commit::commitment_of;
use ledger_kernel::controlling::Obj;
use ledger_kernel::encumbrance::*;
use ledger_kernel::logistics::{AccountAssignment, OrderLine};
use ledger_kernel::planning::convert::ManualRequisition;
use ledger_kernel::planning::{PlanningRequest, RequisitionKind, RequisitionPurchase, Segment};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use projects_common::*;
use rust_decimal::Decimal;
use std::collections::BTreeSet;

fn enc(r: EncRequest) -> Request {
    Request::Encumbrance(Box::new(r))
}

fn key(account: &str, cc: Option<&str>) -> BudgetKey {
    BudgetKey { account: s(account), cost_center: cc.map(s), ..BudgetKey::default() }
}

fn yearly(k: BudgetKey) -> BudgetDef {
    BudgetDef { key: k, ..BudgetDef::default() }
}

/// The project test company with document type EN, 2027 open and the given budgets.
fn setup(budgets: Vec<(&str, BudgetDef)>, control: Control) -> Kernel {
    let mut c = cfg();
    let mut en = c.series["JE"].clone();
    en.prefix = s("90");
    c.series.insert(s("EN"), en);
    for kind in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer)] {
        c.periods.push(PeriodRule::new(kind, 2027, 1, 16));
    }
    c.encumbrance = Some(Box::new(EncumbranceConfig {
        doc_type: s("EN"),
        control,
        budgets: budgets.into_iter().map(|(id, b)| (s(id), b)).collect(),
        purchasing: false,
        year_end: YearEndRules::default(),
    }));
    Kernel::new(c)
}

fn absolute() -> Control {
    Control::default()
}

fn budget_entry(kind: BudgetKind, date: Date, lines: &[(&str, i32, Option<u32>, &str)]) -> Request {
    enc(EncRequest::Budget(BudgetEntry {
        date,
        text: String::new(),
        kind,
        lines: lines.iter().map(|(b, y, p, a)| BudgetLine { budget: s(b), year: *y, period: *p, amount: dec(a) }).collect(),
    }))
}

fn line(account: &str, cc: Option<&str>, amount: &str) -> EncLine {
    EncLine { account: s(account), cost_center: cc.map(s), amount: dec(amount), ..EncLine::default() }
}

fn encumber(id: &str, kind: EncKind, date: Date, lines: Vec<EncLine>, relieve: Vec<ReliefLine>) -> Request {
    enc(EncRequest::Encumber(Encumber { id: s(id), kind, date, text: String::new(), reference: None, lines, relieve }))
}

fn rl(id: &str, line: u32, amount: Option<&str>, final_relief: bool) -> ReliefLine {
    ReliefLine { encumbrance: s(id), line, amount: amount.map(dec), final_relief }
}

/// Journal Dr `account` (cost centre `cc`) / Cr bank 111400.
fn expense(date: Date, account: &str, cc: &str, amount: &str) -> Request {
    let neg = (-dec(amount)).to_string();
    ctrlfx::journal(date, vec![ctrlfx::l(account, amount).cc(cc), ctrlfx::l("111400", &neg)])
}

fn settle(request: Request, relieve: Vec<ReliefLine>) -> Request {
    enc(EncRequest::Settle(Settle { request: Box::new(request), reason: EncReason::Invoice, relieve }))
}

fn funds(k: &Kernel, budget: &str, year: i32, period: Option<u32>) -> FundsAvailable {
    funds_available(&k.config, &k.state, budget, year, period).unwrap_or_else(|e| panic!("{e:?}"))
}

/// (actual, pre-commitments, obligations, manual, available).
fn figures(f: &FundsAvailable) -> (Decimal, Decimal, Decimal, Decimal, Decimal) {
    (f.consumption.actual, f.consumption.pre_commitments, f.consumption.obligations, f.consumption.manual, f.available)
}

fn fig(a: &str, p: &str, o: &str, m: &str, av: &str) -> (Decimal, Decimal, Decimal, Decimal, Decimal) {
    (dec(a), dec(p), dec(o), dec(m), dec(av))
}

fn insufficient(budget: &str, year: i32, period: Option<u32>, limit: &str, consumed: &str) -> Rejection {
    Rejection::Encumbrance(EncRejection::FundsInsufficient { budget: s(budget), year, period, limit: dec(limit), consumed: dec(consumed) })
}

fn is_invalid(e: &Rejection) -> bool {
    matches!(e, Rejection::Encumbrance(EncRejection::Invalid(_)))
}

fn events(doc: &Document) -> Vec<EncEvent> {
    doc.encumbrance.as_deref().map(|r| r.events.clone()).unwrap_or_default()
}

fn set_level(k: &mut Kernel, level: ControlLevel) {
    if let Some(x) = k.config.encumbrance.as_deref_mut() {
        x.control.level = level;
    }
}

/// GL-220, GL-221, GL-222: budget OFF covers account 600500 on cost centre CC-100, yearly,
/// company control absolute with a 5 % tolerance.
/// - Original budget 2026: 1,00,000 (a document without ledger lines; 600500 stays at 0).
/// - Requisition RQ-1 (pre-commitment) 30,000; converted into order PO-1 (obligation) at
///   32,000, relieving RQ-1 fully: pre-commitments 0, obligations 32,000.
/// - Manual encumbrance MAN-1 50,000: consumption 82,000.
/// - Actual 20,000 (journal Dr 600500 CC-100 / Cr bank): 1,02,000 <= 1,05,000 (budget + 5 %);
///   available 1,00,000 - 1,02,000 = -2,000.
/// - Another 4,000: 1,06,000 > 1,05,000, refused. On CC-200 (no budget) it passes.
/// - Warning level: the 4,000 passes with message ENC1 and the overrun (limit 1,05,000,
///   consumed 1,06,000) recorded on the document. Level none: 1,000 more, nothing recorded.
/// - Trial balance: 600500 = 20,000 + 4,000 + 4,000 + 1,000 = 29,000; encumbrances are not in it.
///   Funds: actual 25,000 (CC-100), obligations 32,000, manual 50,000: available -7,000.
/// - RQ-1's creation cannot be reversed while PO-1 (its conversion) lives; reversing PO-1
///   re-opens RQ-1 (30,000): pre-commitments 30,000, obligations 0, available -5,000.
#[test]
fn gl_220_221_222_budget_encumbrances_and_funds_check() {
    let mut k = setup(vec![("OFF", yearly(key("600500", Some("CC-100"))))], Control { tolerance_percent: Some(dec("5")), ..absolute() });
    let b = ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("OFF", 2026, None, "100000")]));
    assert!(b.lines.is_empty());
    assert_eq!(k.state.encumbrance.budget("OFF", 2026, 0), dec("100000"));
    assert_eq!(bal(&k, "600500"), Decimal::ZERO);

    let rq = ok(&mut k, &encumber("RQ-1", EncKind::PreCommitment, d(2026, 5, 5), vec![line("600500", Some("CC-100"), "30000")], vec![]));
    assert!(rq.lines.is_empty());
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("0", "30000", "0", "0", "70000"));
    let po = ok(
        &mut k,
        &encumber("PO-1", EncKind::Obligation, d(2026, 5, 8), vec![line("600500", Some("CC-100"), "32000")], vec![rl("RQ-1", 1, None, false)]),
    );
    assert_eq!(
        events(&po)[1],
        EncEvent::Delta { id: s("RQ-1"), line: 1, year: 2026, period: 2, amount: dec("-30000"), reason: EncReason::Conversion }
    );
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("0", "0", "32000", "0", "68000"));
    ok(&mut k, &encumber("MAN-1", EncKind::Manual, d(2026, 5, 9), vec![line("600500", Some("CC-100"), "50000")], vec![]));
    ok(&mut k, &expense(d(2026, 5, 10), "600500", "CC-100", "20000"));
    let f = funds(&k, "OFF", 2026, None);
    assert_eq!((f.amount, f.tolerance), (dec("100000"), dec("5000")));
    assert_eq!(figures(&f), fig("20000", "0", "32000", "50000", "-2000"));

    assert_eq!(refused(&mut k, &expense(d(2026, 5, 11), "600500", "CC-100", "4000")), insufficient("OFF", 2026, None, "105000", "106000"));
    ok(&mut k, &expense(d(2026, 5, 11), "600500", "CC-200", "4000"));

    set_level(&mut k, ControlLevel::Warning);
    let (doc, msgs) = ok_msgs(&mut k, &expense(d(2026, 5, 12), "600500", "CC-100", "4000"));
    assert!(msgs.iter().any(|m| m.starts_with("ENC1")), "{msgs:?}");
    assert_eq!(events(&doc), vec![EncEvent::Overrun { budget: s("OFF"), year: 2026, period: None, limit: dec("105000"), consumed: dec("106000") }]);
    set_level(&mut k, ControlLevel::None);
    let doc = ok(&mut k, &expense(d(2026, 5, 13), "600500", "CC-100", "1000"));
    assert!(doc.encumbrance.is_none());
    assert_eq!(bal(&k, "600500"), dec("29000"));
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("25000", "0", "32000", "50000", "-7000"));

    assert!(matches!(refused(&mut k, &reverse(&rq.number, d(2026, 5, 5))), Rejection::ReversalBlocked { .. }));
    ok(&mut k, &reverse(&po.number, d(2026, 5, 8)));
    assert!(!k.state.encumbrance.encumbrances.contains_key("PO-1"));
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("25000", "30000", "0", "50000", "-5000"));
    ok(&mut k, &reverse(&rq.number, d(2026, 5, 5)));
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("25000", "0", "0", "50000", "25000"));
}

/// GL-223, GL-224: budget OFF 1,00,000, absolute, no tolerance. Order PO-2: 10 units at
/// 6,000 = 60,000 (obligation); manual MAN-2 39,500: consumption 99,500.
/// - Invoice of 4 units at 6,200 = 24,800 relieving 4 x 6,000 = 24,000 of PO-2: the price
///   difference 800 is the only new consumption: 1,00,300 > 1,00,000, refused.
/// - MAN-2 cancelled by 10,000 (29,500 open): 89,500. The invoice passes: actual 24,800, PO-2
///   36,000, MAN-2 29,500 = 90,300. The document carries Dr 600500 24,800 / Cr bank and the
///   relief -24,000 (invoice) of PO-2 line 1 in 2026 period 2.
/// - Final invoice of 5 units at 6,000 = 30,000 (one unit never delivered): relief 30,000
///   and the rest 6,000 closed; PO-2 open 0: 54,800 + 29,500 = 84,300.
/// - Reversing the final invoice re-opens 36,000: 24,800 + 36,000 + 29,500 = 90,300. PO-2's
///   creation is not reversed while invoices relieve it.
/// - MAN-2 reduced by 9,500 (20,000): 80,800; raising it by 30,000 would make 1,10,800:
///   refused. Relieving 25,000 of the 20,000 open is refused.
#[test]
fn gl_223_224_relief_partial_price_quantity_cancellation_adjustment() {
    let mut k = setup(vec![("OFF", yearly(key("600500", Some("CC-100"))))], absolute());
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("OFF", 2026, None, "100000")]));
    let po = ok(&mut k, &encumber("PO-2", EncKind::Obligation, d(2026, 5, 10), vec![line("600500", Some("CC-100"), "60000")], vec![]));
    ok(&mut k, &encumber("MAN-2", EncKind::Manual, d(2026, 5, 10), vec![line("600500", Some("CC-100"), "39500")], vec![]));
    let inv1 = settle(expense(d(2026, 5, 20), "600500", "CC-100", "24800"), vec![rl("PO-2", 1, Some("24000"), false)]);
    assert_eq!(refused(&mut k, &inv1), insufficient("OFF", 2026, None, "100000", "100300"));

    ok(
        &mut k,
        &enc(EncRequest::Relieve(Relieve {
            date: d(2026, 5, 21),
            text: String::new(),
            reason: EncReason::Cancellation,
            lines: vec![rl("MAN-2", 1, Some("10000"), false)],
        })),
    );
    let doc = ok(&mut k, &inv1);
    assert_eq!(
        doc.lines.iter().map(|l| (l.account.clone(), l.local)).collect::<Vec<_>>(),
        vec![(s("600500"), dec("24800")), (s("111400"), dec("-24800"))]
    );
    assert_eq!(
        events(&doc),
        vec![EncEvent::Delta { id: s("PO-2"), line: 1, year: 2026, period: 2, amount: dec("-24000"), reason: EncReason::Invoice }]
    );
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("24800", "0", "36000", "29500", "9700"));

    let fin = ok(&mut k, &settle(expense(d(2026, 5, 25), "600500", "CC-100", "30000"), vec![rl("PO-2", 1, Some("30000"), true)]));
    assert_eq!(
        events(&fin),
        vec![
            EncEvent::Delta { id: s("PO-2"), line: 1, year: 2026, period: 2, amount: dec("-30000"), reason: EncReason::Invoice },
            EncEvent::Delta { id: s("PO-2"), line: 1, year: 2026, period: 2, amount: dec("-6000"), reason: EncReason::Closed },
        ]
    );
    assert_eq!(k.state.encumbrance.encumbrances["PO-2"].lines[&1].open, Decimal::ZERO);
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("54800", "0", "0", "29500", "15700"));

    ok(&mut k, &reverse(&fin.number, d(2026, 5, 25)));
    assert_eq!(k.state.encumbrance.encumbrances["PO-2"].lines[&1].open, dec("36000"));
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("24800", "0", "36000", "29500", "9700"));
    assert!(matches!(refused(&mut k, &reverse(&po.number, d(2026, 5, 10))), Rejection::ReversalBlocked { .. }));

    let adj = |amount: &str| {
        enc(EncRequest::Adjust(Adjust {
            id: s("MAN-2"),
            date: d(2026, 5, 26),
            text: String::new(),
            lines: vec![AdjustLine { line: 1, amount: dec(amount) }],
        }))
    };
    ok(&mut k, &adj("-9500"));
    assert_eq!(figures(&funds(&k, "OFF", 2026, None)), fig("24800", "0", "36000", "20000", "19200"));
    assert_eq!(refused(&mut k, &adj("30000")), insufficient("OFF", 2026, None, "100000", "110800"));
    let over = enc(EncRequest::Relieve(Relieve {
        date: d(2026, 5, 27),
        text: String::new(),
        reason: EncReason::Cancellation,
        lines: vec![rl("MAN-2", 1, Some("25000"), false)],
    }));
    assert!(is_invalid(&refused(&mut k, &over)));
}

/// GL-225: obligations carry forward with their budget, requisitions lapse, manual
/// encumbrances carry forward (without budget). Budget OFF: 1,00,000 for 2026, 50,000 for
/// 2027. In 2026: actual 20,000 (May), PO-3 40,000, RQ-3 10,000 and MAN-3 5,000 (February
/// 2027 = 2026 period 11).
/// - Year-end run of 2026 on 1 April 2027 (2027 period 1): MAN-3 -5,000 in 2026 / +5,000 in
///   2027; PO-3 -40,000 / +40,000 and budget -40,000 in 2026 / +40,000 in 2027; RQ-3 lapses
///   (-10,000).
/// - 2026: budget 60,000, consumption 20,000, available 40,000. 2027: budget 90,000,
///   obligations 40,000, manual 5,000, available 45,000.
/// - A second run finds nothing open. Reversing the run restores 2026 (1,00,000; 20,000 +
///   10,000 + 40,000 + 5,000 = 75,000 consumed) and 2027 (50,000; nothing consumed).
#[test]
fn gl_225_year_end_carry_forward_and_lapse() {
    let mut k = setup(vec![("OFF", yearly(key("600500", Some("CC-100"))))], absolute());
    if let Some(x) = k.config.encumbrance.as_deref_mut() {
        x.year_end = YearEndRules {
            pre_commitment: YearEndAction::Lapse,
            obligation: YearEndAction::CarryForwardWithBudget,
            manual: YearEndAction::CarryForward,
        };
    }
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("OFF", 2026, None, "100000"), ("OFF", 2027, None, "50000")]));
    ok(&mut k, &expense(d(2026, 5, 10), "600500", "CC-100", "20000"));
    ok(&mut k, &encumber("PO-3", EncKind::Obligation, d(2027, 2, 10), vec![line("600500", Some("CC-100"), "40000")], vec![]));
    ok(&mut k, &encumber("RQ-3", EncKind::PreCommitment, d(2027, 2, 10), vec![line("600500", Some("CC-100"), "10000")], vec![]));
    ok(&mut k, &encumber("MAN-3", EncKind::Manual, d(2027, 2, 10), vec![line("600500", Some("CC-100"), "5000")], vec![]));
    let wrong = enc(EncRequest::YearEnd(YearEnd { year: 2026, date: d(2027, 3, 31), text: String::new() }));
    assert!(is_invalid(&refused(&mut k, &wrong)));

    let run = enc(EncRequest::YearEnd(YearEnd { year: 2026, date: d(2027, 4, 1), text: String::new() }));
    let ye = ok(&mut k, &run);
    let cf = |id: &str, year: i32, period: u32, amount: &str| EncEvent::Delta {
        id: s(id),
        line: 1,
        year,
        period,
        amount: dec(amount),
        reason: EncReason::CarryForward,
    };
    assert_eq!(
        events(&ye),
        vec![
            cf("MAN-3", 2026, 11, "-5000"),
            cf("MAN-3", 2027, 1, "5000"),
            cf("PO-3", 2026, 11, "-40000"),
            cf("PO-3", 2027, 1, "40000"),
            EncEvent::Delta { id: s("RQ-3"), line: 1, year: 2026, period: 11, amount: dec("-10000"), reason: EncReason::Lapse },
            EncEvent::Budget {
                kind: BudgetKind::CarryForward,
                lines: vec![
                    BudgetLine { budget: s("OFF"), year: 2026, period: None, amount: dec("-40000") },
                    BudgetLine { budget: s("OFF"), year: 2027, period: None, amount: dec("40000") },
                ],
            },
        ]
    );
    let f26 = funds(&k, "OFF", 2026, None);
    assert_eq!((f26.amount, figures(&f26)), (dec("60000"), fig("20000", "0", "0", "0", "40000")));
    let f27 = funds(&k, "OFF", 2027, None);
    assert_eq!((f27.amount, figures(&f27)), (dec("90000"), fig("0", "0", "40000", "5000", "45000")));
    assert!(is_invalid(&refused(&mut k, &run)));

    ok(&mut k, &reverse(&ye.number, d(2027, 4, 1)));
    let f26 = funds(&k, "OFF", 2026, None);
    assert_eq!((f26.amount, figures(&f26)), (dec("100000"), fig("20000", "10000", "40000", "5000", "25000")));
    let f27 = funds(&k, "OFF", 2027, None);
    assert_eq!((f27.amount, figures(&f27)), (dec("50000"), fig("0", "0", "0", "0", "50000")));
}

/// GL-220, GL-222 (periodic budget, account range, tolerance amount, transfer, revision):
/// budget TRV covers accounts 600500 to 621093 on CC-200 per period, absolute, tolerance 500.
/// - Original: May (period 2) 10,000, June (period 3) 10,000.
/// - May actual 10,400 on 600500: within 10,500. 200 more on 606010 (in the range): 10,600,
///   refused.
/// - Transfer 3,000 from June to May: May 13,000, June 7,000; the 200 passes. May: budget
///   13,000, actual 10,600, available 2,400, tolerance 500.
/// - Revision -8,000 of June would leave -1,000: refused. Revision -3,000 of May would leave
///   10,000 + 500 < 10,600 consumed: refused by the funds check.
/// - A period-less line for TRV, and a transfer that does not sum to zero, are refused.
#[test]
fn gl_220_222_periodic_budget_transfer_and_revision() {
    let def = BudgetDef {
        key: BudgetKey { account_to: Some(s("621093")), ..key("600500", Some("CC-200")) },
        basis: Basis::Period,
        control: Some(Control { tolerance_amount: Some(dec("500")), ..absolute() }),
        ..BudgetDef::default()
    };
    let mut k = setup(vec![("TRV", def)], absolute());
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("TRV", 2026, Some(2), "10000"), ("TRV", 2026, Some(3), "10000")]));
    ok(&mut k, &expense(d(2026, 5, 10), "600500", "CC-200", "10400"));
    assert_eq!(refused(&mut k, &expense(d(2026, 5, 11), "606010", "CC-200", "200")), insufficient("TRV", 2026, Some(2), "10500", "10600"));
    ok(&mut k, &budget_entry(BudgetKind::Transfer, d(2026, 5, 11), &[("TRV", 2026, Some(3), "-3000"), ("TRV", 2026, Some(2), "3000")]));
    ok(&mut k, &expense(d(2026, 5, 11), "606010", "CC-200", "200"));
    let f = funds(&k, "TRV", 2026, Some(2));
    assert_eq!((f.amount, f.tolerance, f.consumption.actual, f.available), (dec("13000"), dec("500"), dec("10600"), dec("2400")));
    assert_eq!(funds(&k, "TRV", 2026, Some(3)).amount, dec("7000"));

    assert!(is_invalid(&refused(&mut k, &budget_entry(BudgetKind::Revision, d(2026, 5, 12), &[("TRV", 2026, Some(3), "-8000")]))));
    assert_eq!(
        refused(&mut k, &budget_entry(BudgetKind::Revision, d(2026, 5, 12), &[("TRV", 2026, Some(2), "-3000")])),
        insufficient("TRV", 2026, Some(2), "10500", "10600")
    );
    assert!(is_invalid(&refused(&mut k, &budget_entry(BudgetKind::Original, d(2026, 5, 12), &[("TRV", 2026, None, "1000")]))));
    assert!(is_invalid(&refused(
        &mut k,
        &budget_entry(BudgetKind::Transfer, d(2026, 5, 12), &[("TRV", 2026, Some(3), "-1000"), ("TRV", 2026, Some(4), "900")])
    )));
}

/// GL-226: budget GR covers accounts 510900 to 664883 for fund G-1 (line attribute `fund`),
/// yearly, 50,000, absolute.
/// - Actual 30,000 on 600500 / CC-100 with fund G-1: available 20,000. The same key without a
///   budget (the hook for grants) shows actual 30,000 for 2026 and for May, nothing for June.
/// - Pre-check of 25,000 at that point: 20,000 available, does not pass. A manual encumbrance
///   of 25,000 for G-1 is refused (55,000 > 50,000). A line without a fund consumes nothing.
#[test]
fn gl_226_fund_dimension_funds_available_and_hook() {
    let gk = BudgetKey { account_to: Some(s("664883")), fund: Some(s("G-1")), ..key("510900", None) };
    let mut k = setup(vec![("GR", yearly(gk.clone()))], absolute());
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("GR", 2026, None, "50000")]));
    let mut j = expense(d(2026, 5, 10), "600500", "CC-100", "30000");
    if let Request::Journal(x) = &mut j {
        x.lines[0].attrs.insert(s(FUND_ATTRIBUTE), s("G-1"));
    }
    let doc = ok(&mut k, &j);
    let p = point_of(&doc.lines[0]);
    assert_eq!(p, Point { account: s("600500"), cost_center: Some(s("CC-100")), project: None, fund: Some(s("G-1")) });
    assert_eq!(funds(&k, "GR", 2026, None).available, dec("20000"));
    let c = |period: Option<u32>| consumption(&k.config, &k.state, &gk, 2026, period).unwrap_or_else(|e| panic!("{e:?}")).actual;
    assert_eq!((c(None), c(Some(2)), c(Some(3))), (dec("30000"), dec("30000"), Decimal::ZERO));
    assert_eq!(budgets_for(&k.config, &p), vec![s("GR")]);
    let pc = pre_check(&k.config, &k.state, &p, d(2026, 5, 11), dec("25000")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(pc, vec![PreCheck { budget: s("GR"), level: ControlLevel::Absolute, available: dec("20000"), passes: false }]);
    let man = EncLine { fund: Some(s("G-1")), ..line("600500", Some("CC-100"), "25000") };
    assert_eq!(
        refused(&mut k, &encumber("G-MAN", EncKind::Manual, d(2026, 5, 11), vec![man], vec![])),
        insufficient("GR", 2026, None, "50000", "55000")
    );
    ok(&mut k, &expense(d(2026, 5, 11), "600500", "CC-100", "25000"));
    assert_eq!(funds(&k, "GR", 2026, None).available, dec("20000"));
}

fn assigned(item: u32, cc: &str, qty: &str, price: &str) -> OrderLine {
    OrderLine {
        material: None,
        account_assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: Some(s(cc)), object: None }),
        ..matfx::ol(item, "", qty, price)
    }
}

/// GL-227: with `purchasing`, open account-assigned purchase orders and requisitions are
/// obligations and pre-commitments on their account and cost centre. Budget CC2: 600500 on
/// CC-200, 10,000 for 2026, absolute.
/// - PO-E1: 5 x 1,000 = 5,000 (purchase orders 5,000). PO-E2: 6 x 1,000 = 6,000 would make
///   11,000: refused.
/// - Receipt of 2 on PO-E1: Dr 600500 CC-200 2,000 / Cr GR/IR 270200: actual 2,000, open
///   order 3,000, consumption still 5,000.
/// - Requisition RQ-E: 3 x 1,000 for CC-200: requisitions 3,000, consumption 8,000.
/// - The cost centre's commitment (controlling) is unchanged: 3,000 + 3,000 = 6,000.
#[test]
fn gl_227_purchasing_documents_encumber_their_account() {
    let mut k = setup(vec![("CC2", yearly(key("600500", Some("CC-200"))))], absolute());
    if let Some(x) = k.config.encumbrance.as_deref_mut() {
        x.purchasing = true;
    }
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("CC2", 2026, None, "10000")]));
    ok(&mut k, &matfx::po("PO-E1", d(2026, 5, 10), vec![assigned(10, "CC-200", "5", "1000")]));
    assert_eq!(funds(&k, "CC2", 2026, None).consumption.purchase_orders, dec("5000"));
    assert_eq!(
        refused(&mut k, &matfx::po("PO-E2", d(2026, 5, 11), vec![assigned(10, "CC-200", "6", "1000")])),
        insufficient("CC2", 2026, None, "10000", "11000")
    );

    let gr = ok(&mut k, &matfx::gr(d(2026, 5, 15), vec![matfx::rl("PO-E1", 10, "2")]));
    let mut lines: Vec<_> = gr.lines.iter().map(|l| (l.account.clone(), l.cost_center.clone(), l.local)).collect();
    lines.sort();
    assert_eq!(lines, vec![(s("270200"), None, dec("-2000")), (s("600500"), Some(s("CC-200")), dec("2000"))]);
    let f = funds(&k, "CC2", 2026, None);
    assert_eq!((f.consumption.actual, f.consumption.purchase_orders, f.available), (dec("2000"), dec("3000"), dec("5000")));

    let rq = ManualRequisition {
        number: s("RQ-E"),
        date: d(2026, 5, 25),
        material: None,
        plant: s("P1"),
        quantity: dec("3"),
        delivery: d(2026, 6, 1),
        vendor: Some(s("V-1")),
        purchase: RequisitionPurchase {
            price: Some(dec("1000")),
            currency: None,
            assignment: Some(AccountAssignment { account: Some(s("600500")), cost_center: Some(s("CC-200")), object: None }),
            operation: None,
            text: Some(s("Office chairs")),
        },
        kind: RequisitionKind::Standard,
        segment: Segment::Plant,
        components: vec![],
    };
    ok(&mut k, &Request::Planning(PlanningRequest::Requisition(Box::new(rq))));
    let f = funds(&k, "CC2", 2026, None);
    assert_eq!((f.consumption.purchase_requisitions, f.consumption.total(), f.available), (dec("3000"), Ok(dec("8000")), dec("2000")));
    assert_eq!(commitment_of(&k.config, &k.state, &Obj::cc("CC-200"), Some(2026), &BTreeSet::new()), dec("6000"));
}

/// Without configuration the requests are refused and postings are unchanged; a settlement
/// does not wrap a reversal.
#[test]
fn gl_220_off_unless_configured_and_settlement_limits() {
    let mut k = Kernel::new(cfg());
    let e = refused(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("OFF", 2026, None, "1")]));
    assert!(is_invalid(&e));
    let doc = ok(&mut k, &expense(d(2026, 5, 10), "600500", "CC-100", "100"));
    assert!(doc.encumbrance.is_none());

    let mut k = setup(vec![("OFF", yearly(key("600500", Some("CC-100"))))], absolute());
    ok(&mut k, &budget_entry(BudgetKind::Original, d(2026, 4, 1), &[("OFF", 2026, None, "1000")]));
    ok(&mut k, &encumber("M", EncKind::Manual, d(2026, 5, 1), vec![line("600500", Some("CC-100"), "100")], vec![]));
    let j = ok(&mut k, &expense(d(2026, 5, 10), "600500", "CC-200", "100"));
    assert!(is_invalid(&refused(&mut k, &settle(reverse(&j.number, d(2026, 5, 10)), vec![rl("M", 1, None, false)]))));
    assert!(is_invalid(&refused(&mut k, &encumber("M", EncKind::Manual, d(2026, 5, 1), vec![line("600500", None, "1")], vec![]))));
}
