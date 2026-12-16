//! Controls, packages 3 and 4: dual control of sensitive partner data, change log of
//! master data and configuration, Companies Act audit trail, edit log, retention, separation
//! of duties and the control reports (the controls spec CTL-043..055, CTL-065..076,
//! CTL-083..086).

mod ctl_common;

use ctl_common::*;
use ledger_kernel::controls::master::{self, ChangeRecord, Confirm};
use ledger_kernel::controls::sod;
use ledger_kernel::controls::trail;
use ledger_kernel::controls::*;
use ledger_kernel::controls::{reports, ControlsRequest};
use ledger_kernel::sample::dec;
use ledger_kernel::*;

const DEC10: Date = Date::new(2026, 12, 10);

fn kernel() -> Kernel {
    let mut k = controlled(Kernel::new(base_config()), policy());
    pol(&mut k).sensitive = vec![Sensitive { field: st("bank_account"), kinds: vec![AccountKind::Vendor], path: None }];
    k
}

/// The change record that moves the kernel's configuration to `new`.
fn change_to(k: &Kernel, new: &Config) -> Request {
    master::change_request(&k.config, new, DEC10, "")
}

/// Post the change as `user`, then apply the new configuration (what the service does).
fn apply_change(k: &mut Kernel, new: Config, user: &str) -> Document {
    let r = change_to(k, &new);
    let d = ok_by(k, &r, user);
    k.config = new;
    d
}

fn with_bank(k: &Kernel, bank: Option<&str>) -> Config {
    let mut c = k.config.clone();
    if let Some(p) = c.partners.get_mut("V-1") {
        p.bank_account = bank.map(st);
    }
    c
}

fn confirm(partner: &str, accept: bool, note: &str) -> Request {
    controls(ControlsRequest::Confirm(Confirm { date: DEC10, partner: st(partner), accept, note: Some(st(note)).filter(|n| !n.is_empty()) }))
}

/// CTL-043..047, CTL-065: the vendor's bank account changed by MDM1 is recorded field by
/// field; payment of 1,18,000 is refused until a second person confirms; the changer cannot
/// confirm; a rejected change keeps the block until the old value is restored.
#[test]
fn ctl_043_047_bank_details_dual_control() {
    let mut k = kernel();
    let inv = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let new = with_bank(&k, Some("99999999/FAKE0000001"));
    let rec = master::diff(&k.config, &new);
    assert_eq!(
        rec,
        vec![FieldChange {
            area: st("partners"),
            key: st("V-1"),
            field: st("bank_account"),
            old: Some(st("00012345678/SBIN0000001")),
            new: Some(st("99999999/FAKE0000001"))
        }]
    );
    assert_eq!((rec[0].path(), rec[0].indicator()), (st("partners/V-1/bank_account"), 'U'));
    // The clerk may not change master data.
    assert!(not_authorised(&{
        let r = change_to(&k, &new);
        no_by(&mut k, &r, "CLERK1")
    }));
    apply_change(&mut k, new, "MDM1");
    assert_eq!(k.state.controls.pending["V-1"].fields["bank_account"], (Some(st("00012345678/SBIN0000001")), Some(st("99999999/FAKE0000001"))));
    let payment = pay(vec![item(&inv, 1)], "118000");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("partner V-1 has unconfirmed changes of bank_account")));
    // MDM2 may confirm, but not MDM1 who changed it; the clerk has no confirm authority.
    assert!(matches!(no_by(&mut k, &confirm("V-1", true, ""), "MDM1"), Rejection::NotAuthorised(_)));
    assert!(not_authorised(&no_by(&mut k, &confirm("V-1", true, ""), "CLERK1")));
    // Rejected: still blocked.
    assert_eq!(no_by(&mut k, &confirm("V-1", false, ""), "CONF1"), Rejection::HeaderFieldRequired { field: "reason" });
    ok_by(&mut k, &confirm("V-1", false, "caller could not verify the cancelled cheque"), "CONF1");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("rejected")));
    // Restoring the confirmed value clears the block without a confirmation.
    let back = with_bank(&k, Some("00012345678/SBIN0000001"));
    apply_change(&mut k, back, "MDM1");
    assert!(k.state.controls.pending.is_empty());
    // A genuine change, confirmed by a second person: payment goes through.
    let real = with_bank(&k, Some("00012345678/SBIN0000099"));
    apply_change(&mut k, real, "MDM1");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("unconfirmed")));
    ok_by(&mut k, &confirm("V-1", true, ""), "MDM2");
    ok_by(&mut k, &payment, "TREAS1");
    // A new vendor's bank account needs a second person too (issue #256; this test asserted
    // the earlier "new partner not held" decision).
    let mut add = k.config.clone();
    let v7 = Partner { bank_account: Some(st("1/SBIN0000007")), ..add.partners["V-1"].clone() };
    add.partners.insert(st("V-7"), v7);
    let d = apply_change(&mut k, add, "MDM1");
    assert_eq!(k.state.controls.pending.keys().collect::<Vec<_>>(), vec!["V-7"]);
    assert!(trail::changes(&k.state, DEC10, DEC10, None, Some("partners")).iter().any(|c| c.document == d.number && c.change.indicator() == 'I'));
}

