//! Assurance (the assurance spec): replayable postings, the period
//! close certificate and quantity-level proofs, each with tamper tests: change one amount, one
//! line or the configuration and the proof must fail.
//!
//! Sample company (`sample::config`): fiscal year April-March, so 5 November 2026 is period 8
//! of 2026 and 5 December 2026 period 9. M-100 is a moving-price material, M-400 a
//! standard-price material at 10.00; stock 441400, GR/IR 270200, price differences 333300,
//! vendor 220900.

#[path = "controlling_common/mod.rs"]
mod common;

use ledger_kernel::assurance::close::{self, ControlKind};
use ledger_kernel::assurance::quantity;
use ledger_kernel::assurance::replay::{self, LogEntry, Mismatch, ReplayContext};
use ledger_kernel::assurance::{config_hash, request_hash};
use ledger_kernel::check::{self, AuditOptions};
use ledger_kernel::controlling::production::{ComponentMovement, ProductionOrderCreate};
use ledger_kernel::controlling::*;
use ledger_kernel::sample::{self, dec, invoice, issue, journal, receipt};
use ledger_kernel::*;
use rust_decimal::Decimal;
use std::collections::BTreeMap;

const NOV5: Date = Date::new(2026, 11, 5);
const NOV6: Date = Date::new(2026, 11, 6);
const NOV7: Date = Date::new(2026, 11, 7);
const DEC5: Date = Date::new(2026, 12, 5);

fn replay_cfg() -> Config {
    let mut c = sample::config();
    c.assurance.replay = true;
    c
}

fn bank_expense(amount: &str) -> Request {
    let neg = format!("-{amount}");
    journal("JE", NOV5, "INR", &[("600500", None, amount), ("111400", None, neg.as_str())])
}

fn rehash(d: &mut Document) {
    d.hash = d.compute_hash().expect("hash");
}

fn by_account(d: &Document) -> BTreeMap<String, Decimal> {
    let mut m = BTreeMap::new();
    for l in &d.lines {
        *m.entry(l.account.clone()).or_insert(Decimal::ZERO) += l.local;
    }
    m.retain(|_, v: &mut Decimal| !v.is_zero());
    m
}

fn amounts(pairs: &[(&str, &str)]) -> BTreeMap<String, Decimal> {
    pairs.iter().map(|(a, v)| (a.to_string(), dec(v))).collect()
}

/// The documents of a state in posting order.
fn documents(st: &State) -> Vec<Document> {
    st.order.iter().filter_map(|n| st.documents.get(n)).cloned().collect()
}

/// State rebuilt from (possibly tampered) documents, as a restore from storage would.
fn rebuild(docs: Vec<Document>) -> State {
    let mut s = State::default();
    for d in docs {
        s.apply_document(d).unwrap_or_else(|e| panic!("apply: {e:?}"));
    }
    s
}

fn with_doc(st: &State, number: &str, f: impl FnOnce(&mut Document)) -> Vec<Document> {
    let mut docs = documents(st);
    if let Some(d) = docs.iter_mut().find(|d| d.number == number) {
        f(d);
        rehash(d);
    }
    docs
}

// ---------------------------------------------------------------- replay (ASR-001..004)

/// ASR-001: off by default. The document carries no stamp, its JSON has no "replay" key and
/// the configuration's JSON no "assurance" key, so stored documents and configurations keep
/// their hashes (tests/stored_documents.rs).
#[test]
fn asr_001_replay_off_leaves_documents_unchanged() {
    let cfg = sample::config();
    assert!(!cfg.assurance.replay);
    let p = post(&cfg, &State::default(), &bank_expense("100")).expect("posts");
    assert_eq!(p.document.replay, None);
    let text = serde_json::to_string(&p.document).expect("json");
    assert!(!text.contains("replay"));
    assert!(!serde_json::to_string(&cfg).expect("json").contains("assurance"));
    assert!(p.document.verify());
}

