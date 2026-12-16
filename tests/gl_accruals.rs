//! General-ledger extension, package 1: accruals with a planned reversal and the reversal run,
//! reversal into a special period, reversal of a reversal, mass reversal with test run, reset
//! of a clearing, recurring entries and their run, samples, assignment models, posting with
//! reference and deferral schedules (the general-ledger spec WP1).

mod gl_common;

use gl_common::*;
use ledger_kernel::closing;
use ledger_kernel::gl::model::*;
use ledger_kernel::gl::runs::{self, DocSelection, MassReversal};
use ledger_kernel::gl::statements;
use ledger_kernel::gl::templates::{self, CopyOptions};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);
const DEC15: Date = Date::new(2026, 12, 15);
const DEC31: Date = Date::new(2026, 12, 31);
const JAN1: Date = Date::new(2027, 1, 1);
const JAN2: Date = Date::new(2027, 1, 2);
const MAR31: Date = Date::new(2027, 3, 31);

fn accrual(date: Date, amount: &str, on: Option<Date>, reason: Option<&str>) -> Request {
    entry(Entry { reverse_on: on, reverse_reason: reason.map(s), ..Entry::new(simple("JE", date, "602500", "421200", amount)) })
}

/// GL-073, GL-074, GL-062: an accrual carries its planned reversal date and reason; the
/// reversal run lists it from that date with that reason; another date is refused.
#[test]
fn gl_073_accrual_with_planned_reversal_and_run() {
    let mut k = kernel();
    let a = ok(&mut k, &accrual(DEC31, "20000", Some(JAN1), Some("02")));
    assert_eq!(a.reverse_on, Some(JAN1));
    assert_eq!(a.gl().and_then(|x| x.reverse_reason.clone()), Some(s("02")));
    assert_eq!(lines(&a)[..2], [l("602500", "20000", "20000", "235.29"), l("421200", "-20000", "-20000", "-235.29")]);

    // The run lists nothing before the planned date, then the reversal with its reason.
    assert!(runs::accrual_reversals(&k.state, DEC31, "01").is_empty());
    let plan = runs::accrual_reversals(&k.state, JAN1, "01");
    assert_eq!(plan, vec![rev(JAN1, &a.number, "02")]);
    // The closing helper lists journals now too.
    assert_eq!(closing::due_reversals(&k.state, JAN1, "02"), plan);

    // GL-062: the planned date must be used.
    assert_eq!(refuse(&mut k, &rev(JAN2, &a.number, "02")), Rejection::PlannedReversalDate { planned: JAN1 });

    // Test run first: shows the result, changes nothing.
    let before = k.state.clone();
    let test = runs::test_run(&k.config, &k.state, &plan, &ctx("ACCT"));
    assert!(test.iter().all(|r| r.result.is_ok()));
    assert_eq!(k.state, before);
    let done = runs::execute_run(&mut k, &plan, &ctx("ACCT"));
    let r = done[0].result.clone().unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((r.date, r.reverses.clone(), r.reversal_reason.clone()), (JAN1, Some(a.number.clone()), Some(s("02"))));
    assert_eq!((bal(&k, "602500"), bal(&k, "421200")), (Decimal::ZERO, Decimal::ZERO));
    assert!(runs::accrual_reversals(&k.state, MAR31, "01").is_empty(), "reversed once only");
}

