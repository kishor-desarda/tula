> [!IMPORTANT]
> **tula is not an ERP. It is the engine of an ERP.** It is not a ready-made product that you install
> and start using: there are no screens, no database, no logins and no menus. Think of it as the engine
> of a car, not the car. You, or your developers, build the application around it, and tula makes sure
> every posting that application makes follows the accounting rules.

<p align="center">
  <img src="logo.svg" width="520" alt="tula: the open-source business kernel in Rust">
</p>

<p align="center">
  <b>The business kernel: an embeddable, headless engine for business operations, written in Rust.</b><br>
  Finance, procurement, inventory, manufacturing, sales, projects, assets, people and treasury,
  every one posted through one pure function that refuses anything that would break the books.
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1.100-b7410e?logo=rust">
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-2F4A3A">
  <img alt="Tests" src="https://img.shields.io/badge/tests-2%2C000%2B-8FA38A">
  <img alt="unsafe" src="https://img.shields.io/badge/unsafe-forbidden-B7AA94">
  <img alt="Offline build" src="https://img.shields.io/badge/build-offline%20%2F%20vendored-6B7F68">
</p>

---

## What is tula?

**tula** (Sanskrit *tulā*, "balance, scales") is a **business kernel**. An operating-system kernel
sits under every app and makes sure no program can corrupt memory. tula sits under every business
application in the same way and makes sure nothing can corrupt the books.

Every business event, whether a purchase order receipt, a production confirmation, a sales invoice, a
customer payment, a payroll result, a depreciation run, a lease remeasurement or a tax settlement, ends
up as an accounting document. tula is the layer that turns those events into documents **correctly**.
You give it the company configuration, the current state and a business request. It gives you back either a
**balanced, numbered, hashed document** or a **rejection that says exactly which rule would be broken**.

```text
post(config, state, request)  ->  Ok(Posting)  |  Err(Rejection)
```

It has no screens, no database and no workflow of its own. You build those, in any language and any
UI (web, mobile, desktop, chat, an AI agent), and tula keeps them honest.

### Who it is for

- **ERP and business-software developers** who want to build their own product, UI or vertical
  solution without re-learning (and re-breaking) decades of accounting rules.
- **Teams building on top of, or migrating away from, a large ERP** who need a clear, testable model
  of how business transactions should post.
- **Fintech and embedded-finance builders** who need a real double-entry ledger, not a table of balances.
- **AI-agent and LLM-tool developers** who need a guard-rail: an agent can propose any transaction,
  but only valid ones get posted.
- **Students, accountants and auditors** who want to read how enterprise accounting works, rule by
  rule, with tests as worked examples.

### A guide as much as a library

You can use tula without linking a single line of it. Its ~100 modules, ~2,000 tests and 50+ named
rejection reasons are a **reference for how each business process should hit the ledger**: what to
debit and credit, what to check first, what must never be allowed. Build your own system in any
language and use tula's tests as the specification your system has to match.

### Why a pure function?

| Property | What it means for you |
|---|---|
| **Deterministic** | No I/O, no clock, no randomness. The same input always gives the same document, so every posting can be replayed and audited. |
| **Safe by construction** | `post` takes the state by shared reference, so a rejected request *cannot* change anything (the Rust compiler guarantees it). Only the engine can create a posting, and `State::apply` refuses a document that was already applied or changed after posting (its hash no longer matches). |
| **Self-auditing** | `check::audit` re-derives every invariant from the documents alone; `assurance` adds replay proofs, close certificates and Merkle inclusion proofs. |
| **Rules as data** | Chart of accounts, account derivation, tax codes, payment terms, validations and substitutions are configuration (JSON), not code. |
| **Storage-agnostic** | Keep the state in memory, PostgreSQL, TigerBeetle or an event log. The engine doesn't care. |
| **Embeddable** | A Rust library, plus optional **Python bindings** (PyO3) that drive the engine with JSON. |
| **Hardened** | `#![forbid(unsafe_code)]`, no `unwrap`/`expect`/`panic`/unchecked indexing (enforced by clippy), about 2,000 tests, property tests and fuzzing. |

