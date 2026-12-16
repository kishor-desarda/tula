//! Assurance, second part (the assurance spec ASR-012..015): replay of
//! documents posted through a compliance pack's hook and of inter-company parts changed by the
//! group step, and the asset, tax, treasury and lease subledgers in the close certificate.

#[path = "group_common/mod.rs"]
mod group_common;
#[path = "try_common/mod.rs"]
mod try_common;

use ledger_kernel::assurance::close::{self, ControlKind};
use ledger_kernel::assurance::replay::{self, LogEntry, Mismatch, Sources};
use ledger_kernel::group::{CompanyLines, CrossCompany, Group, GroupConfig, GroupKind};
use ledger_kernel::lease::{LeaseContract, LeaseRequest, LeaseRole};
use ledger_kernel::locale::{Derivation, Localization, Proposal};
use ledger_kernel::sample::{self, dec, journal};
use ledger_kernel::treasury::loan::*;
use ledger_kernel::treasury::TreasuryRequest as T;
use ledger_kernel::*;
use rust_decimal::Decimal;

fn s(x: &str) -> String {
    x.to_string()
}

// ---------------------------------------------------------------- pack replay (ASR-012)

/// A test pack that derives a header reference and a class for the first line.
struct Pack(&'static str);

impl Localization for Pack {
    fn id(&self) -> &str {
        "zz"
    }
    fn version(&self) -> &str {
        self.0
    }
    fn derive(&self, _cfg: &Config, _st: &State, _req: &Request, _draft: &Proposal<'_>) -> Result<Vec<Derivation>, Rejection> {
        Ok(vec![Derivation::header("zz.reference", "R-1"), Derivation::line(0, "zz.class", "A")])
    }
}

/// Expense 100 against bank in June 2026: Dr 600500 100 / Cr 111400 100.
fn expense() -> Request {
    journal("JE", Date::new(2026, 6, 1), "INR", &[("600500", None, "100"), ("111400", None, "-100")])
}

/// ASR-012: a document posted through a pack's hook carries the pack's stamp and attributes;
/// the log entry names the pack and the replay goes through the same hook. Without the pack,
/// with another version of it, or logged as a neutral posting, the replay fails.
#[test]
fn asr_012_pack_posting_replays_through_the_pack() {
    let mut cfg = sample::config();
    cfg.assurance.replay = true;
    let pack = Pack("2026.1");
    let mut st = State::default();
    let p = post_localized(&cfg, &st, &expense(), &pack).expect("posts");
    let doc = p.document.clone();
    assert_eq!(doc.localization.as_ref().map(|x| x.version.as_str()), Some("2026.1"));
    assert_eq!(doc.attrs.get("zz.reference").map(String::as_str), Some("R-1"));
    assert_eq!(doc.lines.iter().map(|l| (l.account.as_str(), l.local)).collect::<Vec<_>>(), vec![("600500", dec("100")), ("111400", dec("-100"))]);
    st.apply(p).unwrap_or_else(|e| panic!("apply: {e:?}"));
    let entry = LogEntry::localized(&doc.number, expense(), &pack);
    assert_eq!(entry.localization.as_ref().map(|x| x.id.as_str()), Some("zz"));
    let cfgs = [cfg];
    let packs: [&dyn Localization; 1] = [&pack];
    let src = Sources { configs: &cfgs, groups: &[], packs: &packs };
    assert_eq!(replay::audit_from(src, std::slice::from_ref(&entry), &st), Ok(()));

    assert!(matches!(replay::audit_from(Sources::configs(&cfgs), std::slice::from_ref(&entry), &st), Err(Mismatch::UnknownPack { .. })));
    let other = Pack("2026.2");
    let others: [&dyn Localization; 1] = [&other];
    let src_other = Sources { configs: &cfgs, groups: &[], packs: &others };
    assert!(matches!(replay::audit_from(src_other, std::slice::from_ref(&entry), &st), Err(Mismatch::UnknownPack { .. })));
    let neutral = LogEntry::new(&doc.number, expense());
    assert!(matches!(replay::audit_from(src, &[neutral], &st), Err(Mismatch::Differs { .. })));
}

// ---------------------------------------------------------------- group replay (ASR-013)

fn replay_group() -> Group {
    let mut a = group_common::company("PM01", "PM02", None);
    let mut b = group_common::company("PM02", "PM01", None);
    a.assurance.replay = true;
    b.assurance.replay = true;
    Group::new(group_common::group_config(), vec![Kernel::new(a), Kernel::new(b)])
}

fn charge(amount: &str) -> CrossCompany {
    CrossCompany {
        date: group_common::NOV10,
        currency: s("INR"),
        text: s("Shared services November"),
        reference: Some(s("SS-11")),
        doc_type: None,
        parts: vec![
            CompanyLines { company: s("PM01"), lines: vec![group_common::jl("976000", None, &format!("-{amount}"))] },
            CompanyLines { company: s("PM02"), lines: vec![group_common::jl("600500", None, amount)] },
        ],
    }
}

fn configs(g: &Group) -> Vec<Config> {
    g.companies.values().map(|k| k.config.clone()).collect()
}

/// ASR-013: inter-company parts replay through the group step. A charge of 1,00,000 (PM01: Cr
/// 976000 / Dr 273000; PM02: Dr 600500 / Cr 276010, each with the other company as trading
/// partner), an ordinary posting in PM01 and the reversal of the transaction: every company
/// replays from the group's request log. Without the group configuration, with a changed one,
/// or with a forged link the replay fails.
#[test]
fn asr_013_group_parts_replay_through_the_group_step() {
    let mut g = replay_group();
    let docs = g.cross_company(&charge("100000")).expect("posts");
    let a = &docs[0].1;
    assert_eq!(
        a.lines.iter().map(|l| (l.account.as_str(), l.local, l.trading_partner.as_deref())).collect::<Vec<_>>(),
        vec![("976000", dec("-100000"), Some("PM02")), ("273000", dec("100000"), Some("PM02"))]
    );
    g.execute(
        "PM01",
        &group_common::jr("JE", group_common::NOV20, vec![group_common::jl("600500", None, "500"), group_common::jl("111400", None, "-500")]),
    )
    .expect("posts");
    let rev = g.reverse("IC0000000001", group_common::NOV20, "02").expect("reverses");
    assert_eq!(rev.len(), 2);
    group_common::audited(&g);
    // 2 parts, 1 single posting, 2 reversal parts; the parts carry their group step.
    assert_eq!(g.replay_log.len(), 5);
    assert_eq!(g.replay_log.iter().filter(|(_, e)| e.group.is_some()).count(), 4);
    assert!(g.replay_log.iter().any(|(_, e)| e.group.as_ref().is_some_and(|x| x.link.kind == GroupKind::Reversal)));

    let cfgs = configs(&g);
    let groups = [g.config.clone()];
    let src = Sources { configs: &cfgs, groups: &groups, packs: &[] };
    assert_eq!(replay::audit_group(src, &g), Ok(()));

    assert!(matches!(replay::audit_group(Sources::configs(&cfgs), &g), Err(Mismatch::UnknownGroupConfig { .. })));
    let mut changed: GroupConfig = g.config.clone();
    changed.doc_type = s("AJ");
    let changed = [changed];
    assert!(matches!(replay::audit_group(Sources { configs: &cfgs, groups: &changed, packs: &[] }, &g), Err(Mismatch::UnknownGroupConfig { .. })));
    let mut forged = g.clone();
    if let Some(step) = forged.replay_log[0].1.group.as_mut() {
        step.link.part = 2;
    }
    assert!(matches!(replay::audit_group(src, &forged), Err(Mismatch::Differs { .. })));
}

// ---------------------------------------------------------------- certificate (ASR-014, ASR-015)

const APR1: Date = Date::new(2026, 4, 1);
const MAY15: Date = Date::new(2026, 5, 15);

/// The office lease of tests/lse.rs: 36 months from 1 April 2026, 1,00,000 a month in
/// advance, 5 % escalation every 12 months, 9 % a year.
fn office() -> LeaseContract {
    LeaseContract {
        id: s("OFF-1"),
        role: LeaseRole::Lessee,
        partner: s("V-1"),
        partner_account: s("220900"),
        class: s("OFFICE"),
        currency: s("INR"),
        start: APR1,
        months: 36,
        payment: dec("100000"),
        frequency_months: 1,
        in_arrears: false,
        escalation_pct: dec("5"),
        escalation_every_months: 12,
        payments: vec![],
        rate: dec("9"),
        prepaid: Decimal::ZERO,
        direct_costs: Decimal::ZERO,
        incentives: Decimal::ZERO,
        restoration: Decimal::ZERO,
        offset_account: None,
        useful_life_months: None,
        exemption: None,
        asset_value: None,
        asset_carrying: None,
        security_deposit: None,
        head_lease: None,
        sale_leaseback: None,
        payment_tax: None,
    }
}

/// The term loan of tests/try_loans.rs: 1,00,00,000 at 9 % over 12 monthly instalments.
fn loan() -> LoanContract {
    LoanContract {
        id: s("TL-1"),
        product: s("TL"),
        direction: Direction::Borrow,
        partner: Some(s("V-1")),
        currency: s("INR"),
        amount: dec("10000000"),
        rate: dec("9"),
        basis: Basis::Monthly,
        start: MAY15,
        frequency_months: 1,
        instalments: 12,
        moratorium: 0,
        capitalise_moratorium: false,
        repayment: Repayment::Emi,
        withholding_pct: None,
    }
}

/// The lease commenced on 1 April (period 1): right-of-use 33,19,629.58 (146300), liability
/// 32,19,629.58 (347000), first payment 1,00,000 to the vendor; the loan drawn on 15 May
/// (period 2): bank 99,00,000, loan 1,00,00,000 less the fee 1,00,000 = 99,00,000 (340700).
fn lease_and_loan() -> Kernel {
    let mut k = try_common::kernel();
    let c = try_common::ok(&mut k, &try_common::ls(LeaseRequest::Create(Box::new(office()))));
    assert_eq!(try_common::net(&c), try_common::want(&[("146300", "3319629.58"), ("347000", "-3219629.58"), ("220900", "-100000.00")]));
    try_common::ok(&mut k, &try_common::tr(T::LoanCreate(loan())));
    let dr = try_common::ok(
        &mut k,
        &try_common::tr(T::LoanDraw(LoanDraw {
            id: s("TL-1"),
            date: MAY15,
            amount: dec("10000000"),
            bank: s("112800"),
            fee: dec("100000"),
            charges: vec![],
            fair_value: None,
        })),
    );
    assert_eq!(try_common::net(&dr), try_common::want(&[("112800", "9900000.00"), ("340700", "-9900000.00")]));
    k
}

/// Periods 1 and 2 of 2026 closed.
fn closed(c: &Config) -> Config {
    let mut c = c.clone();
    for r in c.periods.iter_mut().filter(|r| r.fiscal_year == 2026) {
        r.from_period = r.from_period.max(3);
    }
    c
}

fn control(cert: &close::Certificate, kind: ControlKind, account: &str) -> (Decimal, Decimal) {
    let c = cert.controls.iter().find(|c| c.kind == kind && c.account == account).unwrap_or_else(|| panic!("{kind:?} {account}"));
    (c.ledger.local, c.subledger.local)
}

/// ASR-014: the certificate of period 2 reconciles the lease and treasury subledgers: lease
/// accounts 146300 3,319,629.58 and 347000 -3,219,629.58, the lease's carrying amount
/// 3,319,629.58 by the register (no depreciation run yet), the loan account 340700 -9,900,000.
#[test]
fn asr_014_certificate_reconciles_lease_and_treasury() {
    let k = lease_and_loan();
    let cfg = closed(&k.config);
    let cert = close::certificate(&cfg, &k.state, 2026, 2).expect("certificate");
    assert!(cert.clean, "{:?}", cert.checks);
    assert_eq!(control(&cert, ControlKind::Lease, "146300"), (dec("3319629.58"), dec("3319629.58")));
    assert_eq!(control(&cert, ControlKind::Lease, "347000"), (dec("-3219629.58"), dec("-3219629.58")));
    assert_eq!(control(&cert, ControlKind::LeaseRegister, "OFF-1"), (dec("3319629.58"), dec("3319629.58")));
    assert_eq!(control(&cert, ControlKind::Treasury, "340700"), (dec("-9900000"), dec("-9900000")));
    let docs: Vec<Document> = k.state.order.iter().filter_map(|n| k.state.documents.get(n)).cloned().collect();
    assert_eq!(close::verify_with_config(&cert, &cfg, &docs), Ok(()));
}

/// ASR-015: a journal of 100 straight to the loan account (no instrument named) is a
/// reconciling difference: the treasury control of 340700 shows -9,900,100 on the ledger
/// against -9,900,000 in the instruments, and the certificate is not clean.
#[test]
fn asr_015_unassigned_posting_on_a_treasury_account_fails_the_certificate() {
    let mut k = lease_and_loan();
    k.execute(&journal("JE", MAY15, "INR", &[("112800", None, "100"), ("340700", None, "-100")])).expect("posts");
    let cert = close::certificate(&closed(&k.config), &k.state, 2026, 2).expect("certificate");
    assert_eq!(control(&cert, ControlKind::Treasury, "340700"), (dec("-9900100"), dec("-9900000")));
    assert!(!cert.clean);
    let c = cert.check(close::SUBLEDGERS).expect("check");
    assert!(!c.ok && c.detail.contains("340700"), "{}", c.detail);
}
