//! Fixed-asset register, physical verification and title deeds of immovable property
//! (STA-069, STA-092; CARO 2020 paragraph 3(i)(a)-(c), Schedule III additional information).
//!
//! The register comes from the asset values of one depreciation book (the leading area by
//! default) up to a key date; the situation of an asset is its location (else its plant) by
//! the time-dependent assignment. Verification results and title deeds are owner data in the
//! configuration (`StatutoryConfig.fixed_assets`); nothing is posted.

use super::*;
use crate::assets::config::ClassKind;
use crate::assets::post::{totals_of, Tot};

/// Result of the physical verification of one asset.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AssetCount {
    pub asset: String,
    pub date: Date,
    /// The asset was found.
    pub found: bool,
    /// Quantity counted; none = the book quantity (when found) or nothing (when not found).
    pub quantity: Option<Decimal>,
    /// Where it was found; none = where the books say.
    pub location: Option<String>,
    pub note: Option<String>,
}

/// Who holds the title of a property that is not in the company's name (Schedule III).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum TitleHolder {
    Promoter,
    Director,
    /// Relative of a promoter or director.
    Relative,
    /// Employee of a promoter or director.
    Employee,
    #[default]
    Other,
}

/// Title deed of an immovable property (asset).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TitleDeed {
    pub asset: String,
    /// Name in which the deed is held.
    pub held_in_name_of: String,
    /// The deed is in the company's name.
    pub company_name: bool,
    pub holder: TitleHolder,
    /// Property held since.
    pub held_since: Option<Date>,
    /// Reason for not being held in the company's name (and whether it is disputed).
    pub reason: String,
    pub disputed: bool,
}

/// Settings and owner data of the fixed-asset register (CARO 3(i)).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FixedAssetRegisterConfig {
    /// Depreciation book of the register; none = the leading area.
    pub area: Option<String>,
    /// Asset classes of immovable property (land, buildings) whose title deeds are reported.
    pub immovable_classes: BTreeSet<String>,
    /// Months between two physical verifications of an asset (default 36: every asset once
    /// in a three-year programme).
    pub verification_months: Option<u32>,
    /// Discrepancies of a class are material from this share of the class's net carrying
    /// amount verified (%, default 10).
    pub discrepancy_pct: Option<Decimal>,
    pub counts: Vec<AssetCount>,
    pub title_deeds: Vec<TitleDeed>,
}

impl FixedAssetRegisterConfig {
    fn months(&self) -> u32 {
        self.verification_months.unwrap_or(36).max(1)
    }
    fn pct(&self) -> Decimal {
        self.discrepancy_pct.unwrap_or(Decimal::TEN)
    }
}

/// One asset of the register at the key date (CARO 3(i)(a)(A)).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegisterRow {
    pub asset: String,
    pub description: String,
    pub class: String,
    pub capitalised: Option<Date>,
    pub quantity: Decimal,
    /// Situation: location, else plant, by the assignment valid at the key date.
    pub situation: Option<String>,
    pub gross: Decimal,
    /// Accumulated depreciation and impairment (positive).
    pub depreciation: Decimal,
    pub net: Decimal,
    pub last_verified: Option<Date>,
    /// Next verification due: last verification (else capitalisation) plus the interval.
    pub verification_due: Option<Date>,
    pub overdue: bool,
    /// "situation missing", "quantity missing", "never verified".
    pub gaps: Vec<&'static str>,
}

fn area_id(cfg: &Config) -> String {
    cfg.statutory.fixed_assets.area.clone().unwrap_or_else(|| cfg.assets.leading_area.clone())
}

fn totals_at(st: &State, asset: &str, area: &str, key_date: Date) -> Tot {
    totals_of(crate::assets::entries(st, asset).iter().filter(|e| e.value.area == area && e.date <= key_date).map(|e| &e.value))
}

