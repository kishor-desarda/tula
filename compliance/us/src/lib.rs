//! Compliance pack for the United States (stage 1, docs/localization.md).
//!
//! * [`Us`], the posting hook (id "us"). First rule: when the company has switched on sales
//!   and use tax (company attribute [`SALES_TAX`] = "on"), a sales posting must name the ship-to
//!   jurisdiction ([`SHIP_TO`]) on the customer line or on the customer's master data, and the
//!   jurisdiction must be configured. The hook records the jurisdiction on the document header.
//! * [`configure`], a configuration builder: one tax code per jurisdiction with state, county
//!   and city components, from a rate table given as data.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use ledger_kernel::locale::{self, ComponentJurisdiction, ConfigFragment, Derivation, Jurisdiction, JurisdictionLevel, Localization, Proposal};
use ledger_kernel::sales::SalesRequest;
use ledger_kernel::tax::{AccountTax, Calc, Supply, TaxCategory, TaxCode, TaxComponent, TaxKind, TaxPosting, TaxRequest, TaxRounding};
use ledger_kernel::{Account, AccountKind, AccountRule, AutoKey, Config, Date, Journal, Rejection, Request, State};
use rust_decimal::Decimal;

/// Pack id recorded on the documents the hook checked.
pub const ID: &str = "us";
/// Pack version recorded on the documents the hook checked.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Company attribute that switches sales and use tax on ("on").
pub const SALES_TAX: &str = "us.sales_tax";
/// Attribute naming the ship-to jurisdiction (customer line or customer master data).
pub const SHIP_TO: &str = "us.ship_to";
/// Jurisdiction levels, outermost first.
pub const LEVELS: [&str; 3] = ["state", "county", "city"];

/// The United States posting hook.
#[derive(Clone, Copy, Debug, Default)]
pub struct Us;

fn sales_tax_on(cfg: &Config) -> bool {
    ledger_kernel::read::company_attr(cfg, SALES_TAX) == Some("on")
}

/// A customer of a sales posting and the ship-to on its line, if any.
type SaleParty<'a> = (&'a str, Option<&'a str>);

/// Customers of a sales posting: the debited customer lines of a journal, or the sold-to party
/// of a sales order. Empty for anything else.
fn sale_parties<'a>(cfg: &Config, req: &'a Request) -> Vec<SaleParty<'a>> {
    let journal = |j: &'a Journal| -> Vec<SaleParty<'a>> {
        j.lines
            .iter()
            .filter(|l| l.amount > Decimal::ZERO && cfg.accounts.get(&l.account).is_some_and(|a| a.kind == AccountKind::Customer))
            .filter_map(|l| l.partner.as_deref().map(|p| (p, l.attrs.get(SHIP_TO).map(String::as_str))))
            .collect()
    };
    match req {
        Request::Journal(j) => journal(j),
        Request::Tax(TaxRequest::Journal(tj)) => journal(&tj.journal),
        Request::Sales(r) => match r.as_ref() {
            SalesRequest::Order(o) => vec![(o.sold_to.as_str(), None)],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// The ship-to jurisdiction of a party: its line's, else its master data's.
fn ship_to<'a>(cfg: &'a Config, party: &SaleParty<'a>) -> Option<&'a str> {
    party.1.or_else(|| ledger_kernel::read::partner(cfg, party.0).and_then(|p| p.attr(SHIP_TO)))
}

impl Localization for Us {
    fn id(&self) -> &str {
        ID
    }

    fn version(&self) -> &str {
        VERSION
    }

    fn check(&self, cfg: &Config, _st: &State, req: &Request) -> Result<(), Rejection> {
        if !sales_tax_on(cfg) {
            return Ok(());
        }
        for party in sale_parties(cfg, req) {
            let Some(j) = ship_to(cfg, &party) else {
                return Err(locale::refuse(ID, format!("sales posting to {} has no ship-to jurisdiction", party.0)));
            };
            if !cfg.localization.jurisdictions.contains_key(j) {
                return Err(locale::refuse(ID, format!("ship-to jurisdiction {j} of {} is not configured", party.0)));
            }
        }
        Ok(())
    }

    fn derive(&self, cfg: &Config, _st: &State, req: &Request, _draft: &Proposal<'_>) -> Result<Vec<Derivation>, Rejection> {
        if !sales_tax_on(cfg) {
            return Ok(Vec::new());
        }
        let mut out: Vec<Derivation> = Vec::new();
        for party in sale_parties(cfg, req) {
            if let Some(j) = ship_to(cfg, &party) {
                let d = Derivation::header(SHIP_TO, j);
                if !out.contains(&d) {
                    out.push(d);
                }
            }
        }
        Ok(out)
    }
}

/// One row of a sales tax rate table: a jurisdiction with its state, county and city codes and
/// rates (percent; a zero rate adds no component).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RateRow {
    pub jurisdiction: String,
    pub state: (String, Decimal),
    pub county: (String, Decimal),
    pub city: (String, Decimal),
    pub valid_from: Date,
}

/// Payable accounts per level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LevelAccounts {
    pub state: String,
    pub county: String,
    pub city: String,
}

