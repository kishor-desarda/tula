//! General-ledger extension, package 2: parked documents with approval, held entries, change of
//! posted documents with change history and mass change, entered by / at
//! (the general-ledger spec WP2).

mod gl_common;

use gl_common::*;
use ledger_kernel::gl::changes;
use ledger_kernel::gl::model::*;
use ledger_kernel::gl::parking::{self, HeldStore};
use ledger_kernel::gl::state::ParkStatus;
use ledger_kernel::gl::statements;
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

const DEC1: Date = Date::new(2026, 12, 1);
const DEC5: Date = Date::new(2026, 12, 5);
const DEC7: Date = Date::new(2026, 12, 7);
const DEC8: Date = Date::new(2026, 12, 8);
const DEC12: Date = Date::new(2026, 12, 12);

fn approval(k: &mut Kernel) {
    k.config.gl.approval_rules = vec![
        ApprovalRule { doc_types: vec![s("JE")], min_amount: dec("1000000"), approver_group: s("MANAGER") },
        ApprovalRule { doc_types: vec![s("JE")], min_amount: dec("5000000"), approver_group: s("CFO") },
    ];
}

fn park(id: &str, amount: &str, complete: bool) -> Request {
    gl(GlRequest::Park(Park { date: DEC1, id: s(id), entry: Entry::new(simple("JE", DEC1, "603000", "111400", amount)), complete }))
}

fn action(id: &str) -> ParkAction {
    ParkAction { date: DEC5, id: s(id), reason: None }
}

fn post_parked(id: &str, date: Option<Date>) -> Request {
    gl(GlRequest::PostParked(PostParked { id: s(id), date }))
}

