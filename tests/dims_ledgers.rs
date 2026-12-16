//! Ledger dimensions, package 3: parallel ledgers and ledger sets (GL-115, GL-117 to
//! GL-121, GL-147, GL-161).

mod dims_common;

use dims_common::*;
use ledger_kernel::dims::ledgers::{self, Ledger, LedgerPosting, Ledgers};
use ledger_kernel::sample::dec;
use ledger_kernel::*;
use rust_decimal::Decimal;

/// Main ledger 0L (Ind AS), TAX (income-tax books), GRP (group calendar January-December)
/// and EXT (extension of TAX).
fn lkernel() -> Kernel {
    let mut c = cfg();
    c.accounts.insert(s("149100"), Account::new("Accumulated depreciation", AccountKind::Gl, false));
    let groups = [("IND", vec!["0L"]), ("TAXG", vec!["TAX"]), ("LT", vec!["0L", "TAX"]), ("GRPG", vec!["GRP"]), ("EXTG", vec!["EXT"])];
    c.dims.ledgers = Some(Ledgers {
        leading: s("0L"),
        ledgers: [
            ("TAX", Ledger { text: s("Income-tax books"), ..Default::default() }),
            ("GRP", Ledger { text: s("Group reporting"), fiscal_year_start_month: Some(1), periods: Some(calendar_periods()), ..Default::default() }),
            ("EXT", Ledger { text: s("Tax simulation"), extension_of: Some(s("TAX")), ..Default::default() }),
        ]
        .into_iter()
        .map(|(k, v)| (s(k), v))
        .collect(),
        groups: groups.into_iter().map(|(g, m)| (s(g), m.into_iter().map(s).collect())).collect(),
    });
    Kernel::new(c)
}

/// Period control of the group ledger: calendar years 2026 and 2027 open.
fn calendar_periods() -> Vec<PeriodRule> {
    let mut out = Vec::new();
    for y in [2026, 2027] {
        for k in [None, Some(PeriodKind::Gl), Some(PeriodKind::Vendor), Some(PeriodKind::Customer), Some(PeriodKind::Material)] {
            out.push(PeriodRule::new(k, y, 1, 16));
        }
    }
    out
}

fn lp(group: &str, r: Request) -> Request {
    Request::Ledger(LedgerPosting { group: s(group), request: Box::new(r) })
}

fn dep(date: Date, amount: &str) -> Request {
    j("JE", date, vec![jl("641600", amount), jl("149100", &format!("-{amount}"))])
}

fn tb(rows: &[ledger_kernel::closing::TrialRow], account: &str) -> Decimal {
    rows.iter().find(|r| r.account == account).map(|r| r.closing).unwrap_or_default()
}

#[test]
fn gl_117_gl_118_adjustment_in_the_tax_ledger_only() {
    let mut k = lkernel();
    ok(&mut k, &dep(d(2026, 6, 30), "50000"));
    let t = ok(&mut k, &lp("TAXG", dep(d(2026, 6, 30), "10000")));
    assert_eq!(t.dims.as_ref().and_then(|x| x.ledger_group.clone()), Some(s("TAXG")));
    assert!(ledgers::is_ledger_doc(&k.state, &t.number) && !k.state.documents.contains_key(&t.number));
    // Leading only (Ind AS adjustment).
    ok(&mut k, &lp("IND", dep(d(2026, 6, 30), "2000")));
    assert_eq!(k.state.balance("641600").local, dec("52000"));
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "641600").local, dec("60000"));
    assert_eq!(ledgers::balance(&k.config, &k.state, "0L", "641600").local, dec("52000"));
    // Trial balances per ledger: the leading one is the company's.
    let to = d(2027, 3, 31);
    let lead = ledger_kernel::closing::trial_balance(&k.config, &k.state, 2026, to).unwrap_or_default();
    let tax = ledgers::trial_balance(&k.config, &k.state, "TAX", 2026, to).unwrap_or_default();
    assert_eq!(tb(&lead, "641600"), dec("52000"));
    assert_eq!(tb(&tax, "641600"), dec("60000"));
    assert_eq!(tb(&tax, "149100") - tb(&lead, "149100"), dec("-8000"));
    // Carry forward per ledger (GL-161).
    let open = |ledger: &str| ledgers::carry_forward(&k.config, &k.state, ledger, 2027).map(|o| o.lines).unwrap_or_default();
    let re = |lines: &[ledger_kernel::closing::OpeningLine]| lines.iter().filter(|l| l.account == "473310").map(|l| l.local).sum::<Decimal>();
    assert_eq!(re(&open("TAX")), dec("60000"));
    assert_eq!(re(&open("0L")), dec("52000"));
}