/// Tax code of a jurisdiction built by [`configure`].
pub fn code_name(jurisdiction: &str) -> String {
    format!("ST-{jurisdiction}")
}

/// Component key of a level ("ST-STATE", "ST-COUNTY", "ST-CITY"): account derivation per
/// level, the same for every jurisdiction.
pub fn component_key(level: &str) -> String {
    format!("ST-{}", level.to_uppercase())
}

/// Configuration from a rate table: per row an output tax code with one component per level
/// (state, county, city), the jurisdiction with its levels, and each component's jurisdiction;
/// the payable accounts with their account derivation.
pub fn configure(rows: &[RateRow], accounts: &LevelAccounts) -> ConfigFragment {
    let mut f = ConfigFragment::default();
    for (level, account) in LEVELS.iter().zip([&accounts.state, &accounts.county, &accounts.city]) {
        let key = component_key(level);
        f.accounts.insert(account.clone(), Account::new(&format!("Sales tax payable ({level})"), AccountKind::Gl, false));
        f.tax_accounts.insert(account.clone(), AccountTax { category: TaxCategory::OutputTax, code_optional: false });
        f.account_rules.push(AccountRule {
            key: AutoKey::Tax,
            valuation_class: None,
            account: account.clone(),
            credit_account: None,
            modifier: Some(key),
        });
    }
    for row in rows {
        let code = code_name(&row.jurisdiction);
        let mut components = Vec::new();
        let mut levels = Vec::new();
        for (level, (level_code, rate)) in LEVELS.iter().zip([&row.state, &row.county, &row.city]) {
            levels.push(JurisdictionLevel { level: level.to_string(), code: level_code.clone() });
            if rate.is_zero() {
                continue;
            }
            let key = component_key(level);
            components.push(TaxComponent {
                key: key.clone(),
                head: None,
                calc: Calc::Percent,
                rates: vec![(row.valid_from, *rate)],
                on_steps: vec![],
                with_net: false,
                posting: TaxPosting::Separate,
                negative: false,
                rounding: TaxRounding::Commercial,
                unit: None,
                discount_relevant: true,
                itc_2b: false,
            });
            f.localization
                .tax_jurisdictions
                .entry(code.clone())
                .or_default()
                .insert(key, ComponentJurisdiction { jurisdiction: row.jurisdiction.clone(), level: level.to_string() });
        }
        f.localization.jurisdictions.insert(row.jurisdiction.clone(), Jurisdiction { description: String::new(), levels });
        f.tax_codes.insert(
            code,
            TaxCode {
                description: format!("Sales tax {}", row.jurisdiction),
                kind: TaxKind::Output,
                country: Some("US".to_string()),
                supply: Supply::Taxable,
                components,
                tolerance_abs: None,
                tolerance_pct: None,
                deferred: false,
                gst: false,
                reverse_charge: false,
                lut_required: false,
                common_credit: false,
                valid_from: None,
                valid_to: None,
            },
        );
    }
    f
}
