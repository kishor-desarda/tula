//! Period close certificate: a read-only, hashable proof about one period:
//!
//! * every subledger equals its control account at period end (open items per open-item
//!   account; with the configuration also stock per stock account and GR/IR per GR/IR
//!   account);
//! * every document of the period balances in every currency (document, company, group and
//!   each further currency) and its hash matches its content;
//! * the hash chain is intact;
//! * the period's documents hash, in posting order, to the stated Merkle root;
//! * the period is closed as the configuration says.
//!
//! `verify` re-derives every part that needs no configuration from the documents alone;
//! `verify_with_config` re-derives the whole certificate.
//!
//! "At period end" means: the documents of the period and of the periods before it, in
//! posting order (documents posted later into an earlier period included).

use super::{hash_json, sha256_hex};
use crate::engine::determine;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Check names of a certificate.
pub const BALANCE: &str = "documents balance in every currency";
pub const UNTAMPERED: &str = "document hashes match their content";
pub const CHAIN: &str = "hash chain intact";
pub const SUBLEDGERS: &str = "subledgers equal their control accounts";
pub const CLOSED: &str = "period closed as configured";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amounts {
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ControlKind {
    /// Customer, vendor and open-item G/L accounts: the open items add up to the balance.
    OpenItems,
    /// Stock accounts: the valuation records add up to the balance.
    Stock,
    /// GR/IR accounts: goods received not invoiced add up to the balance.
    GrIr,
    /// Reconciled asset accounts: the asset register (company currency only; group amounts
    /// shown as zero).
    Assets,
    /// Tax accounts: the tax items of the documents (company currency only).
    Tax,
    /// Balance-sheet accounts of treasury products: the instruments' balances.
    Treasury,
    /// Balance-sheet accounts of leases: the contracts' balances.
    Lease,
    /// One lessee lease (account = contract id): right-of-use carrying amount on the ledger
    /// against the register (contract currency; group amounts shown as zero).
    LeaseRegister,
}

/// One control account and its subledger at period end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlProof {
    pub kind: ControlKind,
    pub account: String,
    pub ledger: Amounts,
    pub subledger: Amounts,
}

impl ControlProof {
    pub fn agrees(&self) -> bool {
        self.ledger == self.subledger
    }
}

/// Debits and credits of the period's lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub local_debit: Decimal,
    pub local_credit: Decimal,
    pub group_debit: Decimal,
    pub group_credit: Decimal,
}

/// Whether the period is still open in the configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeriodStatus {
    /// Open to a user without authorisation groups.
    pub open_for_users: bool,
    /// Open to a user in every authorisation group the period table names (closing team).
    pub open_for_closing_groups: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// Empty when the check passed; else what failed.
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Certificate {
    pub company: String,
    pub fiscal_year: i32,
    pub period: u32,
    /// Documents of the period (main ledger).
    pub documents: u64,
    /// Merkle root over the period's document hashes in posting order (`merkle_root`).
    pub merkle_root: String,
    /// Hash of the period's last document in posting order (empty when none).
    pub last_hash: String,
    pub totals: Totals,
    pub controls: Vec<ControlProof>,
    /// None when certified without configuration.
    pub period_status: Option<PeriodStatus>,
    pub checks: Vec<Check>,
    /// Every check passed.
    pub clean: bool,
    /// SHA-256 of the certificate's JSON with an empty hash.
    pub hash: String,
}

impl Certificate {
    pub fn compute_hash(&self) -> Result<String, String> {
        let mut c = self.clone();
        c.hash.clear();
        hash_json(&c)
    }
    pub fn check(&self, name: &str) -> Option<&Check> {
        self.checks.iter().find(|c| c.name == name)
    }
}

