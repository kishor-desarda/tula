//! Group of companies and inter-company transactions (the group design spec).
//!
//! Each company stays its own kernel. The group posts inter-company transactions as linked
//! documents: every part is built purely with the ordinary engine on a scratch copy of its
//! company's state, then all parts are applied, or none is when any part is refused.

pub mod audit;
pub mod model;
pub mod post;
pub mod report;

pub use model::*;

use crate::engine;
use crate::model::*;
use crate::periods::Context;
use crate::state::{Kernel, State};
use std::collections::{BTreeMap, BTreeSet};

type R<T> = Result<T, GroupRejection>;
/// (part, company, document, link, date) of the documents of one transaction.
type PartRow = (u32, String, String, GroupLink, Date);

/// One inter-company transaction as seen from its documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxnInfo {
    pub kind: GroupKind,
    pub date: Date,
    pub companies: Vec<String>,
    /// (company, document) in part order.
    pub parts: Vec<(String, String)>,
    pub reverses: Option<String>,
    pub refers: Option<String>,
    pub goods: Option<Goods>,
    /// The group reversal of this transaction.
    pub reversed_by: Option<String>,
    /// Later transactions referring to this one (receipts, field changes).
    pub followers: Vec<String>,
}

/// Index of the group's transactions, derived from the documents of all companies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroupIndex {
    pub txns: BTreeMap<String, TxnInfo>,
}

impl GroupIndex {
    /// Re-derive from the documents of every company.
    pub fn derive(companies: &BTreeMap<String, Kernel>) -> Self {
        let mut parts: BTreeMap<String, Vec<PartRow>> = BTreeMap::new();
        for (c, k) in companies {
            for n in &k.state.order {
                let Some(d) = k.state.documents.get(n) else { continue };
                if let Some(g) = &d.group {
                    parts.entry(g.transaction.clone()).or_default().push((g.part, c.clone(), n.clone(), (**g).clone(), d.date));
                }
            }
        }
        let mut idx = GroupIndex::default();
        for (t, mut ps) in parts {
            ps.sort_by_key(|p| p.0);
            let Some((_, _, _, link, date)) = ps.first().cloned() else { continue };
            idx.txns.insert(
                t,
                TxnInfo {
                    kind: link.kind,
                    date,
                    companies: link.companies.clone(),
                    parts: ps.into_iter().map(|(_, c, n, _, _)| (c, n)).collect(),
                    reverses: link.reverses.clone(),
                    refers: link.refers.clone(),
                    goods: link.goods.clone(),
                    reversed_by: None,
                    followers: Vec::new(),
                },
            );
        }
        let links: Vec<(String, Option<String>, Option<String>)> =
            idx.txns.iter().map(|(t, i)| (t.clone(), i.reverses.clone(), i.refers.clone())).collect();
        for (t, rev, refers) in links {
            idx.link(&t, rev.as_deref(), refers.as_deref());
        }
        idx
    }

    fn link(&mut self, t: &str, reverses: Option<&str>, refers: Option<&str>) {
        if let Some(o) = reverses.and_then(|r| self.txns.get_mut(r)) {
            o.reversed_by = Some(t.to_string());
        }
        if let Some(o) = refers.and_then(|r| self.txns.get_mut(r)) {
            if !o.followers.iter().any(|f| f == t) {
                o.followers.push(t.to_string());
            }
        }
    }

    fn add(&mut self, t: &str, info: TxnInfo) {
        let (rev, refers) = (info.reverses.clone(), info.refers.clone());
        self.txns.insert(t.to_string(), info);
        self.link(t, rev.as_deref(), refers.as_deref());
    }
}

/// Several companies and the group settings.
#[derive(Clone, Debug)]
pub struct Group {
    pub config: GroupConfig,
    pub companies: BTreeMap<String, Kernel>,
    pub index: GroupIndex,
    /// Caller context used for every posting of the group (users, groups, today).
    pub context: Context,
    /// Request log of the postings of companies that keep replayable postings
    /// (`assurance.replay`): company and log entry, in posting order.
    pub replay_log: Vec<(String, crate::assurance::replay::LogEntry)>,
}

