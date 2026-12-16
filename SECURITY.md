# Security policy

tula is used to keep books, so a flaw that lets a request corrupt the ledger, skip a rule or crash the
engine is treated as a security issue, not only as a bug.

## Reporting a vulnerability

**Please do not open a public issue.** Report it privately instead:

1. Go to the repository's **Security** tab.
2. Choose **Report a vulnerability** to open a private security advisory.

Include what you can of the following:

- the request or sequence of requests that causes the problem, and the configuration used;
- what happened, and what should have happened;
- the version or commit you tested.

You should get a first reply within a week. Once a fix is ready, the advisory is published with
credit to you, unless you prefer to stay anonymous.

## What counts

- A rejected request that still changes state, or a posting that breaks double entry, period cut-off,
  legal numbering or another rule the README says is enforced.
- A posting that `check::audit` accepts although its invariants are broken.
- A panic, overflow or unbounded memory or time use triggered by input.
- A way to make the stored document hash or replay proofs verify for altered data.

## Supported versions

Until the first release, fixes go to the `main` branch only.