---

## The rules it protects

These are the accounting principles your application gets for free. A request that would break one is
rejected with a typed reason, before anything is written.

| Principle | How tula enforces it |
|---|---|
| **Double entry** | Every document balances to zero in document, company and group currency (`Unbalanced`, `RoundingTooLarge`). The whole ledger always sums to zero. |
| **Immutability** | Posted documents are never edited or deleted. Mistakes are corrected by reversal documents (`AlreadyReversed`, `CannotReverseReversal`, `ReversalBeforeOriginal`). Every document carries a SHA-256 hash of its content. |
| **Period cut-off** | Nothing posts into a closed financial or material period (`PeriodClosed`, `MaterialPeriodClosed`, `SpecialPeriodNotAllowed`). |
| **Legal numbering** | Gap-free document number series per year, checked by the auditor (`RangeExhausted`, `NumberTaken`). |
| **Chart-of-accounts discipline** | Unknown, blocked or wrong-kind accounts are refused; control accounts can only be posted automatically through their subledger (`AutomaticOnly`, `AccountBlocked`, `WrongAccountKind`). |
| **Subledger = general ledger** | Customer, vendor, stock and GR/IR balances are re-derived from the documents and must equal their control accounts. |
| **Inventory integrity** | No negative stock, no value left on zero quantity, receipts and invoices matched against the order (`InsufficientStock`, `NoOpenGoodsReceipt`, `GrBasedQuantityExceeded`). |
| **Currency correctness** | Known currencies, correct decimals, a valid rate for the date, deviation limits (`TooManyDecimals`, `NoRate`, `RateDeviation`). |
| **Open-item integrity** | An item can only be cleared if it is open, and every clearing nets to zero. |
| **Configuration as policy** | Required fields, allowed document types, payment terms, validations and substitutions come from configuration, and the engine applies them on every posting. |

`check::audit` re-checks all of this independently, from the documents alone, so you can run it in
your test suite or as a nightly check on production data.

---

## Use cases

- **Build an ERP or accounting product.** Use tula as the ledger and subledger core of a new ERP,
  vertical SaaS (manufacturing, distribution, real estate, NGOs) or small-business accounting app.
- **Modernise a legacy ERP.** Put a deterministic, testable posting engine behind an existing UI, or
  use it as a reference model to check postings when you migrate off a legacy system.
- **Accounting for AI agents and LLM tools.** Give an AI agent or copilot a tool that *cannot* post an
  unbalanced or invalid entry. The agent proposes a request, tula validates and posts it or explains
  the rejection. Deterministic output makes agent actions auditable and replayable.
- **Embedded finance and fintech.** Add double-entry bookkeeping, multi-currency ledgers, payment
  runs, bank-statement reconciliation and withholding tax to a payments, lending or marketplace platform.
- **Manufacturing and inventory systems.** Value stock (moving average, standard, FIFO, LIFO,
  periodic weighted average, specific identification), post goods movements, production orders,
  subcontracting, quality inspection and physical inventory from a MES, WMS or MRP system.
- **Simulation, planning and what-if analysis.** Because posting is pure, you can run "what would
  this do to the books?" scenarios on a copy of the state with no side effects.
- **Audit, assurance and compliance tooling.** Re-verify a ledger independently, produce period-close
  certificates and cryptographic inclusion proofs, and run statutory checks (GST, TDS/TCS, Schedule
  III, CARO, MSME).
- **Group and multi-entity finance.** Inter-company transactions, in-house cash, and consolidation
  across companies in several currencies.
- **Teaching and research.** A complete, readable, test-backed model of how enterprise accounting
  really works, from GR/IR clearing to IFRS 16 and Ind AS 115.
- **Localisation.** Write a compliance pack for your country on the `Localization` hook without
  touching the kernel (India and US packs included).

