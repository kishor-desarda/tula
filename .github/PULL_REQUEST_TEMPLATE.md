## What this changes

<!-- The business or accounting reason first, then the code change. Link the issue: "Closes #123". -->

## Accounting check

<!-- Which rules does this touch (double entry, period cut-off, numbering, subledger = ledger, ...)?
     How do you know they still hold? -->

<!-- If you change or remove expected numbers in existing tests, explain why on its own line:
Test change: <why the old numbers were wrong>
-->

## Checklist

- [ ] Tests cover the change, with expected amounts worked out by hand.
- [ ] A new rule is tested both ways: the accepted posting and the typed rejection.
- [ ] `check::audit` still verifies everything the change adds.
- [ ] `cargo fmt --all -- --check` passes.
- [ ] `cargo clippy --workspace --all-targets --offline -- -D warnings` passes.
- [ ] `cargo test --workspace --offline --profile ci` passes.
- [ ] The README's functional coverage is updated if a capability changed.
- [ ] This is my own work, with no proprietary code, data or documentation (see CONTRIBUTING.md).