/// ASR-002: with replay on, the document names the request and the configuration; re-posting
/// on the state before gives the identical document. Dr 600500 100 / Cr 111400 100.
#[test]
fn asr_002_stamped_document_replays() {
    let cfg = replay_cfg();
    let mut k = Kernel::new(cfg.clone());
    let before = k.state.clone();
    let req = bank_expense("100");
    let doc = k.execute(&req).expect("posts");
    assert_eq!(by_account(&doc), amounts(&[("600500", "100"), ("111400", "-100")]));
    let stamp = doc.replay.clone().expect("stamp");
    assert_eq!(stamp.request, request_hash(&req).expect("hash"));
    assert_eq!(stamp.config, config_hash(&cfg).expect("hash"));
    assert_eq!(stamp.context, None);
    assert!(doc.verify());
    check::audit(&k.config, &k.state).expect("audit");
    assert_eq!(replay::verify(std::slice::from_ref(&cfg), &before, &req, &doc), Ok(()));
}

/// ASR-002 tamper: one amount changed (hash left) is tampering; with the hash recomputed the
/// replay gives other lines; one line removed likewise.
#[test]
fn asr_002_tampered_amount_or_line_fails_replay() {
    let cfg = replay_cfg();
    let before = State::default();
    let req = bank_expense("100");
    let doc = post(&cfg, &before, &req).expect("posts").document;
    let cfgs = [cfg];

    let mut amount = doc.clone();
    amount.lines[0].local = dec("101");
    assert_eq!(replay::verify(&cfgs, &before, &req, &amount), Err(Mismatch::Tampered { document: doc.number.clone() }));
    rehash(&mut amount);
    assert_eq!(replay::verify(&cfgs, &before, &req, &amount), Err(Mismatch::Differs { document: doc.number.clone(), field: "lines".into() }));

    let mut line = doc.clone();
    line.lines.pop();
    rehash(&mut line);
    assert_eq!(replay::verify(&cfgs, &before, &req, &line), Err(Mismatch::Differs { document: doc.number.clone(), field: "lines".into() }));

    // Another request (200 instead of 100) is not the one stamped.
    assert!(matches!(replay::verify(&cfgs, &before, &bank_expense("200"), &doc), Err(Mismatch::RequestHash { .. })));
}

/// ASR-003: the configuration in force is part of the proof. A changed configuration (journal
/// numbers from 11 instead of 10) has another hash; a stamp rewritten to name it replays to
/// another document (another number).
#[test]
fn asr_003_changed_configuration_fails_replay() {
    let cfg = replay_cfg();
    let before = State::default();
    let req = bank_expense("100");
    let doc = post(&cfg, &before, &req).expect("posts").document;
    let mut other = cfg.clone();
    other.series.get_mut("JE").expect("series").prefix = "11".into();
    let other_hash = config_hash(&other).expect("hash");
    assert_ne!(other_hash, config_hash(&cfg).expect("hash"));
    assert_eq!(
        replay::verify(std::slice::from_ref(&other), &before, &req, &doc),
        Err(Mismatch::UnknownConfig { document: doc.number.clone(), hash: config_hash(&cfg).expect("hash") })
    );
    let mut forged = doc.clone();
    if let Some(s) = forged.replay.as_mut() {
        s.config = other_hash;
    }
    rehash(&mut forged);
    assert_eq!(replay::verify(&[other], &before, &req, &forged), Err(Mismatch::Differs { document: doc.number.clone(), field: "number".into() }));
}