---

## Quick start

All dependencies are vendored in `vendor/` and `.cargo/config.toml` points Cargo at them, so the build
needs **no network**.

```bash
cargo build --workspace --release --offline
cargo test  --workspace --offline          # about 2,000 tests; the build takes a while
cargo run   --example demo --offline        # a walk-through of receipts, issues, invoices, rejections
cargo run   --example bench --release --offline
```

Toolchain: see `rust-toolchain.toml` (Rust 1.100.1 with rustfmt and clippy).

### Using it from Rust

```rust
use ledger_kernel::{sample, Kernel};

let mut k = Kernel::new(sample::config());   // INR company, USD group currency, April-March year
match k.execute(&request) {                  // request: ledger_kernel::Request
    Ok(document)   => println!("posted {}", document.number),
    Err(rejection) => println!("rejected: {rejection:?}"),
}
ledger_kernel::check::audit(&k.config, &k.state)?;   // re-verify every invariant
```

Lower-level entry points: `post`, `post_with` (explicit period context), `post_localized`
(with a compliance pack), then `State::apply` to commit the result.

### What your application is responsible for

tula keeps the books correct; your application keeps them safe and available.

- **One writer per company.** `post` checks a request against the current state, so two
  postings computed in parallel from the same state can both pass and then conflict (for example
  over the next document number). Serialize postings per company: a lock, a queue or a single
  writer process.
- **Store before you apply.** Save the document returned by `post` in your database, then call
  `State::apply`. If storing fails, nothing was applied and the posting can simply be retried.
- **Recover by replay.** To rebuild the state after a restart, start from `State::default()` and
  call `State::apply_document_for(&config, document)` for each document in posting order.
  It checks the company, document number and hash before applying. Python replay uses the
  same checks. Run `check::audit` after recovery. A close certificate also requires a
  complete main-ledger posting order and matching company throughout.
- **Do not edit the state directly.** `State`'s fields are public so you can read and store them,
  but changing them bypasses every rule. Change the books only through `post` and `apply`; the
  auditor reports anything else.

### Using it from Python

```bash
cargo build --features python --offline
```

The Python class exposes a two-phase commit, so your storage layer can reserve and commit before the
state moves: `prepare(request_json)` → (your database commits) → `apply_prepared()`, or
`discard_prepared()`. Also `replay(document_json)`, `audit()`, `document_count()` and
`random_request()` for testing.

---

## Architecture

```text
            ┌────────────── your application (UI, API, AI agent, batch jobs) ──────────────┐
            │                                                                              │
 request ──►│  engine::post(config, &state, request) ──► Posting ──► State::apply(posting) │──► document
            │          │                    ▲                                              │    (balanced,
            │          ▼                    │                                              │     numbered,
            │   locale::Localization   check::audit / assurance (replay, close, quantity) │     SHA-256 hashed)
            │   (compliance packs)                                                         │
            └──────────────────────────────────────────────────────────────────────────────┘
                         storage of your choice: memory · PostgreSQL · TigerBeetle · event log
```

| Piece | Role |
|---|---|
| `model` | Configuration (rules as data), the 42 request kinds, documents and rejections. |
| `engine` | The posting engine: currency translation, fiscal calendar, account derivation, rounding, numbering, hashing. |
| `state` | In-memory ledger state (balances, stock, open items, turnover) and the `Kernel` convenience wrapper. |
| `check` | Independent auditor: re-derives every total and invariant from the documents. |
| `assurance` | Replay verification of request → document, period-close certificates with Merkle roots and inclusion proofs, quantity proofs. |
| `rules` | Customer validations and substitutions as JSON data, evaluated by a small interpreter. |
| `locale` / `read` | Extension point and read-only views for compliance packs and reports. |
| `periods` / `calendar` | Period control per account range and closing group, special periods, material period, factory calendars. |
| `sim` / `sample` | Deterministic random request generator (incl. deliberately bad requests) and a sample company. |

---

