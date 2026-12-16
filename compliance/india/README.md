# ledger-compliance-india

Compliance pack for India (docs/localization.md): the posting hook (`India`, id "in"), a
configuration builder (`configure`) for the regional split of one goods and services tax rate,
India's values for the kernel's generic mechanisms (`rules`), and rules built here directly:
Income-tax Act 2025 numbering (`act2025`), bonded procurement of a zone unit (`zone`), export
bill write-off (`export_write_off`) and corporate social responsibility (`csr`). The larger
country modules still run in the kernel and move in stage 2 (below).

## What moves here in stage 2

One area per pull request, each after that area's open pull requests have landed. The generic
part stays in the kernel under a neutral name (e.g. the withholding engine stays and the section
table moves). Tests that assert India law move with the code; kernel tests keep their amounts.

- The regional split of goods and services tax, the input-credit rules (180-day reversal,
  set-off order) and the electronic invoice and its returns: `src/tax_gst.rs`, parts of
  `src/tax.rs`, `src/sales/taxes.rs`, `src/assets/gst.rs`, `src/statutory/gst.rs`,
  `src/statutory/einv.rs`.
- Tax deducted and collected at source: sections, rates, thresholds, returns and certificates:
  `src/statutory/tds.rs`, `src/statutory/tds_return.rs`, section data in `src/withholding.rs`
  and `src/treasury/deposit.rs`.
- Interest owed to small suppliers and its disclosure: `src/statutory/msme.rs`.
- Financial-statement layout and ratios, fixed-asset schedules and audit-report data:
  `src/statutory/sch3.rs`, `src/statutory/fixed_assets.rs`, `src/statutory/caro.rs`.
- Foreign-exchange realisation periods, customs duty, export and import licences:
  `src/trade/fema.rs`, `src/trade/customs.rs`, `src/trade/licence.rs`, parts of
  `src/trade/export.rs` and `src/trade/report.rs`.

Until an area has moved, new India-specific behaviour is built here, not in the kernel module.