/// ASR-002: the posting context (user, entry time) is stamped too.
#[test]
fn asr_002_context_is_part_of_the_stamp() {
    let cfg = replay_cfg();
    let mut k = Kernel::new(cfg.clone());
    let ctx = periods::Context { user: Some("U1".into()), entered_at: Some("2026-11-05T10:00".into()), ..periods::Context::default() };
    let req = bank_expense("100");
    let doc = k.execute_with(&req, &ctx).expect("posts");
    assert!(doc.replay.as_ref().is_some_and(|s| s.context.is_some()));
    let logged = ReplayContext::from(&ctx);
    assert_eq!(replay::verify_with(std::slice::from_ref(&cfg), &State::default(), &req, &logged, &doc), Ok(()));
    assert_eq!(replay::verify(&[cfg], &State::default(), &req, &doc), Err(Mismatch::ContextHash { document: doc.number.clone() }));
}

/// The ledger of ASR-004: a journal, a receipt of 10 M-100 at 50 (Dr 441400 500 / Cr 270200
/// 500), an invoice of 4 for 200 (Dr 270200 200 / Cr 220900 200), a reversal of the journal,
/// under configuration A; then the configuration changes (B: hash chain on) and a journal of
/// 50 is posted under B.
fn logged_ledger() -> (Vec<Config>, Vec<LogEntry>, Kernel) {
    let a = replay_cfg();
    let mut b = a.clone();
    b.gl.hash_chain = true;
    let mut k = Kernel::new(a.clone());
    let mut log = Vec::new();
    let mut run = |k: &mut Kernel, req: Request| {
        let d = k.execute(&req).unwrap_or_else(|e| panic!("{e:?}"));
        log.push(LogEntry::new(&d.number, req));
        d
    };
    let j = run(&mut k, bank_expense("100"));
    let gr = run(&mut k, receipt(NOV5, "PO-1", "M-100", "P1", "10", "50", "INR"));
    assert_eq!(by_account(&gr), amounts(&[("441400", "500"), ("270200", "-500")]));
    let iv = run(&mut k, invoice(NOV6, "PO-1", "4", "200"));
    assert_eq!(by_account(&iv), amounts(&[("270200", "200"), ("220900", "-200")]));
    run(&mut k, sample::reverse(NOV7, &j.number));
    k.config = b.clone();
    run(&mut k, bank_expense("50"));
    check::audit(&k.config, &k.state).expect("audit");
    (vec![a, b], log, k)
}

/// ASR-004: the whole ledger replays from its request log under the configuration versions.
#[test]
fn asr_004_ledger_replays_from_the_request_log() {
    let (cfgs, log, k) = logged_ledger();
    assert_eq!(replay::audit(&cfgs, &log, &k.state), Ok(()));
}

/// ASR-004 tamper: a changed request, a missing log entry, a missing configuration version and
/// a changed stored amount all fail the ledger replay.
#[test]
fn asr_004_tampered_log_ledger_or_configuration_fails() {
    let (cfgs, log, k) = logged_ledger();
    let mut changed = log.clone();
    changed[0].request = bank_expense("101");
    assert!(matches!(replay::audit(&cfgs, &changed, &k.state), Err(Mismatch::RequestHash { .. })));

    let mut short = log.clone();
    let last = short.pop().expect("entry");
    assert_eq!(replay::audit(&cfgs, &short, &k.state), Err(Mismatch::Unlogged { document: last.document }));

    assert!(matches!(replay::audit(&cfgs[..1], &log, &k.state), Err(Mismatch::UnknownConfig { .. })));

    // The invoice's vendor line changed to 210 and its GR/IR line with it (balanced, rehashed).
    let iv = log[2].document.clone();
    let docs = with_doc(&k.state, &iv, |d| {
        for l in &mut d.lines {
            if l.local.abs() == dec("200") {
                let v = if l.local > Decimal::ZERO { dec("210") } else { dec("-210") };
                (l.doc, l.local) = (v, v);
            }
        }
    });
    let tampered = rebuild(docs);
    assert!(matches!(replay::audit(&cfgs, &log, &tampered), Err(Mismatch::Differs { .. })));
}

// ---------------------------------------------------------------- close certificate (ASR-005..008)