## Functional coverage

tula spans the operational and financial processes of a typical manufacturing, trading or services
business. Each area below is a
module (or group of modules) in `src/`.

### General ledger and financial accounting
- **Double entry in three currencies**: document, company (local) and group currency, with exchange-rate types and translation.
- **General ledger** (`gl`): accruals and reversals, recurring entries, templates and assignment models, parked documents with approval, document change, G/L open-item clearing, account statements.
- **Period control** (`periods`): open/close per period kind and account range, two intervals, closing-team groups, special periods.
- **Period end** (`closing`): foreign-currency valuation with auto-reversal, balance carry-forward; `fx_dims` values by profit centre, segment and hedged rate.
- **Accrual objects** (`accrual_objects`): contracts spread straight-line or by weight plan with periodic delta runs.
- **Encumbrance and budgetary control** (`encumbrance`): budgets, commitments, availability control on any ledger account.
- **Ledger dimensions** (`dims`): cost centres, profit centres, segments, online balance splitting with zero-balancing, allocations, parallel ledgers.
- **Validation and substitution rules** (`rules`): company-specific checks and automatic field fills as data.

### Accounts payable and receivable
- **Open items and clearing** (`clearing`, `settle`): payment, offset, residual, partial and on-account clearing, payment blocks, clearing reset.
- **Payment terms** (`terms`, `installments`, `net_discount`): baseline dates, discount tiers, installments, net method for cash discount.
- **Partners** (`partners`): head office and branches, customer/vendor netting, alternative payee, one-time accounts, posting and payment blocks, duplicate-invoice check.
- **Payment run** (`payments`) supports payment proposals, automatic release of blocked invoices,
  automatic clearing and the MSME vendor-terms rule (`banking`). Proposal approval uses company
  currency at submission. Edits recalculate discounts and withholding for the remaining items.
  Use `payment_medium` with an empty document list for previews. For bank output use
  `posted_payment_medium` with the posted documents in proposal order and the same configuration.
  It checks the cleared items, recipient and actual bank movement. The host remains responsible
  for protecting master bank details and preventing repeat dispatch.
- **Banking** (`bank`, `banking`, `cheques`, `cash`): bank-statement interpretation and reconciliation, house banks, cheque register (lots, voids, encashment), cash journals.
- **Bills of exchange** (`bills`), **special-ledger transactions** (`special`): down payments, noted items, guarantees, doubtful receivables, individual value adjustments.
- **Collections** (`dunning`, `interest`, `credit`, `dispute`, `deductions`): dunning procedures and levels, interest on arrears, credit checks, dispute cases, customer deductions and claims.
- **Partner reports** (`partner_reports`, `reports`): payment history, balance confirmations, open/cleared line-item reports with ageing and valuation.

### Tax
- **Tax engine** (`tax`): tax codes, calculation, tax items, plausibility checks; `tax_jurisdiction` with an external-engine hook; `request_tax` for down-payment requests; `tax_gaps` for deferred and expected input tax.
- **GST (India)** (`tax_gst`): place-of-supply determination, GSTIN checks, returns with form boxes, settlement with the legal set-off order, deferred tax transfer, 180-day reversal; `tax_pay` for payment to the authority with interest.
- **Withholding tax** (`withholding`): TDS and TCS, thresholds with accumulation and catch-up, lower-deduction certificates, grossing up, surcharge and cess.
- **Income tax** (`income_tax`): the company's current and deferred tax, rates by validity, country-neutral.

