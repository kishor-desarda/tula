//! Compliance pack for India (stage 1 skeleton, docs/localization.md).
//!
//! The kernel's existing India modules (goods and services tax, tax deducted and collected at
//! source, statutory reports, foreign-trade rules) still live in the kernel and are used as they
//! are; they move into this crate in stage 2, one area per pull request (see README.md). This
//! crate already gives the pack's two entry points:
//! * [`India`], the posting hook (id "in"), which stamps the documents it checked;
//! * [`configure`], a configuration builder for the regional split of a goods and services
//!   tax rate (intra-state: central + state half rates; inter-state: integrated full rate);
//! * [`rules`]: India's values for the kernel's generic mechanisms (used capital goods, interest
//!   on tax paid late, micro and small suppliers, cheque validity);
//! * [`act2025`]: section and form numbers of the Income-tax Act 2025 (STA-055);
//! * [`zone`]: bonded procurement of a special-economic-zone or export-oriented unit (TRD-040);
//! * [`export_write_off`]: write-off of an unrealised export bill (TRD-065);
//! * [`csr`]: corporate social responsibility, unspent amounts and their transfer (STA-099).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

pub mod act2025;
pub mod csr;
pub mod export_write_off;
pub mod rules;
pub mod zone;

use ledger_kernel::locale::{refuse, ConfigFragment, Derivation, Localization, Proposal};
use ledger_kernel::state::State;
use ledger_kernel::tax::{AccountTax, Calc, ItemKind, Supply, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRounding};
use ledger_kernel::trade::regime::{bond_register, BondKind, MerchantingLimit};
use ledger_kernel::{Account, AccountKind, AccountRule, AutoKey, Config, Date, Rejection, Request};
use rust_decimal::Decimal;

/// Pack id recorded on the documents the hook checked.
pub const ID: &str = "in";
/// Pack version recorded on the documents the hook checked.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The India posting hook. Stage 1: the country rules still run inside the kernel's India
/// modules; the hook records that the pack was used and checks the investment-property model.
#[derive(Clone, Copy, Debug, Default)]
pub struct India;

impl Localization for India {
    fn id(&self) -> &str {
        ID
    }

    fn version(&self) -> &str {
        VERSION
    }

    /// Ind AS 40 permits only the cost model for investment property (the fair value is
    /// disclosed): real-estate requests of a company that configured a property under the fair
    /// value model are refused.
    fn check(&self, cfg: &Config, st: &State, req: &Request) -> Result<(), Rejection> {
        if let Request::Property(_) = req {
            let fair_value_model = cfg
                .property
                .as_ref()
                .is_some_and(|p| p.properties.values().any(|x| x.investment && x.model == ledger_kernel::property::Model::FairValue));
            if fair_value_model {
                return Err(refuse(ID, "Ind AS 40 permits only the cost model for investment property; disclose the fair value instead"));
            }
        }
        // A zone unit procures under bond (TRD-040).
        zone::check(cfg, st, req)
    }

    /// Income-tax Act 2025 (STA-055): a document with withholding items records the Act in
    /// force at its date (`in.act`) and, per withholding type, the section that applies
    /// (`in.section.<type>`).
    ///
    /// An export without payment of tax under a running or fixed bond is refused when the tax
    /// it secures exceeds the bond's free balance on its date or on any later date of the
    /// register (issue #230); a letter of undertaking carries no amount and a bond with
    /// `allow_excess` keeps the earlier behaviour (accepted, shown as exceeded).
    fn derive(&self, cfg: &Config, st: &State, _req: &Request, draft: &Proposal<'_>) -> Result<Vec<Derivation>, Rejection> {
        check_bond(cfg, st, draft)?;
        let mut out = Vec::new();
        if draft.wht_items.is_empty() {
            return Ok(out);
        }
        out.push(Derivation::header("in.act", act2025::act_on(draft.date)));
        let mut seen = std::collections::BTreeSet::new();
        for w in draft.wht_items {
            if seen.insert(w.wtype.clone()) {
                out.push(Derivation::header(&format!("in.section.{}", w.wtype), &act2025::section(cfg, &w.section, w.date)));
            }
        }
        Ok(out)
    }
}

