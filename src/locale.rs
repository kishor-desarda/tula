//! Localization hook: the kernel's extension point for compliance packs (docs/localization.md).
//!
//! A compliance pack implements [`Localization`]. The engine calls it on every posting made
//! through [`crate::engine::post_localized`]: `check` before the draft is built (it may refuse
//! the request) and `derive` once the draft exists (it may add neutral attributes to the
//! document header and lines). The hook is pure like the kernel: no I/O, no clock, no
//! randomness, so a request posts the same everywhere.
//!
//! [`Neutral`] does nothing; `engine::post` uses it, so a company without a pack posts exactly
//! as before and its documents are unchanged. A document checked by any other implementation
//! records the pack's id and version ([`PackStamp`]).
//!
//! The kernel stores and copies attributes (key to value) but gives them no meaning: a pack
//! defines and checks them. Master-data attributes (company, partners, materials, plants) and
//! tax jurisdictions are configuration data in [`LocaleConfig`] (`Config.localization`).

use crate::model::*;
use crate::state::State;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

type R<T> = Result<T, Rejection>;

/// Neutral attributes: key to value. Keys are namespaced by the pack that defines them
/// (e.g. "xx.registration"); the kernel only stores and copies them.
pub type Attrs = BTreeMap<String, String>;

/// The pack (and its version) that checked a document. Recorded only for packs other than
/// [`Neutral`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackStamp {
    pub id: String,
    pub version: String,
}

/// Data a pack adds to a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Derivation {
    /// An attribute of the document header.
    Header { key: String, value: String },
    /// An attribute of one line; `line` is the position in [`Proposal::lines`] (from 0).
    Line { line: usize, key: String, value: String },
}

impl Derivation {
    pub fn header(key: &str, value: &str) -> Self {
        Derivation::Header { key: key.to_string(), value: value.to_string() }
    }

    pub fn line(line: usize, key: &str, value: &str) -> Self {
        Derivation::Line { line, key: key.to_string(), value: value.to_string() }
    }
}

/// Read-only view of a draft as the pack's `derive` sees it: the lines and tax data the kernel
/// built for the request, before numbering and the common checks.
#[derive(Clone, Copy, Debug)]
pub struct Proposal<'a> {
    pub doc_type: &'a str,
    pub date: Date,
    pub currency: &'a str,
    pub text: &'a str,
    pub reference: Option<&'a str>,
    pub lines: &'a [Line],
    pub tax_items: &'a [crate::tax::TaxItem],
    pub wht_items: &'a [crate::withholding::WhtItem],
    /// Statutory tax data of the draft (registration, document kind, bond reference ...).
    pub tax_data: Option<&'a crate::tax::TaxData>,
    /// Header attributes already on the draft.
    pub attrs: &'a Attrs,
}

/// A compliance pack's posting hook. Every method has a neutral default, so a pack implements
/// only what it needs. Implementations must be pure (no I/O, clock or randomness).
pub trait Localization: Send + Sync {
    /// Pack id (e.g. a country code). Empty for the neutral implementation: a document is
    /// stamped only when the id is not empty.
    fn id(&self) -> &str {
        ""
    }

    /// Pack version, recorded on the documents it checked.
    fn version(&self) -> &str {
        ""
    }

    /// Check a request before the kernel builds its draft. An error refuses the posting.
    fn check(&self, _cfg: &Config, _st: &State, _req: &Request) -> R<()> {
        Ok(())
    }

    /// Derive attributes for the draft of a request. An error refuses the posting.
    fn derive(&self, _cfg: &Config, _st: &State, _req: &Request, _draft: &Proposal<'_>) -> R<Vec<Derivation>> {
        Ok(Vec::new())
    }
}

/// The neutral implementation: checks nothing, derives nothing, stamps nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Neutral;

impl Localization for Neutral {}

/// A refusal by a pack (helper for implementations).
pub fn refuse(pack: &str, reason: impl Into<String>) -> Rejection {
    Rejection::Localization { pack: pack.to_string(), reason: reason.into() }
}

// ---------------------------------------------------------------- configuration

/// One level of a tax jurisdiction (e.g. level "state", code "S1").
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct JurisdictionLevel {
    pub level: String,
    pub code: String,
}

/// A tax jurisdiction: a code with its levels, outermost first (e.g. state, county, city).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Jurisdiction {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub levels: Vec<JurisdictionLevel>,
}

/// The jurisdiction and level a tax component is levied for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentJurisdiction {
    /// Key of `LocaleConfig.jurisdictions`.
    pub jurisdiction: String,
    /// One of that jurisdiction's levels.
    pub level: String,
}