/// CTL-048, CTL-066..068, CTL-076: authority per area and field group; old values must be the
/// values in force; configuration, period and policy changes are logged with who and when.
#[test]
fn ctl_048_066_068_076_change_log_and_authority() {
    let mut k = kernel();
    // Field groups: MDM1 may change only partner names.
    if let Some(r) = pol(&mut k).roles.get_mut("MDM") {
        r.grants[0].objects = strs(&["partners/*/name"]);
    }
    let bank = with_bank(&k, Some("1/X"));
    assert!(
        matches!({ let r = change_to(&k, &bank); no_by(&mut k, &r, "MDM1") }, Rejection::NotAuthorised(m) if m.contains("partners/V-1/bank_account"))
    );
    let mut name = k.config.clone();
    if let Some(p) = name.partners.get_mut("V-1") {
        p.name = st("Steel Supplier Pvt Ltd");
    }
    apply_change(&mut k, name, "MDM1");
    // A record whose old value is not the one in force is refused.
    let stale = Request::Controls(ControlsRequest::Change(ChangeRecord {
        date: DEC10,
        changes: vec![FieldChange { area: st("partners"), key: st("V-1"), field: st("name"), old: Some(st("Steel Supplier")), new: Some(st("X")) }],
        text: String::new(),
    }));
    assert!(matches!(no_by(&mut k, &stale, "MDM2"), Rejection::Controls(m) if m.contains("not the value in force")));
    // Tolerances: configuration; periods: period control; the policy: security administration.
    pol(&mut k).roles.insert(st("CONFIG"), role(vec![grant(Activity::ChangeConfig, |_| {})], &[]));
    pol(&mut k).users.insert(st("CFG1"), user(&["CONFIG"]));
    let mut tol = k.config.clone();
    tol.user_tolerances.insert(st("JUNIOR"), ToleranceGroup { max_per_document: Some(dec("100000")), ..Default::default() });
    let tol_doc = apply_change(&mut k, tol, "CFG1");
    let mut close = k.config.clone();
    close.periods[4].to_period = 8;
    assert!(matches!({ let r = change_to(&k, &close); no_by(&mut k, &r, "CFG1") }, Rejection::NotAuthorised(m) if m.contains("PeriodControl")));
    let per_doc = apply_change(&mut k, close, "ADMIN1");
    let mut sec = k.config.clone();
    if let Some(p) = sec.controls.as_deref_mut() {
        p.users.insert(st("NEWBIE"), user(&["CLERK"]));
    }
    assert!(matches!({ let r = change_to(&k, &sec); no_by(&mut k, &r, "CFG1") }, Rejection::NotAuthorised(m) if m.contains("SecurityAdmin")));
    apply_change(&mut k, sec, "ADMIN1");
    ok_by(&mut k, &jrnl("PI", DEC10, vec![jline("600500", None, "10"), jline("220900", Some("V-1"), "-10")]), "NEWBIE");
    // The change report: who, when, old and new.
    let log = trail::changes(&k.state, DEC10, DEC10, None, None);
    let tol_rows: Vec<(String, char)> =
        log.iter().filter(|c| c.document == tol_doc.number).map(|c| (c.change.path(), c.change.indicator())).collect();
    assert!(tol_rows.contains(&(st("user_tolerances/JUNIOR/max_per_document"), 'I')));
    assert!(tol_rows.iter().all(|r| r.1 == 'I' && r.0.starts_with("user_tolerances/JUNIOR/")));
    let per = log.iter().find(|c| c.document == per_doc.number).cloned();
    assert_eq!(
        per.map(|c| (c.user, c.at, c.change.area, c.change.old, c.change.new)),
        Some((Some(st("ADMIN1")), Some(st(STAMP)), st("periods"), Some(serde_json_rows(&base_config())), Some(closed_rows())))
    );
    assert_eq!(trail::changes(&k.state, DEC10, DEC10, Some("MDM1"), None).len(), 1);
}