#[test]
fn gl_121_reversal_and_copy_stay_in_their_ledger() {
    let mut k = lkernel();
    let t = ok(&mut k, &lp("TAXG", dep(d(2026, 6, 30), "10000")));
    // A ledger request cannot carry a reversal; the plain reversal keeps the group.
    let e = refuse(&mut k, &lp("IND", Request::Reversal(Reversal { date: d(2026, 6, 30), document: t.number.clone(), reason: s("01") })));
    assert!(e.contains("keeps the original's ledger set"), "{e}");
    let r = ok(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 30), document: t.number.clone(), reason: s("01") }));
    assert_eq!(r.dims.as_ref().and_then(|x| x.ledger_group.clone()), Some(s("TAXG")));
    assert!(ledgers::is_ledger_doc(&k.state, &r.number));
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "641600").local, Decimal::ZERO);
    let again = refuse(&mut k, &Request::Reversal(Reversal { date: d(2026, 6, 30), document: t.number.clone(), reason: s("01") }));
    assert!(again.contains("AlreadyReversed"), "{again}");
    // A copy is posted to the same ledger set.
    let opts = ledger_kernel::gl::templates::CopyOptions {
        date: d(2026, 7, 31),
        reverse_sign: false,
        without_amounts: false,
        gl_only: false,
        keep_texts: true,
        keep_local: false,
    };
    let copy = ledgers::copy_request(&k.config, &k.state, &t.number, &opts).unwrap_or_else(|e| panic!("{e:?}"));
    assert!(matches!(&copy, Request::Ledger(p) if p.group == "TAXG"));
    ok(&mut k, &copy);
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "641600").local, dec("10000"));
    assert_eq!(k.state.balance("641600").local, Decimal::ZERO);
    // Ledger postings have G/L lines only; unknown groups are refused.
    let e = refuse(&mut k, &lp("TAXG", j("JE", d(2026, 7, 31), vec![jl("641600", "10"), jp("220900", "V-1", "-10")])));
    assert!(e.contains("G/L lines only"), "{e}");
    let e = refuse(&mut k, &lp("NOPE", dep(d(2026, 7, 31), "10")));
    assert!(e.contains("unknown ledger set NOPE"), "{e}");
}

#[test]
fn gl_115_period_control_per_ledger() {
    let mut k = lkernel();
    let rows = |to: u32| {
        vec![
            PeriodRule::new(None, 2026, 1, to),
            PeriodRule::new(Some(PeriodKind::Gl), 2026, 1, to),
            PeriodRule::new(Some(PeriodKind::Vendor), 2026, 1, to),
            PeriodRule::new(Some(PeriodKind::Customer), 2026, 1, to),
            PeriodRule::new(Some(PeriodKind::Material), 2026, 1, 9),
        ]
    };
    // The main ledger is closed after February (period 11); the tax ledger stays open.
    k.config.periods = rows(11);
    if let Some(ls) = k.config.dims.ledgers.as_mut() {
        if let Some(t) = ls.ledgers.get_mut("TAX") {
            t.periods = Some(rows(16));
        }
    }
    ok(&mut k, &lp("TAXG", dep(d(2027, 3, 31), "700")));
    let e = refuse(&mut k, &dep(d(2027, 3, 31), "700"));
    assert!(e.contains("PeriodClosed"), "{e}");
    let e = refuse(&mut k, &lp("LT", dep(d(2027, 3, 31), "700")));
    assert!(e.contains("PeriodClosed"), "{e}");
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "641600").local, dec("700"));
}

#[test]
fn gl_119_ledger_with_its_own_calendar() {
    let mut k = lkernel();
    assert_eq!(ledgers::period_of(&k.config, "GRP", d(2027, 2, 1)).ok(), Some((2027, 2)));
    assert_eq!(ledgers::period_of(&k.config, "0L", d(2027, 2, 1)).ok(), Some((2026, 11)));
    ok(&mut k, &dep(d(2026, 12, 31), "100"));
    ok(&mut k, &dep(d(2027, 2, 1), "40"));
    ok(&mut k, &lp("GRPG", dep(d(2026, 12, 31), "5")));
    // Group year 2026 = January-December 2026; leading year 2026 = April 2026-March 2027.
    let grp = ledgers::trial_balance(&k.config, &k.state, "GRP", 2026, d(2026, 12, 31)).unwrap_or_default();
    assert_eq!(tb(&grp, "641600"), dec("105"));
    let grp27 = ledgers::trial_balance(&k.config, &k.state, "GRP", 2027, d(2027, 12, 31)).unwrap_or_default();
    assert_eq!(grp27.iter().find(|r| r.account == "641600").map(|r| (r.opening, r.debit)), Some((Decimal::ZERO, dec("40"))));
    let lead = ledger_kernel::closing::trial_balance(&k.config, &k.state, 2026, d(2027, 3, 31)).unwrap_or_default();
    assert_eq!(tb(&lead, "641600"), dec("140"));
}