fn first_date(st: &State, asset: &str, area: &str) -> Option<Date> {
    crate::assets::entries(st, asset).iter().filter(|e| e.value.area == area && e.value.kind.is_apc()).map(|e| e.date).min()
}

fn situation(m: &crate::assets::AssetMaster, key_date: Date) -> Option<String> {
    m.assignments.iter().filter(|a| a.from <= key_date).max_by_key(|a| a.from).and_then(|a| a.location.clone().or_else(|| a.plant.clone()))
}

/// Latest verification of an asset on or before the key date.
fn last_count<'a>(cfg: &'a Config, asset: &str, key_date: Date) -> Option<&'a AssetCount> {
    cfg.statutory.fixed_assets.counts.iter().filter(|c| c.asset == asset && c.date <= key_date).max_by_key(|c| c.date)
}

/// The fixed-asset register at a key date: every asset (not group assets) with a carrying
/// amount or quantity, its situation, values and verification status (STA-092).
pub fn register(cfg: &Config, st: &State, key_date: Date) -> Vec<RegisterRow> {
    let area = area_id(cfg);
    let fa = &cfg.statutory.fixed_assets;
    let mut out = Vec::new();
    for (id, m) in &cfg.assets.assets {
        if cfg.assets.classes.get(&m.class).is_some_and(|c| c.kind == ClassKind::Group) {
            continue;
        }
        let t = totals_at(st, id, &area, key_date);
        if t.apc().is_zero() && t.quantity.is_zero() && t.nbv().is_zero() {
            continue;
        }
        let capitalised = m.capitalised.or_else(|| first_date(st, id, &area));
        let last_verified = last_count(cfg, id, key_date).map(|c| c.date);
        let verification_due = last_verified.or(capitalised).map(|d| d.add_months(fa.months(), None));
        let situation = situation(m, key_date);
        let mut gaps = Vec::new();
        if situation.is_none() {
            gaps.push("situation missing");
        }
        if t.quantity <= Decimal::ZERO {
            gaps.push("quantity missing");
        }
        if last_verified.is_none() {
            gaps.push("never verified");
        }
        out.push(RegisterRow {
            asset: id.clone(),
            description: m.description.clone(),
            class: m.class.clone(),
            capitalised,
            quantity: t.quantity,
            situation,
            gross: t.apc(),
            depreciation: t.apc() - t.nbv(),
            net: t.nbv(),
            last_verified,
            verification_due,
            overdue: verification_due.is_some_and(|d| d < key_date),
            gaps,
        });
    }
    out
}

/// One verified asset with its differences.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CountRow {
    pub asset: String,
    pub class: String,
    pub date: Date,
    pub book_quantity: Decimal,
    pub counted: Decimal,
    pub book_situation: Option<String>,
    pub found_at: Option<String>,
    /// Net carrying amount of the asset at the count.
    pub net: Decimal,
    /// Carrying amount of the quantity not found (net x missing / book quantity).
    pub discrepancy: Decimal,
    /// Found somewhere else than the books say.
    pub moved: bool,
}

/// Discrepancies of one asset class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassDiscrepancy {
    pub class: String,
    pub verified_net: Decimal,
    pub discrepancy: Decimal,
    /// Discrepancy as % of the verified net carrying amount, 2 decimals.
    pub pct: Decimal,
    pub material: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerificationReport {
    pub rows: Vec<CountRow>,
    pub classes: Vec<ClassDiscrepancy>,
}