/// GL-073: the planned reversal must not lie before the posting date and its reason must
/// allow another date; a document type can require a planned reversal for every posting.
#[test]
fn gl_073_planned_reversal_checks() {
    let mut k = kernel();
    assert_eq!(refuse(&mut k, &accrual(DEC31, "100", Some(DEC15), Some("02"))), Rejection::ReversalBeforeOriginal { original: DEC31 });
    assert_eq!(refuse(&mut k, &accrual(DEC31, "100", Some(JAN1), Some("01"))), Rejection::ReversalDateNotAllowed { original: DEC31 });
    assert_eq!(refuse(&mut k, &accrual(DEC31, "100", Some(JAN1), None)), Rejection::HeaderFieldRequired { field: "reversal reason" });
    assert_eq!(refuse(&mut k, &accrual(DEC31, "100", Some(JAN1), Some("99"))), Rejection::ReversalReasonUnknown(s("99")));
    assert_eq!(refuse(&mut k, &accrual(DEC31, "100", None, Some("02"))), Rejection::HeaderFieldRequired { field: "reversal date" });

    // Accrual document type: a planned reversal is required, for plain journals too.
    k.config.series.insert(s("AC"), Series { reverse_date_required: true, ..Series::new("12", 8, false, None) });
    let plain_journal = Request::Journal(simple("AC", DEC31, "602500", "421200", "100"));
    assert_eq!(refuse(&mut k, &plain_journal), Rejection::HeaderFieldRequired { field: "reversal date" });
    assert_eq!(refuse(&mut k, &plain(simple("AC", DEC31, "602500", "421200", "100"))), Rejection::HeaderFieldRequired { field: "reversal date" });
    let a = ok(
        &mut k,
        &entry(Entry { reverse_on: Some(JAN1), reverse_reason: Some(s("02")), ..Entry::new(simple("AC", DEC31, "602500", "421200", "100")) }),
    );
    // Its reversal needs no planned date of its own.
    let r = ok(&mut k, &rev(JAN1, &a.number, "02"));
    assert_eq!(r.doc_type, "AC");
}

/// GL-060: a reversal into a special period: the year-end adjustment in period 13 and its
/// reversal in period 13 net to zero there.
#[test]
fn gl_060_reversal_into_special_period() {
    let mut k = kernel();
    let mut j = simple("JE", MAR31, "602500", "421200", "5000");
    j.special_period = Some(13);
    let a = ok(&mut k, &plain(j));
    assert_eq!(a.period, 13);
    let into = |period: u32, date: Date| {
        gl(GlRequest::ReverseInto(ReverseInto { reversal: Reversal { date, document: a.number.clone(), reason: s("01") }, period }))
    };
    // Only special periods reached from the last period.
    assert_eq!(refuse(&mut k, &into(9, MAR31)), Rejection::SpecialPeriodNotAllowed { period: 9 });
    let r = ok(&mut k, &into(13, MAR31));
    assert_eq!((r.period, r.fiscal_year), (13, 2026));
    let rows = statements::period_balances(&k.config, &k.state, "602500", 2026, None).unwrap_or_else(|e| panic!("{e:?}"));
    let p13 = rows.iter().find(|r| r.period == 13).map(|r| (r.debit, r.credit, r.balance));
    assert_eq!(p13, Some((dec("5000"), dec("5000"), Decimal::ZERO)));
    // The mass reversal plan can target a special period too.
    let mut j = simple("JE", MAR31, "602500", "421200", "700");
    j.special_period = Some(14);
    let b = ok(&mut k, &plain(j));
    let (plan, _) = runs::mass_reversal_plan(
        &k.state,
        &MassReversal {
            selection: DocSelection { numbers: Some((b.number.clone(), b.number.clone())), ..Default::default() },
            reason: s("01"),
            date: None,
            period: Some(14),
        },
    );
    let done = runs::execute_run(&mut k, &plan, &ctx("ACCT"));
    assert_eq!(done[0].result.as_ref().map(|d| d.period), Ok(14));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

/// GL-063: a reversal is not reversed again - unless the company allows it, then with a
/// warning; the original stays reversed once.
#[test]
fn gl_063_reversal_of_reversal_by_setting() {
    let mut k = kernel();
    let a = ok(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "100")));
    let r = ok(&mut k, &rev(DEC5, &a.number, "01"));
    assert_eq!(refuse(&mut k, &rev(DEC5, &r.number, "01")), Rejection::CannotReverseReversal(r.number.clone()));
    k.config.gl.allow_reversal_of_reversal = true;
    let (rr, msgs) = ok_msgs(&mut k, &rev(DEC5, &r.number, "01"), &ctx("ACCT"));
    assert!(msgs.iter().any(|m| m.rule == "GL-063"), "{msgs:?}");
    assert_eq!(rr.reverses, Some(r.number.clone()));
    assert_eq!(bal(&k, "600500"), dec("100"), "the original's effect is back");
    assert_eq!(refuse(&mut k, &rev(DEC5, &a.number, "01")), Rejection::AlreadyReversed(a.number.clone()));
}

