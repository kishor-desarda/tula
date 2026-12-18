//! In-memory state. Changes only through `apply`, which only accepts a successful posting.

use crate::engine::Posting;
use crate::model::*;
use rust_decimal::Decimal;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StockBalance {
    pub quantity: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

/// Goods received but not yet invoiced, per purchase order. Negative when more was invoiced
/// than received (waiting for the goods).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenReceipt {
    /// Received so far (net of returns): quantity and value, for valuing returns and credit
    /// memos at the order's history.
    pub received_quantity: Decimal,
    pub received_doc: Decimal,
    pub received_local: Decimal,
    pub received_group: Decimal,
    /// Date of the last movement on the order (for GR/IR maintenance selection).
    pub last_date: Date,
    pub currency: String,
    pub material: String,
    pub plant: String,
    pub quantity: Decimal,
    pub doc: Decimal,
    pub local: Decimal,
    pub group: Decimal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Balance {
    pub local: Decimal,
    pub group: Decimal,
}

/// Debit and credit totals of an account in company currency. A negative posting reduces the
/// total of its own side instead of adding to the other side.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Turnover {
    pub debit: Decimal,
    pub credit: Decimal,
}

impl Turnover {
    pub fn add(&mut self, l: &Line) {
        let debit_side = (l.local > Decimal::ZERO || (l.local.is_zero() && l.doc > Decimal::ZERO)) != l.negative;
        if debit_side {
            self.debit += if l.negative { -l.local.abs() } else { l.local };
        } else {
            self.credit += if l.negative { -l.local.abs() } else { -l.local };
        }
    }
}