/// Periods are a list: the change log records the list as a whole.
fn serde_json_rows(c: &Config) -> String {
    let v = serde_json::to_value(&c.periods).unwrap_or_default();
    v.to_string()
}

fn closed_rows() -> String {
    let mut c = base_config();
    c.periods[4].to_period = 8;
    serde_json_rows(&c)
}

fn trail_kernel() -> Kernel {
    let mut k = kernel();
    k.config.gl.hash_chain = true;
    pol(&mut k).audit_trail = true;
    k
}

/// CTL-069, CTL-070: every document carries user, entry time and the trail mark; postings
/// without an entry time are refused; the trail cannot be switched off by a change record, and
/// a configuration that lost it is caught by the audit.
#[test]
fn ctl_069_070_companies_act_audit_trail() {
    let mut k = trail_kernel();
    let no_time = Context { entered_at: None, ..as_user("POWER") };
    assert_eq!(no_ctx(&mut k, &vendor_invoice("1000"), &no_time), Rejection::HeaderFieldRequired { field: "entry time" });
    let d = ok_by(&mut k, &vendor_invoice("1000"), "POWER");
    assert!(d.controls.as_deref().is_some_and(|r| r.trail));
    let x = d.gl().cloned().unwrap_or_default();
    assert_eq!((x.entered_by, x.entered_at), (Some(st("POWER")), Some(st(STAMP))));
    assert_eq!(k.state.controls.trail_from.as_deref(), Some(d.number.as_str()));
    // Switching off: the trail, the hash chain, or retention below eight years.
    let mut off = k.config.clone();
    if let Some(p) = off.controls.as_deref_mut() {
        p.audit_trail = false;
    }
    assert!(matches!({ let r = change_to(&k, &off); no_by(&mut k, &r, "ADMIN1") }, Rejection::Controls(m) if m.contains("cannot be disabled")));
    let mut chain = k.config.clone();
    chain.gl.hash_chain = false;
    assert!(matches!({ let r = change_to(&k, &chain); no_by(&mut k, &r, "ADMIN1") }, Rejection::Controls(m) if m.contains("cannot be disabled")));
    let mut short = k.config.clone();
    if let Some(p) = short.controls.as_deref_mut() {
        p.retention_years = Some(5);
    }
    assert!(matches!(
        {
            let r = change_to(&k, &short);
            no_by(&mut k, &r, "ADMIN1")
        },
        Rejection::Controls(_)
    ));
    let mut whole = k.config.clone();
    whole.controls = None;
    assert!(matches!(
        {
            let r = change_to(&k, &whole);
            no_by(&mut k, &r, "ADMIN1")
        },
        Rejection::Controls(_)
    ));
    // Replacing the configuration behind the kernel's back is detected from the documents.
    let mut forged = k.config.clone();
    if let Some(p) = forged.controls.as_deref_mut() {
        p.audit_trail = false;
    }
    let e = check::audit(&forged, &k.state).expect_err("the audit must catch it");
    assert!(e.contains("switched off"), "{e}");
    // The trail needs the hash chain.
    let mut nochain = trail_kernel();
    nochain.config.gl.hash_chain = false;
    assert!(matches!(no_by(&mut nochain, &vendor_invoice("1000"), "POWER"), Rejection::Controls(m) if m.contains("hash chain")));
}