/// GL-069: mass reversal by selection (reference, user, number range) with a test run; the
/// plan lists what it leaves out and why.
#[test]
fn gl_069_mass_reversal_with_test_run() {
    let mut k = kernel();
    let with_ref = |r: &str| {
        let mut j = simple("JE", DEC5, "600500", "111400", "100");
        j.reference = Some(s(r));
        plain(j)
    };
    let a = ok_as(&mut k, &with_ref("BATCH-7"), &ctx("CLERK1"));
    let b = ok_as(&mut k, &with_ref("BATCH-7"), &ctx("CLERK1"));
    let c = ok_as(&mut k, &with_ref("BATCH-8"), &ctx("CLERK2"));
    let rb = ok(&mut k, &rev(DEC5, &b.number, "01"));

    let m = MassReversal {
        selection: DocSelection { reference: Some(s("BATCH-7")), ..Default::default() },
        reason: s("02"),
        date: Some(DEC15),
        period: None,
    };
    let (plan, skipped) = runs::mass_reversal_plan(&k.state, &m);
    assert_eq!(plan, vec![rev(DEC15, &a.number, "02")]);
    assert!(skipped.iter().any(|x| *x == format!("{}: already reversed", b.number)), "{skipped:?}");
    if rb.reference.as_deref() == Some("BATCH-7") {
        assert!(skipped.iter().any(|x| *x == format!("{}: is a reversal", rb.number)));
    }
    // Selection by the user who entered the documents.
    let by_user = MassReversal { selection: DocSelection { entered_by: Some(s("CLERK2")), ..Default::default() }, ..m.clone() };
    assert_eq!(runs::mass_reversal_plan(&k.state, &by_user).0, vec![rev(DEC15, &c.number, "02")]);

    let before = k.state.clone();
    let test = runs::test_run(&k.config, &k.state, &plan, &ctx("ACCT"));
    assert_eq!(test.len(), 1);
    assert!(test[0].result.is_ok());
    assert_eq!(k.state, before, "a test run posts nothing");
    let run = runs::execute_run(&mut k, &plan, &ctx("ACCT"));
    assert!(run[0].result.is_ok());
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bal(&k, "600500"), dec("100"), "only c is left");
    // A record without value is skipped, never reversed.
    k.config.gl.change_rules.push(ChangeRule { field: ChangeField::HeaderText, kind: None, not_if_cleared: false, not_if_period_closed: false });
    let ch = ok(
        &mut k,
        &gl(GlRequest::ChangeFields(FieldChanges {
            date: DEC15,
            changes: vec![FieldChange { document: c.number.clone(), line: None, field: ChangeField::HeaderText, value: Some(s("Office supplies")) }],
        })),
    );
    assert_eq!(
        refuse(&mut k, &rev(DEC15, &ch.number, "02")),
        Rejection::ReversalBlocked { document: ch.number.clone(), reason: "a record without value is not reversed" }
    );
    let all = MassReversal { selection: DocSelection { from: Some(DEC15), to: Some(DEC15), ..Default::default() }, ..m };
    let (_, skipped) = runs::mass_reversal_plan(&k.state, &all);
    assert!(skipped.iter().any(|x| *x == format!("{}: record without value", ch.number)), "{skipped:?}");
}

fn pay(date: Date, cur: &str, inv: &Document, amount: &str) -> Request {
    Request::Clearing(Clearing {
        date,
        doc_type: s("PY"),
        currency: s(cur),
        account: s("180300"),
        partner: Some(s("C-1")),
        items: vec![item(inv, 1)],
        bank: Some((s("111400"), dec(amount))),
        mode: ClearingMode::Full,
        user_group: None,
        reason: None,
        text: String::new(),
        reference: None,
        assignment: None,
        discount_override: vec![],
        payment_run: false,
    })
}

fn reset(date: Date, document: &str, reason: Option<&str>) -> Request {
    gl(GlRequest::ResetClearing(ResetClearing { date, document: s(document), reverse_reason: reason.map(s) }))
}