impl Group {
    pub fn new(config: GroupConfig, kernels: Vec<Kernel>) -> Self {
        let companies: BTreeMap<String, Kernel> = kernels.into_iter().map(|k| (k.config.company.clone(), k)).collect();
        let index = GroupIndex::derive(&companies);
        Self { config, companies, index, context: Context::default(), replay_log: Vec::new() }
    }

    pub fn kernel(&self, company: &str) -> Option<&Kernel> {
        self.companies.get(company)
    }

    pub fn transaction(&self, id: &str) -> Option<&TxnInfo> {
        self.index.txns.get(id)
    }

    /// Ordinary single-company posting (a direct reversal of a linked document is refused
    /// by the engine).
    pub fn execute(&mut self, company: &str, req: &Request) -> R<Document> {
        let ctx = self.context.clone();
        let k = self.companies.get_mut(company).ok_or_else(|| GroupRejection::UnknownCompany(company.to_string()))?;
        let d = k.execute_with(req, &ctx).map_err(|rejection| GroupRejection::Part { company: company.to_string(), rejection })?;
        if k.config.assurance.replay {
            let mut e = crate::assurance::replay::LogEntry::new(&d.number, req.clone());
            e.context = crate::assurance::replay::ReplayContext::from(&ctx);
            self.replay_log.push((company.to_string(), e));
        }
        Ok(d)
    }

    fn next_number(&self) -> String {
        format!("IC{:010}", self.index.txns.len() + 1)
    }

    /// Run a transaction: build it once to learn its parts, build it again with the links,
    /// then apply every document (or none).
    pub(crate) fn run<F>(&mut self, head: Head, mut build: F) -> R<Vec<(String, Document)>>
    where
        F: FnMut(&mut Tx<'_>) -> R<()>,
    {
        let number = self.next_number();
        let mut first = Tx::new(self, &number, &head, None);
        build(&mut first)?;
        let shape = (u32::try_from(first.docs.len()).map_err(|_| GroupRejection::Invalid("too many parts"))?, first.companies.clone());
        if shape.0 == 0 {
            return Err(GroupRejection::Invalid("nothing to post"));
        }
        let mut second = Tx::new(self, &number, &head, Some(shape.clone()));
        build(&mut second)?;
        if second.docs.len() != shape.0 as usize || second.companies != shape.1 {
            return Err(GroupRejection::Invalid("transaction built differently twice"));
        }
        let docs = second.docs;
        self.replay_log.extend(second.log);
        for (c, d) in &docs {
            if let Some(k) = self.companies.get_mut(c) {
                k.state.apply_document(d.clone()).map_err(|e| GroupRejection::Part { company: c.clone(), rejection: e })?;
            }
        }
        let date = docs.first().map_or(Date::new(1, 1, 1), |(_, d)| d.date);
        self.index.add(
            &number,
            TxnInfo {
                kind: head.kind,
                date,
                companies: shape.1,
                parts: docs.iter().map(|(c, d)| (c.clone(), d.number.clone())).collect(),
                reverses: head.reverses.clone(),
                refers: head.refers.clone(),
                goods: head.goods.clone(),
                reversed_by: None,
                followers: Vec::new(),
            },
        );
        Ok(docs)
    }
}

/// Header data of a transaction being built.
#[derive(Clone, Debug)]
pub(crate) struct Head {
    pub kind: GroupKind,
    pub reverses: Option<String>,
    pub refers: Option<String>,
    pub goods: Option<Goods>,
}

impl Head {
    pub(crate) fn new(kind: GroupKind) -> Self {
        Self { kind, reverses: None, refers: None, goods: None }
    }
}

/// A transaction being built: scratch states of the companies touched so far and the
/// documents built, in order.
pub(crate) struct Tx<'g> {
    g: &'g Group,
    number: String,
    head: Head,
    shape: Option<(u32, Vec<String>)>,
    ctx: Context,
    scratch: BTreeMap<String, State>,
    pub(crate) docs: Vec<(String, Document)>,
    pub(crate) companies: Vec<String>,
    /// Replay log entries of the parts (companies that keep replayable postings).
    log: Vec<(String, crate::assurance::replay::LogEntry)>,
}

