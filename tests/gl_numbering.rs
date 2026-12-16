//! GL-105: buffered numbering for a high-volume non-legal document type.
mod gl_common;

use gl_common::*;
use ledger_kernel::gl::numbering::{lost_numbers, LostNumbers};
use ledger_kernel::sample::dec;
use ledger_kernel::*;

fn lost(n: u64) -> Context {
    Context { numbers_lost: n, ..ctx("ACCT") }
}

fn buffered() -> Kernel {
    let mut k = kernel();
    if let Some(sa) = k.config.series.get_mut("JE") {
        sa.buffered = true;
    }
    k
}

#[test]
fn gl_105_buffered_range_keeps_reported_gaps() {
    let mut k = buffered();
    let dec5 = d(2026, 12, 5);
    // Electricity 1,180 INR paid from the bank, three times.
    let bill = || plain(simple("JE", dec5, "602500", "111400", "1180"));
    let first = ok(&mut k, &bill());
    assert_eq!((first.number.as_str(), first.numbers_skipped), ("102600000001", None));
    // The storage layer lost the rest of its block (numbers 2 to 4) at a restart.
    let second = ok_as(&mut k, &bill(), &lost(3));
    assert_eq!((second.number.as_str(), second.numbers_skipped), ("102600000005", Some(3)));
    let third = ok(&mut k, &bill());
    assert_eq!(third.number, "102600000006");
    assert_eq!(k.state.counters.get(&(s("JE"), 2026)), Some(&6));
    // 3 x 1,180 = 3,540 on the expense; the bank is credited the same.
    assert_eq!(bal(&k, "602500"), dec("3540"));
    assert_eq!(bal(&k, "111400"), dec("-3540"));
    assert_eq!(
        lost_numbers(&k.config, &k.state),
        vec![LostNumbers { range: s("JE"), year: 2026, first: s("102600000002"), last: s("102600000004"), count: 3, before: s("102600000005") }]
    );

    // Replaying the documents gives the same state; a document lost from the middle is still
    // a gap the audit reports.
    let mut replay = State::default();
    for n in &k.state.order {
        replay.apply_document(k.state.documents[n].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    assert_eq!(replay, k.state);
    let mut missing = State::default();
    for n in k.state.order.iter().filter(|n| *n != &second.number) {
        missing.apply_document(k.state.documents[n].clone()).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    let res = check::audit(&k.config, &missing);
    assert!(res.as_ref().is_err_and(|e| e.starts_with("numbering gap")), "{res:?}");
}

#[test]
fn gl_105_lost_numbers_only_in_buffered_internal_ranges() {
    let dec5 = d(2026, 12, 5);
    let bill = plain(simple("JE", dec5, "602500", "111400", "1180"));
    // Default: no range is buffered, so no number may be reported lost.
    let mut k = kernel();
    assert_eq!(refuse_as(&mut k, &bill, &lost(1)), Rejection::NumberNotAllowed);
    let doc = ok(&mut k, &bill);
    assert_eq!((doc.number.as_str(), doc.numbers_skipped), ("102600000001", None));
    // A legal series never buffers, even when marked.
    let mut k = buffered();
    if let Some(sa) = k.config.series.get_mut("JE") {
        sa.legal = true;
    }
    assert_eq!(refuse_as(&mut k, &bill, &lost(2)), Rejection::NumberNotAllowed);
    // A buffered range still never passes its last number.
    let mut k = buffered();
    if let Some(sa) = k.config.series.get_mut("JE") {
        sa.last_number = Some(4);
    }
    assert_eq!(refuse_as(&mut k, &bill, &lost(4)), Rejection::RangeExhausted { doc_type: s("JE") });
    assert_eq!(ok_as(&mut k, &bill, &lost(3)).number, "102600000004");
    assert!(lost_numbers(&k.config, &k.state).iter().all(|g| g.count == 3 && g.first == "102600000001"));
}