/// GL-070: reset clearing only - the invoice is open again and the payment stays as an open
/// item on account; the payment can then clear the invoice again, or be reversed alone.
#[test]
fn gl_070_reset_clearing_only() {
    let mut k = kernel();
    let inv = ok(&mut k, &plain(journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "11800"), jl("860500", None, "-11800")])));
    let p = ok(&mut k, &pay(DEC5, "INR", &inv, "11800"));
    assert!(!k.state.open.contains(&item(&inv, 1)));
    let own = p.lines.iter().find(|l| l.account == "180300").map(|l| l.no).unwrap_or_default();
    let r = ok(&mut k, &reset(DEC12, &p.number, None));
    assert!(r.lines.is_empty(), "a reset moves no value");
    assert!(k.state.open.contains(&item(&inv, 1)), "invoice open again");
    assert!(k.state.open.contains(&item(&p, own)), "payment is an item on account");
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    assert_eq!(bal(&k, "111400"), dec("11800"), "the payment stays");
    // Reset twice is refused; reset of a document that cleared nothing too.
    assert_eq!(refuse(&mut k, &reset(DEC12, &p.number, None)), Rejection::GlInvalid(format!("the clearing of {} was already reset", p.number)));
    assert_eq!(refuse(&mut k, &reset(DEC12, &inv.number, None)), Rejection::NothingToClear);
    // The reset record itself is not reversed.
    assert!(matches!(refuse(&mut k, &rev(DEC12, &r.number, "02")), Rejection::ReversalBlocked { .. }));
    // Now the wrong payment is reversed alone: its open item clears against its mirror.
    let rp = ok(&mut k, &rev(DEC15, &p.number, "02"));
    assert!(rp.reopens.is_empty());
    assert!(k.state.open.contains(&item(&inv, 1)));
    assert_eq!(bal(&k, "111400"), Decimal::ZERO);
}

/// GL-072, GL-071: a clearing that posted a realised exchange difference cannot be reset
/// alone; reset and reverse mirrors the difference line too.
#[test]
fn gl_072_reset_and_reverse_with_exchange_difference() {
    let mut k = kernel();
    // USD 1,000 at 84 (1 Dec) paid at 85 (12 Dec): realised gain 1,000.
    let inv = ok(&mut k, &plain(journal("JE", DEC1, "USD", vec![jl("180300", Some("C-1"), "1000"), jl("860500", None, "-1000")])));
    let p = ok(&mut k, &pay(DEC12, "USD", &inv, "1000"));
    assert_eq!(bal(&k, "330900"), dec("-1000"));
    assert_eq!(
        refuse(&mut k, &reset(DEC15, &p.number, None)),
        Rejection::GlInvalid(format!(
            "{} posted exchange differences, withholding at payment or a net-method discount; reset and reverse it",
            p.number
        ))
    );
    let r = ok(&mut k, &reset(DEC15, &p.number, Some("02")));
    assert_eq!(r.reverses, Some(p.number.clone()));
    let gain = r.lines.iter().find(|l| l.account == "330900").map(|l| (l.local, l.role));
    assert_eq!(gain, Some((dec("1000"), LineRole::ExchangeRealised)), "the gain line is mirrored");
    assert_eq!(bal(&k, "330900"), Decimal::ZERO);
    assert!(k.state.open.contains(&item(&inv, 1)));
}

fn rent_template(first: Date, last: Option<Date>, day: Option<u32>) -> Template {
    Template {
        kind: TemplateKind::Recurring(Schedule { first, last, every_months: 1, day, calendar: vec![], runs: None, keep_local: false }),
        entry: Entry::new(simple("JE", first, "603000", "111400", "50000")),
    }
}

fn save(id: &str, date: Date, template: Template) -> Request {
    gl(GlRequest::SaveTemplate(SaveTemplate { date, id: s(id), template }))
}

/// Recurring runs on one date until nothing is due: each run posts one date per template.
fn runs_until_done(k: &mut Kernel, date: Date) -> Vec<Vec<Date>> {
    let mut out = Vec::new();
    for _ in 0..24 {
        let plan = templates::recurring_plan(&k.state, date);
        if plan.is_empty() {
            break;
        }
        let run = runs::execute_run(k, &plan, &ctx("BATCH"));
        out.push(run.iter().map(|r| r.result.as_ref().map(|d| d.date).unwrap_or_else(|e| panic!("{e:?}"))).collect());
    }
    out
}