/// Period 8: a journal (100), a receipt of 10 M-100 at 50 (500) and an invoice of 4 for 200;
/// period 9: a journal of 70. Hash chain on.
fn period_ledger() -> Kernel {
    let mut c = sample::config();
    c.gl.hash_chain = true;
    let mut k = Kernel::new(c);
    for r in [bank_expense("100"), receipt(NOV5, "PO-1", "M-100", "P1", "10", "50", "INR"), invoice(NOV6, "PO-1", "4", "200")] {
        k.execute(&r).unwrap_or_else(|e| panic!("{e:?}"));
    }
    k.execute(&journal("JE", DEC5, "INR", &[("600500", None, "70"), ("111400", None, "-70")])).expect("posts");
    check::audit(&k.config, &k.state).expect("audit");
    k
}

/// The configuration after closing period 8: every row opens 9-16 only.
fn closed_cfg(c: &Config) -> Config {
    let mut c = c.clone();
    for r in &mut c.periods {
        r.from_period = r.from_period.max(9);
    }
    c
}

/// ASR-005..008: the certificate of period 8 once closed. 3 documents; totals 100 + 500 + 200 =
/// 800 debit and credit; vendor 220900: ledger -200 = open items -200; stock 441400: 500 =
/// 10 x 50; GR/IR 270200: -500 + 200 = -300 = open receipt 300 (credit). The December journal
/// is not in the period.
#[test]
fn asr_005_close_certificate_of_a_closed_period() {
    let k = period_ledger();
    let cfg = closed_cfg(&k.config);
    let cert = close::certificate(&cfg, &k.state, 2026, 8).expect("certificate");
    assert!(cert.clean, "{:?}", cert.checks);
    assert_eq!(cert.documents, 3);
    assert_eq!((cert.totals.local_debit, cert.totals.local_credit), (dec("800"), dec("800")));
    let control = |kind: ControlKind, account: &str| {
        cert.controls.iter().find(|c| c.kind == kind && c.account == account).cloned().unwrap_or_else(|| panic!("{account}"))
    };
    let v = control(ControlKind::OpenItems, "220900");
    assert_eq!((v.ledger.local, v.subledger.local), (dec("-200"), dec("-200")));
    let s = control(ControlKind::Stock, "441400");
    assert_eq!((s.ledger.local, s.subledger.local), (dec("500"), dec("500")));
    let g = control(ControlKind::GrIr, "270200");
    assert_eq!((g.ledger.local, g.subledger.local), (dec("-300"), dec("-300")));
    for name in [close::BALANCE, close::UNTAMPERED, close::CHAIN, close::SUBLEDGERS, close::CLOSED] {
        assert!(cert.check(name).is_some_and(|c| c.ok), "{name}");
    }
    // Merkle root over the three hashes in posting order; the last hash is the invoice's.
    let hashes: Vec<String> = documents(&k.state).iter().filter(|d| d.period == 8).map(|d| d.hash.clone()).collect();
    assert_eq!(hashes.len(), 3);
    assert_eq!(cert.merkle_root, close::merkle_root(&hashes));
    assert_eq!(Some(&cert.last_hash), hashes.last());
    assert_eq!(cert.compute_hash(), Ok(cert.hash.clone()));
    // An auditor re-derives it from the documents alone, and in full with the configuration.
    let docs = documents(&k.state);
    assert_eq!(close::verify(&cert, &docs), Ok(()));
    assert_eq!(close::verify_with_config(&cert, &cfg, &docs), Ok(()));
}

