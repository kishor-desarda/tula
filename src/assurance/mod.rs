//! Assurance: proofs about the ledger that go beyond the auditor's internal consistency
//! (docs/assurance.md).
//!
//! * `replay`: a document can carry the hash of the request that produced it and of the
//!   configuration in force; re-running the posting must give the identical document.
//! * `close`: a period close certificate, a hashable proof that subledgers equal their control
//!   accounts, every document balances, the hash chain is intact, the period's documents hash
//!   to a stated Merkle root and the period is closed; verifiable from the documents alone.
//! * `quantity`: quantity-level proofs (stock value = quantity x price per valuation record,
//!   GR/IR per order line, work in process = order debits - credits), run by
//!   `check::audit_with`.
//!
//! Everything here is pure and read-only, except the replay stamp, which `post` adds to the
//! document when the company switches it on (`Config::assurance.replay`).

pub mod close;
pub mod quantity;
pub mod replay;

use crate::model::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// Assurance settings of a company. Default: everything off, documents as before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssuranceConfig {
    /// Stamp every posted document with the hash of its request and of the configuration in
    /// force, so it can be replayed (`replay::verify`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub replay: bool,
}

impl AssuranceConfig {
    /// True when nothing is switched on (the setting is then left out of the configuration's
    /// JSON, so configurations stored before it existed keep their hash).
    pub fn is_off(&self) -> bool {
        !self.replay
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What a replayable document records about its origin: SHA-256 of the canonical JSON of the
/// request, of the configuration in force and, when the caller gave one, of the posting
/// context (user, groups, entry time, ...).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayStamp {
    pub request: String,
    pub config: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

/// SHA-256 (lower-case hex) of a byte string.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// SHA-256 of a value's canonical JSON (the serde layout; maps are ordered).
pub fn hash_json<T: Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_vec(v).map(|b| sha256_hex(&b)).map_err(|e| e.to_string())
}

/// Hash of a configuration version: what a replay stamp names.
pub fn config_hash(cfg: &Config) -> Result<String, String> {
    hash_json(cfg)
}

/// Hash of a request: what a replay stamp names.
pub fn request_hash(req: &Request) -> Result<String, String> {
    hash_json(req)
}

/// The stamp of a posting: request, configuration and (non-default) context.
pub fn stamp_for(cfg: &Config, req: &Request, ctx: &crate::periods::Context) -> Result<ReplayStamp, String> {
    let c = replay::ReplayContext::from(ctx);
    let context = if c == replay::ReplayContext::default() { None } else { Some(hash_json(&c)?) };
    Ok(ReplayStamp { request: request_hash(req)?, config: config_hash(cfg)?, context })
}

/// Called by the engine after a successful posting: with replay switched on, the document
/// carries its stamp and its hash covers it. Off: the document is left exactly as it was.
pub(crate) fn stamp(cfg: &Config, req: &Request, ctx: &crate::periods::Context, d: &mut Document) -> Result<(), Rejection> {
    if !cfg.assurance.replay {
        return Ok(());
    }
    d.replay = Some(stamp_for(cfg, req, ctx).map_err(Rejection::Internal)?);
    d.hash = d.compute_hash()?;
    Ok(())
}