/// GL-045, GL-046, GL-048: monthly rent on day 31 from 31 Oct 2026 to 31 Mar 2027 - each run
/// posts one scheduled date per template (30 Nov clamped), repeated runs catch up, the next
/// date follows from the posted documents, the template is finished after the sixth date.
/// Issue #255: one date per template per run (a run used to post every overdue date).
#[test]
fn gl_046_recurring_rent_run() {
    let mut k = kernel();
    let oct31 = d(2026, 10, 31);
    let t = ok(&mut k, &save("RENT", oct31, rent_template(oct31, Some(MAR31), Some(31))));
    assert!(t.lines.is_empty() && t.doc_type == DOC_CHANGE);
    assert_eq!(templates::due(&k.state, d(2026, 11, 30)), vec![(s("RENT"), oct31), (s("RENT"), d(2026, 11, 30))]);

    // The run on 30 Nov posts 31 Oct only; a second run on 30 Nov posts 30 Nov.
    let plan = templates::recurring_plan(&k.state, d(2026, 11, 30));
    assert_eq!(plan.len(), 1);
    let first = runs::execute_run(&mut k, &plan, &ctx("BATCH"));
    assert_eq!(first[0].result.as_ref().map(|d| d.date), Ok(oct31));
    let plan = templates::recurring_plan(&k.state, d(2026, 11, 30));
    let run = runs::execute_run(&mut k, &plan, &ctx("BATCH"));
    let docs: Vec<Document> = run.iter().map(|r| r.result.clone().unwrap_or_else(|e| panic!("{e:?}"))).collect();
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(docs.iter().map(|d| d.date).collect::<Vec<_>>(), vec![d(2026, 11, 30)]);
    assert_eq!(docs[0].number, "102600000002");
    assert_eq!(templates::next_due(&k.state, "RENT"), Some(DEC31));
    assert!(templates::recurring_plan(&k.state, d(2026, 11, 30)).is_empty());
    // Replaying the same run posts nothing twice.
    assert_eq!(refuse(&mut k, &plan[0]), Rejection::GlInvalid(format!("recurring entry RENT already posted for {}", d(2026, 11, 30))));
    // An unscheduled date is refused.
    let mut e = Entry::new(simple("JE", DEC15, "603000", "111400", "50000"));
    e.template = Some(TemplateRun { id: s("RENT"), date: DEC15 });
    assert_eq!(refuse(&mut k, &entry(e)), Rejection::GlInvalid(format!("{DEC15} is not a scheduled date of RENT")));

    // Four more runs on 31 Mar catch up one month each.
    let run = runs_until_done(&mut k, MAR31);
    assert_eq!(run, vec![vec![DEC31], vec![d(2027, 1, 31)], vec![d(2027, 2, 28)], vec![MAR31]]);
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert!(templates::finished(&k.state, "RENT"));
    assert_eq!(templates::next_due(&k.state, "RENT"), None);
    assert!(templates::recurring_plan(&k.state, d(2027, 4, 30)).is_empty());
    assert_eq!(bal(&k, "603000"), dec("300000"));
    assert_eq!(k.state.gl.templates["RENT"].posted.len(), 6);
}

/// GL-048: a recurring template changed (new amount from the next run) and deleted (no more
/// runs); a sample never becomes a recurring entry.
#[test]
fn gl_048_change_and_delete_template() {
    let mut k = kernel();
    let nov30 = d(2026, 11, 30);
    ok(&mut k, &save("RENT", nov30, rent_template(nov30, None, None)));
    {
        let plan = templates::recurring_plan(&k.state, nov30);
        runs::execute_run(&mut k, &plan, &ctx("BATCH"))
    };
    let mut t = rent_template(nov30, None, None);
    t.entry = Entry::new(simple("JE", nov30, "603000", "111400", "55000"));
    ok(&mut k, &save("RENT", DEC1, t));
    let run = {
        let plan = templates::recurring_plan(&k.state, DEC31);
        runs::execute_run(&mut k, &plan, &ctx("BATCH"))
    };
    assert_eq!(run[0].result.as_ref().map(|d| d.lines[0].local), Ok(dec("55000")));
    assert_eq!(bal(&k, "603000"), dec("105000"));
    let del = |id: &str| gl(GlRequest::DeleteTemplate(ParkAction { date: DEC31, id: s(id), reason: None }));
    ok(&mut k, &del("RENT"));
    assert!(templates::due(&k.state, MAR31).is_empty());
    assert_eq!(refuse(&mut k, &del("RENT")), Rejection::GlInvalid(s("template RENT is deleted")));
    assert_eq!(refuse(&mut k, &del("NONE")), Rejection::UnknownId(s("NONE")));
    // Records need the user.
    assert_eq!(
        refuse_as(&mut k, &save("X", DEC1, rent_template(DEC1, None, None)), &Context::default()),
        Rejection::HeaderFieldRequired { field: "user" }
    );
    // Sample and recurring do not change into each other.
    ok(&mut k, &save("S1", DEC1, Template { kind: TemplateKind::Sample, entry: Entry::new(simple("JE", DEC1, "602500", "111400", "1")) }));
    assert_eq!(
        refuse(&mut k, &save("S1", DEC1, rent_template(DEC1, None, None))),
        Rejection::GlInvalid(s("a sample cannot become a recurring entry or back"))
    );
}

