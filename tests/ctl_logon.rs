//! CTL-075 (the controls spec): logon, session and failed-logon log; a user is locked
//! after three failed logons in a row until a security administrator unlocks it.

mod ctl_common;

use ledger_kernel::controls::logon::*;
use ctl_common::*;

#[test]
fn ctl_075_logon_session_and_failed_logon_log() {
    let cfg = base_config();
    let mut p = policy();
    p.max_failed_logons = Some(3);
    let mut log = LogonLog::default();
    let clerk = as_user("CLERK1");
    for _ in 0..3 {
        assert!(not_authorised(&log.logon(&p, &clerk, false, Some("T-01")).expect_err("wrong credentials")));
    }
    assert_eq!(log.failed_in_a_row("CLERK1"), 3);
    assert!(log.locked(&p, "CLERK1"));
    // Right credentials now: still refused, and recorded.
    assert!(not_authorised(&log.logon(&p, &clerk, true, Some("T-01")).expect_err("locked")));
    assert!(matches!(&log.events[3].outcome, LogonOutcome::Refused(m) if m.contains("failed logons")));
    // Nobody unlocks themselves; a clerk has no security administration.
    assert!(not_authorised(&log.unlock(&cfg, &p, &clerk, "CLERK1").expect_err("own unlock")));
    assert!(not_authorised(&log.unlock(&cfg, &p, &as_user("CLERK2"), "CLERK1").expect_err("no authority")));
    log.unlock(&cfg, &p, &as_user("ADMIN1"), "CLERK1").unwrap_or_else(|e| panic!("{e:?}"));
    assert!(!log.locked(&p, "CLERK1"));
    log.logon(&p, &clerk, true, Some("T-01")).unwrap_or_else(|e| panic!("{e:?}"));
    // An unknown user is refused and recorded too.
    assert!(not_authorised(&log.logon(&p, &as_user("NOBODY"), true, None).expect_err("unknown")));
    assert_eq!(log.open_sessions(), vec![st("CLERK1")]);
    log.logoff(&clerk, Some("T-01")).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(log.open_sessions().is_empty());
    let mine = log.between(TODAY, TODAY, Some("CLERK1"));
    assert_eq!(mine.len(), 7);
    assert_eq!(mine.iter().filter(|e| e.outcome == LogonOutcome::Failed).count(), 3);
    assert_eq!(mine.iter().find(|e| e.outcome == LogonOutcome::Unlocked).and_then(|e| e.by.as_deref()), Some("ADMIN1"));
    // Without a limit, failed logons never lock.
    p.max_failed_logons = None;
    assert!(!log.locked(&p, "CLERK1"));
}
