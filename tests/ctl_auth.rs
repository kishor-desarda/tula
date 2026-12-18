//! Controls, package 1: users, roles and the authority check of every request
//! (the controls spec CTL-001..020, CTL-058).

mod ctl_common;

use ctl_common::*;
use ledger_kernel::controls::auth::{self, Scope};
use ledger_kernel::controls::reports;
use ledger_kernel::controls::*;
use ledger_kernel::sample::{self, dec};
use ledger_kernel::*;

const NOV5: Date = Date::new(2026, 11, 5);
const DEC10: Date = Date::new(2026, 12, 10);

fn kernel() -> Kernel {
    controlled(Kernel::new(base_config()), policy())
}

/// Office expenses against the bank.
fn expense(amount: &str) -> Request {
    jrnl("JE", DEC10, vec![jline("600500", None, amount), jline("111400", None, &format!("-{amount}"))])
}

/// Office expenses against the vendor (an invoice).
fn bill(amount: &str) -> Request {
    jrnl("PI", DEC10, vec![jline("600500", None, amount), jline("220900", Some("V-1"), &format!("-{amount}"))])
}

/// CTL-020, CTL-001: without a policy nothing changes; with one, every request needs a user.
#[test]
fn ctl_001_020_no_policy_and_user_required() {
    let mut plain = Kernel::new(base_config());
    let d = plain.execute(&expense("1000")).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(d.lines.len(), 2);
    assert!(d.controls.is_none(), "no controls record without a policy");

    let mut k = kernel();
    assert_eq!(no_ctx(&mut k, &bill("1000"), &Context::default()), Rejection::HeaderFieldRequired { field: "user" });
    let no_day = Context { user: Some(st("CLERK1")), ..Default::default() };
    assert_eq!(no_ctx(&mut k, &bill("1000"), &no_day), Rejection::HeaderFieldRequired { field: "today" });
    let d = ok_by(&mut k, &bill("1000"), "CLERK1");
    assert_eq!(d.gl().and_then(|x| x.entered_by.clone()), Some(st("CLERK1")));
}

/// CTL-002, CTL-003: unknown, locked, expired and not yet valid users are refused.
#[test]
fn ctl_002_003_user_master() {
    let mut k = kernel();
    assert!(matches!(no_by(&mut k, &bill("1000"), "NOBODY"), Rejection::NotAuthorised(m) if m == "unknown user NOBODY"));
    pol(&mut k).users.insert(st("LEFT"), User { valid_to: Some(Date::new(2026, 11, 30)), ..user(&["CLERK"]) });
    pol(&mut k).users.insert(st("NEW"), User { valid_from: Some(Date::new(2027, 1, 1)), ..user(&["CLERK"]) });
    pol(&mut k).users.insert(st("LOCKED"), User { locked: true, ..user(&["CLERK"]) });
    for u in ["LEFT", "NEW", "LOCKED"] {
        assert!(not_authorised(&no_by(&mut k, &bill("1000"), u)), "{u}");
    }
    // The leaver could post on his last day.
    ok_ctx(&mut k, &bill("1000"), &Context { today: Some(Date::new(2026, 11, 30)), ..as_user("LEFT") });
}

/// CTL-004: a technical user posts only as an interface, a person never as one.
#[test]
fn ctl_004_user_kind() {
    let mut k = kernel();
    pol(&mut k).users.insert(st("EDI"), User { kind: UserKind::Technical, ..user(&["CLERK"]) });
    assert!(not_authorised(&no_by(&mut k, &bill("1000"), "EDI")));
    ok_ctx(&mut k, &bill("1000"), &Context { import: true, ..as_user("EDI") });
    assert!(not_authorised(&no_ctx(&mut k, &bill("1000"), &Context { import: true, ..as_user("CLERK1") })));
}

