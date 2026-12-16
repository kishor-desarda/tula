//! Ledger kernel: a small, pure posting engine.
//!
//! * `engine::post` turns (configuration, current state, request) into a balanced, numbered,
//!   hashed document - or a rejection with a reason. It takes the state by shared reference,
//!   so a rejected request cannot change anything (the compiler guarantees it).
//! * `State::apply` is the only way state changes, and it only accepts a successful posting.
//! * `check::audit` re-verifies every invariant from the documents alone.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

pub mod accrual_objects;
pub mod assets;
pub mod assurance;
pub mod bank;
pub mod banking;
pub mod benefits;
pub mod bills;
pub mod calendar;
pub mod cash;
pub mod check;
pub mod cheques;
pub mod clearing;
pub mod closing;
pub mod controlling;
pub mod commerce;
pub mod consol;
pub mod controls;
pub mod credit;
pub mod deductions;
pub mod dims;
pub mod dispute;
pub mod dunning;
pub mod encumbrance;
pub mod engine;
pub mod expenses;
pub mod fx_dims;
pub mod gl;
pub mod grants;
pub mod group;
pub mod income_tax;
pub mod inhouse;
pub mod installments;
pub mod interest;
pub(crate) mod invoice_reversal;
pub mod items;
pub mod lease;
pub mod locale;
pub mod logistics;
pub mod maint;
pub mod materials;
pub mod materials_assign;
pub mod materials_class;
pub mod materials_empties;
pub mod materials_grir;
pub mod materials_nonval;
pub mod materials_regroup;
pub mod inventory_state;
pub mod materials_ext;
pub mod model;
pub mod net_discount;
pub mod object_procurement;
pub mod partner_reports;
pub mod partners;
pub mod payments;
pub mod payroll;
pub mod periods;
pub mod phys_inventory;
pub mod planning;
pub mod po_invoice;
pub mod po_receipt;
pub mod pricing_bases;
pub mod programme;
pub mod property;
pub mod projects;
pub mod purchasing;
#[cfg(feature = "python")]
mod py;
pub mod quality;
pub mod read;
pub mod receipt_value;
pub mod reports;
pub mod request_tax;
pub mod revenue;
pub mod rules;
pub mod sales;
pub mod sample;
pub mod service;
pub mod settle;
pub mod sim;
pub mod special;
pub mod special_stock;
pub mod state;
pub mod statutory;
pub mod stock_transfer;
pub mod stock_types;
pub mod tax;
pub mod tax_gaps;
pub mod tax_gst;
pub mod tax_jurisdiction;
pub mod tax_pay;
pub mod terms;
pub mod trade;
pub mod treasury;
pub mod valuation;
pub mod valuation_run;
pub mod withholding;

pub use assurance::{close, quantity, replay};
pub use engine::{post, post_localized, post_localized_with, post_with, Posting};
pub use model::*;
pub use periods::Context;
pub use state::{Balance, ClearedKey, DailyTotals, FxRunKey, Kernel, OpenReceipt, State, StockBalance, Turnover};