impl<'g> Tx<'g> {
    fn new(g: &'g Group, number: &str, head: &Head, shape: Option<(u32, Vec<String>)>) -> Self {
        let ctx = Context { cross_company: true, ..g.context.clone() };
        Self {
            g,
            number: number.to_string(),
            head: head.clone(),
            shape,
            ctx,
            scratch: BTreeMap::new(),
            docs: Vec::new(),
            companies: Vec::new(),
            log: Vec::new(),
        }
    }

    pub(crate) fn group(&self) -> &'g Group {
        self.g
    }

    /// Configuration of a company.
    pub(crate) fn cfg(&self, company: &str) -> R<&'g Config> {
        self.g.companies.get(company).map(|k| &k.config).ok_or_else(|| GroupRejection::UnknownCompany(company.to_string()))
    }

    /// State of a company as this transaction has changed it so far.
    pub(crate) fn state(&self, company: &str) -> R<&State> {
        match self.scratch.get(company) {
            Some(s) => Ok(s),
            None => self.g.companies.get(company).map(|k| &k.state).ok_or_else(|| GroupRejection::UnknownCompany(company.to_string())),
        }
    }

    /// Post one part in a company (on its scratch state).
    pub(crate) fn post(&mut self, company: &str, req: &Request) -> R<Document> {
        let g = self.g;
        let k = g.companies.get(company).ok_or_else(|| GroupRejection::UnknownCompany(company.to_string()))?;
        let part_err = |rejection: Rejection| GroupRejection::Part { company: company.to_string(), rejection };
        let st = self.scratch.entry(company.to_string()).or_insert_with(|| k.state.clone());
        let p = engine::post_with(&k.config, st, req, &self.ctx).map_err(part_err)?;
        let mut d = p.document;
        if !self.companies.iter().any(|c| c == company) {
            self.companies.push(company.to_string());
        }
        let part = u32::try_from(self.docs.len() + 1).map_err(|_| GroupRejection::Invalid("too many parts"))?;
        if let Some((parts, companies)) = &self.shape {
            let link = GroupLink {
                transaction: self.number.clone(),
                kind: self.head.kind,
                part,
                parts: *parts,
                companies: companies.clone(),
                reverses: self.head.reverses.clone(),
                refers: self.head.refers.clone(),
                goods: self.head.goods.clone(),
            };
            if k.config.assurance.replay {
                let mut e = crate::assurance::replay::LogEntry::new(&d.number, req.clone());
                e.context = crate::assurance::replay::ReplayContext::from(&self.ctx);
                e.group = Some(crate::assurance::replay::GroupStep {
                    link: link.clone(),
                    config: crate::assurance::hash_json(&g.config).map_err(|x| part_err(Rejection::Internal(x)))?,
                });
                self.log.push((company.to_string(), e));
            }
            link_part(&g.config, &k.config, link, &mut d).map_err(part_err)?;
        }
        st.apply_document(d.clone()).map_err(part_err)?;
        self.docs.push((company.to_string(), d.clone()));
        Ok(d)
    }
}