/// Account, document currency, clearing date.
pub type ClearedKey = (String, String, Date);
/// Reopened items only, in posting order. Each entry pairs the former clearing
/// (document, effective date) with the exclusive end date of that clearing.
pub type ClearingHistory = BTreeMap<ItemRef, Vec<((String, Date), Date)>>;
/// Method, account, currency, key date.
pub type FxRunKey = (String, String, String, Date);
/// Per account and document currency: per day the document, local and group totals.
pub type DailyTotals = BTreeMap<(String, String), BTreeMap<Date, (Decimal, Decimal, Decimal)>>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub turnover: BTreeMap<String, Turnover>,
    pub documents: BTreeMap<String, Document>,
    pub order: Vec<String>,
    pub counters: BTreeMap<(String, i32), u64>,
    pub stock: BTreeMap<(String, String), StockBalance>,
    pub open_receipts: BTreeMap<String, OpenReceipt>,
    pub balances: BTreeMap<String, Balance>,
    pub reversed: BTreeSet<String>,
    /// Open items (customer, vendor, open-item G/L lines not yet cleared).
    pub open: BTreeSet<ItemRef>,
    /// Cleared items: clearing document and clearing date.
    pub cleared: BTreeMap<ItemRef, (String, Date)>,
    pub clearing_history: ClearingHistory,
    /// Current payment blocks of items (initial blocks, then change documents).
    pub blocks: BTreeMap<ItemRef, Vec<BlockReason>>,
    /// Baseline dates changed after posting (block release with baseline shift).
    pub baselines: BTreeMap<ItemRef, Date>,
    /// Prices set by price changes, per (material, plant).
    pub prices: BTreeMap<(String, String), Decimal>,
    /// Index: open items per account and document currency.
    pub open_by_account: BTreeMap<(String, String), BTreeSet<ItemRef>>,
    /// Index: cleared items per account, document currency and clearing date (items open at
    /// a past key date).
    pub cleared_on: BTreeMap<ClearedKey, BTreeSet<ItemRef>>,
    /// Index: daily totals (document, local, group currency) per account and document currency.
    pub daily: DailyTotals,
    /// Index: latest valuation document (not a reversal) by method, account, currency and key date.
    pub fx_runs: BTreeMap<FxRunKey, String>,
    /// Older runs that were still active when a later valuation was posted for the same key.
    pub fx_overlapping_runs: BTreeMap<FxRunKey, Vec<String>>,
    /// Index: valuation differences per item, by document date.
    pub fx_items: BTreeMap<ItemRef, Vec<(Date, Decimal, Decimal)>>,
    /// Cheque register (issued, voided, post-dated and deposited cheques).
    pub register: crate::cheques::Register,
    /// Payables/receivables records: item data changes, dunning levels, interest runs, bill
    /// usage (derived from the documents' records).
    pub apar: crate::items::AparState,
    /// Tax indexes (reported marks, e-invoice, withholding accumulation, ...) re-derived from
    /// documents by the tax module.
    pub tax: crate::tax::TaxState,
    /// Sales: ordered, delivered, billed, held, scheduled, accrued (from `Document.sales`).
    pub sales: crate::sales::SalesState,
    /// General-ledger records derived from the documents: parked documents, templates and
    /// recurring runs, field changes (general ledger).
    pub gl: crate::gl::state::GlState,
    /// Orders, order lines, receipts, stock buckets, delivery costs, parked invoices.
    pub logistics: crate::logistics::LogisticsState,
    /// Revenue contracts (from `Document.revenue`).
    pub contracts: crate::revenue::ContractsState,
    /// Warranty, service orders and claims (from `Document.service`).
    pub service: crate::service::ServiceState,
    /// Approvals, submissions, created objects, unconfirmed sensitive changes (controls).
    pub controls: crate::controls::ControlsState,
    /// Inspection lots, certificates, notifications (from `Document.quality`).
    pub quality: crate::quality::QualityState,
    /// Maintenance orders, installations, component and confirmation totals (from
    /// `Document.maint`).
    pub maint: crate::maint::MaintState,
    /// Index: asset register values per asset (re-derived by the audit).
    pub asset_entries: BTreeMap<String, Vec<crate::assets::Entry>>,
    /// Index: depreciation run documents in posting order.
    pub asset_runs: Vec<String>,
    /// Index: open asset purchase-order receipts not yet invoiced.
    pub asset_grir: BTreeMap<String, crate::assets::GrirBalance>,
    pub planning: crate::planning::PlanningState,
    /// Controlling: cost-object values, statuses, settlements, production orders, WIP,
    /// project result valuation (from `Document.controlling`).
    pub controlling: crate::controlling::ControllingState,
    /// Project system: budgets, user statuses, requisitions, confirmations (from `Document.projects`).
    pub projects: crate::projects::ProjectsState,
    /// Treasury instruments and their ledger balances (from `Document.treasury`).
    pub treasury: crate::treasury::TreasuryState,
    /// Lease register (from `Document.lease`).
    pub lease: crate::lease::LeaseState,
    /// Real-estate register (from `Document.property`).
    pub property: crate::property::PropertyState,
    /// Payroll register: posted amounts per payroll period (from `Document.payroll`).
    pub payroll: crate::payroll::PayrollState,
    /// Employee benefit plans' events and share-based payment grants (from `Document.benefits`).
    pub benefits: crate::benefits::BenefitsState,
    /// Grants register: awards received and grants given (from `Document.grants`).
    pub grants: crate::grants::GrantsState,
    /// Employee-expense claims and card transactions (from `Document.expenses`).
    pub expenses: crate::expenses::ExpenseState,
    /// Budgets, encumbrances and actual consumption per account and dimensions (from
    /// `Document.encumbrance` and the lines).
    pub encumbrance: crate::encumbrance::EncState,
    /// Balances per account, profit centre and segment (ledger dimensions).
    pub dims: crate::dims::state::DimState,
    /// Cost layers of FIFO and LIFO materials (from `Document.materials`).
    pub cost_layers: crate::materials_ext::layers::LayerState,
}

impl State {
    pub fn balance(&self, account: &str) -> Balance {
        self.balances.get(account).copied().unwrap_or_default()
    }

    /// Current payment blocks of an item.
    pub fn blocks_of(&self, r: &ItemRef) -> &[BlockReason] {
        self.blocks.get(r).map_or(&[], Vec::as_slice)
    }

    pub fn stock_of(&self, material: &str, plant: &str) -> StockBalance {
        self.stock.get(&(material.to_string(), plant.to_string())).cloned().unwrap_or_default()
    }

    /// Apply a posting returned by `post`. Refused, with the state unchanged, if the document was
    /// already applied or was altered after posting (its hash no longer matches its content).
    pub fn apply(&mut self, p: Posting) -> Result<(), Rejection> {
        self.apply_document(p.document)
    }