### Materials management and inventory
- **Inventory valuation** (`valuation`, `valuation_run`): moving average, standard price, FIFO, LIFO layers and reserve, periodic weighted average, specific identification; price-control change, lowest-value write-downs, retroactive revaluation.
- **Purchasing** (`purchasing`, `pricing_bases`): price determination from price records with scales, discounts and surcharges; pricing by weight, volume, distance.
- **Goods receipt and invoice verification** (`po_receipt`, `po_invoice`, `logistics`, `receipt_value`): three-way match, delivery costs, credit memos, subsequent debits and credits, invoice reduction, tolerances, content-based value correction.
- **GR/IR** (`materials_grir`, `materials_regroup`): GR/IR maintenance and key-date regrouping with expected input tax and FX valuation.
- **Goods movements** (`materials`, `stock_types`, `stock_transfer`, `materials_assign`): movement types, storage locations and stock types, plant-to-plant and transit transfers, account-assigned consumption.
- **Special stocks** (`special_stock`, `materials_empties`, `materials_nonval`, `object_procurement`): consignment, pipeline, returnable packaging, subcontracting, tied empties, non-valuated materials, sales-order and project stock.
- **Physical inventory** (`phys_inventory`): count documents, recounts, tolerance-based difference posting, cycle counting; `materials_class`, `materials_ext` for valuation-class changes and further extensions.

### Sales, revenue and service
- **Sales and distribution** (`sales`): pricing and sales account derivation, orders, deliveries, billing (invoices, credit/debit memos, returns, pro forma, cancellations, cash and card sales).
- **Revenue recognition** (`revenue`): Ind AS 115 / IFRS 15 contracts with performance obligations, standalone selling prices and transaction-price allocation.
- **Customer service and warranty** (`service`): serial numbers, warranty provisions (Ind AS 37), service orders and contracts.
- **Third-party settlement** (`commerce`): freight cost documents and other settlement documents.

### Controlling, production and projects
- **Controlling** (`controlling`): cost types and cost objects, internal orders, project elements, budget availability, settlement, production orders, overhead, variances.
- **Production planning** (`planning`): materials, BOMs, work centres, routings, MRP run and planned orders.
- **Projects** (`projects`), **investment programmes** (`programme`): project definitions, statuses, budgets, commitments, capital projects.
- **Plant maintenance** (`maint`) and **quality management** (`quality`): maintenance orders, inspection lots, inspection decisions, vendor complaints.

### Assets, leases and real estate
- **Fixed assets** (`assets`): asset register, depreciation calculation and runs, CWIP, year close, reports.
- **Leases** (`lease`): Ind AS 116 / IFRS 16 lessee right-of-use accounting with exemptions, remeasurement, modification, termination; lessor operating and finance leases.
- **Real estate** (`property`): letting of rental units, investment property (IAS 40), assets held for sale (IFRS 5).

### People, grants and expenses
- **Payroll posting** (`payroll`): posts the results of an external payroll by wage type and cost assignment.
- **Employee benefits** (`benefits`): benefit plans and share-based payment.
- **Employee expenses** (`expenses`): advances, claims, allowances, corporate cards, recovery.
- **Grants** (`grants`): grants received (IAS 20) and grants given, from award to close-out.

### Treasury and group
- **Treasury** (`treasury`): loans at amortised cost (effective interest), fixed deposits, cash credit and overdraft, FX forwards and options with hedge accounting.
- **Group and inter-company** (`group`), **in-house cash** (`inhouse`), **consolidation** (`consol`): linked inter-company documents, an in-house bank for the group, and a pure consolidation layer.
- **Foreign trade** (`trade`): bills of entry, customs valuation and duties, export and import licences, FEMA realisation.

### Controls, reporting and compliance
- **Internal controls** (`controls`): users, roles, release strategies, sensitive fields, separation of duties, audit trail.
- **Indian statutory reporting** (`statutory`): GST and e-invoice data, TDS returns, Schedule III statements, CARO, fixed-asset schedules, MSME disclosures.
- **Compliance packs** (`compliance/`): `ledger-compliance-india` (Income-tax Act 2025 numbering, SEZ zone procurement, export write-off, CSR) and a US pack (sales and use tax).

---

## Project layout

```text
src/            the kernel: ~100 modules, one per business area
compliance/     country packs (india, us) on the Localization hook
tests/          ~250 integration-test files, property tests, invariant tests
examples/       demo.rs (walk-through), bench.rs (engine-only throughput)
fuzz/           cargo-fuzz targets for config, request and statement parsing
vendor/         all third-party crates, for fully offline builds
```