/// CTL-005: a role assigned for November is gone in December.
#[test]
fn ctl_005_role_assignment_dates() {
    let mut k = kernel();
    let temp = User {
        roles: vec![RoleAssignment { role: st("CLERK"), from: Some(Date::new(2026, 11, 1)), to: Some(Date::new(2026, 11, 30)) }],
        ..Default::default()
    };
    pol(&mut k).users.insert(st("TEMP"), temp);
    let nov = jrnl("PI", NOV5, vec![jline("600500", None, "500"), jline("220900", Some("V-1"), "-500")]);
    ok_ctx(&mut k, &nov, &Context { today: Some(NOV5), ..as_user("TEMP") });
    assert!(not_authorised(&no_by(&mut k, &nov, "TEMP")), "on 10 Dec the assignment has ended");
}

/// CTL-006, CTL-007, CTL-018: activities and transactions; every request kind is checked.
#[test]
fn ctl_006_007_018_activities_and_transactions() {
    let mut k = kernel();
    let inv = ok_by(&mut k, &bill("1180"), "CLERK1");
    // The clerk may not pay; treasury may not post invoices.
    let payment = pay(vec![item(&inv, 2)], "1180");
    assert!(matches!(no_by(&mut k, &payment, "CLERK1"), Rejection::NotAuthorised(m) if m.contains("Clearing")));
    assert!(not_authorised(&no_by(&mut k, &bill("1000"), "TREAS1")));
    // Reversal is its own transaction: the clerk has it, treasury not.
    assert!(not_authorised(&no_by(&mut k, &sample::reverse(DEC10, &inv.number), "TREAS1")));
    let rev = ok_by(&mut k, &sample::reverse(DEC10, &inv.number), "CLERK1");
    assert_eq!(rev.reverses.as_deref(), Some(inv.number.as_str()));
    let inv2 = ok_by(&mut k, &bill("1180"), "CLERK1");
    ok_by(&mut k, &pay(vec![item(&inv2, 2)], "1180"), "TREAS1");
    // Parking needs the park activity: the clerk has it, treasury not.
    let park = Request::Gl(gl::model::GlRequest::Park(gl::model::Park {
        date: DEC10,
        id: st("P-1"),
        entry: gl::model::Entry::new(match bill("2000") {
            Request::Journal(j) => j,
            _ => unreachable!(),
        }),
        complete: true,
    }));
    assert!(matches!(no_by(&mut k, &park, "TREAS1"), Rejection::NotAuthorised(m) if m.contains("Park")));
    ok_by(&mut k, &park, "CLERK1");
    // Goods movements need their own grant.
    let gr = sample::receipt(DEC10, "PO-1", "M-100", "P1", "1", "100", "INR");
    assert!(matches!(no_by(&mut k, &gr, "CLERK1"), Rejection::NotAuthorised(m) if m.contains("GoodsReceipt")));
}

/// CTL-008, CTL-009, CTL-019: company and document types; the authorisation group of a
/// document type comes from the user's roles, not from the caller.
#[test]
fn ctl_008_009_019_company_doc_types_and_groups() {
    let mut k = kernel();
    // Document type JE is allowed, KR is not in the clerk's list.
    let kr = jrnl("AJ", DEC10, vec![jline("600500", None, "100"), jline("220900", Some("V-1"), "-100")]);
    assert!(matches!(no_by(&mut k, &kr, "CLERK1"), Rejection::NotAuthorised(m) if m.contains("document type AJ")));
    // Company PM02 only: refused in PM01.
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].companies = strs(&["PM02"]);
    }
    assert!(not_authorised(&no_by(&mut k, &bill("100"), "CLERK1")));
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].companies = strs(&["PM01", "PM02"]);
    }
    ok_by(&mut k, &bill("100"), "CLERK1");
    // Document type PI needs authorisation group AP: a group sent by the caller does not count.
    if let Some(s) = k.config.series.get_mut("PI") {
        s.auth_group = Some(st("AP"));
    }
    let forged = Context { groups: [st("AP")].into_iter().collect(), ..as_user("CLERK1") };
    assert!(matches!(no_ctx(&mut k, &bill("100"), &forged), Rejection::NotAuthorised(m) if m.contains("group AP")));
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.groups = strs(&["AP"]);
    }
    ok_by(&mut k, &bill("100"), "CLERK1");
}