/// Tax a draft secures on bond `pct` (% of the taxable value of its zero-rated output items,
/// company currency, rounded to 2 decimals). Zero for a reversal or a credit note.
pub fn bond_secured(cfg: &Config, draft: &Proposal<'_>, pct: Decimal) -> Decimal {
    let mut seen: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut value = Decimal::ZERO;
    for t in draft.tax_items.iter().filter(|t| t.kind == TaxKind::Output && t.item == ItemKind::Normal) {
        let first = cfg.tax.codes.get(&t.code).and_then(|c| c.components.first()).is_none_or(|c| c.key == t.key);
        if first && seen.insert(t.code.as_str()) {
            value = value.saturating_sub(t.base_local);
        }
    }
    if value <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    let secured = value.checked_mul(pct).and_then(|x| x.checked_div(Decimal::ONE_HUNDRED)).unwrap_or(Decimal::MAX);
    ledger_kernel::engine::round_to(secured, 2)
}

/// Lowest free balance of bond `bond` from `date` on: the balance before that day and after
/// each later entry of the register (all documents posted so far).
pub fn bond_headroom(cfg: &Config, st: &State, bond: &str, date: Date) -> Option<Decimal> {
    let reg = bond_register(cfg, st, bond, Date::new(9999, 12, 31))?;
    let before = reg.entries.iter().filter(|e| e.date < date).fold(Decimal::ZERO, |o, e| o.saturating_add(e.debit).saturating_sub(e.credit));
    let mut low = reg.amount.saturating_sub(before);
    for e in reg.entries.iter().filter(|e| e.date >= date) {
        if let Some(b) = e.balance {
            low = low.min(b);
        }
    }
    Some(low)
}

fn check_bond(cfg: &Config, st: &State, draft: &Proposal<'_>) -> Result<(), Rejection> {
    let Some(name) = draft.tax_data.and_then(|t| t.lut.as_deref()) else { return Ok(()) };
    let Some(bond) = cfg.trade.bonds.get(name) else { return Ok(()) };
    if bond.kind == BondKind::Undertaking || bond.allow_excess {
        return Ok(());
    }
    let secured = bond_secured(cfg, draft, bond.tax_pct.unwrap_or_else(|| Decimal::new(18, 0)));
    if secured.is_zero() {
        return Ok(());
    }
    let free = bond_headroom(cfg, st, name, draft.date).unwrap_or(Decimal::ZERO);
    if secured > free {
        return Err(refuse(ID, format!("export under bond {name} secures tax {secured}, more than the bond's free balance {free}")));
    }
    Ok(())
}

/// Accounts of one goods and services tax rate: (output, input) per head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateAccounts {
    pub central: (String, String),
    pub state: (String, String),
    pub integrated: (String, String),
}

/// Codes built by [`configure`] for one rate, e.g. rate 18 with prefix "G18":
/// `G18-OUT-INTRA`, `G18-OUT-INTER`, `G18-IN-INTRA`, `G18-IN-INTER`.
pub fn code_names(prefix: &str) -> [String; 4] {
    [format!("{prefix}-OUT-INTRA"), format!("{prefix}-OUT-INTER"), format!("{prefix}-IN-INTRA"), format!("{prefix}-IN-INTER")]
}

fn component(key: &str, head: &str, valid_from: Date, rate: Decimal) -> TaxComponent {
    TaxComponent {
        key: key.to_string(),
        head: Some(head.to_string()),
        calc: Calc::Percent,
        rates: vec![(valid_from, rate)],
        on_steps: vec![],
        with_net: false,
        posting: TaxPosting::Separate,
        negative: false,
        rounding: TaxRounding::Commercial,
        unit: None,
        discount_relevant: true,
        itc_2b: false,
    }
}