/// The close certificate of a period from the state's documents (main ledger, posting
/// order) and the configuration in force.
pub fn certificate(cfg: &Config, st: &State, fiscal_year: i32, period: u32) -> Result<Certificate, String> {
    let mut docs = Vec::with_capacity(st.order.len());
    let mut seen = BTreeSet::new();
    for n in &st.order {
        let d = st.documents.get(n).ok_or_else(|| format!("document {n} missing"))?;
        if &d.number != n || !seen.insert(n) {
            return Err(format!("incorrect or repeated document number {n} in posting order"));
        }
        docs.push(d);
    }
    if docs.len() != st.documents.len() {
        return Err("posting order omits stored documents".into());
    }
    check_company(&cfg.company, docs.iter().copied().chain(st.dims.ledger_docs.values()))?;
    build(Some(cfg), &cfg.company, &docs, (fiscal_year, period))
}

// Check the entire input before narrowing the proof to one ledger and period.
fn check_company<'a>(company: &str, documents: impl Iterator<Item = &'a Document>) -> Result<(), String> {
    for d in documents {
        if d.company != company {
            return Err(format!("document {} belongs to {} instead of {company}", d.number, d.company));
        }
    }
    Ok(())
}

/// An auditor's check of a certificate against the documents alone (all documents of the
/// main ledger, in posting order): the certificate's own hash, document count, Merkle
/// root, last hash, totals, balance, hash and chain checks and the open-item controls are
/// re-derived and must match; and the certificate must be clean.
pub fn verify(cert: &Certificate, documents: &[Document]) -> Result<(), String> {
    if cert.compute_hash()? != cert.hash {
        return Err("certificate hash does not match its content".into());
    }
    check_company(&cert.company, documents.iter())?;
    let docs: Vec<&Document> = documents.iter().filter(|d| crate::dims::in_leading(d)).collect();
    let again = build(None, &cert.company, &docs, (cert.fiscal_year, cert.period))?;
    if again.documents != cert.documents {
        return Err(format!("{} documents in the period, the certificate states {}", again.documents, cert.documents));
    }
    if again.merkle_root != cert.merkle_root {
        return Err(format!("Merkle root {} differs from the stated {}", again.merkle_root, cert.merkle_root));
    }
    if again.last_hash != cert.last_hash {
        return Err("last document hash differs".into());
    }
    if again.totals != cert.totals {
        return Err("period totals differ".into());
    }
    for name in [BALANCE, UNTAMPERED, CHAIN] {
        if again.check(name) != cert.check(name) {
            return Err(format!("check '{name}' differs: {:?}", again.check(name)));
        }
    }
    let open = |c: &Certificate| c.controls.iter().filter(|x| x.kind == ControlKind::OpenItems).cloned().collect::<Vec<_>>();
    if open(&again) != open(cert) {
        return Err("open-item controls differ".into());
    }
    if !cert.clean {
        return Err("the certificate records failed checks".into());
    }
    Ok(())
}

/// Re-derive the whole certificate from the documents and the configuration; it must equal
/// the given one and be clean.
pub fn verify_with_config(cert: &Certificate, cfg: &Config, documents: &[Document]) -> Result<(), String> {
    if cfg.company != cert.company {
        return Err("certificate and configuration identify different companies".into());
    }
    check_company(&cert.company, documents.iter())?;
    let docs: Vec<&Document> = documents.iter().filter(|d| crate::dims::in_leading(d)).collect();
    let again = build(Some(cfg), &cert.company, &docs, (cert.fiscal_year, cert.period))?;
    if again != *cert {
        return Err("certificate differs from the one re-derived from the documents".into());
    }
    if !cert.clean {
        return Err("the certificate records failed checks".into());
    }
    Ok(())
}

fn check(name: &str, failures: Vec<String>) -> Check {
    Check { name: name.to_string(), ok: failures.is_empty(), detail: failures.join("; ") }
}