/// CTL-010..013: account kinds, account ranges, partners and cost centres per role.
#[test]
fn ctl_010_013_lines() {
    let mut k = kernel();
    // The clerk's accounts are 510900-664883 and 220900: the bank line of an expense is not.
    assert!(matches!(no_by(&mut k, &expense("100"), "CLERK1"), Rejection::NotAuthorised(m) if m.contains("account 111400")));
    // Account kinds: only G/L lines.
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].account_kinds = vec![AccountKind::Gl];
    }
    assert!(matches!(no_by(&mut k, &bill("100"), "CLERK1"), Rejection::NotAuthorised(m) if m.contains("account 220900 partner V-1")));
    // Partners: V-2..V-9 only.
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].account_kinds = vec![];
        r.grants[0].partners = vec![Range::new("V-2", "V-9")];
    }
    assert!(not_authorised(&no_by(&mut k, &bill("100"), "CLERK1")));
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].partners = vec![Range::new("V-1", "V-9")];
        r.grants[0].cost_centers = vec![Range::new("CC-100", "CC-199")];
    }
    ok_by(&mut k, &bill("100"), "CLERK1");
    let cc = |c: &str| {
        jrnl("PI", DEC10, vec![JournalLine { cost_center: Some(st(c)), ..jline("600500", None, "100") }, jline("220900", Some("V-1"), "-100")])
    };
    ok_by(&mut k, &cc("CC-100"), "CLERK1");
    assert!(matches!(no_by(&mut k, &cc("CC-200"), "CLERK1"), Rejection::NotAuthorised(m) if m.contains("cost centre CC-200")));
}

/// CTL-014: document and line limits per role; the larger limit of several roles applies.
#[test]
fn ctl_014_amount_limits() {
    let mut k = kernel();
    let d = ok_by(&mut k, &bill("120000"), "CLERK1");
    assert_eq!(d.lines.iter().map(|l| l.local).filter(|x| x.is_sign_positive()).sum::<rust_decimal::Decimal>(), dec("120000"));
    assert_eq!(no_by(&mut k, &bill("600000"), "CLERK1"), Rejection::AmountAboveUserLimit { amount: dec("600000"), max: dec("500000") });
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].max_line = Some(dec("50000"));
    }
    assert!(matches!(no_by(&mut k, &bill("60000"), "CLERK1"), Rejection::NotAuthorised(m) if m.contains("(60000")));
    // A senior role with 10,00,000 per document and no line limit adds up.
    pol(&mut k).roles.insert(
        st("SENIOR"),
        role(
            vec![grant(Activity::Post, |g| {
                g.transactions = strs(&["Journal"]);
                g.max_document = Some(dec("1000000"));
            })],
            &[],
        ),
    );
    if let Some(u) = pol(&mut k).users.get_mut("CLERK2") {
        u.roles.push(RoleAssignment::always("SENIOR"));
    }
    ok_by(&mut k, &bill("600000"), "CLERK2");
    assert_eq!(no_by(&mut k, &bill("1200000"), "CLERK2"), Rejection::AmountAboveUserLimit { amount: dec("1200000"), max: dec("1000000") });
}

/// CTL-015: period window per role: the current period only; the closing team one back.
#[test]
fn ctl_015_periods_per_role() {
    let mut k = kernel();
    if let Some(r) = pol(&mut k).roles.get_mut("CLERK") {
        r.grants[0].periods = vec![PeriodWindow::Recent { back: 0 }];
    }
    let nov = jrnl("PI", NOV5, vec![jline("600500", None, "500"), jline("220900", Some("V-1"), "-500")]);
    assert!(matches!(no_by(&mut k, &nov, "CLERK1"), Rejection::NotAuthorised(m) if m.contains("in 2026/8")));
    ok_by(&mut k, &bill("500"), "CLERK1");
    pol(&mut k).roles.insert(
        st("CLOSER"),
        role(
            vec![grant(Activity::Post, |g| {
                g.periods = vec![PeriodWindow::Between { from_year: 2026, from_period: 8, to_year: 2026, to_period: 9 }];
            })],
            &["CLOSE"],
        ),
    );
    if let Some(u) = pol(&mut k).users.get_mut("CLERK2") {
        u.roles = vec![RoleAssignment::always("CLOSER")];
    }
    ok_by(&mut k, &nov, "CLERK2");
    let oct = jrnl("PI", Date::new(2026, 10, 5), vec![jline("600500", None, "500"), jline("220900", Some("V-1"), "-500")]);
    assert!(not_authorised(&no_by(&mut k, &oct, "CLERK2")));
}

