//! General-ledger extension, package 7: amount limits per user group, authorisation groups on
//! accounts and document types, hash chain, closing task log, posting-key field status and
//! line categories, supplement of generated lines, substitution of the assignment and text
//! (the general-ledger spec WP7).

mod gl_common;

use gl_common::*;
use ledger_kernel::gl::controls::{self, ClosingLog, ClosingTask, TaskRecord, TaskStatus};
use ledger_kernel::gl::model::*;
use ledger_kernel::rules::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

const DEC5: Date = Date::new(2026, 12, 5);
const DEC12: Date = Date::new(2026, 12, 12);

fn clerk() -> Context {
    Context { user_group: Some(s("CLERK")), ..ctx("CLERK1") }
}

/// GL-185: the CLERK group may post at most 5,00,000 per document and 2,00,000 per customer
/// or vendor line.
#[test]
fn gl_185_amount_limits_per_user_group() {
    let mut k = kernel();
    k.config
        .user_tolerances
        .insert(s("CLERK"), ToleranceGroup { max_per_document: Some(dec("500000")), max_per_item: Some(dec("200000")), ..Default::default() });
    assert_eq!(
        refuse_as(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "500001")), &clerk()),
        Rejection::AmountAboveUserLimit { amount: dec("500001"), max: dec("500000") }
    );
    ok_as(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "500000")), &clerk());
    let inv = plain(journal("JE", DEC5, "INR", vec![jl("180300", Some("C-1"), "250000"), jl("860500", None, "-250000")]));
    assert_eq!(refuse_as(&mut k, &inv, &clerk()), Rejection::AmountAboveUserLimit { amount: dec("250000"), max: dec("200000") });
    // Without a group (or for another group) no limit; an unknown group is refused.
    ok(&mut k, &inv);
    let unknown = Context { user_group: Some(s("NOPE")), ..ctx("X") };
    assert_eq!(refuse_as(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "1")), &unknown), Rejection::NoToleranceGroup(s("user group 'NOPE'")));
    // The limit holds for every request type, e.g. a reversal.
    let big = ok(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "600000")));
    assert!(matches!(refuse_as(&mut k, &rev(DEC5, &big.number, "01"), &clerk()), Rejection::AmountAboveUserLimit { .. }));
}

/// GL-031: authorisation group TREASURY on the bank account and on a document type: a clerk
/// is refused, treasury posts.
#[test]
fn gl_031_authorisation_groups() {
    let mut k = kernel();
    if let Some(a) = k.config.accounts.get_mut("112800") {
        a.auth_group = Some(s("TREASURY"));
    }
    k.config.series.insert(s("ZT"), Series { auth_group: Some(s("TREASURY")), ..Series::new("17", 8, false, None) });
    let to_bank = plain(simple("JE", DEC5, "600500", "112800", "100"));
    assert_eq!(refuse_as(&mut k, &to_bank, &ctx("CLERK1")), Rejection::NotAuthorised(s("account 112800 (group TREASURY)")));
    ok_as(&mut k, &to_bank, &ctx_groups("TREAS1", &["TREASURY"]));
    let zt = plain(simple("ZT", DEC5, "600500", "111400", "100"));
    assert_eq!(refuse_as(&mut k, &zt, &ctx("CLERK1")), Rejection::NotAuthorised(s("document type ZT (group TREASURY)")));
    ok_as(&mut k, &zt, &ctx_groups("TREAS1", &["TREASURY"]));
}

/// GL-188: with the hash chain each document names the hash of the one before; a document
/// taken out of the middle breaks the chain, losing the last one changes the head.
#[test]
fn gl_188_hash_chain() {
    let mut k = kernel();
    k.config.gl.hash_chain = true;
    let a = ok(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "1")));
    let b = ok(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "2")));
    let c = ok(&mut k, &plain(simple("JE", DEC5, "600500", "111400", "3")));
    let prev = |d: &Document| d.gl().and_then(|x| x.prev_hash.clone());
    assert_eq!((prev(&a), prev(&b), prev(&c)), (Some(String::new()), Some(a.hash.clone()), Some(b.hash.clone())));
    let head = controls::chain_head(&k.state);
    assert_eq!(head, Some(c.hash.clone()));

    let rebuild = |docs: &[&Document]| {
        let mut st = State::default();
        for d in docs {
            st.apply_document((*d).clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
        }
        st
    };
    assert!(check::audit(&k.config, &rebuild(&[&a, &c])).is_err(), "a gap in the chain is found");
    let lost_last = rebuild(&[&a, &b]);
    assert!(check::audit(&k.config, &lost_last).is_ok(), "the rest is consistent ...");
    assert_ne!(controls::chain_head(&lost_last), head, "... but the head kept outside differs");
}