/// CTL-071, CTL-072: the edit log of an invoice (creation, payment-block change, clearing,
/// reversal of the payment) and its retention until eight years after the financial year.
#[test]
fn ctl_071_072_edit_log_and_retention() {
    let mut k = kernel();
    let inv = ok_by(&mut k, &vendor_invoice("5000"), "POWER");
    let block = Request::ChangeItem(ChangeItem {
        date: DEC10,
        item: item(&inv, 1),
        release: vec![],
        block: vec![BlockReason::Manual],
        baseline: None,
        user: st("POWER"),
    });
    ok_by(&mut k, &block, "POWER");
    let unblock = Request::ChangeItem(ChangeItem {
        date: DEC10,
        item: item(&inv, 1),
        release: vec![BlockReason::Manual],
        block: vec![],
        baseline: None,
        user: st("POWER"),
    });
    ok_by(&mut k, &unblock, "POWER");
    let p = ok_by(&mut k, &pay(vec![item(&inv, 1)], "5000"), "TREAS1");
    ok_by(&mut k, &sample_reverse(&p.number), "POWER");
    let log: Vec<(String, Option<String>)> = trail::edit_log(&k.state, &inv.number).into_iter().map(|e| (e.action, e.user)).collect();
    assert_eq!(
        log,
        vec![
            (st("created: "), Some(st("POWER"))),
            (st("line 1 item data changed (payment block [Manual])"), Some(st("POWER"))),
            (st("line 1 item data changed (payment block [])"), Some(st("POWER"))),
            (st("line 1 cleared"), Some(st("TREAS1"))),
            (st("line 1 clearing reset"), Some(st("POWER"))),
        ]
    );
    // Financial year 2026-27 ends 31 Mar 2027: kept until 31 Mar 2035.
    assert_eq!(trail::keep_until(&k.config, &inv), Date::new(2035, 3, 31));
    assert!(trail::may_purge(&k.config, &k.state, &inv.number, Date::new(2035, 3, 31)).is_err());
    assert_eq!(trail::may_purge(&k.config, &k.state, &inv.number, Date::new(2035, 4, 1)), Ok(()));
}

fn sample_reverse(number: &str) -> Request {
    ledger_kernel::sample::reverse(DEC10, number)
}

fn sod_rules() -> Vec<SodRule> {
    vec![
        SodRule {
            id: st("P2P-01"),
            text: st("Maintain vendor bank data and pay vendors"),
            risk: Risk::High,
            left: vec![Function { activity: Activity::ChangeMaster, transactions: vec![], objects: strs(&["partners"]) }],
            right: vec![Function { activity: Activity::Post, transactions: strs(&["Clearing"]), objects: vec![] }],
        },
        SodRule {
            id: st("P2P-02"),
            text: st("Post vendor invoices and release their payment"),
            risk: Risk::Medium,
            left: vec![Function { activity: Activity::Post, transactions: strs(&["Journal"]), objects: vec![] }],
            right: vec![Function { activity: Activity::Release, transactions: vec![], objects: strs(&["InvoicePayment"]) }],
        },
        SodRule {
            id: st("SEC-01"),
            text: st("Security administration"),
            risk: Risk::High,
            left: vec![Function { activity: Activity::SecurityAdmin, ..Default::default() }],
            right: vec![],
        },
    ]
}

/// CTL-050..055: conflict report, mitigation, preview and enforcement.
#[test]
fn ctl_050_055_segregation_of_duties() {
    let mut k = kernel();
    pol(&mut k).sod_rules = sod_rules();
    pol(&mut k).users.insert(st("MIXED"), user(&["MDM", "TREASURY"]));
    let p = k.config.controls.clone().unwrap_or_default();
    let found: Vec<(String, String, Vec<String>, Vec<String>)> =
        sod::conflicts(&p, TODAY).into_iter().map(|c| (c.user, c.rule, c.left_roles, c.right_roles)).collect();
    assert_eq!(found, vec![(st("ADMIN1"), st("SEC-01"), strs(&["ADMIN"]), vec![]), (st("MIXED"), st("P2P-01"), strs(&["MDM"]), strs(&["TREASURY"]))]);
    // Preview: giving the clerk the payment approver role creates P2P-02.
    let new = sod::simulate(&p, "CLERK1", "PAYAPPROVER", TODAY);
    assert_eq!(new.iter().map(|c| (c.rule.clone(), c.risk)).collect::<Vec<_>>(), vec![(st("P2P-02"), Risk::Medium)]);
    // Enforcement: MIXED may not pay while the high-risk conflict is unmitigated.
    pol(&mut k).enforce_sod = true;
    let inv = ok_by(&mut k, &vendor_invoice("2000"), "POWER");
    let payment = pay(vec![item(&inv, 1)], "2000");
    assert!(matches!(no_by(&mut k, &payment, "MIXED"), Rejection::NotAuthorised(m) if m.contains("P2P-01")));
    pol(&mut k).mitigations.push(Mitigation {
        user: st("MIXED"),
        rule: st("P2P-01"),
        control: st("Weekly review of bank-detail changes by the CFO"),
        owner: st("CFO1"),
        valid_to: Some(Date::new(2027, 3, 31)),
    });
    let p = k.config.controls.clone().unwrap_or_default();
    let mixed = sod::conflicts(&p, TODAY).into_iter().find(|c| c.user == "MIXED").and_then(|c| c.mitigation);
    assert_eq!(mixed, Some(st("Weekly review of bank-detail changes by the CFO")));
    ok_by(&mut k, &payment, "MIXED");
}