/// Physical verification of the period `from..=to`: per asset the latest count in the
/// period against the books at the count date; per class the carrying amount not found and
/// whether it is material (CARO 3(i)(b), STA-092).
pub fn verification(cfg: &Config, st: &State, from: Date, to: Date) -> VerificationReport {
    let area = area_id(cfg);
    let mut latest: BTreeMap<&str, &AssetCount> = BTreeMap::new();
    for c in cfg.statutory.fixed_assets.counts.iter().filter(|c| from <= c.date && c.date <= to) {
        let e = latest.entry(c.asset.as_str()).or_insert(c);
        if c.date >= e.date {
            *e = c;
        }
    }
    let mut rows = Vec::new();
    let mut classes: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for (id, c) in latest {
        let Some(m) = cfg.assets.assets.get(id) else { continue };
        let t = totals_at(st, id, &area, c.date);
        let book = t.quantity;
        let counted = if c.found { c.quantity.unwrap_or(book) } else { Decimal::ZERO };
        let net = t.nbv();
        let missing = (book - counted).max(Decimal::ZERO);
        let discrepancy = if book > Decimal::ZERO {
            crate::engine::round_to(crate::engine::mul(net, missing).and_then(|x| crate::engine::div(x, book)).unwrap_or_default(), 2)
        } else if c.found {
            Decimal::ZERO
        } else {
            net
        };
        let book_situation = situation(m, c.date);
        let found_at = if c.found { c.location.clone().or_else(|| book_situation.clone()) } else { None };
        let moved = c.found && found_at != book_situation;
        let e = classes.entry(m.class.clone()).or_default();
        e.0 += net;
        e.1 += discrepancy;
        rows.push(CountRow {
            asset: id.to_string(),
            class: m.class.clone(),
            date: c.date,
            book_quantity: book,
            counted,
            book_situation,
            found_at,
            net,
            discrepancy,
            moved,
        });
    }
    let limit = cfg.statutory.fixed_assets.pct();
    let classes = classes
        .into_iter()
        .map(|(class, (verified_net, discrepancy))| {
            let pct = if verified_net.is_zero() {
                Decimal::ZERO
            } else {
                crate::engine::round_to(
                    crate::engine::mul(discrepancy, Decimal::ONE_HUNDRED).and_then(|x| crate::engine::div(x, verified_net)).unwrap_or_default(),
                    2,
                )
            };
            ClassDiscrepancy { class, verified_net, discrepancy, pct, material: !discrepancy.is_zero() && pct >= limit }
        })
        .collect();
    VerificationReport { rows, classes }
}

/// An immovable property whose title deed is not in the company's name, or without a deed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TitleDeedRow {
    pub asset: String,
    pub description: String,
    pub class: String,
    pub gross: Decimal,
    pub held_in_name_of: Option<String>,
    pub holder: Option<TitleHolder>,
    pub held_since: Option<Date>,
    pub reason: String,
    pub disputed: bool,
    /// No title deed recorded.
    pub deed_missing: bool,
}

/// Title deeds of immovable property not held in the company's name at the key date, with
/// the gross carrying amount (Schedule III additional information, CARO 3(i)(c); STA-069).
/// Property without a recorded deed is listed too, flagged.
pub fn title_deeds(cfg: &Config, st: &State, key_date: Date) -> Vec<TitleDeedRow> {
    let area = area_id(cfg);
    let fa = &cfg.statutory.fixed_assets;
    let mut out = Vec::new();
    for (id, m) in &cfg.assets.assets {
        if !fa.immovable_classes.contains(&m.class) {
            continue;
        }
        let gross = totals_at(st, id, &area, key_date).apc();
        if gross <= Decimal::ZERO {
            continue;
        }
        let deed = fa.title_deeds.iter().find(|t| t.asset == *id);
        if deed.is_some_and(|t| t.company_name) {
            continue;
        }
        out.push(TitleDeedRow {
            asset: id.clone(),
            description: m.description.clone(),
            class: m.class.clone(),
            gross,
            held_in_name_of: deed.map(|t| t.held_in_name_of.clone()),
            holder: deed.map(|t| t.holder),
            held_since: deed.and_then(|t| t.held_since),
            reason: deed.map(|t| t.reason.clone()).unwrap_or_default(),
            disputed: deed.is_some_and(|t| t.disputed),
            deed_missing: deed.is_none(),
        });
    }
    out
}
