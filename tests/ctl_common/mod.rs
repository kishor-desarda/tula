//! Shared set-up of the controls tests (tests/ctl_*.rs, the controls spec):
//! a policy with the roles of a machinery maker's finance and purchasing staff.
//!
//! Today is 10 Dec 2026 (period 9 of the April-March year).
#![allow(dead_code)]

use ledger_kernel::controls::*;
use ledger_kernel::sample::dec;
use ledger_kernel::*;

pub const TODAY: Date = Date::new(2026, 12, 10);
pub const STAMP: &str = "2026-12-10T10:00:00+05:30";

pub fn st(x: &str) -> String {
    x.to_string()
}

pub fn strs(x: &[&str]) -> Vec<String> {
    x.iter().map(|s| st(s)).collect()
}

pub fn grant(activity: Activity, f: impl FnOnce(&mut Grant)) -> Grant {
    let mut g = Grant::new(activity);
    f(&mut g);
    g
}

pub fn role(grants: Vec<Grant>, groups: &[&str]) -> Role {
    Role { text: String::new(), grants, groups: strs(groups) }
}

pub fn user(roles: &[&str]) -> User {
    User { roles: roles.iter().map(|r| RoleAssignment::always(r)).collect(), ..Default::default() }
}

/// Roles: clerk (journals and vendor invoices on expense and vendor accounts up to 5,00,000,
/// parking), treasury (payments from bank accounts 111400-116127, proposals), payment approver,
/// manager, CFO, buyer, head of purchasing, master-data clerk, confirmer, administrator and an
/// unrestricted "ALL" role for set-up postings.
pub fn policy() -> Controls {
    let roles = [
        (
            "CLERK",
            role(
                vec![
                    grant(Activity::Post, |g| {
                        g.transactions = strs(&["Journal", "Reversal"]);
                        g.doc_types = strs(&["JE", "PI"]);
                        g.accounts = vec![Range::new("510900", "664883"), Range::one("220900")];
                        g.max_document = Some(dec("500000"));
                    }),
                    grant(Activity::Park, |_| {}),
                ],
                &[],
            ),
        ),
        (
            "TREASURY",
            role(
                vec![
                    grant(Activity::Post, |g| {
                        g.transactions = strs(&["Clearing", "Cheque"]);
                        g.accounts = vec![Range::new("111400", "116127"), Range::one("220900")];
                    }),
                    grant(Activity::Submit, |g| g.objects = strs(&["PaymentProposal"])),
                ],
                &[],
            ),
        ),
        ("PAYAPPROVER", role(vec![grant(Activity::Release, |g| g.objects = strs(&["PaymentProposal", "InvoicePayment"]))], &["TREASURY"])),
        ("MANAGER", role(vec![grant(Activity::Release, |_| {})], &["MANAGER"])),
        ("CFO", role(vec![grant(Activity::Release, |_| {})], &["CFO"])),
        (
            "BUYER",
            role(
                vec![
                    grant(Activity::Post, |g| g.transactions = strs(&["PurchaseOrder", "Receipt", "OrderInvoice", "PostParkedInvoice"])),
                    grant(Activity::Park, |_| {}),
                    grant(Activity::Submit, |g| g.objects = strs(&["Requisition"])),
                ],
                &[],
            ),
        ),
        ("BUYHEAD", role(vec![grant(Activity::Release, |g| g.objects = strs(&["PurchaseOrder", "ParkedInvoice", "Requisition"]))], &["BUYHEAD"])),
        ("MDM", role(vec![grant(Activity::ChangeMaster, |_| {})], &[])),
        ("CONFIRMER", role(vec![grant(Activity::ConfirmMaster, |_| {})], &[])),
        (
            "ADMIN",
            role(vec![grant(Activity::SecurityAdmin, |_| {}), grant(Activity::ChangeConfig, |_| {}), grant(Activity::PeriodControl, |_| {})], &[]),
        ),
        ("ALL", role(vec![grant(Activity::Post, |_| {}), grant(Activity::Park, |_| {})], &[])),
    ];
    let users = [
        ("CLERK1", user(&["CLERK"])),
        ("CLERK2", user(&["CLERK"])),
        ("TREAS1", user(&["TREASURY"])),
        ("TREAS2", user(&["TREASURY", "PAYAPPROVER"])),
        ("MGR1", user(&["MANAGER"])),
        ("MGR2", user(&["MANAGER"])),
        ("CFO1", user(&["CFO"])),
        ("BOSS", user(&["MANAGER", "CFO"])),
        ("BUYER1", user(&["BUYER"])),
        ("HEAD1", user(&["BUYHEAD"])),
        ("MDM1", user(&["MDM"])),
        ("MDM2", user(&["MDM", "CONFIRMER"])),
        ("CONF1", user(&["CONFIRMER"])),
        ("ADMIN1", user(&["ADMIN"])),
        ("POWER", user(&["ALL"])),
    ];
    Controls {
        roles: roles.into_iter().map(|(n, r)| (st(n), r)).collect(),
        users: users.into_iter().map(|(n, u)| (st(n), u)).collect(),
        ..Default::default()
    }
}