fn build(cfg: Option<&Config>, company: &str, docs: &[&Document], at: (i32, u32)) -> Result<Certificate, String> {
    let in_period: Vec<&Document> = docs.iter().copied().filter(|d| (d.fiscal_year, d.period) == at).collect();
    let upto: Vec<&Document> = docs.iter().copied().filter(|d| (d.fiscal_year, d.period) <= at).collect();

    // Balance in every currency, and hashes.
    let mut unbalanced = Vec::new();
    let mut tampered = Vec::new();
    let mut totals = Totals::default();
    for d in &in_period {
        if let Some(why) = imbalance(d) {
            unbalanced.push(format!("{}: {why}", d.number));
        }
        if !d.verify() {
            tampered.push(d.number.clone());
        }
        for l in &d.lines {
            if l.local > Decimal::ZERO {
                totals.local_debit += l.local;
            } else {
                totals.local_credit -= l.local;
            }
            if l.group > Decimal::ZERO {
                totals.group_debit += l.group;
            } else {
                totals.group_credit -= l.group;
            }
        }
    }

    // Hash chain over every document known (a chain links consecutive postings of all periods).
    let mut chain = Vec::new();
    let mut chained = false;
    let mut prev: Option<&Document> = None;
    for d in docs.iter().copied() {
        match d.gl().and_then(|x| x.prev_hash.as_ref()) {
            Some(h) => {
                if *h != prev.map(|p| p.hash.clone()).unwrap_or_default() {
                    chain.push(format!("{}: previous document missing or changed", d.number));
                }
                chained = true;
            }
            None if chained => chain.push(format!("{}: chain interrupted", d.number)),
            None => {}
        }
        prev = Some(d);
    }

    // Subledgers at period end.
    let mut at_end = State::default();
    for d in &upto {
        at_end.apply_trusted((*d).clone());
    }
    let mut controls = open_item_controls(&at_end, &upto, docs, at);
    let mut sub_failures = Vec::new();
    if let Some(cfg) = cfg {
        match material_controls(cfg, &at_end) {
            Ok(mut c) => controls.append(&mut c),
            Err(e) => sub_failures.push(e),
        }
    }
    for c in controls.iter().filter(|c| !c.agrees()) {
        sub_failures.push(format!("{:?} {}: ledger {} but subledger {}", c.kind, c.account, c.ledger.local, c.subledger.local));
    }

    let hashes: Vec<String> = in_period.iter().map(|d| d.hash.clone()).collect();
    let mut checks = vec![check(BALANCE, unbalanced), check(UNTAMPERED, tampered), check(CHAIN, chain), check(SUBLEDGERS, sub_failures)];
    let period_status = cfg.map(|c| status(c, at));
    if let Some(s) = period_status {
        let mut f = Vec::new();
        if s.open_for_users {
            f.push("open for users".to_string());
        }
        if s.open_for_closing_groups {
            f.push("open for the closing groups".to_string());
        }
        checks.push(check(CLOSED, f));
    }
    let clean = checks.iter().all(|c| c.ok);
    let mut cert = Certificate {
        company: company.to_string(),
        fiscal_year: at.0,
        period: at.1,
        documents: in_period.len() as u64,
        merkle_root: merkle_root(&hashes),
        last_hash: hashes.last().cloned().unwrap_or_default(),
        totals,
        controls,
        period_status,
        checks,
        clean,
        hash: String::new(),
    };
    cert.hash = cert.compute_hash()?;
    Ok(cert)
}

/// Why a document does not balance in some currency, if it does not.
fn imbalance(d: &Document) -> Option<String> {
    let (mut a, mut b, mut c) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for l in &d.lines {
        // A line in its own currency counts with its company-currency amount (as the auditor).
        a += if l.currency.is_some() { l.local } else { l.doc };
        b += l.local;
        c += l.group;
    }
    if !a.is_zero() || !b.is_zero() || !c.is_zero() {
        return Some(format!("document {a}, company {b}, group {c}"));
    }
    let width = d.lines.iter().map(|l| l.extra.len()).max().unwrap_or(0);
    for k in 0..width {
        let sum: Decimal = d.lines.iter().filter_map(|l| l.extra.get(k)).sum();
        if !sum.is_zero() {
            return Some(format!("further currency {} by {sum}", k + 1));
        }
    }
    None
}

