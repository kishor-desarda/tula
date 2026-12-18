# Contributing to tula

Thank you for helping. tula is a business kernel: other people build accounting and ERP software on
top of it and trust it not to break accounting rules. Contributions are judged first on whether they
keep that promise, then on everything else.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Ways to help

- **Report a bug.** Open an issue with the bug template. A failing request (the JSON or Rust that
  builds it) and the result you expected are the most useful things you can give.
- **Question a result.** If a posting looks wrong to you as an accountant, open an issue even if you
  cannot point at the code. Say which standard or rule you rely on (Ind AS, IFRS, a tax provision).
- **Propose a feature.** Open an issue with the feature template before writing a large change, so
  the design can be agreed first.
- **Improve tests and docs.** Worked examples with hand-computed numbers are always welcome.
- **Security problems** go through the private channel in [SECURITY.md](SECURITY.md), never a public
  issue.

## Setting up

```bash
git clone https://github.com/kishor-desarda/tula.git
cd tula
cargo build --workspace --offline
cargo test  --workspace --offline
```

- **Toolchain:** `rust-toolchain.toml` pins the Rust version, with rustfmt and clippy. rustup picks
  it up automatically.
- **No network needed:** all dependencies are vendored in `vendor/`, and `.cargo/config.toml` points
  Cargo at them.
- **Build time:** the first build of the roughly 120 test programs takes several minutes. After that,
  rebuilds are incremental.
- **Python bindings:** build with `--features python`.

## Rules for code changes

These rules protect what the kernel guarantees. A pull request that breaks one will not be merged.

1. **Posting stays a pure function.** `post(config, state, request)` does no I/O and reads no clock or
   randomness, and a rejected request changes nothing. `State::apply` is the only way to change state.
2. **Every rule is a typed rejection.** A request that would break a principle is refused with a
   specific `Rejection` variant, before anything is written. No silent fallbacks, no "best effort"
   postings.
3. **No panics.** The crate uses `#![forbid(unsafe_code)]`, and clippy denies `unwrap`, `expect`,
   `panic!` and unchecked indexing. Hostile input must be refused, never crash.
4. **The auditor must still agree.** `check::audit` re-derives every invariant from the documents
   alone. If your change adds state, teach the auditor to check it.
5. **Configuration over code.** Company-specific behaviour (accounts, codes, terms, rates) belongs in
   configuration, not in `if` statements.
6. **Statutory rules belong in compliance packs.** Country rules go in `compliance/<country>`
   through the localization hook. The kernel never depends on a pack.

## Tests

- **Every behaviour change needs a test.** Put it next to the area it changes (for example
  `tests/materials_*.rs` or `tests/tax_*.rs`).
- **Work the numbers out by hand.** Write the expected amounts as literals, with a comment showing how
  you got them. Never copy the engine's output into the assertion.
- **Show the rejection too.** For a new rule, test both the accepted posting and the refused one.
- **Long robustness runs are on demand.** The `*_nightly_only` tests run many long random sequences
  and only start when you ask for them:

  ```bash
  TULA_NIGHTLY=1 cargo test --workspace --offline --profile ci
  ```

  Some of them currently fail on known inventory-valuation issues that are still being fixed.
  The Nightly workflow runs them every night on `main`, allowed to fail until they pass.
- **Changing an existing expected number needs a reason.** If you change or remove expected
  amounts in an existing test, add a line `Test change: <why the old numbers were wrong>` to the
  pull request description. A PR check asks for it.

## Picking an issue

- Comment `/claim` on an issue to take it; the bot assigns it to you. Comment `/unclaim` to give it
  back. An open pull request that says `Closes #N` claims issue N for its author within a day.
- Claims with no activity for 30 days and no open pull request are released automatically.
- One pull request per issue: a PR check flags a second open pull request for the same issue.
- New issues are labelled by area from the issue form. Bug reports without a way to reproduce get
  `needs-info`, which comes off when the reporter replies; unanswered ones close after 14 days.

## Before you open a pull request

Run the same checks as CI:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --offline -- -D warnings
cargo test --workspace --offline --profile ci
```

Then:

- Keep one topic per pull request, and explain the accounting reason for the change, not only the
  code change.
- Update the README's functional coverage if you add or change a capability.
- Fill in the pull request template.

## Updating dependencies

Dependencies are vendored, so updating one takes two steps:

```bash
cargo update -p <crate>          # needs network access
cargo vendor vendor > /dev/null  # refreshes vendor/ to match Cargo.lock
cargo test --workspace --offline
```

Commit `Cargo.lock` and `vendor/` together. Only add a new dependency if there is no reasonable way
without it, and only with a licence compatible with Apache-2.0.

`deny.toml` lists the allowed licences and sources, and the Dependencies workflow checks every
dependency against it and against known security advisories, nightly and whenever a manifest or
the lockfile changes. Run the same check locally with `cargo deny check`
([cargo-deny](https://github.com/EmbarkStudios/cargo-deny)).

## Original work only

Contributions must be your own work, based on public standards, published law and general business
practice. Do not contribute code, schemas, documentation, configuration, test data or screenshots
taken from proprietary ERP or accounting products, or from an employer, client or anyone else without
the right to share them. Use plain, descriptive names, not a vendor's internal codes or terms.

## Licence

tula is licensed under Apache-2.0. As section 5 of the licence states, any contribution you submit is
licensed under the same terms, without extra conditions.
