//! Replayable postings (docs/assurance.md): a document stamped with the hash of its request
//! and of the configuration in force is re-posted on the state it was posted on; the posting
//! must reproduce the stored document byte for byte. The audit of a whole ledger replays the
//! request log from an empty state.

use super::{config_hash, hash_json, request_hash, ReplayStamp};
use crate::locale::Localization;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The posting context in a form that can be logged and hashed (the engine's `Context` is
/// plain data too, but has no serial form).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayContext {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub groups: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub import: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub today: Option<Date>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entered_at: Option<String>,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub cross_company: bool,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub numbers_lost: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

impl From<&Context> for ReplayContext {
    fn from(c: &Context) -> Self {
        Self {
            groups: c.groups.clone(),
            import: c.import,
            today: c.today,
            user: c.user.clone(),
            user_group: c.user_group.clone(),
            entered_at: c.entered_at.clone(),
            cross_company: c.cross_company,
            numbers_lost: c.numbers_lost,
        }
    }
}

impl ReplayContext {
    /// The engine context this logged context stands for. Built from the default so a field
    /// added to `Context` later keeps its default here.
    #[allow(clippy::field_reassign_with_default)]
    pub fn context(&self) -> Context {
        let mut c = Context::default();
        c.groups = self.groups.clone();
        c.import = self.import;
        c.today = self.today;
        c.user = self.user.clone();
        c.user_group = self.user_group.clone();
        c.entered_at = self.entered_at.clone();
        c.cross_company = self.cross_company;
        c.numbers_lost = self.numbers_lost;
        c
    }
}

/// The group step a part of an inter-company transaction went through after the engine
/// posted it (`group::link_part`): its link and the hash of the group configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStep {
    pub link: crate::group::GroupLink,
    pub config: String,
}

/// One entry of a request log: the request, its context and the document it produced. A
/// document without a replay stamp (posted while replay was off) names its configuration
/// version here. `localization` names the compliance pack the request was posted through
/// (none: the neutral hook); `group` the group step of an inter-company part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub document: String,
    pub request: Request,
    #[serde(default)]
    pub context: ReplayContext,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub localization: Option<crate::locale::PackStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<GroupStep>,
}

impl LogEntry {
    pub fn new(document: &str, request: Request) -> Self {
        Self { document: document.to_string(), request, context: ReplayContext::default(), config: None, localization: None, group: None }
    }

    /// An entry for a request posted through a compliance pack (`engine::post_localized`).
    pub fn localized(document: &str, request: Request, pack: &dyn Localization) -> Self {
        let mut e = Self::new(document, request);
        if !pack.id().is_empty() {
            e.localization = Some(crate::locale::PackStamp { id: pack.id().to_string(), version: pack.version().to_string() });
        }
        e
    }
}

/// Why a document does not replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mismatch {
    /// The stored hash does not match the stored content.
    Tampered { document: String },
    /// No replay stamp and no configuration named by the log.
    NotStamped { document: String },
    /// The request given is not the one the document was stamped with.
    RequestHash { document: String, stamped: String, given: String },
    /// The context given is not the one the document was stamped with.
    ContextHash { document: String },
    /// No configuration version has the stamped hash.
    UnknownConfig { document: String, hash: String },
    /// No group configuration version has the hash of the logged group step.
    UnknownGroupConfig { document: String, hash: String },
    /// No compliance pack given has the logged id and version.
    UnknownPack { document: String, id: String, version: String },
    /// Re-posting refused the request.
    Rejected { document: String, rejection: String },
    /// Re-posting gave another document; `field` is the first top-level field that differs.
    Differs { document: String, field: String },
    /// The log names a document the ledger does not hold.
    Missing { document: String },
    /// The ledger holds a document no log entry produced.
    Unlogged { document: String },
    /// A value could not be hashed or compared.
    Internal(String),
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Mismatch::Tampered { document } => write!(f, "document {document}: stored hash does not match its content"),
            Mismatch::NotStamped { document } => write!(f, "document {document}: no replay stamp and no configuration named"),
            Mismatch::RequestHash { document, stamped, given } => {
                write!(f, "document {document}: request hash {given} is not the stamped {stamped}")
            }
            Mismatch::ContextHash { document } => write!(f, "document {document}: posting context differs from the stamped one"),
            Mismatch::UnknownConfig { document, hash } => write!(f, "document {document}: no configuration version with hash {hash}"),
            Mismatch::UnknownGroupConfig { document, hash } => write!(f, "document {document}: no group configuration with hash {hash}"),
            Mismatch::UnknownPack { document, id, version } => write!(f, "document {document}: no compliance pack {id} {version}"),
            Mismatch::Rejected { document, rejection } => write!(f, "document {document}: replay refused: {rejection}"),
            Mismatch::Differs { document, field } => write!(f, "document {document}: replay differs in {field}"),
            Mismatch::Missing { document } => write!(f, "document {document} named by the log is not in the ledger"),
            Mismatch::Unlogged { document } => write!(f, "document {document} has no request in the log"),
            Mismatch::Internal(e) => write!(f, "{e}"),
        }
    }
}