/// Open-item accounts (every line on the account an open item or empty): balance vs open items.
/// `st` holds the documents up to the period; the items open at the period's end come from all
/// documents (`all`), because a clearing takes effect on its clearing date, the latest posting
/// date of the clearing and the items it clears.
fn open_item_controls(st: &State, docs: &[&Document], all: &[&Document], at: (i32, u32)) -> Vec<ControlProof> {
    let mut item_accounts: BTreeSet<&str> = BTreeSet::new();
    let mut other: BTreeSet<&str> = BTreeSet::new();
    for d in docs {
        for l in &d.lines {
            if l.open_item {
                item_accounts.insert(&l.account);
            } else if !(l.doc.is_zero() && l.local.is_zero() && l.group.is_zero()) {
                other.insert(&l.account);
            }
        }
    }
    let by_number: BTreeMap<&str, &Document> = all.iter().map(|d| (d.number.as_str(), *d)).collect();
    let mut open: BTreeMap<&str, Amounts> = BTreeMap::new();
    for r in open_at_end(all, &by_number, at) {
        if let Some(l) = by_number.get(r.document.as_str()).and_then(|d| d.lines.iter().find(|l| l.no == r.line)) {
            let e = open.entry(&l.account).or_default();
            e.local += l.local;
            e.group += l.group;
        }
    }
    item_accounts
        .iter()
        .filter(|a| !other.contains(*a))
        .map(|a| {
            let b = st.balance(a);
            ControlProof {
                kind: ControlKind::OpenItems,
                account: a.to_string(),
                ledger: Amounts { local: b.local, group: b.group },
                subledger: open.get(a).copied().unwrap_or_default(),
            }
        })
        .collect()
}

/// The items open at the end of period `at`: items of documents up to the period, less those
/// cleared with effect up to the period (the clearing's period or, if later, the period of the
/// latest item it clears), plus those reopened with effect up to the period.
fn open_at_end(all: &[&Document], by_number: &BTreeMap<&str, &Document>, at: (i32, u32)) -> BTreeSet<ItemRef> {
    let period = |r: &ItemRef| by_number.get(r.document.as_str()).map(|d| (d.fiscal_year, d.period));
    let mut open = BTreeSet::new();
    for d in all {
        let own = (d.fiscal_year, d.period);
        if own <= at {
            for l in d.lines.iter().filter(|l| l.open_item) {
                open.insert(ItemRef { document: d.number.clone(), line: l.no });
            }
        }
        let effect = |items: &[ItemRef]| items.iter().filter_map(&period).fold(own, std::cmp::max);
        if effect(&d.reopens) <= at {
            for r in &d.reopens {
                if period(r).is_some_and(|p| p <= at) {
                    open.insert(r.clone());
                }
            }
        }
        if effect(&d.clears) <= at {
            for r in &d.clears {
                open.remove(r);
            }
        }
    }
    open
}