/// CTL-016, CTL-017: roles add up line by line; `allowed` and `who_may` answer the same
/// questions for the service's display checks.
#[test]
fn ctl_016_017_union_and_allowed() {
    let mut k = kernel();
    pol(&mut k).roles.insert(
        st("BANKPOST"),
        role(
            vec![grant(Activity::Post, |g| {
                g.transactions = strs(&["Journal"]);
                g.accounts = vec![Range::new("111400", "116127")];
            })],
            &[],
        ),
    );
    if let Some(u) = pol(&mut k).users.get_mut("CLERK2") {
        u.roles.push(RoleAssignment::always("BANKPOST"));
    }
    // Expense line from CLERK, bank line from BANKPOST.
    ok_by(&mut k, &expense("700"), "CLERK2");
    assert!(not_authorised(&no_by(&mut k, &expense("700"), "CLERK1")));
    let line = jrnl("JE", DEC10, vec![jline("860500", None, "-10"), jline("111400", None, "10")]);
    assert!(not_authorised(&no_by(&mut k, &line, "CLERK2")), "sales revenue is in no role");

    let scope = Scope { transaction: Some(st("Journal")), account: Some(st("111400")), ..Default::default() };
    assert!(auth::allowed(&k.config, "CLERK2", Activity::Post, &scope, TODAY));
    assert!(!auth::allowed(&k.config, "CLERK1", Activity::Post, &scope, TODAY));
    assert_eq!(reports::who_may(&k.config, Activity::Post, &scope, TODAY), strs(&["CLERK2", "POWER"]));
    let display = Scope { account: Some(st("600500")), ..Default::default() };
    assert!(!auth::allowed(&k.config, "CLERK1", Activity::Display, &display, TODAY), "no display grant");
    // Without a policy everyone may.
    assert!(auth::allowed(&sample::config(), "ANYONE", Activity::Post, &scope, TODAY));
}

#[test]
fn clearing_uses_the_assigned_tolerance_when_the_request_omits_it() {
    let mut k = kernel();
    pol(&mut k).users.get_mut("TREAS1").expect("treasurer").tolerance_group = Some(st("JUNIOR"));
    let inv = ok_by(&mut k, &bill("200000"), "CLERK1");
    let too_much = pay(vec![item(&inv, 2)], "199500");
    assert!(matches!(no_by(&mut k, &too_much, "TREAS1"), Rejection::NoToleranceGroup(_)));
    k.config.user_tolerances.insert(st("JUNIOR"), ToleranceGroup { gain_abs: Some(dec("100")), ..Default::default() });
    // Paying 199,500 on a 200,000 liability gives a 500 gain. The user's limit is 100.
    assert!(matches!(no_by(&mut k, &too_much, "TREAS1"), Rejection::OutsideTolerance { .. }));
    ok_by(&mut k, &pay(vec![item(&inv, 2)], "199900"), "TREAS1");
}

/// CTL-058, CTL-019: the tolerance profile comes from the user master: a caller cannot pick
/// another, and its document limit applies to every posting.
#[test]
fn ctl_058_tolerance_group_from_user_master() {
    let mut k = kernel();
    k.config.user_tolerances.insert(st("JUNIOR"), ToleranceGroup { max_per_document: Some(dec("100000")), ..Default::default() });
    if let Some(u) = pol(&mut k).users.get_mut("CLERK1") {
        u.tolerance_group = Some(st("JUNIOR"));
    }
    assert_eq!(no_by(&mut k, &bill("150000"), "CLERK1"), Rejection::AmountAboveUserLimit { amount: dec("150000"), max: dec("100000") });
    ok_by(&mut k, &bill("150000"), "CLERK2");
    let lax = Context { user_group: Some(st("")), ..as_user("CLERK1") };
    assert!(matches!(no_ctx(&mut k, &bill("100"), &lax), Rejection::NotAuthorised(m) if m.contains("tolerance profile")));
    // A payment naming another tolerance profile is refused too.
    let inv = ok_by(&mut k, &bill("1180"), "CLERK2");
    if let Some(u) = pol(&mut k).users.get_mut("TREAS1") {
        u.tolerance_group = Some(st("JUNIOR"));
    }
    let mut p = pay(vec![item(&inv, 2)], "1180");
    if let Request::Clearing(c) = &mut p {
        c.user_group = Some(st(""));
    }
    assert!(not_authorised(&no_by(&mut k, &p, "TREAS1")));
    if let Request::Clearing(c) = &mut p {
        c.user_group = Some(st("JUNIOR"));
    }
    ok_by(&mut k, &p, "TREAS1");
}