/// CTL-083..085: who posted what, who approved what, and what waits.
#[test]
fn ctl_083_085_reports() {
    let mut k = kernel();
    pol(&mut k).strategies = vec![ReleaseStrategy {
        object: ObjectKind::InvoicePayment,
        doc_types: vec![],
        plants: vec![],
        levels: vec![ReleaseLevel { from: dec("100000"), group: st("MANAGER") }],
        changeability: Changeability::default(),
        value_tolerance_pct: None,
    }];
    let a = ok_by(&mut k, &vendor_invoice("150000"), "CLERK1");
    let b = ok_by(&mut k, &vendor_invoice("200000"), "CLERK2");
    ok_by(&mut k, &approve(ObjectKind::InvoicePayment, &format!("{}/1", a.number)), "MGR1");
    let mine: Vec<(String, rust_decimal::Decimal)> =
        reports::posted_by(&k.state, DEC10, DEC10, Some("CLERK1")).into_iter().map(|r| (r.number, r.amount)).collect();
    assert!(mine.is_empty(), "invoices are dated 1 Nov");
    let nov = reports::posted_by(&k.state, Date::new(2026, 11, 1), Date::new(2026, 11, 30), Some("CLERK1"));
    assert_eq!(
        nov.iter().map(|r| (r.number.clone(), r.amount, r.at.clone())).collect::<Vec<_>>(),
        vec![(a.number.clone(), dec("150000"), Some(st(STAMP)))]
    );
    let appr = reports::approvals(&k.state);
    assert_eq!(
        appr.iter().map(|r| (r.user.clone(), r.object.clone(), r.action.clone())).collect::<Vec<_>>(),
        vec![(Some(st("MGR1")), format!("InvoicePayment {}/1", a.number), st("released level 1 (MANAGER)"))]
    );
    let pend = reports::pending(&k.config, &k.state).unwrap_or_default();
    assert_eq!(pend.iter().map(|p| p.id.clone()).collect::<Vec<_>>(), vec![format!("{}/1", b.number)]);
}

/// The vendor V-2 who receives V-1's payments (alternative payee), with a bank account.
fn with_payee(k: &mut Kernel) {
    let v2 = Partner { name: st("Steel Factoring Co"), bank_account: Some(st("00077777777/SBIN0000002")), ..k.config.partners["V-1"].clone() };
    k.config.partners.insert(st("V-2"), v2);
}

fn with_bank_of(k: &Kernel, partner: &str, bank: &str) -> Config {
    let mut c = k.config.clone();
    if let Some(p) = c.partners.get_mut(partner) {
        p.bank_account = Some(st(bank));
    }
    c
}