/// Stock and GR/IR accounts of the account derivation against valuation records and goods
/// received not invoiced.
fn material_controls(cfg: &Config, st: &State) -> Result<Vec<ControlProof>, String> {
    let mut stock: BTreeMap<String, Amounts> = BTreeMap::new();
    let mut grir: BTreeMap<String, Amounts> = BTreeMap::new();
    for r in &cfg.account_determination {
        match r.key {
            AutoKey::Stock => {
                stock.entry(r.account.clone()).or_default();
            }
            AutoKey::GrIr => {
                grir.entry(r.account.clone()).or_default();
            }
            _ => {}
        }
    }
    for ((mat, key), s) in &st.stock {
        let class = crate::valuation::class_for(cfg, mat, Some(key)).map_err(|e| format!("{e:?}"))?;
        let acc = determine(cfg, AutoKey::Stock, Some(&class)).map_err(|e| format!("{e:?}"))?;
        let e = stock.entry(acc).or_default();
        e.local += s.local;
        e.group += s.group;
    }
    for o in st.open_receipts.values() {
        let class = if o.material.is_empty() {
            None
        } else {
            Some(cfg.materials.get(&o.material).map(|m| m.valuation_class.clone()).ok_or_else(|| format!("unknown material {}", o.material))?)
        };
        let acc = determine(cfg, AutoKey::GrIr, class.as_deref()).map_err(|e| format!("{e:?}"))?;
        let e = grir.entry(acc).or_default();
        e.local -= o.local;
        e.group -= o.group;
    }
    let proof = |kind: ControlKind, (account, sub): (String, Amounts)| {
        let b = st.balance(&account);
        ControlProof { kind, account, ledger: Amounts { local: b.local, group: b.group }, subledger: sub }
    };
    let mut out: Vec<ControlProof> = stock.into_iter().map(|x| proof(ControlKind::Stock, x)).collect();
    out.extend(grir.into_iter().map(|x| proof(ControlKind::GrIr, x)));
    out.extend(module_controls(cfg, st)?);
    Ok(out)
}

/// Asset, tax, treasury and lease subledgers against their control accounts.
fn module_controls(cfg: &Config, st: &State) -> Result<Vec<ControlProof>, String> {
    let mut out = Vec::new();
    let ledger = |acc: &str| {
        let b = st.balance(acc);
        Amounts { local: b.local, group: b.group }
    };
    let local_only = |acc: &str| Amounts { local: st.balance(acc).local, group: Decimal::ZERO };

    // Assets: the register's values per reconciled account.
    for (acc, v) in crate::assets::register_by_account(cfg, st)? {
        out.push(ControlProof {
            kind: ControlKind::Assets,
            ledger: local_only(&acc),
            subledger: Amounts { local: v, group: Decimal::ZERO },
            account: acc,
        });
    }

    // Tax: per tax account, the tax items (account +, offset account -).
    let mut tax: BTreeMap<String, Amounts> = BTreeMap::new();
    let is_tax = |a: &str| cfg.tax.accounts.get(a).is_some_and(|x| x.category.is_tax_account());
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        for t in &d.tax_items {
            for (a, sign) in [(&t.account, Decimal::ONE), (&t.offset_account, Decimal::NEGATIVE_ONE)] {
                if let Some(a) = a.as_deref().filter(|a| is_tax(a)) {
                    let e = tax.entry(a.to_string()).or_default();
                    e.local += t.tax_local * sign;
                }
            }
        }
    }
    for a in cfg.tax.accounts.keys().filter(|a| is_tax(a)) {
        tax.entry(a.clone()).or_default();
    }
    for (acc, sub) in tax {
        out.push(ControlProof { kind: ControlKind::Tax, ledger: local_only(&acc), subledger: sub, account: acc });
    }

    // Treasury: balance-sheet accounts of the instruments' products.
    use crate::treasury::Role;
    let mut tr: BTreeMap<String, Amounts> = BTreeMap::new();
    for i in st.treasury.instruments.values() {
        for role in [Role::Principal, Role::Accrued, Role::FeeContra, Role::Current, Role::Prepaid, Role::Asset, Role::Liability] {
            if let Ok(a) = crate::treasury::acct(cfg, &i.product, role) {
                tr.entry(a).or_default();
            }
        }
    }
    for ((a, _), b) in &st.treasury.balances {
        if let Some(e) = tr.get_mut(a) {
            e.local += b.1;
            e.group += b.2;
        }
    }
    for (acc, sub) in tr {
        out.push(ControlProof { kind: ControlKind::Treasury, ledger: ledger(&acc), subledger: sub, account: acc });
    }

    // Leases: balance-sheet accounts of the contracts, and each lessee lease's carrying amount.
    use crate::lease::LRole;
    let mut ls: BTreeMap<String, Amounts> = BTreeMap::new();
    for i in st.lease.items.values() {
        for role in [
            LRole::Rou,
            LRole::AccumulatedDepreciation,
            LRole::Impairment,
            LRole::Liability,
            LRole::CurrentLiability,
            LRole::Receivable,
            LRole::Deposit,
        ] {
            if let Ok(a) = crate::lease::acct(cfg, &i.contract, role) {
                ls.entry(a).or_default();
            }
        }
    }
    for ((a, _), b) in &st.lease.balances {
        if let Some(e) = ls.get_mut(a) {
            e.local += b.1;
            e.group += b.2;
        }
    }
    for (acc, sub) in ls {
        out.push(ControlProof { kind: ControlKind::Lease, ledger: ledger(&acc), subledger: sub, account: acc });
    }
    for (id, carrying, register) in crate::lease::carrying_amounts(cfg, st) {
        out.push(ControlProof {
            kind: ControlKind::LeaseRegister,
            account: id,
            ledger: Amounts { local: carrying, group: Decimal::ZERO },
            subledger: Amounts { local: register, group: Decimal::ZERO },
        });
    }
    Ok(out)
}