/// What a replay may use: the company configuration versions, the group configuration
/// versions (inter-company parts) and the compliance packs (localized postings).
#[derive(Clone, Copy)]
pub struct Sources<'a> {
    pub configs: &'a [Config],
    pub groups: &'a [crate::group::GroupConfig],
    pub packs: &'a [&'a dyn Localization],
}

impl<'a> Sources<'a> {
    /// Company configurations only.
    pub fn configs(configs: &'a [Config]) -> Self {
        Self { configs, groups: &[], packs: &[] }
    }
}

/// Configuration versions by their hash, group configurations by theirs, and the packs.
pub struct Versions<'a> {
    by_hash: BTreeMap<String, &'a Config>,
    groups: BTreeMap<String, &'a crate::group::GroupConfig>,
    packs: &'a [&'a dyn Localization],
}

impl<'a> Versions<'a> {
    pub fn new(configs: &'a [Config]) -> Result<Self, Mismatch> {
        Self::of(Sources::configs(configs))
    }
    pub fn of(src: Sources<'a>) -> Result<Self, Mismatch> {
        let mut by_hash = BTreeMap::new();
        for c in src.configs {
            by_hash.insert(config_hash(c).map_err(Mismatch::Internal)?, c);
        }
        let mut groups = BTreeMap::new();
        for g in src.groups {
            groups.insert(hash_json(g).map_err(Mismatch::Internal)?, g);
        }
        Ok(Self { by_hash, groups, packs: src.packs })
    }
    pub fn get(&self, hash: &str) -> Option<&'a Config> {
        self.by_hash.get(hash).copied()
    }
    pub fn group(&self, hash: &str) -> Option<&'a crate::group::GroupConfig> {
        self.groups.get(hash).copied()
    }
    pub fn pack(&self, s: &crate::locale::PackStamp) -> Option<&'a dyn Localization> {
        self.packs.iter().copied().find(|p| p.id() == s.id && p.version() == s.version)
    }
}

/// Re-post `request` on `before` with the configuration version the document was stamped with
/// and prove the result is the stored document. Contexts: the default (`verify_with` for
/// another one).
pub fn verify(configs: &[Config], before: &State, request: &Request, document: &Document) -> Result<(), Mismatch> {
    verify_with(configs, before, request, &ReplayContext::default(), document)
}

/// `verify` with the posting context the request was posted with.
pub fn verify_with(configs: &[Config], before: &State, request: &Request, ctx: &ReplayContext, document: &Document) -> Result<(), Mismatch> {
    let versions = Versions::new(configs)?;
    let mut entry = LogEntry::new(&document.number, request.clone());
    entry.context = ctx.clone();
    replay(&versions, before, &entry, document).map(|_| ())
}

/// Verify one logged posting (pack hook and group step as the entry records them).
pub fn verify_entry(src: Sources, before: &State, entry: &LogEntry, document: &Document) -> Result<(), Mismatch> {
    replay(&Versions::of(src)?, before, entry, document).map(|_| ())
}