/// GL-047: a USD recurring entry translates at the run date, or keeps its typed company
/// amounts.
#[test]
fn gl_047_recurring_currency_option() {
    let mut k = kernel();
    let usd = |keep_local: bool| {
        let mut j = journal("JE", DEC15, "USD", vec![jl("603000", None, "1000"), jl("111400", None, "-1000")]);
        j.lines[0].local = Some(dec("83000"));
        j.lines[1].local = Some(dec("-83000"));
        Template {
            kind: TemplateKind::Recurring(Schedule {
                first: DEC15,
                last: None,
                every_months: 1,
                day: None,
                calendar: vec![],
                runs: Some(1),
                keep_local,
            }),
            entry: Entry::new(j),
        }
    };
    ok(&mut k, &save("TRANSLATE", DEC15, usd(false)));
    ok(&mut k, &save("KEEP", DEC15, usd(true)));
    let run = {
        let plan = templates::recurring_plan(&k.state, DEC15);
        runs::execute_run(&mut k, &plan, &ctx("BATCH"))
    };
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    let local: Vec<(String, Decimal)> = run
        .iter()
        .map(|r| {
            let d = r.result.clone().unwrap_or_else(|e| panic!("{e:?}"));
            (d.gl().and_then(|x| x.template.clone()).map(|t| t.id).unwrap_or_default(), d.lines[0].local)
        })
        .collect();
    // Plans run in date then id order: KEEP before TRANSLATE.
    assert_eq!(local, vec![(s("KEEP"), dec("83000")), (s("TRANSLATE"), dec("85000"))]);
    assert!(templates::finished(&k.state, "KEEP") && templates::finished(&k.state, "TRANSLATE"));
}

/// GL-075: a deferral schedule - prepaid rent of 40,000 spread over four months by a
/// recurring entry with a number of runs; the prepaid account is empty after the last run.
#[test]
fn gl_075_deferral_schedule() {
    let mut k = kernel();
    ok(&mut k, &plain(simple("JE", DEC1, "253800", "111400", "40000")));
    let sched = Schedule { first: DEC31, last: None, every_months: 1, day: Some(31), calendar: vec![], runs: Some(4), keep_local: false };
    ok(
        &mut k,
        &save(
            "PREPAID",
            DEC1,
            Template { kind: TemplateKind::Recurring(sched), entry: Entry::new(simple("JE", DEC31, "603000", "253800", "10000")) },
        ),
    );
    let dates: Vec<Date> = runs_until_done(&mut k, d(2027, 6, 30)).concat();
    assert_eq!(dates, vec![DEC31, d(2027, 1, 31), d(2027, 2, 28), MAR31]);
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bal(&k, "253800"), Decimal::ZERO);
    assert_eq!(bal(&k, "603000"), dec("40000"));
    assert!(templates::finished(&k.state, "PREPAID"));
}