fn status(cfg: &Config, (fy, p): (i32, u32)) -> PeriodStatus {
    let users = Context::default();
    let groups: BTreeSet<String> = cfg.periods.iter().filter_map(|r| r.group.clone()).collect();
    let team = Context { groups, ..Context::default() };
    PeriodStatus {
        open_for_users: crate::periods::check(cfg, &users, fy, p, &[], false).is_ok(),
        open_for_closing_groups: crate::periods::check(cfg, &team, fy, p, &[], false).is_ok(),
    }
}

// ---------------------------------------------------------------- Merkle tree

fn leaf(h: &str) -> String {
    sha256_hex(format!("leaf:{h}").as_bytes())
}

fn node(a: &str, b: &str) -> String {
    sha256_hex(format!("node:{a}{b}").as_bytes())
}

fn level_up(level: &[String]) -> Vec<String> {
    level
        .chunks(2)
        .map(|c| match c {
            [a, b] => node(a, b),
            [a] => a.clone(),
            _ => String::new(),
        })
        .collect()
}

/// Merkle root over document hashes: leaves `sha256("leaf:" + hash)`, nodes
/// `sha256("node:" + left + right)`, an odd last node moves up unchanged; no documents:
/// `sha256("empty")`.
pub fn merkle_root(hashes: &[String]) -> String {
    if hashes.is_empty() {
        return sha256_hex(b"empty");
    }
    let mut level: Vec<String> = hashes.iter().map(|h| leaf(h)).collect();
    while level.len() > 1 {
        level = level_up(&level);
    }
    level.pop().unwrap_or_default()
}

/// One step of an inclusion proof: the sibling's hash and whether it is on the left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofStep {
    pub sibling: String,
    pub left: bool,
}

/// Proof that the document hash at `index` is one of the leaves under `merkle_root(hashes)`.
pub fn inclusion_proof(hashes: &[String], index: usize) -> Option<Vec<ProofStep>> {
    if index >= hashes.len() {
        return None;
    }
    let mut level: Vec<String> = hashes.iter().map(|h| leaf(h)).collect();
    let mut i = index;
    let mut steps = Vec::new();
    while level.len() > 1 {
        if i % 2 == 1 {
            steps.push(ProofStep { sibling: level.get(i - 1)?.clone(), left: true });
        } else if let Some(s) = level.get(i + 1) {
            steps.push(ProofStep { sibling: s.clone(), left: false });
        }
        level = level_up(&level);
        i /= 2;
    }
    Some(steps)
}

/// Check an inclusion proof of a document hash against a stated root.
pub fn verify_inclusion(root: &str, document_hash: &str, proof: &[ProofStep]) -> bool {
    let mut h = leaf(document_hash);
    for s in proof {
        h = if s.left { node(&s.sibling, &h) } else { node(&h, &s.sibling) };
    }
    h == root
}