#[test]
fn close_and_audit_require_the_same_company() {
    let k = period_ledger();
    let cfg = closed_cfg(&k.config);
    let cert = close::certificate(&cfg, &k.state, 2026, 8).expect("certificate");
    let mut docs = documents(&k.state);
    let mut other = cfg.clone();
    other.company.push_str("-OTHER");
    assert!(check::audit(&other, &k.state).is_err());
    assert!(close::certificate(&other, &k.state, 2026, 8).is_err());
    assert!(close::verify_with_config(&cert, &other, &docs).is_err());

    // Relabelling and rehashing the certificate cannot change which company posted the journal.
    let mut relabelled = cert.clone();
    relabelled.company.clone_from(&other.company);
    relabelled.hash = relabelled.compute_hash().expect("hash");
    assert!(close::verify(&relabelled, &docs).is_err());
    assert!(close::verify_with_config(&relabelled, &other, &docs).is_err());

    // Even the period 9 journal outside the period 8 totals must belong to the same company.
    docs.last_mut().expect("December journal").company = other.company;
    assert!(close::verify(&cert, &docs).is_err());
    assert!(close::verify_with_config(&cert, &cfg, &docs).is_err());
}

#[test]
fn close_requires_every_stored_document_exactly_once() {
    let mut k = period_ledger();
    let cfg = closed_cfg(&k.config);
    let last = k.state.order.pop().expect("December journal");
    assert!(close::certificate(&cfg, &k.state, 2026, 8).is_err());
    k.state.order.push("missing".into());
    assert!(close::certificate(&cfg, &k.state, 2026, 8).is_err());
    let first = k.state.order.first().expect("first journal").clone();
    *k.state.order.last_mut().expect("last slot") = first;
    assert!(close::certificate(&cfg, &k.state, 2026, 8).is_err());
    k.state.order.last_mut().expect("last slot").clone_from(&last);
    k.state.documents.get_mut(&last).expect("journal").number.push_str("-MISMATCH");
    assert!(close::certificate(&cfg, &k.state, 2026, 8).is_err());
}

/// ASR-008: a period still open in the configuration gets no clean certificate.
#[test]
fn asr_008_open_period_is_not_certified() {
    let k = period_ledger();
    let cert = close::certificate(&k.config, &k.state, 2026, 8).expect("certificate");
    assert!(!cert.clean);
    let c = cert.check(close::CLOSED).expect("check");
    assert!(!c.ok);
    assert_eq!(cert.period_status.map(|s| s.open_for_users), Some(true));
    assert!(close::verify(&cert, &documents(&k.state)).is_err());
}

/// ASR-006 tamper: one amount changed (hash left, or recomputed), one line removed, one
/// document dropped, or the certificate itself edited: verification fails.
#[test]
fn asr_006_tampered_documents_or_certificate_fail_verification() {
    let k = period_ledger();
    let cfg = closed_cfg(&k.config);
    let cert = close::certificate(&cfg, &k.state, 2026, 8).expect("certificate");
    let docs = documents(&k.state);
    let receipt_no = docs[1].number.clone();

    // Amount changed, hash left: a hash check fails.
    let mut raw = docs.clone();
    raw[1].lines[0].local = dec("501");
    assert!(close::verify(&cert, &raw).is_err());
    // Amount changed, hash recomputed: unbalanced, the Merkle root and the chain differ.
    let changed = with_doc(&k.state, &receipt_no, |d| d.lines[0].local = dec("501"));
    let err = close::verify(&cert, &changed).expect_err("tampered");
    assert!(err.contains("Merkle root"), "{err}");
    let again = close::certificate(&cfg, &rebuild(changed.clone()), 2026, 8).expect("certificate");
    assert!(!again.check(close::BALANCE).is_some_and(|c| c.ok));
    assert!(!again.check(close::CHAIN).is_some_and(|c| c.ok));
    // One line removed (both sides, so it still balances): the root differs.
    let line = with_doc(&k.state, &receipt_no, |d| {
        d.lines.retain(|l| l.account != "270200" && l.account != "441400");
    });
    assert!(close::verify(&cert, &line).is_err());
    // A document dropped: the count differs.
    let mut dropped = docs.clone();
    dropped.remove(1);
    assert!(close::verify(&cert, &dropped).unwrap_err().contains("documents"));
    // The certificate edited: its hash fails; edited and rehashed: the totals differ.
    let mut forged = cert.clone();
    forged.totals.local_debit = dec("900");
    assert!(close::verify(&forged, &docs).unwrap_err().contains("hash"));
    forged.hash = forged.compute_hash().expect("hash");
    assert!(close::verify(&forged, &docs).unwrap_err().contains("totals"));
    // Another configuration (period 8 open again) re-derives another certificate.
    assert!(close::verify_with_config(&cert, &k.config, &docs).is_err());
}