Tests run with `cargo test` or `cargo nextest` (profiles in `.config/nextest.toml`). Fuzzing needs
`cargo-fuzz` and a nightly toolchain.

---

## FAQ

**Is tula a full ERP?** No. It is the accounting engine an ERP is built on. There is no UI,
database or user management: you bring those.

**Which accounting standards does it follow?** It is built around Indian Accounting Standards
(Ind AS), which are converged with IFRS: for example Ind AS 115 / IFRS 15, Ind AS 116 / IFRS 16, IAS 20,
IAS 37, IAS 40 and IFRS 5. Country rules are kept in compliance packs. It has not been certified by
any standard-setter or audit firm: see the disclaimer below.

**Can an AI agent use it safely?** Yes, that is a design goal. The engine refuses any request that
would break an invariant (an unbalanced entry, a closed period, negative stock, a blocked partner)
and says why, so a model can retry with a fix instead of corrupting the books.

**Does it need a database?** No. State is an in-memory value you load and persist however you like.
The Python binding shows a two-phase commit pattern for real storage.

---

## Keywords

business kernel · business operations engine · business rules engine · ERP framework · ERP backend ·
accounting engine · ERP engine · headless ERP · open-source ERP core · double-entry bookkeeping ·
general ledger · subledger · posting engine · Rust accounting library · inventory valuation · FIFO ·
LIFO · moving average · cost accounting · controlling · accounts payable · accounts receivable ·
GST · TDS · VAT · sales tax · IFRS 15 · IFRS 16 · Ind AS · fixed assets · depreciation · lease
accounting · revenue recognition · consolidation · treasury · multi-currency · deterministic ·
event sourcing · audit trail · fintech · embedded finance · AI agent tools · LLM tool calling

---

## Contributing

Bug reports, accounting questions, worked examples and code are all welcome. Read
[CONTRIBUTING.md](CONTRIBUTING.md) for setup, the rules every change must keep and the checks to run,
and the [Code of Conduct](CODE_OF_CONDUCT.md). Report security problems privately as described in
[SECURITY.md](SECURITY.md).

---

## Licence

Apache-2.0, see [`LICENSE`](LICENSE). Third-party crates in `vendor/` keep their own licences (all
permissive: MIT, Apache-2.0, BSD and similar).

Created by Kishor Desarda as a personal project, in a personal capacity. The code was written
largely with AI coding agents under his direction.

---

## Disclaimer

**Independent project.** tula is an independent, personal open-source project. It is not affiliated
with, endorsed by, sponsored by or derived from the products of any ERP or software vendor, or of any
employer of the author. It contains no proprietary source code, database schemas, documentation or
other confidential material of any vendor.

**Trademarks.** Any product names, company names or trademarks mentioned in this repository, its
issues or its discussions belong to their respective owners. They are used only to describe
compatibility or general industry practice, and their use does not imply any association or
endorsement.

**How it was built.** The design follows publicly available accounting standards (Ind AS, IFRS),
published tax law and general, widely documented business and accounting practice. Common industry
terms such as general ledger, GR/IR, dunning or work breakdown structure are used in their ordinary
meaning. Much of the code was written with AI coding assistants under the author's direction and
then reviewed and tested. If you believe any part of this repository infringes your rights, please
open an issue and it will be looked at and, where justified, removed promptly.

**Not professional advice.** tula is software, not accounting, tax, audit or legal advice. Tax rates,
thresholds and statutory rules change; the rules here may be incomplete, out of date or wrong for your
jurisdiction or business. Before relying on it for statutory books, tax filings or financial
statements, have the configuration and results reviewed by a qualified professional.

**No warranty.** As stated in the Apache-2.0 licence, the software is provided "as is", without
warranties or conditions of any kind, and the author is not liable for any loss arising from its use.