/// CTL-087: V-1's payments go to V-2 (alternative payee in the master, or a payee entered on
/// the item). MDM1 changes V-2's bank account: paying V-1's invoice of 1,18,000 is refused
/// although V-1 itself is unchanged, until MDM2 confirms V-2; then the payment posts
/// bank 111400 Cr 1,18,000 / vendor 220900 (V-1) Dr 1,18,000 (plus the clearing's
/// exchange-difference line, zero in company currency). A payment of another vendor
/// item without that payee is not held.
#[test]
fn ctl_087_alternative_payee_with_unconfirmed_changes() {
    let mut k = kernel();
    with_payee(&mut k);
    k.config.apar.partner_controls.entry(st("V-1")).or_default().alt_payee = Some(st("V-2"));
    let inv = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let changed = with_bank_of(&k, "V-2", "99999999/FAKE0000002");
    apply_change(&mut k, changed, "MDM1");
    assert!(!k.state.controls.pending.contains_key("V-1"));
    let payment = pay(vec![item(&inv, 1)], "118000");
    assert_eq!(
        no_by(&mut k, &payment, "TREAS1"),
        Rejection::Controls(st("partner V-2 (payee for V-1) has unconfirmed changes of bank_account; no payment until a second person confirms"))
    );
    // Rejected: still refused.
    ok_by(&mut k, &confirm("V-2", false, "bank letter not on file"), "CONF1");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("V-2 (payee for V-1) has rejected")));
    // Restored and then changed again; MDM2 confirms: the payment posts.
    let back = with_bank_of(&k, "V-2", "00077777777/SBIN0000002");
    apply_change(&mut k, back, "MDM1");
    let real = with_bank_of(&k, "V-2", "00077777777/SBIN0000022");
    apply_change(&mut k, real, "MDM1");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("V-2 (payee for V-1) has unconfirmed")));
    ok_by(&mut k, &confirm("V-2", true, ""), "MDM2");
    let d = ok_by(&mut k, &payment, "TREAS1");
    assert_eq!(
        d.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect::<Vec<_>>(),
        vec![(st("111400"), None, dec("-118000")), (st("220900"), Some(st("V-1")), dec("118000")), (st("330900"), None, dec("0"))]
    );

    // A payee entered on the item (no alternative payee in the master).
    let mut k = kernel();
    with_payee(&mut k);
    let ctl = k.config.apar.partner_controls.entry(st("V-1")).or_default();
    ctl.payee_in_document = true;
    ctl.permitted_payees = strs(&["V-2"]);
    let held = ok_by(&mut k, &vendor_invoice("50000"), "POWER");
    let free = ok_by(&mut k, &vendor_invoice("20000"), "POWER");
    let data = ledger_kernel::items::ItemData { payee: Some(st("V-2")), ..Default::default() };
    let to_v2 = ledger_kernel::settle::ChangeData { date: DEC10, item: item(&held, 1), data, user: st("POWER") };
    ok_by(&mut k, &Request::Items(ledger_kernel::items::ItemRequest::ChangeData(to_v2)), "POWER");
    let changed = with_bank_of(&k, "V-2", "99999999/FAKE0000002");
    apply_change(&mut k, changed, "MDM1");
    assert!(matches!(no_by(&mut k, &pay(vec![item(&held, 1)], "50000"), "TREAS1"), Rejection::Controls(m) if m.contains("V-2 (payee for V-1)")));
    // The other item of V-1 goes to V-1 itself: paid.
    let d = ok_by(&mut k, &pay(vec![item(&free, 1)], "20000"), "TREAS1");
    assert_eq!(
        d.lines.iter().map(|l| (l.account.clone(), l.partner.clone(), l.local)).collect::<Vec<_>>(),
        vec![(st("111400"), None, dec("-20000")), (st("220900"), Some(st("V-1")), dec("20000")), (st("330900"), None, dec("0"))]
    );
}

/// Issue #256 (controls decision 10): a vendor created with a sensitive field filled is
/// unconfirmed until a second person confirms it; a new customer (not a sensitive kind), a new
/// vendor without the field, or a company that switches the hold off are not held.
#[test]
fn issue_256_new_vendor_with_bank_details_is_unconfirmed() {
    let mut k = kernel();
    let mut new = k.config.clone();
    let mut v9 = new.partners["V-1"].clone();
    v9.name = st("New vendor");
    v9.bank_account = Some(st("55555555/TEST0000001"));
    new.partners.insert(st("V-9"), v9.clone());
    let mut v10 = v9.clone();
    v10.bank_account = None;
    new.partners.insert(st("V-10"), v10);
    let mut c9 = v9.clone();
    c9.kind = AccountKind::Customer;
    new.partners.insert(st("C-9"), c9);
    apply_change(&mut k, new, "MDM1");
    assert_eq!(k.state.controls.pending["V-9"].fields["bank_account"], (None, Some(st("55555555/TEST0000001"))));
    assert!(!k.state.controls.pending.contains_key("V-10"));
    assert!(!k.state.controls.pending.contains_key("C-9"));
    // A second person confirms it.
    ok_by(&mut k, &confirm("V-9", true, ""), "MDM2");
    assert!(!k.state.controls.pending.contains_key("V-9"));
    // With the hold switched off a new vendor is not held.
    pol(&mut k).confirm_new_partners = Some(false);
    let mut new = k.config.clone();
    let mut v11 = new.partners["V-9"].clone();
    v11.bank_account = Some(st("66666666/TEST0000002"));
    new.partners.insert(st("V-11"), v11);
    apply_change(&mut k, new, "MDM1");
    assert!(!k.state.controls.pending.contains_key("V-11"));
}