#[test]
fn gl_147_gl_120_valuation_per_ledger() {
    let mut k = lkernel();
    let mut inv = journal("JE", d(2026, 6, 1), vec![jl("600500", "1000"), jp("220900", "V-1", "-1000")]);
    inv.currency = s("USD");
    ok(&mut k, &Request::Journal(inv));
    let val = || {
        Request::FxValuation(FxValuation {
            method: s("INDAS"),
            key_date: d(2026, 12, 31),
            posting_date: None,
            reversal_date: None,
            account: s("220900"),
            currency: s("USD"),
        })
    };
    // Tax ledger valued on its own history: payable 1,000 USD from 83,000 to 85,000.
    let tv = ok(&mut k, &lp("TAXG", val()));
    assert!(ledgers::is_ledger_doc(&k.state, &tv.number));
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "331200").local, dec("2000"));
    assert_eq!(k.state.balance("331200").local, Decimal::ZERO);
    // The main ledger's own valuation is not affected by the tax ledger's.
    ok(&mut k, &lp("IND", val()));
    assert_eq!(k.state.balance("331200").local, dec("2000"));
    assert_eq!(ledgers::balance(&k.config, &k.state, "TAX", "331200").local, dec("2000"));
}

/// Issue 206: the due and accrual reversal runs include ledger-group documents. Vendor invoice
/// 1,000 USD at 83 (83,000). TAX ledger valuation at 31 Dec 2026 at 85: 2,000, reversal planned
/// 1 Jan 2027. The due run on 31 Jan 2027 proposes that reversal; once posted, TAX is back to 0
/// and neither run proposes it again. A valuation at 31 Jan 2027 (rate still 85) then gives
/// 2,000 in TAX, not 2,000 + 2,000.
#[test]
fn issue_206_reversal_runs_include_ledger_group_documents() {
    let mut k = lkernel();
    let mut inv = journal("JE", d(2026, 6, 1), vec![jl("600500", "1000"), jp("220900", "V-1", "-1000")]);
    inv.currency = s("USD");
    ok(&mut k, &Request::Journal(inv));
    let val = |key: Date| {
        Request::FxValuation(FxValuation {
            method: s("INDAS"),
            key_date: key,
            posting_date: None,
            reversal_date: None,
            account: s("220900"),
            currency: s("USD"),
        })
    };
    let tv = ok(&mut k, &lp("TAXG", val(d(2026, 12, 31))));
    assert!(ledgers::is_ledger_doc(&k.state, &tv.number));
    assert_eq!(tv.reverse_on, Some(d(2027, 1, 1)));
    let tax = |k: &Kernel| ledgers::balance(&k.config, &k.state, "TAX", "331200").local;
    assert_eq!(tax(&k), dec("2000"));

    let due = closing::due_reversals(&k.state, d(2027, 1, 31), "02");
    let want = vec![Request::Reversal(Reversal { date: d(2027, 1, 1), document: tv.number.clone(), reason: s("02") })];
    assert_eq!(due, want);
    assert_eq!(gl::runs::accrual_reversals(&k.state, d(2027, 1, 31), "02"), want);
    let r = ok(&mut k, &due[0]);
    assert!(ledgers::is_ledger_doc(&k.state, &r.number));
    assert_eq!(tax(&k), Decimal::ZERO);
    assert!(closing::due_reversals(&k.state, d(2027, 1, 31), "02").is_empty());
    assert!(gl::runs::accrual_reversals(&k.state, d(2027, 1, 31), "02").is_empty());

    ok(&mut k, &lp("TAXG", val(d(2027, 1, 31))));
    assert_eq!(tax(&k), dec("2000"));
}

#[test]
fn gl_117_extension_ledger_adds_to_its_base() {
    let mut k = lkernel();
    ok(&mut k, &dep(d(2026, 6, 30), "1000"));
    ok(&mut k, &lp("TAXG", dep(d(2026, 6, 30), "200")));
    ok(&mut k, &lp("EXTG", dep(d(2026, 6, 30), "30")));
    let b = |l: &str| ledgers::balance(&k.config, &k.state, l, "641600").local;
    assert_eq!((b("0L"), b("TAX"), b("EXT"), b("GRP")), (dec("1000"), dec("1200"), dec("1230"), dec("1000")));
    // Every document is numbered once across ledgers.
    check::audit(&k.config, &k.state).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(k.state.counters.values().sum::<u64>(), 3);
}
