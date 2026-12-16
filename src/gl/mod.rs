//! General-ledger extension (the general-ledger spec, packages 1-7 and 11): accruals and reversal
//! completeness, recurring entries, templates and assignment models, parked documents with
//! approval, document change, currency completeness, G/L open-item clearing, statements,
//! regrouping, controls and fiscal-year variants.
//!
//! Everything stays pure: requests become drafts that the engine's `finish` checks, numbers
//! and hashes. Records without value (parking, templates, field changes, clearing resets)
//! are value-less documents in the change series, so the state is still re-derived from the
//! documents alone (`audit`).

pub mod asset_entry;
pub mod audit;
pub mod avg_balance;
pub mod changes;
pub mod controls;
pub mod currency;
pub mod entry;
pub mod extra_currency;
pub mod fiscal;
pub mod glclear;
pub mod inflation;
pub mod material_entry;
pub mod model;
pub mod numbering;
pub mod parking;
pub mod regroup;
pub mod runs;
pub mod session;
pub mod state;
pub mod statements;
pub mod templates;

use crate::engine::Draft;
use crate::model::*;
use crate::periods::Context;
use crate::state::State;
use model::GlRequest;

type R<T> = Result<T, Rejection>;

pub(crate) fn draft(cfg: &Config, st: &State, r: &GlRequest, ctx: &Context) -> R<Draft> {
    match r {
        GlRequest::Entry(e) => entry::entry(cfg, st, e),
        GlRequest::ReverseInto(r) => entry::reverse_into(cfg, st, r),
        GlRequest::ResetClearing(r) => glclear::reset_clearing(cfg, st, r),
        GlRequest::Park(p) => parking::park(cfg, st, p, ctx, false),
        GlRequest::ChangeParked(p) => parking::park(cfg, st, p, ctx, true),
        GlRequest::CompleteParked(a) => parking::complete(cfg, st, a, ctx),
        GlRequest::ReleaseParked(a) => parking::release(cfg, st, a, ctx),
        GlRequest::PostParked(p) => parking::post_parked(cfg, st, p),
        GlRequest::DeleteParked(a) => parking::delete(cfg, st, a, ctx),
        GlRequest::SaveTemplate(t) => templates::save(cfg, st, t, ctx),
        GlRequest::DeleteTemplate(a) => templates::delete(cfg, st, a, ctx),
        GlRequest::ChangeFields(c) => changes::change_fields(cfg, st, c, ctx),
        GlRequest::Clear(c) => glclear::gl_clear(cfg, st, c),
        GlRequest::Translation(t) => currency::translation(cfg, st, t),
        GlRequest::Regroup(r) => regroup::regroup(cfg, st, r),
        GlRequest::MaterialEntry(r) => material_entry::material_entry(cfg, st, r),
        GlRequest::Inflation(r) => inflation::inflation(cfg, st, r),
        GlRequest::AssetEntry(r) => asset_entry::asset_entry(cfg, st, r),
    }
}

/// A value-less record in the change series (no lines, no open period needed).
pub(crate) fn event_draft(cfg: &Config, date: Date, text: String, event: model::GlEvent) -> Draft {
    Draft {
        doc_type: DOC_CHANGE.to_string(),
        date,
        currency: cfg.local_currency.clone(),
        text,
        event: true,
        ext: model::DocExt { event: Some(event), ..Default::default() },
        ..Draft::default()
    }
}

/// The user from the caller's context; records of people's actions need one.
pub(crate) fn user(ctx: &Context) -> R<String> {
    ctx.user.clone().filter(|u| !u.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "user" })
}