fn code(description: String, kind: TaxKind, components: Vec<TaxComponent>) -> TaxCode {
    TaxCode {
        description,
        kind,
        country: Some("IN".to_string()),
        supply: Supply::Taxable,
        components,
        tolerance_abs: None,
        tolerance_pct: None,
        deferred: false,
        gst: true,
        reverse_charge: false,
        lut_required: false,
        common_credit: false,
        valid_from: None,
        valid_to: None,
    }
}

/// Configuration for one goods and services tax rate (percent, e.g. 18) valid from a date:
/// the four codes of [`code_names`], their tax accounts and account derivation. Component
/// keys are `<prefix>-<OUT|IN>-<CGST|SGST|IGST>`; the heads are the kernel's set-off heads.
pub fn configure(prefix: &str, rate: Decimal, valid_from: Date, accounts: &RateAccounts) -> ConfigFragment {
    let half = rate / Decimal::TWO;
    let mut f = ConfigFragment::default();
    let [out_intra, out_inter, in_intra, in_inter] = code_names(prefix);
    let key = |side: &str, head: &str| format!("{prefix}-{side}-{head}");
    let outputs = [("CGST", half, &accounts.central.0), ("SGST", half, &accounts.state.0), ("IGST", rate, &accounts.integrated.0)];
    let inputs = [("CGST", half, &accounts.central.1), ("SGST", half, &accounts.state.1), ("IGST", rate, &accounts.integrated.1)];
    for (side, kind, rows, intra_name, inter_name, category) in [
        ("OUT", TaxKind::Output, outputs, out_intra, out_inter, TaxCategory::OutputTax),
        ("IN", TaxKind::Input, inputs, in_intra, in_inter, TaxCategory::InputTax),
    ] {
        let mut intra = Vec::new();
        let mut inter = Vec::new();
        for (head, r, account) in rows {
            let k = key(side, head);
            let c = component(&k, head, valid_from, r);
            if head == "IGST" {
                inter.push(c);
            } else {
                intra.push(c);
            }
            f.accounts.insert(account.clone(), Account::new(&format!("{side} {head} {r}%"), AccountKind::Gl, false));
            f.tax_accounts.insert(account.clone(), AccountTax { category: category.clone(), code_optional: false });
            f.account_rules.push(AccountRule {
                key: AutoKey::Tax,
                valuation_class: None,
                account: account.clone(),
                credit_account: None,
                modifier: Some(k),
            });
        }
        f.tax_codes.insert(intra_name, code(format!("{side} intra-state {rate}%"), kind, intra));
        f.tax_codes.insert(inter_name, code(format!("{side} inter-state {rate}%"), kind, inter));
    }
    f
}

/// Merchanting limits of the central bank's rules, dated (issue #231):
/// * until 30 September 2025: both legs within 9 months, outlay of foreign exchange at most
///   4 months;
/// * from 1 October 2025 (circular of that date, immediate effect): outlay at most 6 months,
///   the 9-month overall limit stays;
/// * from 1 October 2026 (export and import regulations of 2026): the period between the
///   outward and the inward remittance, in either order, at most 6 months; no overall limit.
pub fn merchanting_limits() -> Vec<MerchantingLimit> {
    vec![
        MerchantingLimit { from: Date::new(1900, 1, 1), completion_months: Some(9), outlay_months: 4, either_order: false },
        MerchantingLimit { from: Date::new(2025, 10, 1), completion_months: Some(9), outlay_months: 6, either_order: false },
        MerchantingLimit { from: Date::new(2026, 10, 1), completion_months: None, outlay_months: 6, either_order: true },
    ]
}

/// Foreign-trade settings of the pack: the dated merchanting limits.
pub fn configure_trade(cfg: &mut Config) {
    cfg.trade.merchanting_limits = merchanting_limits();
}