/// ASR-007: inclusion proofs against the stated root, for 1 to 5 documents.
#[test]
fn asr_007_merkle_inclusion_proofs() {
    let hashes: Vec<String> = (0..5).map(|i| ledger_kernel::assurance::sha256_hex(format!("doc{i}").as_bytes())).collect();
    for n in 1..=hashes.len() {
        let set = &hashes[..n];
        let root = close::merkle_root(set);
        for (i, h) in set.iter().enumerate() {
            let proof = close::inclusion_proof(set, i).expect("proof");
            assert!(close::verify_inclusion(&root, h, &proof), "{n}/{i}");
            assert!(!close::verify_inclusion(&root, &hashes[(i + 1) % 5], &proof), "{n}/{i}: another hash");
        }
        assert_eq!(close::inclusion_proof(set, n), None);
    }
    assert_ne!(close::merkle_root(&hashes[..2]), close::merkle_root(&[hashes[1].clone(), hashes[0].clone()]));
}

// ---------------------------------------------------------------- quantity proofs (ASR-009..011)

const QTY: AuditOptions = AuditOptions { quantities: true };

/// ASR-009: standard price. 10 M-400 received at 12 against PO-2: stock 10 x 10 = 100,
/// price difference 20, GR/IR 120; 3 issued: 3 x 10 = 30, stock 7 x 10 = 70.
#[test]
fn asr_009_standard_price_stock_is_quantity_times_price() {
    let mut k = Kernel::new(sample::config());
    let gr = k.execute(&receipt(NOV5, "PO-2", "M-400", "P1", "10", "12", "INR")).expect("posts");
    assert_eq!(by_account(&gr), amounts(&[("441400", "100"), ("333300", "20"), ("270200", "-120")]));
    let gi = k.execute(&issue(NOV6, "M-400", "P1", "3")).expect("posts");
    assert_eq!(by_account(&gi), amounts(&[("510900", "30"), ("441400", "-30")]));
    check::audit_with(&k.config, &k.state, &QTY).expect("quantity audit");
    let r = quantity::prove(&k.config, &k.state).expect("proofs");
    let s = r.stock.iter().find(|p| p.material == "M-400").expect("record");
    assert_eq!((s.quantity, s.value, s.price, s.expected), (dec("7"), dec("70"), Some(dec("10")), Some(dec("70"))));
    let o = r.orders.iter().find(|p| p.key == "PO-2").expect("order line");
    assert_eq!((o.open_quantity, o.open_value, o.ledger), (dec("10"), dec("120"), Some(dec("-120"))));
    let l = r.stock_ledger.iter().find(|p| p.material == "M-400").expect("ledger");
    assert_eq!((l.account.as_str(), l.ledger, l.records), ("441400", dec("70"), dec("70")));
}

/// ASR-009 tamper: the receipt rewritten to value the stock at 110 (price difference 10):
/// the ledger still agrees with the stock records, so `audit` passes, but 110 is not 10 x 10.
#[test]
fn asr_009_tampered_stock_value_fails_the_quantity_proof() {
    let mut k = Kernel::new(sample::config());
    let gr = k.execute(&receipt(NOV5, "PO-2", "M-400", "P1", "10", "12", "INR")).expect("posts");
    let docs = with_doc(&k.state, &gr.number, |d| {
        for l in &mut d.lines {
            if l.account == "441400" {
                (l.doc, l.local) = (dec("110"), dec("110"));
            } else if l.account == "333300" {
                (l.doc, l.local) = (dec("10"), dec("10"));
            }
        }
        d.stock[0].local = dec("110");
    });
    let st = rebuild(docs);
    check::audit(&k.config, &st).expect("internally consistent");
    let err = check::audit_with(&k.config, &st, &QTY).expect_err("proof fails");
    assert!(err.contains("standard price"), "{err}");
}