/// The group step of a part: the document the engine posted gets the trading partners of its
/// inter-company lines (not for a reversal) and the link to its transaction, and is hashed
/// again. The group posts every part through this step, and the replay of a part
/// (`assurance::replay`) repeats it.
pub fn link_part(g: &GroupConfig, cfg: &Config, link: GroupLink, d: &mut Document) -> Result<(), Rejection> {
    if link.kind != GroupKind::Reversal {
        trading_partners(g, cfg, &cfg.company, &link.companies, &mut d.lines);
    }
    d.group = Some(Box::new(link));
    d.hash = d.compute_hash()?;
    Ok(())
}

/// Trading partner of the inter-company lines of a group document: company-pair clearing
/// lines and billing partner lines take the partner company; with exactly one other company,
/// profit-and-loss lines take it too. Lines that already carry one keep it.
fn trading_partners(g: &GroupConfig, cfg: &Config, company: &str, companies: &[String], lines: &mut [Line]) {
    let others: Vec<&String> = companies.iter().filter(|c| c.as_str() != company).collect();
    let single = match others.as_slice() {
        [o] => Some(g.trading_partner(o)),
        _ => None,
    };
    for l in lines.iter_mut().filter(|l| l.trading_partner.is_none()) {
        let pair = g.clearing.iter().find(|p| {
            p.company == company
                && others.iter().any(|o| **o == p.partner_company)
                && ((p.receivable == l.account && (p.receivable_partner.is_none() || p.receivable_partner == l.partner))
                    || (p.payable == l.account && (p.payable_partner.is_none() || p.payable_partner == l.partner)))
        });
        if let Some(p) = pair {
            l.trading_partner = Some(g.trading_partner(&p.partner_company));
            continue;
        }
        let billed = g.billing.iter().find_map(|b| {
            if b.seller == company && b.customer_account == l.account && l.partner.as_deref() == Some(&b.customer) {
                Some(&b.buyer)
            } else if b.buyer == company && b.vendor_account == l.account && l.partner.as_deref() == Some(&b.vendor) {
                Some(&b.seller)
            } else {
                None
            }
        });
        if let Some(o) = billed {
            l.trading_partner = Some(g.trading_partner(o));
            continue;
        }
        // Entered lines only: generated lines (cost of a goods issue) are the group's own.
        if let (Some(tp), LineRole::Entered) = (&single, l.role) {
            if cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some()) {
                l.trading_partner = Some(tp.clone());
            }
        }
    }
}

/// Trading partner of the lines of a single-company posting (GL-056), from the partner
/// master data (`Config.gl.trading_partners`): partner lines take their partner's; with
/// exactly one trading partner on the partner lines, profit-and-loss lines take it too.
/// Lines that carry one keep it; reversals are mirrors and are not touched.
pub(crate) fn derive_trading_partner(cfg: &Config, lines: &mut [Line]) {
    if cfg.gl.trading_partners.is_empty() {
        return;
    }
    for l in lines.iter_mut().filter(|l| l.trading_partner.is_none()) {
        l.trading_partner = l.partner.as_ref().and_then(|p| cfg.gl.trading_partners.get(p)).cloned();
    }
    let tps: BTreeSet<String> = lines.iter().filter(|l| l.partner.is_some()).filter_map(|l| l.trading_partner.clone()).collect();
    if let (1, Some(tp)) = (tps.len(), tps.first()) {
        for l in lines.iter_mut().filter(|l| l.trading_partner.is_none()) {
            if cfg.accounts.get(&l.account).is_some_and(|a| a.pl_type.is_some()) {
                l.trading_partner = Some(tp.clone());
            }
        }
    }
}

/// A direct reversal of a document of an inter-company transaction is refused: only the
/// group reverses all parts together (GL-054).
pub(crate) fn check_direct_reversal(st: &State, document: &str, ctx: &Context) -> Result<(), Rejection> {
    if ctx.cross_company {
        return Ok(());
    }
    match st.documents.get(document).and_then(|d| d.group.as_ref()) {
        Some(g) if g.kind != GroupKind::Change => Err(Rejection::CrossCompanyPart(g.transaction.clone())),
        _ => Ok(()),
    }
}