/// Issue 191: a rejected change of V-1's bank account cannot be confirmed as it stands, by
/// the one who rejected it or anyone else; payment of 1,18,000 stays refused until a new
/// change is confirmed.
#[test]
fn issue_191_rejected_change_needs_a_new_change() {
    let mut k = kernel();
    let inv = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let new = with_bank(&k, Some("9/HDFC0000009"));
    apply_change(&mut k, new, "MDM1");
    ok_by(&mut k, &confirm("V-1", false, "caller could not verify the cancelled cheque"), "CONF1");
    for u in ["CONF1", "MDM2"] {
        assert!(matches!(no_by(&mut k, &confirm("V-1", true, ""), u), Rejection::Controls(m) if m.contains("were rejected")), "{u}");
    }
    let payment = pay(vec![item(&inv, 1)], "118000");
    assert!(matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("rejected")));
    let again = with_bank(&k, Some("9/HDFC0000010"));
    apply_change(&mut k, again, "MDM1");
    ok_by(&mut k, &confirm("V-1", true, ""), "CONF1");
    let d = ok_by(&mut k, &payment, "TREAS1");
    assert!(d.lines.iter().any(|l| l.account == "111400" && l.local == dec("-118000")));
}

/// Issue 168: partner data outside the partner master is put under dual control by its
/// configuration path: the payment methods of V-1 (banking) and its alternative payee.
#[test]
fn issue_168_sensitive_payee_and_payment_data() {
    let mut k = kernel();
    pol(&mut k).sensitive.push(Sensitive { path: Some(st("banking/partners/*/methods")), kinds: vec![AccountKind::Vendor], ..Default::default() });
    pol(&mut k).sensitive.push(Sensitive { path: Some(st("apar/partner_controls/*/alt_payee")), ..Default::default() });
    let inv = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let mut new = k.config.clone();
    new.banking.partners.entry(st("V-1")).or_default().methods = strs(&["NEFT"]);
    apply_change(&mut k, new, "ADMIN1");
    assert!(k.state.controls.pending["V-1"].fields.contains_key("banking/partners/V-1/methods"));
    let payment = pay(vec![item(&inv, 1)], "118000");
    assert!(
        matches!(no_by(&mut k, &payment, "TREAS1"), Rejection::Controls(m) if m.contains("partner V-1 has unconfirmed changes of banking/partners/V-1/methods"))
    );
    ok_by(&mut k, &confirm("V-1", true, ""), "CONF1");
    assert!(k.state.controls.pending.is_empty());
    // The alternative payee: one person's change leaves V-1 unconfirmed.
    let mut alt = k.config.clone();
    alt.apar.partner_controls.entry(st("V-1")).or_default().alt_payee = Some(st("V-9"));
    apply_change(&mut k, alt, "ADMIN1");
    let p = &k.state.controls.pending["V-1"];
    assert_eq!(p.fields.get("apar/partner_controls/V-1/alt_payee"), Some(&(None, Some(st("V-9")))));
    assert!(matches!(no_by(&mut k, &confirm("V-1", true, ""), "ADMIN1"), Rejection::NotAuthorised(_)));
    ok_by(&mut k, &confirm("V-1", true, ""), "CONF1");
    assert!(k.state.controls.pending.is_empty());
}

/// Issue 172: a retention of 2,14,74,83,000 years keeps the document for good instead of
/// overflowing the year.
#[test]
fn issue_172_retention_does_not_overflow() {
    let mut k = kernel();
    pol(&mut k).retention_years = Some(2_147_483_000);
    let inv = ok_by(&mut k, &vendor_invoice("118000"), "POWER");
    let until = trail::keep_until(&k.config, &inv);
    assert_eq!((until.y, until.m, until.d), (i32::MAX, 3, 31));
    assert!(trail::may_purge(&k.config, &k.state, &inv.number, Date::new(9999, 12, 31)).is_err());
}