/// GL-165: closing task list with dependencies; each step records who, when, result and
/// documents; the documents must exist.
#[test]
fn gl_165_closing_task_log() {
    let task = |id: &str, deps: &[&str]| ClosingTask { id: s(id), text: s(id), depends_on: deps.iter().map(|d| s(d)).collect() };
    assert!(ClosingLog::new(2026, 12, vec![task("A", &["B"]), task("B", &["A"])]).is_err());
    assert!(ClosingLog::new(2026, 12, vec![task("A", &["X"])]).is_err());
    let mut log =
        ClosingLog::new(2026, 12, vec![task("ACCRUALS", &[]), task("FX", &[]), task("CARRY", &["ACCRUALS", "FX"])]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(log.status("CARRY"), TaskStatus::Waiting);
    let rec = |t: &str, ok: bool, docs: Vec<String>| TaskRecord {
        task: s(t),
        user: s("CLOSER"),
        at: s("2027-04-02T10:00"),
        ok,
        result: s(if ok { "done" } else { "failed" }),
        documents: docs,
    };
    assert_eq!(log.record(rec("CARRY", true, vec![])), Err(s("task CARRY waits for ACCRUALS")));
    let mut k = kernel();
    let d = ok(&mut k, &plain(simple("JE", DEC5, "602500", "421200", "10")));
    log.record(rec("ACCRUALS", true, vec![d.number.clone()])).unwrap_or_else(|e| panic!("{e}"));
    log.record(rec("FX", false, vec![])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(log.status("FX"), TaskStatus::Failed);
    assert_eq!(log.status("CARRY"), TaskStatus::Waiting);
    log.record(rec("FX", true, vec![])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(log.overview().get("CARRY"), Some(&TaskStatus::Ready));
    assert_eq!(log.record(rec("FX", true, vec![])), Err(s("task FX is done")));
    assert!(log.verify(&k.state).is_ok());
    log.record(rec("CARRY", true, vec![s("NOT-A-DOC")])).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(log.verify(&k.state), Err(s("task CARRY names document NOT-A-DOC, which does not exist")));
}

/// GL-004, GL-033: a line category (invoice, payment, ...) is stored and mirrored by the
/// reversal; field status by side and category: a credit payment line needs a text.
#[test]
fn gl_033_category_and_posting_key_field_status() {
    let mut k = kernel();
    k.config.gl.key_field_status.push(KeyFieldStatus {
        side: Some(Side::Credit),
        category: Some(LineCategory::Payment),
        kind: None,
        fields: [(LineField::Text, FieldStatus::Required)].into_iter().collect(),
    });
    let pay = |text: Option<&str>| {
        let mut j = journal("JE", DEC5, "INR", vec![jl("111400", None, "500"), jl("180300", Some("C-1"), "-500")]);
        j.lines[1].category = Some(LineCategory::Payment);
        j.lines[1].text = text.map(s);
        plain(j)
    };
    assert_eq!(refuse(&mut k, &pay(None)), Rejection::FieldRequired { line: 2, field: LineField::Text });
    let p = ok(&mut k, &pay(Some("UTR 99")));
    assert_eq!(p.lines[1].category, Some(LineCategory::Payment));
    // A debit payment line (the reversal) is not bound by the credit rule; the category stays.
    let r = ok(&mut k, &rev(DEC5, &p.number, "01"));
    assert_eq!(r.lines[1].category, Some(LineCategory::Payment));
    // Plain journals carry the category too.
    let mut j = simple("JE", DEC5, "600500", "111400", "1");
    j.lines[0].category = Some(LineCategory::Invoice);
    assert_eq!(ok(&mut k, &Request::Journal(j)).lines[0].category, Some(LineCategory::Invoice));
}

/// GL-010: a generated line (rounding) on an account that allows it takes the single cost
/// centre of the entered lines.
#[test]
fn gl_010_supplement_generated_lines() {
    let mut k = kernel();
    let eur = || {
        let mut j = journal("JE", DEC5, "EUR", vec![jl("600500", None, "0.05"), jl("600500", None, "0.05"), jl("111400", None, "-0.10")]);
        j.lines[0].cost_center = Some(s("CC-ADMIN"));
        j.lines[1].cost_center = Some(s("CC-ADMIN"));
        plain(j)
    };
    let a = ok(&mut k, &eur());
    let rounding = |d: &Document| d.lines.iter().find(|l| l.role == LineRole::Rounding).map(|l| (l.account.clone(), l.cost_center.clone()));
    assert_eq!(rounding(&a), Some((s("337200"), None)));
    if let Some(acc) = k.config.accounts.get_mut("337200") {
        acc.supplement_generated = true;
    }
    let b = ok(&mut k, &eur());
    assert_eq!(rounding(&b), Some((s("337200"), Some(s("CC-ADMIN")))));
}

/// GL-184: substitution fills the assignment and the text of a line.
#[test]
fn gl_184_substitution_of_assignment_and_text() {
    let mut k = kernel();
    k.config.rules = Rules {
        sets: Default::default(),
        tables: Default::default(),
        substitutions: vec![Substitution {
            name: s("TRANSIT"),
            point: Point::Line,
            active: true,
            skip_on_import: false,
            steps: vec![SubstitutionStep {
                when: Cond::Cmp { field: Field::LineAccount, op: Op::Eq, value: s("118400") },
                set: vec![
                    Assign { target: Target::LineAssignment, value: Source::Const(s("TRANSIT")) },
                    Assign { target: Target::LineText, value: Source::Const(s("Cash in transit")) },
                ],
            }],
        }],
        validations: vec![],
    };
    assert!(ledger_kernel::rules::problems(&k.config).is_empty());
    let a = ok(&mut k, &plain(simple("JE", DEC12, "118400", "111400", "10")));
    assert_eq!((a.lines[0].assignment.clone(), a.lines[0].text.clone()), (Some(s("TRANSIT")), Some(s("Cash in transit"))));
    assert_eq!((a.lines[1].assignment.clone(), a.lines[1].text.clone()), (None, None));
}

/// GL-021: control totals of an entry session. CLERK1 enters three vouchers whose adding
/// machine total is 40,500: electricity 10,000 and 5,500 (602500: 15,500), rent 25,000
/// (603000). Debits 40,500 = expected: balanced. A wrong tape total of 41,000 shows a
/// difference of -500; a voucher posted by another user and an unknown number are reported.
#[test]
fn gl_021_entry_session_control_totals() {
    use ledger_kernel::gl::session::{control_totals, EntrySession};
    let mut k = kernel();
    let c = ctx("CLERK1");
    let a = ok_as(&mut k, &plain(simple("JE", DEC5, "602500", "111400", "10000")), &c);
    let b = ok_as(&mut k, &plain(simple("JE", DEC5, "603000", "111400", "25000")), &c);
    let e = ok_as(&mut k, &plain(simple("JE", DEC12, "602500", "111400", "5500")), &c);
    let mut session = EntrySession {
        user: Some(s("CLERK1")),
        documents: vec![a.number.clone(), b.number.clone(), e.number.clone()],
        expected_total: dec("40500"),
        expected_by_account: vec![(s("602500"), dec("15500")), (s("603000"), dec("25000")), (s("111400"), dec("-40500"))],
    };
    let t = control_totals(&k.state, &session);
    assert_eq!((t.documents, t.debits, t.credits, t.difference), (3, dec("40500"), dec("40500"), dec("0")));
    assert!(t.accounts.iter().all(|x| x.difference.is_zero()), "{:?}", t.accounts);
    assert!(t.balanced);

    session.expected_total = dec("41000");
    session.expected_by_account[0].1 = dec("16000");
    let t = control_totals(&k.state, &session);
    assert_eq!(t.difference, dec("-500"));
    assert_eq!(t.accounts[0].posted, dec("15500"));
    assert_eq!(t.accounts[0].difference, dec("-500"));
    assert!(!t.balanced);

    let other = ok_as(&mut k, &plain(simple("JE", DEC12, "603000", "111400", "1000")), &ctx("CLERK2"));
    session.expected_total = dec("41500");
    session.expected_by_account.clear();
    session.documents.push(other.number.clone());
    session.documents.push(s("SA-9999"));
    let t = control_totals(&k.state, &session);
    assert_eq!((t.documents, t.difference), (4, dec("0")));
    assert_eq!(t.problems, vec![format!("document {} entered by CLERK2", other.number), s("document SA-9999 not posted")]);
    assert!(!t.balanced);
}
