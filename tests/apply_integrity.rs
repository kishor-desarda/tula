//! Applying postings keeps the books intact even when the host application misbehaves: a
//! document is applied at most once, a posting changed after `post` is refused, and the auditor
//! notices a document counted twice. In every refusal the state stays exactly as it was.

use ledger_kernel::{check, post, sample, Date, Kernel, Rejection};
use rust_decimal::Decimal;

fn journal() -> ledger_kernel::Request {
    sample::journal("JE", Date::new(2026, 6, 1), "INR", &[("111400", None, "100"), ("860500", None, "-100")])
}

#[test]
fn a_posting_applied_twice_is_refused_the_second_time() {
    let mut k = Kernel::new(sample::config());
    let p = post(&k.config, &k.state, &journal()).unwrap_or_else(|e| panic!("{e:?}"));
    let number = p.document.number.clone();
    k.state.apply(p.clone()).unwrap_or_else(|e| panic!("{e:?}"));
    let after_once = k.state.clone();

    assert_eq!(k.state.apply(p), Err(Rejection::AlreadyApplied(number)));
    assert_eq!(k.state, after_once, "a refused apply changes nothing");
    assert_eq!(k.state.balance("111400").local, Decimal::new(100, 0));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn a_stored_document_applied_twice_is_refused() {
    let mut k = Kernel::new(sample::config());
    let d = k.execute(&journal()).unwrap_or_else(|e| panic!("{e:?}"));
    let before = k.state.clone();
    assert_eq!(k.state.apply_document(d.clone()), Err(Rejection::AlreadyApplied(d.number)));
    assert_eq!(k.state, before);
}

#[test]
fn company_checked_restore_rejects_a_valid_foreign_document_before_mutation() {
    let mut k = Kernel::new(sample::config());
    let d = k.execute(&journal()).expect("valid journal");
    let mut other = k.config.clone();
    other.company = "OTHER".into();
    let mut rebuilt = ledger_kernel::State::default();
    let before = rebuilt.clone();
    let err = rebuilt.apply_document_for(&other, d.clone());
    assert_eq!(err, Err(Rejection::WrongCompany { expected: other.company, actual: k.config.company.clone() }));
    assert_eq!(rebuilt, before);
    rebuilt.apply_document_for(&k.config, d).expect("correct company");
    assert_eq!(rebuilt, k.state);
}

#[test]
fn a_posting_changed_after_posting_is_refused() {
    let mut k = Kernel::new(sample::config());
    let mut p = post(&k.config, &k.state, &journal()).unwrap_or_else(|e| panic!("{e:?}"));
    if let Some(l) = p.document.lines.first_mut() {
        l.local = Decimal::new(999, 0);
    }
    let number = p.document.number.clone();
    let before = k.state.clone();
    assert_eq!(k.state.apply(p), Err(Rejection::DocumentAltered(number)));
    assert_eq!(k.state, before, "a refused apply changes nothing");
}

#[test]
fn rebuilding_from_stored_documents_gives_the_same_state() {
    let mut k = Kernel::new(sample::config());
    k.execute(&journal()).unwrap_or_else(|e| panic!("{e:?}"));
    k.execute(&journal()).unwrap_or_else(|e| panic!("{e:?}"));
    let mut rebuilt = ledger_kernel::State::default();
    for n in &k.state.order {
        let d = k.state.documents[n].clone();
        rebuilt.apply_document(d).unwrap_or_else(|e| panic!("{e:?}"));
    }
    assert_eq!(rebuilt, k.state);
}

#[test]
fn the_auditor_notices_a_document_counted_twice() {
    let mut k = Kernel::new(sample::config());
    let d = k.execute(&journal()).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    // A host that edits the state directly, bypassing `apply`, and repeats the document.
    k.state.order.push(d.number.clone());
    let err = check::audit(&k.config, &k.state).err().unwrap_or_default();
    assert!(err.contains("applied more than once"), "{err}");
}