    /// Restore a document into the configured company, checking identity before any mutation.
    pub fn apply_document_for(&mut self, cfg: &Config, d: Document) -> Result<(), Rejection> {
        if d.company != cfg.company {
            return Err(Rejection::WrongCompany { expected: cfg.company.clone(), actual: d.company });
        }
        self.apply_document(d)
    }

    /// Apply a stored document whose company the caller has already checked.
    /// Refused, with the state unchanged, if a document with the same number was already applied
    /// or the document's hash does not match its content.
    pub fn apply_document(&mut self, d: Document) -> Result<(), Rejection> {
        if self.has_document(&d.number) {
            return Err(Rejection::AlreadyApplied(d.number));
        }
        if !d.verify() {
            return Err(Rejection::DocumentAltered(d.number));
        }
        self.apply_trusted(d);
        Ok(())
    }

    /// Whether a document with this number is part of the state (main or other ledgers).
    pub fn has_document(&self, number: &str) -> bool {
        self.documents.contains_key(number) || self.dims.ledger_docs.contains_key(number)
    }

    /// Apply a document the kernel itself derived or already checked, without the duplicate and
    /// hash checks of `apply_document` (views and rebuilt copies of the kernel's own state).
    pub(crate) fn apply_trusted(&mut self, d: Document) {
        // A document of other ledgers only is numbered but kept outside the main ledger.
        if !crate::dims::in_leading(&d) {
            if let Some(k) = d.counter_key() {
                let c = self.counters.entry(k).or_default();
                *c = c.saturating_add(d.counter_step());
            }
            self.dims.keep(self.order.len(), d);
            return;
        }
        if let Some(k) = d.counter_key() {
            let c = self.counters.entry(k).or_default();
            *c = c.saturating_add(d.counter_step());
        }
        for l in &d.lines {
            if l.open_item {
                let r = ItemRef { document: d.number.clone(), line: l.no };
                if !l.payment_block.is_empty() {
                    self.blocks.insert(r.clone(), l.payment_block.clone());
                }
                self.open_by_account.entry((l.account.clone(), d.line_currency(l).to_string())).or_default().insert(r.clone());
                self.open.insert(r);
            }
            let b = self.balances.entry(l.account.clone()).or_default();
            b.local += l.local;
            b.group += l.group;
            let t = self.daily.entry((l.account.clone(), d.line_currency(l).to_string())).or_default().entry(d.date).or_default();
            t.0 += l.doc;
            t.1 += l.local;
            t.2 += l.group;
            self.turnover.entry(l.account.clone()).or_default().add(l);
        }
        for s in &d.stock {
            let e = self.stock.entry((s.material.clone(), s.plant.clone())).or_default();
            e.quantity += s.quantity;
            e.local += s.local;
            e.group += s.group;
        }
        for g in &d.grir {
            let e = self.open_receipts.entry(g.po.clone()).or_insert_with(|| OpenReceipt {
                received_quantity: Decimal::ZERO,
                received_doc: Decimal::ZERO,
                received_local: Decimal::ZERO,
                received_group: Decimal::ZERO,
                last_date: d.date,
                currency: g.currency.clone(),
                material: g.material.clone(),
                plant: g.plant.clone(),
                quantity: Decimal::ZERO,
                doc: Decimal::ZERO,
                local: Decimal::ZERO,
                group: Decimal::ZERO,
            });
            if g.receipt {
                e.received_quantity += g.quantity;
                e.received_doc += g.doc;
                e.received_local += g.local;
                e.received_group += g.group;
            }
            e.last_date = e.last_date.max(d.date);
            e.quantity += g.quantity;
            e.doc += g.doc;
            e.local += g.local;
            e.group += g.group;
        }
        for p in &d.price_changes {
            self.prices.insert((p.material.clone(), p.plant.clone()), p.price);
        }
        for r in &d.reopens {
            let ac = item_account(&self.documents, &d, r);
            if let Some((by, on)) = self.cleared.remove(r) {
                if on < d.date {
                    self.clearing_history.entry(r.clone()).or_default().push(((by, on), d.date));
                }
                if let Some((a, c)) = &ac {
                    let k = (a.clone(), c.clone(), on);
                    if let Some(set) = self.cleared_on.get_mut(&k) {
                        set.remove(r);
                        if set.is_empty() {
                            self.cleared_on.remove(&k);
                        }
                    }
                }
            }
            if let Some(k) = ac {
                self.open_by_account.entry(k).or_default().insert(r.clone());
            }
            self.open.insert(r.clone());
        }
        let date = d.clearing_date.unwrap_or(d.date);
        for r in &d.clears {
            self.open.remove(r);
            self.cleared.insert(r.clone(), (d.number.clone(), date));
            if let Some((a, c)) = item_account(&self.documents, &d, r) {
                if let Some(set) = self.open_by_account.get_mut(&(a.clone(), c.clone())) {
                    set.remove(r);
                    if set.is_empty() {
                        self.open_by_account.remove(&(a.clone(), c.clone()));
                    }
                }
                self.cleared_on.entry((a, c, date)).or_default().insert(r.clone());
            }
        }
        for v in &d.fx_values {
            if d.reverses.is_none() {
                let key = (v.method.clone(), v.account.clone(), v.currency.clone(), v.key_date);
                if let Some(previous) = self.fx_runs.insert(key.clone(), d.number.clone()).filter(|n| n != &d.number && !self.reversed.contains(n)) {
                    self.fx_overlapping_runs.entry(key).or_default().push(previous);
                }
            }
            if let Some(i) = &v.item {
                self.fx_items.entry(i.clone()).or_default().push((d.date, v.diff_local, v.diff_group));
            }
        }
        for c in &d.changes {
            if c.payment_block.is_empty() {
                self.blocks.remove(&c.item);
            } else {
                self.blocks.insert(c.item.clone(), c.payment_block.clone());
            }
            if let Some(b) = c.baseline {
                self.baselines.insert(c.item.clone(), b);
            }
        }
        self.apar.apply(&self.documents, &d);
        if let Some(r) = &d.reverses {
            self.reversed.insert(r.clone());
        }
        self.register.apply(&d);
        self.tax.apply(&d);
        self.sales.apply(&d, &self.documents);
        self.gl.apply(&d);
        self.dims.apply(&d);
        crate::logistics::apply(&mut self.logistics, &d);
        self.contracts.apply(&d, &self.documents);
        self.service.apply(&d, &self.documents);
        self.controls.apply(&d);
        crate::quality::apply(&mut self.quality, &d);
        self.maint.apply(&d, &self.documents);
        self.planning.apply(&d, &self.documents);
        self.controlling.apply(&d, &self.documents);
        self.projects.apply(&d, &self.documents);
        self.treasury.apply(&d);
        self.lease.apply(&d);
        self.property.apply(&d);
        self.payroll.apply(&d, &self.documents);
        self.benefits.apply(&d);
        self.grants.apply(&d);
        self.expenses.apply(&d);
        self.cost_layers.apply(&d);
        self.encumbrance.apply(&d, &self.documents);
        self.order.push(d.number.clone());
        crate::assets::apply(self, &d);
        self.documents.insert(d.number.clone(), d);
    }
}

/// Account and document currency of an item (of a stored document or of `current`).
fn item_account(docs: &BTreeMap<String, Document>, current: &Document, r: &ItemRef) -> Option<(String, String)> {
    let d = if r.document == current.number { current } else { docs.get(&r.document)? };
    d.lines.iter().find(|l| l.no == r.line).map(|l| (l.account.clone(), d.line_currency(l).to_string()))
}

/// Configuration plus state; `execute` = post, then apply on success.
#[derive(Clone, Debug)]
pub struct Kernel {
    pub config: Config,
    pub state: State,
}

impl Kernel {
    pub fn new(config: Config) -> Self {
        Self { config, state: State::default() }
    }

    pub fn execute(&mut self, req: &Request) -> Result<Document, Rejection> {
        self.execute_with(req, &crate::periods::Context::default())
    }

    pub fn execute_with(&mut self, req: &Request, ctx: &crate::periods::Context) -> Result<Document, Rejection> {
        let p = crate::engine::post_with(&self.config, &self.state, req, ctx)?;
        let d = p.document.clone();
        self.state.apply(p)?;
        Ok(d)
    }
}