/// Replay one log entry against its stored document; the posting it gives (to be applied to
/// the rebuilt state).
pub fn replay(versions: &Versions, before: &State, entry: &LogEntry, document: &Document) -> Result<crate::engine::Posting, Mismatch> {
    let number = || document.number.clone();
    if !document.verify() {
        return Err(Mismatch::Tampered { document: number() });
    }
    let config_key = match (&document.replay, &entry.config) {
        (Some(s), _) => {
            check_stamp(s, entry, document)?;
            s.config.clone()
        }
        (None, Some(c)) => c.clone(),
        (None, None) => return Err(Mismatch::NotStamped { document: number() }),
    };
    let cfg = versions.get(&config_key).ok_or_else(|| Mismatch::UnknownConfig { document: number(), hash: config_key.clone() })?;
    let ctx = entry.context.context();
    let rejected = |r: Rejection| Mismatch::Rejected { document: number(), rejection: format!("{r:?}") };
    // The same path as the original posting: the pack's hook when one applied, then the
    // group step of an inter-company part.
    let mut p = match &entry.localization {
        None => crate::engine::post_with(cfg, before, &entry.request, &ctx),
        Some(s) => {
            let pack = versions.pack(s).ok_or_else(|| Mismatch::UnknownPack { document: number(), id: s.id.clone(), version: s.version.clone() })?;
            crate::engine::post_localized_with(cfg, before, &entry.request, &ctx, pack)
        }
    }
    .map_err(rejected)?;
    if let Some(step) = &entry.group {
        let g = versions.group(&step.config).ok_or_else(|| Mismatch::UnknownGroupConfig { document: number(), hash: step.config.clone() })?;
        crate::group::link_part(g, cfg, step.link.clone(), &mut p.document).map_err(rejected)?;
    }
    if p.document != *document {
        return Err(Mismatch::Differs { document: number(), field: first_difference(&p.document, document)? });
    }
    Ok(p)
}

fn check_stamp(s: &ReplayStamp, entry: &LogEntry, document: &Document) -> Result<(), Mismatch> {
    let given = request_hash(&entry.request).map_err(Mismatch::Internal)?;
    if given != s.request {
        return Err(Mismatch::RequestHash { document: document.number.clone(), stamped: s.request.clone(), given });
    }
    let context = if entry.context == ReplayContext::default() { None } else { Some(hash_json(&entry.context).map_err(Mismatch::Internal)?) };
    if context != s.context {
        return Err(Mismatch::ContextHash { document: document.number.clone() });
    }
    Ok(())
}

/// First top-level field (in the document's serial layout) whose value differs.
fn first_difference(a: &Document, b: &Document) -> Result<String, Mismatch> {
    let va = serde_json::to_value(a).map_err(|e| Mismatch::Internal(e.to_string()))?;
    let vb = serde_json::to_value(b).map_err(|e| Mismatch::Internal(e.to_string()))?;
    let (Some(oa), Some(ob)) = (va.as_object(), vb.as_object()) else {
        return Ok("document".to_string());
    };
    let keys: BTreeSet<&String> = oa.keys().chain(ob.keys()).collect();
    // The hash differs whenever anything else does: name it only when nothing else does.
    let found = keys.iter().filter(|k| k.as_str() != "hash").find(|k| oa.get(k.as_str()) != ob.get(k.as_str()));
    Ok(found.map_or_else(|| "hash".to_string(), |k| (*k).clone()))
}

/// Audit a whole ledger: replay the request log in order from an empty state. Every logged
/// request must reproduce its stored document on the state the documents before it built,
/// and every stored document must come from the log.
pub fn audit(configs: &[Config], log: &[LogEntry], st: &State) -> Result<(), Mismatch> {
    audit_from(Sources::configs(configs), log, st)
}

/// Replay every company of a group from the group's request log (`Group::replay_log`):
/// inter-company parts through the group step, single-company postings as they were posted.
pub fn audit_group(src: Sources, g: &crate::group::Group) -> Result<(), Mismatch> {
    for (company, k) in &g.companies {
        let log: Vec<LogEntry> = g.replay_log.iter().filter(|(c, _)| c == company).map(|(_, e)| e.clone()).collect();
        audit_from(src, &log, &k.state)?;
    }
    Ok(())
}

/// `audit` with group configurations and compliance packs.
pub fn audit_from(src: Sources, log: &[LogEntry], st: &State) -> Result<(), Mismatch> {
    let versions = Versions::of(src)?;
    let mut rebuilt = State::default();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in log {
        let stored = st
            .documents
            .get(&entry.document)
            .or_else(|| st.dims.ledger_docs.get(&entry.document))
            .ok_or_else(|| Mismatch::Missing { document: entry.document.clone() })?;
        let p = replay(&versions, &rebuilt, entry, stored)?;
        seen.insert(entry.document.clone());
        rebuilt.apply(p);
    }
    if let Some(n) = st.documents.keys().chain(st.dims.ledger_docs.keys()).find(|n| !seen.contains(*n)) {
        return Err(Mismatch::Unlogged { document: n.clone() });
    }
    if rebuilt.order != st.order {
        return Err(Mismatch::Internal("the log replays the documents in another order".into()));
    }
    Ok(())
}