/// Localization data of a company: neutral master-data attributes and tax jurisdictions.
/// Everything is optional and unused by the kernel itself; empty by default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocaleConfig {
    /// Attributes of the company.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub company: Attrs,
    /// Attributes per partner (key of `Config.partners`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub partners: BTreeMap<String, Attrs>,
    /// Attributes per material (key of `Config.materials`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub materials: BTreeMap<String, Attrs>,
    /// Attributes per plant.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plants: BTreeMap<String, Attrs>,
    /// Tax jurisdictions by code.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub jurisdictions: BTreeMap<String, Jurisdiction>,
    /// Jurisdiction of tax components: tax code -> component key -> jurisdiction and level.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tax_jurisdictions: BTreeMap<String, BTreeMap<String, ComponentJurisdiction>>,
}

impl LocaleConfig {
    pub fn is_empty(&self) -> bool {
        self == &LocaleConfig::default()
    }

    /// Jurisdiction and level of a tax component, if configured.
    pub fn component_jurisdiction(&self, tax_code: &str, component_key: &str) -> Option<&ComponentJurisdiction> {
        self.tax_jurisdictions.get(tax_code)?.get(component_key)
    }

    /// The code of a jurisdiction at one of its levels (e.g. the state of a city jurisdiction).
    pub fn level_code(&self, jurisdiction: &str, level: &str) -> Option<&str> {
        self.jurisdictions.get(jurisdiction)?.levels.iter().find(|l| l.level == level).map(|l| l.code.as_str())
    }
}

/// A piece of configuration built by a compliance pack (`configure()`): tax codes, the
/// accounts and account derivation they post to, and localization data. Applying it adds to
/// a company's configuration; an entry with the same key is replaced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigFragment {
    pub accounts: BTreeMap<String, Account>,
    pub tax_codes: BTreeMap<String, crate::tax::TaxCode>,
    pub tax_accounts: BTreeMap<String, crate::tax::AccountTax>,
    pub account_rules: Vec<AccountRule>,
    pub localization: LocaleConfig,
}

impl ConfigFragment {
    /// Add the fragment to a configuration.
    pub fn apply(self, cfg: &mut Config) {
        cfg.accounts.extend(self.accounts);
        cfg.tax.codes.extend(self.tax_codes);
        cfg.tax.accounts.extend(self.tax_accounts);
        for r in self.account_rules {
            let same = |x: &AccountRule| x.key == r.key && x.modifier == r.modifier && x.valuation_class == r.valuation_class;
            cfg.account_determination.retain(|x| !same(x));
            cfg.account_determination.push(r);
        }
        let (to, from) = (&mut cfg.localization, self.localization);
        to.company.extend(from.company);
        for (k, v) in from.partners {
            to.partners.entry(k).or_default().extend(v);
        }
        for (k, v) in from.materials {
            to.materials.entry(k).or_default().extend(v);
        }
        for (k, v) in from.plants {
            to.plants.entry(k).or_default().extend(v);
        }
        to.jurisdictions.extend(from.jurisdictions);
        for (k, v) in from.tax_jurisdictions {
            to.tax_jurisdictions.entry(k).or_default().extend(v);
        }
    }
}

// ---------------------------------------------------------------- engine side

/// Run the pack's check (engine).
pub(crate) fn check(loc: &dyn Localization, cfg: &Config, st: &State, req: &Request) -> R<()> {
    loc.check(cfg, st, req)
}

/// Run the pack's derivation on a draft and apply it; stamp the draft (engine).
pub(crate) fn derive(loc: &dyn Localization, cfg: &Config, st: &State, req: &Request, d: &mut crate::engine::Draft) -> R<()> {
    let id = loc.id();
    if id.is_empty() {
        // Neutral: nothing derived, nothing stamped (documents stay byte-identical).
        return Ok(());
    }
    let proposal = Proposal {
        doc_type: &d.doc_type,
        date: d.date,
        currency: &d.currency,
        text: &d.text,
        reference: d.reference.as_deref(),
        lines: &d.lines,
        tax_items: &d.tax_items,
        wht_items: &d.wht_items,
        tax_data: d.tax_data.as_ref(),
        attrs: &d.attrs,
    };
    let derived = loc.derive(cfg, st, req, &proposal)?;
    for x in derived {
        let (map, key, value) = match x {
            Derivation::Header { key, value } => (&mut d.attrs, key, value),
            Derivation::Line { line, key, value } => {
                let l = d.lines.get_mut(line).ok_or_else(|| refuse(id, format!("derived attribute {key} for line {line}, which does not exist")))?;
                (&mut l.attrs, key, value)
            }
        };
        if key.trim().is_empty() {
            return Err(refuse(id, "derived attribute without a key"));
        }
        // A pack adds data; it never overwrites a value the request supplied.
        if let Some(old) = map.get(&key).filter(|old| **old != value) {
            return Err(refuse(id, format!("derived attribute {key} = {value} conflicts with {old}")));
        }
        map.insert(key, value);
    }
    d.localization = Some(PackStamp { id: id.to_string(), version: loc.version().to_string() });
    Ok(())
}