/// ASR-010: GR/IR per order line. PO-1: 10 M-100 at 50 received (500), 4 invoiced for 200:
/// open 6 / 300 and the ledger's GR/IR lines of PO-1 are -500 + 200 = -300. PO-3: 5 M-200 at
/// 20 received (100), nothing invoiced.
#[test]
fn asr_010_grir_per_order_line_is_received_minus_invoiced() {
    let mut k = Kernel::new(sample::config());
    k.execute(&receipt(NOV5, "PO-1", "M-100", "P1", "10", "50", "INR")).expect("posts");
    k.execute(&receipt(NOV5, "PO-3", "M-200", "P1", "5", "20", "INR")).expect("posts");
    let iv = k.execute(&invoice(NOV6, "PO-1", "4", "200")).expect("posts");
    check::audit_with(&k.config, &k.state, &QTY).expect("quantity audit");
    let r = quantity::prove(&k.config, &k.state).expect("proofs");
    let p1 = r.orders.iter().find(|p| p.key == "PO-1").expect("PO-1");
    assert_eq!(
        (p1.received_quantity, p1.invoiced_quantity, p1.open_quantity, p1.received_value, p1.invoiced_value, p1.open_value, p1.ledger),
        (dec("10"), dec("4"), dec("6"), dec("500"), dec("200"), dec("300"), Some(dec("-300")))
    );
    let p3 = r.orders.iter().find(|p| p.key == "PO-3").expect("PO-3");
    assert_eq!((p3.open_quantity, p3.open_value, p3.ledger), (dec("5"), dec("100"), Some(dec("-100"))));

    // Tamper: the invoice's GR/IR line booked to PO-3. The GR/IR account still equals the open
    // receipts in total (audit passes); per order line it does not.
    let docs = with_doc(&k.state, &iv.number, |d| {
        for l in d.lines.iter_mut().filter(|l| l.account == "270200") {
            l.po = Some("PO-3".into());
        }
    });
    let st = rebuild(docs);
    check::audit(&k.config, &st).expect("internally consistent");
    let err = check::audit_with(&k.config, &st, &QTY).expect_err("proof fails");
    assert!(err.contains("order line"), "{err}");
}

// Production order set-up as in tests/controlling_production.rs (WP9).
fn controlling_req(r: ControllingRequest) -> Request {
    common::ctrl_req(r)
}

fn standard_set_up(k: &mut Kernel) {
    let d = common::d;
    common::stock_in(k, "M-100", "10", "24000", d(2026, 4, 10));
    common::stock_in(k, "FG-5", "1", "5500", d(2026, 4, 10));
    let est = |action| {
        controlling_req(ControllingRequest::CostEstimate(CostEstimate {
            material: "FG-5".into(),
            plant: common::PLANT.into(),
            date: d(2026, 8, 1),
            action,
        }))
    };
    common::ok(k, &est(EstimateAction::Mark));
    common::ok(k, &est(EstimateAction::Release));
    common::stock_in(k, "M-100", "10", "26000", d(2026, 8, 2));
}