/// GL-044, GL-050, GL-051: a sample document never posts but gives new entries; posting with
/// reference copies a document with options; parked documents and records are no reference;
/// an accrual copies into an accrual.
#[test]
fn gl_050_sample_and_copy_with_reference() {
    let mut k = kernel();
    let mut j = simple("JE", DEC1, "602500", "111400", "2500");
    j.text = s("Electricity December");
    j.lines[0].text = Some(s("Meter 4711"));
    ok(&mut k, &save("ELEC", DEC1, Template { kind: TemplateKind::Sample, entry: Entry::new(j) }));
    let mut e = Entry::new(simple("JE", DEC5, "602500", "111400", "2500"));
    e.template = Some(TemplateRun { id: s("ELEC"), date: DEC5 });
    assert_eq!(refuse(&mut k, &entry(e)), Rejection::GlInvalid(s("ELEC is a sample document; it never posts")));
    let from_sample = templates::from_template(&k.state, "ELEC", DEC5).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(from_sample.journal.date, DEC5);
    let a = ok(&mut k, &entry(from_sample));
    assert_eq!(a.text, "Electricity December");

    let opts = CopyOptions { date: DEC12, reverse_sign: true, without_amounts: false, gl_only: false, keep_texts: true, keep_local: false };
    let copy = templates::copy_document(&k.config, &k.state, &a.number, &opts).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(copy.journal.lines.iter().map(|l| l.amount).collect::<Vec<_>>(), vec![dec("-2500"), dec("2500")]);
    assert_eq!(copy.journal.lines[0].text, Some(s("Meter 4711")));
    let b = ok(&mut k, &entry(copy));
    assert_eq!(b.date, DEC12);
    assert_eq!(bal(&k, "602500"), Decimal::ZERO);
    let blank = templates::copy_document(&k.config, &k.state, &a.number, &CopyOptions { without_amounts: true, keep_texts: false, ..opts.clone() })
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(blank.journal.lines.iter().all(|l| l.amount.is_zero() && l.text.is_none()));

    // GL-051: parked documents and records are no reference.
    let park = Park { date: DEC5, id: s("PK-1"), entry: Entry::new(simple("JE", DEC5, "602500", "111400", "10")), complete: false };
    let rec = ok(&mut k, &gl(GlRequest::Park(park)));
    assert_eq!(
        templates::copy_document(&k.config, &k.state, "PK-1", &opts),
        Err(Rejection::GlInvalid(s("PK-1 is a parked document; it cannot be a reference")))
    );
    assert_eq!(
        templates::copy_document(&k.config, &k.state, &rec.number, &opts),
        Err(Rejection::GlInvalid(format!("{} is a record without value", rec.number)))
    );
    // An accrual copies into an accrual: the copy needs its own reversal date.
    let acc = ok(&mut k, &accrual(DEC31, "300", Some(JAN1), Some("02")));
    let c = templates::copy_document(&k.config, &k.state, &acc.number, &CopyOptions { reverse_sign: false, date: DEC31, ..opts })
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(refuse(&mut k, &entry(c.clone())), Rejection::HeaderFieldRequired { field: "reversal date" });
    ok(&mut k, &entry(Entry { reverse_on: Some(JAN1), ..c }));
}

/// GL-049: account assignment model 60/40 on two cost centres: 10,001 splits into 6,000.60
/// and 4,000.40 (the last line takes the rounding).
#[test]
fn gl_049_assignment_model() {
    let mut k = kernel();
    let line = |cc: &str, ratio: &str| ModelLine { account: s("602500"), partner: None, cost_center: Some(s(cc)), text: None, ratio: dec(ratio) };
    k.config.gl.assignment_models.insert(
        s("ELEC-SPLIT"),
        AssignmentModel { description: s("Electricity by area"), lines: vec![line("CC-ADMIN", "60"), line("CC-LOG", "40")] },
    );
    let mut ls = ledger_kernel::gl::templates::expand_model(&k.config, "ELEC-SPLIT", dec("10001"), "INR").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(
        ls.iter().map(|l| (l.cost_center.clone().unwrap_or_default(), l.amount)).collect::<Vec<_>>(),
        vec![(s("CC-ADMIN"), dec("6000.60")), (s("CC-LOG"), dec("4000.40"))]
    );
    ls.push(jl("111400", None, "-10001"));
    let a = ok(&mut k, &plain(journal("JE", DEC5, "INR", ls)));
    assert_eq!(a.lines.len(), 3);
    // Thirds: 100 = 33.33 + 33.33 + 33.34.
    let third = |cc: &str| ModelLine { ratio: dec("1"), ..line(cc, "1") };
    k.config.gl.assignment_models.insert(s("THIRDS"), AssignmentModel { description: s("Thirds"), lines: vec![third("A"), third("B"), third("C")] });
    let t = ledger_kernel::gl::templates::expand_model(&k.config, "THIRDS", dec("100"), "INR").unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(t.iter().map(|l| l.amount).collect::<Vec<_>>(), vec![dec("33.33"), dec("33.33"), dec("33.34")]);
    assert_eq!(ledger_kernel::gl::templates::expand_model(&k.config, "NONE", dec("1"), "INR"), Err(Rejection::UnknownId(s("NONE"))));
}