/// The sample company with net 30 days for every partner (no cash discount in the tests).
pub fn base_config() -> Config {
    let mut c = ledger_kernel::sample::config();
    for p in c.partners.values_mut() {
        p.payment_terms = Some(st("N30"));
    }
    c
}

pub fn controlled(mut k: Kernel, p: Controls) -> Kernel {
    k.config.controls = Some(Box::new(p));
    k
}

pub fn pol(k: &mut Kernel) -> &mut Controls {
    k.config.controls.get_or_insert_with(Default::default)
}

/// The acting user today, with the entry time stamped by the service.
pub fn as_user(name: &str) -> Context {
    Context { user: Some(st(name)), today: Some(TODAY), entered_at: Some(st(STAMP)), ..Default::default() }
}

/// Post as a user, apply and audit.
pub fn ok_by(k: &mut Kernel, r: &Request, name: &str) -> Document {
    ok_ctx(k, r, &as_user(name))
}

pub fn ok_ctx(k: &mut Kernel, r: &Request, c: &Context) -> Document {
    let doc = k.execute_with(r, c).unwrap_or_else(|e| panic!("{e:?}"));
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    doc
}

/// Refused for a user; nothing changes.
pub fn no_by(k: &mut Kernel, r: &Request, name: &str) -> Rejection {
    no_ctx(k, r, &as_user(name))
}

pub fn no_ctx(k: &mut Kernel, r: &Request, c: &Context) -> Rejection {
    let before = k.state.clone();
    let e = k.execute_with(r, c).expect_err("must be refused");
    assert_eq!(k.state, before, "a refusal must not change the state");
    e
}

pub fn not_authorised(e: &Rejection) -> bool {
    matches!(e, Rejection::NotAuthorised(_))
}

pub fn controls(r: ControlsRequest) -> Request {
    Request::Controls(r)
}

pub fn obj(kind: ObjectKind, id: &str) -> ObjectRef {
    ObjectRef::new(kind, id)
}

pub fn approve(kind: ObjectKind, id: &str) -> Request {
    controls(ControlsRequest::Approve(Step { date: TODAY, object: obj(kind, id), note: None }))
}

pub fn reject(kind: ObjectKind, id: &str, reason: &str) -> Request {
    controls(ControlsRequest::Reject(Step { date: TODAY, object: obj(kind, id), note: Some(st(reason)).filter(|r| !r.is_empty()) }))
}

pub fn revoke(kind: ObjectKind, id: &str) -> Request {
    controls(ControlsRequest::Revoke(Step { date: TODAY, object: obj(kind, id), note: None }))
}

pub fn jline(account: &str, partner: Option<&str>, amount: &str) -> JournalLine {
    JournalLine { account: st(account), partner: partner.map(st), amount: dec(amount), ..Default::default() }
}

pub fn jrnl(doc_type: &str, date: Date, lines: Vec<JournalLine>) -> Request {
    Request::Journal(Journal {
        doc_type: st(doc_type),
        date,
        currency: st("INR"),
        text: String::new(),
        lines,
        import: false,
        reference: None,
        special_period: None,
        translation_date: None,
        rate: None,
        number: None,
    })
}

/// Vendor invoice of V-1 on 1 Nov 2026 (line 1 = vendor credit) against office expenses.
pub fn vendor_invoice(amount: &str) -> Request {
    jrnl("PI", Date::new(2026, 11, 1), vec![jline("220900", Some("V-1"), &format!("-{amount}")), jline("600500", None, amount)])
}

/// Payment of items of V-1 from bank 111400 (document type PY).
pub fn pay(items: Vec<ItemRef>, amount: &str) -> Request {
    Request::Clearing(Clearing {
        date: TODAY,
        doc_type: st("PY"),
        currency: st("INR"),
        account: st("220900"),
        partner: Some(st("V-1")),
        items,
        bank: Some((st("111400"), dec(amount))),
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

pub fn item(doc: &Document, line: u32) -> ItemRef {
    ItemRef { document: doc.number.clone(), line }
}