/// CTL-088: a reference user holds the payables clerk's roles; NEWCLERK has no role of its
/// own but names it, so posts the bill of 1,20,000 (expense 600500 Dr / vendor 220900 V-1 Cr)
/// and is refused a 6,00,000 bill (the role's limit of 5,00,000). The reference user cannot
/// act; naming an ordinary user as reference is refused; the reference's role dates apply.
#[test]
fn ctl_088_reference_user() {
    let mut k = kernel();
    pol(&mut k).users.insert(st("REF_AP"), User { kind: UserKind::Reference, ..user(&["CLERK"]) });
    pol(&mut k).users.insert(st("NEWCLERK"), User { reference: Some(st("REF_AP")), ..user(&[]) });
    let d = ok_by(&mut k, &bill("120000"), "NEWCLERK");
    assert_eq!(
        d.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect::<Vec<_>>(),
        vec![(st("600500"), None, dec("120000")), (st("220900"), Some(st("V-1")), dec("-120000"))]
    );
    assert_eq!(d.gl().and_then(|x| x.entered_by.clone()), Some(st("NEWCLERK")));
    assert_eq!(no_by(&mut k, &bill("600000"), "NEWCLERK"), Rejection::AmountAboveUserLimit { amount: dec("600000"), max: dec("500000") });
    assert_eq!(no_by(&mut k, &bill("1000"), "REF_AP"), Rejection::NotAuthorised(st("reference user REF_AP cannot act")));
    // Display and the access review: the referring user may, the reference user never.
    let scope = Scope { transaction: Some(st("Journal")), account: Some(st("600500")), ..Default::default() };
    assert!(auth::allowed(&k.config, "NEWCLERK", Activity::Post, &scope, TODAY));
    assert!(!auth::allowed(&k.config, "REF_AP", Activity::Post, &scope, TODAY));
    let who = reports::who_may(&k.config, Activity::Post, &scope, TODAY);
    assert!(who.contains(&st("NEWCLERK")) && !who.contains(&st("REF_AP")), "{who:?}");
    // Only a reference user can be referred to.
    pol(&mut k).users.insert(st("COPYCAT"), User { reference: Some(st("CLERK1")), ..user(&[]) });
    assert_eq!(no_by(&mut k, &bill("1000"), "COPYCAT"), Rejection::NotAuthorised(st("user COPYCAT refers to CLERK1, which is not a reference user")));
    // The reference's assignment ended: the referring user loses the role too.
    if let Some(r) = pol(&mut k).users.get_mut("REF_AP") {
        r.roles[0].to = Some(Date::new(2026, 11, 30));
    }
    assert!(not_authorised(&no_by(&mut k, &bill("1000"), "NEWCLERK")));
}

/// Issue 162: the clerk's grant covers accounts 510900..664883 by value: 1,000 to the
/// seven-digit account 4000001 or the two-digit account 45 is refused, 600500 posts.
#[test]
fn issue_162_grant_ranges_compare_numerically() {
    let mut k = kernel();
    for a in ["4000001", "45"] {
        let x = k.config.accounts.get("600500").cloned().unwrap_or_else(|| panic!("600500"));
        k.config.accounts.insert(st(a), x);
        let r = jrnl("PI", DEC10, vec![jline(a, None, "1000"), jline("220900", Some("V-1"), "-1000")]);
        assert!(not_authorised(&no_by(&mut k, &r, "CLERK1")), "{a}");
    }
    let d = ok_by(&mut k, &bill("1000"), "CLERK1");
    assert!(d.lines.iter().any(|l| l.account == "600500" && l.local == dec("1000")));
}