/// GL-039, GL-041, GL-043, GL-013: the clerk parks rent of 12,00,000; posting needs release
/// by another user of the approver group; the number is drawn at posting only, and the
/// document records who entered it and when.
#[test]
fn gl_043_park_release_and_post() {
    let mut k = kernel();
    approval(&mut k);
    let clerk = ctx("CLERK");
    let p = ok_as(&mut k, &park("P-1", "1200000", false), &clerk);
    assert!(p.lines.is_empty() && p.doc_type == DOC_CHANGE);
    assert_eq!(bal(&k, "603000"), Decimal::ZERO, "parking moves no balance");
    assert_eq!(k.state.gl.parked["P-1"].parked_by, "CLERK");
    assert_eq!(
        parking::approval_rule(&k.config, &k.state.gl.parked["P-1"].entry).map(|r| r.map(|r| r.approver_group.clone())),
        Ok(Some(s("MANAGER")))
    );

    assert_eq!(refuse_as(&mut k, &post_parked("P-1", None), &clerk), Rejection::ReleaseRequired(s("P-1")));
    let release = gl(GlRequest::ReleaseParked(action("P-1")));
    assert_eq!(refuse_as(&mut k, &release, &ctx_groups("MGR", &["MANAGER"])), Rejection::GlInvalid(s("parked document P-1 is not complete")));
    ok_as(&mut k, &gl(GlRequest::CompleteParked(action("P-1"))), &clerk);
    // Four eyes: not the clerk, even with the group; not a user without the group.
    assert!(matches!(refuse_as(&mut k, &release, &ctx_groups("CLERK", &["MANAGER"])), Rejection::NotAuthorised(_)));
    assert!(matches!(refuse_as(&mut k, &release, &ctx("MGR")), Rejection::NotAuthorised(_)));
    ok_as(&mut k, &release, &ctx_groups("MGR", &["MANAGER"]));

    let at = Context { entered_at: Some(s("2026-12-05T10:15:00+05:30")), ..clerk.clone() };
    let doc = ok_as(&mut k, &post_parked("P-1", Some(DEC5)), &at);
    assert_eq!(doc.number, "102600000001", "number drawn at posting");
    assert_eq!(doc.date, DEC5);
    assert_eq!(bal(&k, "603000"), dec("1200000"));
    let x = doc.gl().cloned().unwrap_or_default();
    assert_eq!((x.parked, x.entered_by, x.entered_at), (Some(s("P-1")), Some(s("CLERK")), Some(s("2026-12-05T10:15:00+05:30"))));
    assert_eq!(k.state.gl.parked["P-1"].status, ParkStatus::Posted(doc.number.clone()));
    assert_eq!(
        refuse_as(&mut k, &post_parked("P-1", None), &clerk),
        Rejection::GlInvalid(format!("parked document P-1 was posted as {}", doc.number))
    );

    let hist: Vec<(Option<String>, &'static str)> = parking::parked_history(&k.state, "P-1")
        .into_iter()
        .map(|(_, u, e)| {
            let what = match e {
                GlEvent::Park { .. } => "park",
                GlEvent::ParkComplete { .. } => "complete",
                GlEvent::ParkRelease { .. } => "release",
                _ => "other",
            };
            (u, what)
        })
        .collect();
    assert_eq!(hist, vec![(Some(s("CLERK")), "park"), (Some(s("CLERK")), "complete"), (Some(s("MGR")), "release")]);

    // GL-013: who and when are part of the hashed document.
    let mut forged = doc.clone();
    if let Some(e) = forged.ext.as_mut() {
        e.entered_by = Some(s("SOMEONE"));
    }
    assert_ne!(forged.compute_hash().ok(), Some(doc.hash.clone()));
    assert_eq!(doc.compute_hash().ok(), Some(doc.hash.clone()));
    // The highest threshold decides: 60,00,000 needs the CFO group.
    ok_as(&mut k, &park("P-9", "6000000", true), &clerk);
    assert!(matches!(refuse_as(&mut k, &gl(GlRequest::ReleaseParked(action("P-9"))), &ctx_groups("MGR", &["MANAGER"])), Rejection::NotAuthorised(_)));
    ok_as(&mut k, &gl(GlRequest::ReleaseParked(action("P-9"))), &ctx_groups("BOSS", &["CFO"]));
}

/// Issue 207: a parked document is judged by the approval rules in force when it was posted.
/// Without rules P-1 (50,000) posts without release; a rule added later (from 10,000, group
/// FIN) does not make the audit fail on it. The document records that no release was needed.
#[test]
fn issue_207_audit_uses_the_rules_in_force_at_posting() {
    let mut k = kernel();
    let clerk = ctx("CLERK");
    ok_as(&mut k, &park("P-1", "50000", true), &clerk);
    let doc = ok_as(&mut k, &post_parked("P-1", Some(DEC5)), &clerk);
    assert_eq!(doc.gl().and_then(|x| x.release_required), Some(false));
    k.config.gl.approval_rules = vec![ApprovalRule { doc_types: vec![], min_amount: dec("10000"), approver_group: s("FIN") }];
    assert_eq!(check::audit(&k.config, &k.state), Ok(()));
}

/// GL-040, GL-042: a change of a parked document is recorded and needs a new release;
/// deletion needs a reason and keeps the record; below the threshold no release is needed;
/// abandoned drafts leave no gap in the numbers.
#[test]
fn gl_040_change_and_delete_parked() {
    let mut k = kernel();
    approval(&mut k);
    let clerk = ctx("CLERK");
    ok_as(&mut k, &park("P-2", "1500000", true), &clerk);
    ok_as(&mut k, &gl(GlRequest::ReleaseParked(action("P-2"))), &ctx_groups("MGR", &["MANAGER"]));
    let change = |amount: &str| {
        gl(GlRequest::ChangeParked(Park {
            date: DEC5,
            id: s("P-2"),
            entry: Entry::new(simple("JE", DEC1, "603000", "111400", amount)),
            complete: true,
        }))
    };
    let c = ok_as(&mut k, &change("1600000"), &ctx("CLERK2"));
    match c.gl().and_then(|x| x.event.clone()) {
        Some(GlEvent::ParkChange { old, new, .. }) => {
            assert_eq!((old.journal.lines[0].amount, new.journal.lines[0].amount), (dec("1500000"), dec("1600000")));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(k.state.gl.parked["P-2"].released_by, None, "a change needs a new release");
    assert_eq!(refuse_as(&mut k, &post_parked("P-2", None), &clerk), Rejection::ReleaseRequired(s("P-2")));
    assert_eq!(refuse_as(&mut k, &change("1600000"), &clerk), Rejection::NothingToChange);
    // The last changer may not release either.
    assert!(matches!(
        refuse_as(&mut k, &gl(GlRequest::ReleaseParked(action("P-2"))), &ctx_groups("CLERK2", &["MANAGER"])),
        Rejection::NotAuthorised(_)
    ));

    let delete = |reason: Option<&str>| gl(GlRequest::DeleteParked(ParkAction { date: DEC5, id: s("P-2"), reason: reason.map(s) }));
    assert_eq!(refuse_as(&mut k, &delete(None), &clerk), Rejection::HeaderFieldRequired { field: "reason" });
    ok_as(&mut k, &delete(Some("duplicate of invoice 77")), &clerk);
    assert_eq!(k.state.gl.parked["P-2"].status, ParkStatus::Deleted { reason: s("duplicate of invoice 77") });
    assert_eq!(refuse_as(&mut k, &post_parked("P-2", None), &clerk), Rejection::GlInvalid(s("parked document P-2 was deleted")));
    assert_eq!(refuse_as(&mut k, &park("P-2", "1", false), &clerk), Rejection::GlInvalid(s("parked id P-2 already used")));
    assert_eq!(refuse_as(&mut k, &gl(GlRequest::DeleteParked(action("NONE"))), &clerk), Rejection::UnknownId(s("NONE")));

    // Small amount: no release needed; full checks at posting.
    ok_as(&mut k, &park("P-3", "5000", false), &clerk);
    let d = ok_as(&mut k, &post_parked("P-3", None), &clerk);
    assert_eq!((d.number.as_str(), d.date), ("102600000001", DEC1));
    // An unbalanced parked document parks, but does not post.
    let bad = Entry::new(journal("JE", DEC1, "INR", vec![jl("603000", None, "10"), jl("111400", None, "-9")]));
    ok_as(&mut k, &gl(GlRequest::Park(Park { date: DEC1, id: s("P-4"), entry: bad, complete: false })), &clerk);
    assert!(matches!(refuse_as(&mut k, &post_parked("P-4", None), &clerk), Rejection::Unbalanced { .. }));
}

/// GL-019: a held entry is kept under a name for its user only, outside the ledger.
#[test]
fn gl_019_held_entries() {
    let mut store = HeldStore::default();
    let e = Entry::new(simple("JE", DEC1, "603000", "111400", "100"));
    store.hold("rent-draft", "CLERK", e.clone()).unwrap_or_else(|x| panic!("{x}"));
    assert_eq!(store.list("CLERK"), vec![s("rent-draft")]);
    assert!(store.list("OTHER").is_empty());
    assert_eq!(store.hold("rent-draft", "OTHER", e.clone()), Err(s("rent-draft is held by CLERK")));
    assert_eq!(store.take("rent-draft", "OTHER"), Err(s("rent-draft is held by CLERK")));
    assert_eq!(store.take("rent-draft", "CLERK"), Ok(e.clone()));
    assert_eq!(store.take("rent-draft", "CLERK"), Err(s("rent-draft not found")));
    assert!(store.hold("", "CLERK", e).is_err());
}

fn changes_cfg(k: &mut Kernel) {
    k.config.gl.change_rules = vec![
        ChangeRule { field: ChangeField::HeaderText, kind: None, not_if_cleared: false, not_if_period_closed: false },
        ChangeRule { field: ChangeField::Reference, kind: None, not_if_cleared: false, not_if_period_closed: false },
        ChangeRule { field: ChangeField::LineText, kind: Some(AccountKind::Gl), not_if_cleared: true, not_if_period_closed: false },
        ChangeRule { field: ChangeField::Assignment, kind: Some(AccountKind::Gl), not_if_cleared: true, not_if_period_closed: true },
    ];
}

fn change(document: &str, line: Option<u32>, field: ChangeField, value: Option<&str>) -> FieldChange {
    FieldChange { document: s(document), line, field, value: value.map(s) }
}

fn changes_req(list: Vec<FieldChange>) -> Request {
    gl(GlRequest::ChangeFields(FieldChanges { date: DEC12, changes: list }))
}

/// GL-079 - GL-082: descriptive fields change after posting by rule; a cleared item's text is
/// frozen; every change is a record with who, when, old and new value; mass change is all or
/// nothing; a closed period freezes the assignment.
#[test]
fn gl_080_change_posted_documents() {
    let mut k = kernel();
    changes_cfg(&mut k);
    let a = ok(&mut k, &plain(simple("JE", DEC5, "118400", "111400", "200000")));
    let b = ok(&mut k, &plain(simple("JE", DEC7, "111400", "118400", "200000")));
    ok(
        &mut k,
        &Request::Clearing(Clearing {
            date: DEC8,
            doc_type: s("JE"),
            currency: s("INR"),
            account: s("118400"),
            partner: None,
            items: vec![item(&a, 1), item(&b, 2)],
            bank: None,
            mode: ClearingMode::Full,
            user_group: None,
            reason: None,
            text: String::new(),
            reference: None,
            assignment: None,
            discount_override: vec![],
            payment_run: false,
        }),
    );
    let c = ok(&mut k, &plain(simple("JE", DEC8, "118400", "111400", "5000")));
    let inv = ok(&mut k, &plain(journal("JE", DEC8, "INR", vec![jl("180300", Some("C-1"), "100"), jl("860500", None, "-100")])));

    assert_eq!(
        refuse(&mut k, &changes_req(vec![change(&a.number, Some(1), ChangeField::LineText, Some("x"))])),
        Rejection::NotChangeable { field: s("LineText"), reason: s("item cleared") }
    );
    assert_eq!(
        refuse(&mut k, &changes_req(vec![change(&inv.number, Some(1), ChangeField::LineText, Some("x"))])),
        Rejection::NotChangeable { field: s("LineText"), reason: s("not changeable") }
    );
    let at = Context { entered_at: Some(s("2026-12-12T09:00:00+05:30")), ..ctx("AUDITOR") };
    let r = ok_as(&mut k, &changes_req(vec![change(&c.number, Some(1), ChangeField::LineText, Some("Cheque 4711"))]), &at);
    assert!(r.lines.is_empty());
    assert_eq!(changes::effective_line(&k.state, &c.number, 1).and_then(|l| l.text), Some(s("Cheque 4711")));
    assert_eq!(c.lines[0].text, None, "the posted document itself is unchanged");
    let hist = changes::history(&k.state, &c.number);
    assert_eq!(hist.len(), 1);
    let (rec, user, when, ch) = &hist[0];
    assert_eq!((rec.as_str(), user.as_deref(), when.as_deref()), (r.number.as_str(), Some("AUDITOR"), Some("2026-12-12T09:00:00+05:30")));
    assert_eq!((ch.old.clone(), ch.new.clone()), (None, Some(s("Cheque 4711"))));
    assert_eq!(
        refuse(&mut k, &changes_req(vec![change(&c.number, Some(1), ChangeField::LineText, Some("Cheque 4711"))])),
        Rejection::NothingToChange
    );
    // A second change starts from the first.
    ok(&mut k, &changes_req(vec![change(&c.number, Some(1), ChangeField::LineText, Some("Cheque 4712"))]));
    let hist = changes::history(&k.state, &c.number);
    assert_eq!((hist[1].3.old.clone(), hist[1].3.new.clone()), (Some(s("Cheque 4711")), Some(s("Cheque 4712"))));

    // GL-079: header text; reports show the current value.
    ok(&mut k, &changes_req(vec![change(&a.number, None, ChangeField::HeaderText, Some("Transfer to branch"))]));
    let j = statements::journal(&k.state, DEC5, DEC5);
    assert!(j.rows.iter().all(|r| r.text == "Transfer to branch"));
    assert!(matches!(refuse(&mut k, &changes_req(vec![change(&a.number, Some(1), ChangeField::HeaderText, Some("x"))])), Rejection::GlInvalid(_)));

    // GL-082: mass change, all or nothing.
    let d1 = ok(&mut k, &plain(simple("JE", DEC8, "118400", "111400", "10")));
    let d2 = ok(&mut k, &plain(simple("JE", DEC8, "118400", "111400", "20")));
    let bad = vec![
        change(&d1.number, Some(1), ChangeField::Assignment, Some("BATCH-1")),
        change(&a.number, Some(1), ChangeField::Assignment, Some("BATCH-1")),
    ];
    assert_eq!(refuse(&mut k, &changes_req(bad)), Rejection::NotChangeable { field: s("Assignment"), reason: s("item cleared") });
    let good = vec![
        change(&d1.number, Some(1), ChangeField::Assignment, Some("BATCH-1")),
        change(&d2.number, Some(1), ChangeField::Assignment, Some("BATCH-1")),
    ];
    let m = ok(&mut k, &changes_req(good));
    assert_eq!(m.text, "Mass change of 2 fields");
    assert_eq!(changes::effective_line(&k.state, &d2.number, 1).and_then(|l| l.assignment), Some(s("BATCH-1")));

    // A closed period freezes the assignment but not the text.
    k.config.periods = vec![PeriodRule::new(None, 2026, 10, 16), PeriodRule::new(Some(PeriodKind::Gl), 2026, 10, 16)];
    assert_eq!(
        refuse(&mut k, &changes_req(vec![change(&d1.number, Some(1), ChangeField::Assignment, Some("BATCH-2"))])),
        Rejection::NotChangeable { field: s("Assignment"), reason: s("period closed") }
    );
    ok(&mut k, &changes_req(vec![change(&d1.number, Some(1), ChangeField::LineText, Some("closed month, text only"))]));
    // Records need a user.
    assert_eq!(
        refuse_as(&mut k, &changes_req(vec![change(&d1.number, Some(1), ChangeField::LineText, None)]), &Context::default()),
        Rejection::HeaderFieldRequired { field: "user" }
    );
}