/// Issue #251 (GL-073): a planned reversal date on the posting date is allowed; a date in the
/// posting's own period gives a warning by default, which the company can make an error.
#[test]
fn issue_251_planned_reversal_on_or_after_posting_date() {
    let mut k = kernel();
    let (same_day, msgs) = ok_msgs(&mut k, &accrual(DEC31, "100", Some(DEC31), Some("02")), &ctx("ACCT"));
    assert_eq!(same_day.reverse_on, Some(DEC31));
    assert_eq!(msgs.iter().map(|m| (m.rule.as_str(), m.severity)).collect::<Vec<_>>(), vec![("GL-073", ledger_kernel::rules::Severity::Warning)]);
    // The next period: no message.
    let (_, msgs) = ok_msgs(&mut k, &accrual(DEC31, "100", Some(JAN1), Some("02")), &ctx("ACCT"));
    assert!(msgs.iter().all(|m| m.rule != "GL-073"));
    // Same period as an error: refused.
    k.config.gl.planned_reversal_same_period = Some(ledger_kernel::rules::Severity::Error);
    assert!(matches!(
        refuse(&mut k, &accrual(DEC1, "100", Some(DEC31), Some("02"))),
        Rejection::Validation(m) if m.first().map(|x| (x.rule.as_str(), x.severity)) == Some(("GL-073", ledger_kernel::rules::Severity::Error))
    ));
    // Info: silent.
    k.config.gl.planned_reversal_same_period = Some(ledger_kernel::rules::Severity::Info);
    let (_, msgs) = ok_msgs(&mut k, &accrual(DEC1, "100", Some(DEC31), Some("02")), &ctx("ACCT"));
    assert!(msgs.iter().all(|m| m.rule != "GL-073"));
    // The same-day accrual reverses on its planned date, its own posting date.
    let r = ok(&mut k, &rev(DEC31, &same_day.number, "02"));
    assert_eq!(r.reverses.as_deref(), Some(same_day.number.as_str()));
}

/// Issue #250 (GL-062): a document with a planned reversal date is reversed only on that
/// date, not on its own posting date either.
#[test]
fn issue_250_planned_reversal_date_has_no_exception() {
    let mut k = kernel();
    let a = ok(&mut k, &accrual(DEC31, "20000", Some(JAN1), Some("02")));
    assert_eq!(refuse(&mut k, &rev(DEC31, &a.number, "02")), Rejection::PlannedReversalDate { planned: JAN1 });
    assert_eq!(refuse(&mut k, &rev(JAN2, &a.number, "02")), Rejection::PlannedReversalDate { planned: JAN1 });
    let r = ok(&mut k, &rev(JAN1, &a.number, "02"));
    assert_eq!(r.date, JAN1);
}

/// Issue #248 (GL-070): a clearing with a gross cash discount can be reset only. Invoice
/// 11,800 paid 11,564 with 2 % discount (236): reset only posts nothing, the invoice and the
/// payment's own customer line (-11,800) are open again (balance 0), the discount stays.
#[test]
fn issue_248_reset_only_keeps_discount() {
    let mut k = kernel();
    let inv = ok(&mut k, &plain(journal("JE", DEC1, "INR", vec![jl("180300", Some("C-1"), "11800"), jl("860500", None, "-11800")])));
    let mut c = pay(DEC5, "INR", &inv, "11564");
    if let Request::Clearing(x) = &mut c {
        x.discount_override = vec![(item(&inv, 1), dec("2"))];
    }
    let p = ok(&mut k, &c);
    let disc = p.lines.iter().find(|l| l.role == LineRole::Discount).map(|l| (l.account.clone(), l.local));
    let (disc_acc, disc_amt) = disc.unwrap_or_else(|| panic!("no discount line"));
    assert_eq!(disc_amt, dec("236"));
    let own = p.lines.iter().find(|l| l.account == "180300").map(|l| l.no).unwrap_or_default();
    let r = ok(&mut k, &reset(DEC12, &p.number, None));
    assert!(r.lines.is_empty(), "a reset moves no value");
    assert!(k.state.open.contains(&item(&inv, 1)));
    assert!(k.state.open.contains(&item(&p, own)));
    assert_eq!(bal(&k, "180300"), Decimal::ZERO);
    assert_eq!(bal(&k, &disc_acc), dec("236"));
    assert_eq!(bal(&k, "111400"), dec("11564"));
}