/// ASR-011: work in process. Components 2 x 2,500 = 5,000, 2.5 h x 600 = 1,500, overhead 10 %
/// of material = 500: debits 7,000, credits 0, so the month-end run posts WIP 7,000
/// (Dr 840600 / Cr 973000). After the receipt at standard (credit 6,000) the order is
/// delivered and the next run cancels the WIP (0).
#[test]
fn asr_011_wip_is_order_debits_minus_credits() {
    let d = common::d;
    let mut k = common::kernel();
    standard_set_up(&mut k);
    let create = ProductionOrderCreate {
        order: "PO-1".into(),
        material: "FG-5".into(),
        plant: common::PLANT.into(),
        quantity: dec("1"),
        date: d(2026, 8, 3),
        costing_sheet: Some("CS1".into()),
        profit_center: None,
        plan: vec![],
        plan_overhead: Decimal::ZERO,
    };
    common::ok(&mut k, &controlling_req(ControllingRequest::ProductionOrder(Box::new(create))));
    let po = Obj::order("PO-1");
    common::release(&mut k, po.clone(), d(2026, 8, 3));
    let movement =
        ComponentMovement { order: "PO-1".into(), date: d(2026, 8, 4), material: "M-100".into(), plant: common::PLANT.into(), quantity: dec("2") };
    common::ok(&mut k, &controlling_req(ControllingRequest::Issue(movement)));
    let conf = Confirmation {
        order: "PO-1".into(),
        date: d(2026, 8, 20),
        activities: vec![ConfirmedActivity { cost_center: "CC-PROD".into(), activity: "LAB".into(), quantity: dec("2.5") }],
        yield_quantity: dec("1"),
        scrap: Decimal::ZERO,
        final_confirmation: false,
        backflush: vec![],
    };
    common::ok(&mut k, &controlling_req(ControllingRequest::Confirm(Box::new(conf))));
    common::ok(&mut k, &controlling_req(ControllingRequest::Overhead(OverheadRun { object: po.clone(), date: d(2026, 8, 31) })));
    let w = common::ok(&mut k, &controlling_req(ControllingRequest::Wip(WipRun { order: "PO-1".into(), date: d(2026, 8, 31) })));
    assert_eq!(by_account(&w), amounts(&[("840600", "7000"), ("973000", "-7000")]));
    let at_wip = k.state.clone();
    check::audit_with(&k.config, &k.state, &QTY).expect("quantity audit");
    let r = quantity::prove(&k.config, &k.state).expect("proofs");
    let p = r.wip.iter().find(|p| p.document == w.number).expect("proof");
    assert_eq!((p.debits, p.credits, p.wip), (dec("7000"), Decimal::ZERO, dec("7000")));

    common::ok(&mut k, &controlling_req(ControllingRequest::Receipt(OrderReceipt { order: "PO-1".into(), date: d(2026, 9, 2), quantity: dec("1") })));
    let w2 = common::ok(&mut k, &controlling_req(ControllingRequest::Wip(WipRun { order: "PO-1".into(), date: d(2026, 9, 30) })));
    assert_eq!(by_account(&w2), amounts(&[("840600", "-7000"), ("973000", "7000")]));
    check::audit_with(&k.config, &k.state, &QTY).expect("quantity audit");
    let r = quantity::prove(&k.config, &k.state).expect("proofs");
    let p = r.wip.iter().find(|p| p.document == w2.number).expect("proof");
    assert_eq!((p.debits, p.credits, p.wip), (dec("7000"), dec("6000"), Decimal::ZERO));

    // Tamper: the first run rewritten to 6,000 (lines and record, consistently): 6,000 is not
    // the order's debits 7,000 - credits 0.
    let docs = with_doc(&at_wip, &w.number, |d| {
        for l in &mut d.lines {
            let v = if l.local > Decimal::ZERO { dec("6000") } else { dec("-6000") };
            (l.doc, l.local) = (v, v);
            l.group = Decimal::ZERO;
        }
        if let Some(rec) = d.controlling.as_deref_mut() {
            for ev in &mut rec.events {
                if let ControllingEvent::Wip { local, group, .. } = ev {
                    (*local, *group) = (dec("6000"), Decimal::ZERO);
                }
            }
        }
    });
    let st = rebuild(docs);
    let err = quantity::prove(&k.config, &st).expect_err("proof fails");
    assert!(err.contains("work in process"), "{err}");
}
