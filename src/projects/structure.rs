//! Project definition data and the WBS structure (PROJ-001, PROJ-002, PROJ-009, PROJ-012, PROJ-015,
//! PROJ-017, PROJ-018, PROJ-020, PROJ-006):
//! - the project definition holds the defaults of its elements: profit centre, functional
//!   area, plant, the profile keys, the coding mask and the highest level; an element's own value
//!   wins, then the nearest element above, then the project definition (inheritance rule);
//! - the structure is checked when an element is released: no cycle, level not above the
//!   highest level, ids following the coding mask;
//! - lines posted to an element get the element's profit centre and functional area;
//! - a standard structure (any project) is copied into a new project with its elements, element
//!   data, settlement rules inside the project and its networks;
//! - master changes are project documents (change documents); a flag is not removed while values
//!   need it; authorisation lists per project and area are checked on every posting.

use super::*;
use crate::controlling::{Receiver, WbsElement};
use crate::periods::Context;

/// Profile keys of a project or element (PROJ-015). `None`: inherited.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profiles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub costing_sheet: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub results_analysis: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payment_plan: Option<String>,
}

impl Profiles {
    /// Fill the keys still open from `other`.
    fn fill(&mut self, other: &Profiles) {
        for (slot, v) in [
            (&mut self.costing_sheet, &other.costing_sheet),
            (&mut self.interest, &other.interest),
            (&mut self.results_analysis, &other.results_analysis),
            (&mut self.settlement, &other.settlement),
            (&mut self.budget, &other.budget),
            (&mut self.planning, &other.planning),
            (&mut self.payment_plan, &other.payment_plan),
        ] {
            if slot.is_none() {
                slot.clone_from(v);
            }
        }
    }

    fn get_mut(&mut self, name: &str) -> Option<&mut Option<String>> {
        Some(match name {
            "overhead sheet" => &mut self.costing_sheet,
            "interest" => &mut self.interest,
            "project result valuation" => &mut self.results_analysis,
            "settlement" => &mut self.settlement,
            "budget" => &mut self.budget,
            "planning" => &mut self.planning,
            "payment plan" => &mut self.payment_plan,
            _ => return None,
        })
    }
}

/// Areas of the project authorisation (PROJ-018).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AuthArea {
    /// Master data: master changes, flags, user statuses.
    Master,
    /// Dates: milestones and network statuses.
    Dates,
    /// Costs and revenues: actual values and plan values.
    Costs,
    /// Budget documents.
    Budget,
}

/// Data of the project definition beside the status rules (PROJ-001).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectData {
    #[serde(default)]
    pub profit_center: Option<String>,
    #[serde(default)]
    pub functional_area: Option<String>,
    /// Default plant of the elements (components, procurement, project stock; PROJ-020).
    #[serde(default)]
    pub plant: Option<String>,
    #[serde(default)]
    pub profiles: Profiles,
    /// Coding mask of the element ids: parts separated by '.', in a part `0` is a digit, `X`
    /// a letter or digit, any other character itself; an element of level n has n parts (PROJ-002).
    #[serde(default)]
    pub mask: Option<String>,
    /// Highest level of the structure (top = 1).
    #[serde(default)]
    pub max_level: Option<u32>,
    /// Investment programme position the project's budget comes from (PROJ-054).
    #[serde(default)]
    pub programme: Option<String>,
    /// Users allowed per area; an area without a list is open (PROJ-018).
    #[serde(default)]
    pub authorisations: BTreeMap<AuthArea, BTreeSet<String>>,
    /// Planned and expected finish of the project (completion schedule, PROJ-130).
    #[serde(default)]
    pub planned_finish: Option<Date>,
    #[serde(default)]
    pub expected_finish: Option<Date>,
}

/// Data of the project definition of an element.
pub fn project_data<'a>(cfg: &'a Config, w: &str) -> Option<&'a ProjectData> {
    project_of(cfg, w).map(|(_, p)| &p.data)
}

/// The element and every element above it, nearest first.
fn chain(cfg: &Config, w: &str) -> Vec<String> {
    let mut out = vec![w.to_string()];
    out.extend(controlling::ancestors(cfg, w));
    out
}

/// Profile keys in force on an element: its own, then the nearest element above, then the
/// controlling master (overhead sheet, settlement profile), then the project definition (PROJ-015).
pub fn profiles(cfg: &Config, w: &str) -> Profiles {
    let mut out = Profiles::default();
    for e in chain(cfg, w) {
        if let Some(d) = cfg.projects.elements.get(&e) {
            out.fill(&d.profiles);
        }
        if let Some(m) = cfg.controlling.projects.get(&e) {
            out.fill(&Profiles { costing_sheet: m.costing_sheet.clone(), settlement: m.settlement_profile.clone(), ..Profiles::default() });
        }
    }
    if let Some(d) = project_data(cfg, w) {
        out.fill(&d.profiles);
    }
    if let Some((_, p)) = project_of(cfg, w) {
        out.fill(&Profiles { budget: p.availability.clone(), ..Profiles::default() });
    }
    out
}

/// Profit centre of an element: the controlling master of the element or the nearest above,
/// else the project definition (PROJ-009).
pub fn profit_center(cfg: &Config, w: &str) -> Option<String> {
    chain(cfg, w)
        .iter()
        .find_map(|e| cfg.controlling.projects.get(e).and_then(|m| m.profit_center.clone()))
        .or_else(|| project_data(cfg, w)?.profit_center.clone())
}

pub fn functional_area(cfg: &Config, w: &str) -> Option<String> {
    chain(cfg, w)
        .iter()
        .find_map(|e| cfg.projects.elements.get(e).and_then(|d| d.functional_area.clone()))
        .or_else(|| project_data(cfg, w)?.functional_area.clone())
}

/// Plant of an element (PROJ-020).
pub fn plant(cfg: &Config, w: &str) -> Option<String> {
    chain(cfg, w).iter().find_map(|e| cfg.projects.elements.get(e).and_then(|d| d.plant.clone())).or_else(|| project_data(cfg, w)?.plant.clone())
}

/// Level of an element: the top element is level 1.
pub fn level(cfg: &Config, w: &str) -> u32 {
    u32::try_from(controlling::ancestors(cfg, w).len()).unwrap_or(u32::MAX).saturating_add(1)
}

/// Controlling masters of a project with the inherited values filled in (profit centre, costing
/// sheet, settlement profile). Master data is configuration: the caller stores the result.
pub fn inherited_masters(cfg: &Config, top: &str) -> BTreeMap<String, WbsElement> {
    let mut out = BTreeMap::new();
    for w in controlling::subtree(cfg, top) {
        let Some(m) = cfg.controlling.projects.get(&w) else { continue };
        let p = profiles(cfg, &w);
        let mut n = m.clone();
        if n.profit_center.is_none() {
            n.profit_center = profit_center(cfg, &w);
        }
        if n.costing_sheet.is_none() {
            n.costing_sheet = p.costing_sheet;
        }
        if n.settlement_profile.is_none() {
            n.settlement_profile = p.settlement;
        }
        out.insert(w, n);
    }
    out
}

fn mask_part_matches(mask: &str, part: &str) -> bool {
    mask.chars().count() == part.chars().count()
        && mask.chars().zip(part.chars()).all(|(m, c)| match m {
            '0' => c.is_ascii_digit(),
            'X' => c.is_ascii_alphanumeric(),
            other => other == c,
        })
}

/// Structure check of a project (PROJ-002): no element is its own ancestor, no element below
/// the highest level, every id follows the coding mask.
pub fn check_structure(cfg: &Config, top: &str) -> R<()> {
    let Some(p) = cfg.projects.projects.get(top) else { return Ok(()) };
    for w in controlling::subtree(cfg, top) {
        if controlling::ancestors(cfg, &w).contains(&w) {
            return Err(err(ProjectsRejection::StructureCycle(w)));
        }
        let lv = level(cfg, &w);
        if let Some(max) = p.data.max_level {
            if lv > max {
                return Err(err(ProjectsRejection::LevelExceeded { element: w, level: lv, max }));
            }
        }
        if let Some(mask) = &p.data.mask {
            let parts: Vec<&str> = w.split('.').collect();
            let masks: Vec<&str> = mask.split('.').collect();
            let ok = u32::try_from(parts.len()).ok() == Some(lv)
                && parts.len() <= masks.len()
                && parts.iter().zip(&masks).all(|(part, m)| mask_part_matches(m, part));
            if !ok {
                return Err(err(ProjectsRejection::MaskViolation { element: w, mask: mask.clone() }));
            }
        }
    }
    Ok(())
}

/// Profit centre and functional area of lines posted to an element of a project (PROJ-009); a
/// cost centre on the line or a typed value wins.
pub(crate) fn derive_lines(cfg: &Config, d: &mut Draft) {
    for l in &mut d.lines {
        let Some(w) = l.controlling.as_ref().and_then(|c| c.wbs.clone()).filter(|w| !w.is_empty()) else { continue };
        if project_of(cfg, &w).is_none() || l.cost_center.as_deref().is_some_and(|c| !c.is_empty()) {
            continue;
        }
        if l.profit_center.is_none() {
            l.profit_center = profit_center(cfg, &w);
        }
        if l.functional_area.is_none() {
            l.functional_area = functional_area(cfg, &w);
        }
    }
}

// ---------------------------------------------------------------- standard structures

/// A project copied from a standard structure (PROJ-012): configuration for the caller to store.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StructureCopy {
    pub top: String,
    pub project: Option<Project>,
    pub elements: BTreeMap<String, WbsElement>,
    pub data: BTreeMap<String, ElementData>,
    pub networks: BTreeMap<String, Network>,
}

/// Copy the structure under `template` (any project top element) to a new project `new_top`:
/// element ids get the new top as prefix, settlement receivers inside the template are mapped
/// to the copies, networks of the template get the id `<new top>-<network>`.
pub fn copy_structure(cfg: &Config, template: &str, new_top: &str, description: &str) -> R<StructureCopy> {
    element(cfg, template)?;
    if cfg.controlling.projects.contains_key(new_top) {
        return Err(err(ProjectsRejection::Invalid("the new project id is already used")));
    }
    let sub = controlling::subtree(cfg, template);
    let map = |id: &str| -> Option<String> {
        if sub.contains(id) {
            id.strip_prefix(template).map(|rest| format!("{new_top}{rest}"))
        } else {
            None
        }
    };
    let mut out = StructureCopy { top: new_top.to_string(), ..StructureCopy::default() };
    for w in &sub {
        let m = cfg.controlling.projects.get(w).ok_or_else(|| err(ProjectsRejection::Unknown { what: "project element", id: w.clone() }))?;
        let id = map(w).ok_or(err(ProjectsRejection::Invalid("element ids of the template must start with its top element")))?;
        let mut n = m.clone();
        if w == template {
            n.description = description.to_string();
            n.parent = None;
        } else {
            n.parent = m.parent.as_deref().and_then(map);
        }
        for r in &mut n.settlement {
            if let Receiver::Wbs(x) = &r.receiver {
                if let Some(y) = map(x) {
                    r.receiver = Receiver::Wbs(y);
                }
            }
        }
        if let Some(d) = cfg.projects.elements.get(w) {
            out.data.insert(id.clone(), d.clone());
        }
        out.elements.insert(id, n);
    }
    out.project = cfg.projects.projects.get(template).map(|p| Project { description: description.to_string(), ..p.clone() });
    for (nid, n) in &cfg.projects.networks {
        let Some(el) = map(&n.element) else { continue };
        let mut c = n.clone();
        c.element = el;
        for a in c.activities.values_mut() {
            a.element = a.element.as_deref().and_then(map);
        }
        for m in c.milestones.values_mut() {
            m.element = m.element.as_deref().and_then(map);
        }
        out.networks.insert(format!("{new_top}-{nid}"), c);
    }
    Ok(out)
}

/// Store a copied structure in the configuration.
pub fn store_copy(cfg: &mut Config, c: StructureCopy) {
    cfg.controlling.projects.extend(c.elements);
    cfg.projects.elements.extend(c.data);
    cfg.projects.networks.extend(c.networks);
    if let Some(p) = c.project {
        cfg.projects.projects.insert(c.top, p);
    }
}

// ---------------------------------------------------------------- master changes

/// A master-data field of an element (PROJ-006, PROJ-017).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MasterField {
    AccountAssignment(bool),
    Billing(bool),
    ProfitCenter(Option<String>),
    Plant(Option<String>),
    /// A profile key by name ("overhead sheet", "interest", "project result valuation", "settlement",
    /// "budget", "planning", "payment plan").
    Profile {
        name: String,
        value: Option<String>,
    },
}

/// Change of an element's master data: checked against the values on the element and recorded
/// as a change document; the caller then stores the new value (`apply_change`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterChange {
    pub element: String,
    pub date: Date,
    pub field: MasterField,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterChangeRec {
    pub element: String,
    pub field: String,
    pub old: String,
    pub new: String,
}

fn show(v: &Option<String>) -> String {
    v.clone().unwrap_or_default()
}

/// Field name, old and new value of a change.
fn describe(cfg: &Config, w: &str, f: &MasterField) -> R<(String, String, String)> {
    let m = cfg.controlling.projects.get(w).ok_or_else(|| err(ProjectsRejection::Unknown { what: "project element", id: w.to_string() }))?;
    let data = cfg.projects.elements.get(w).cloned().unwrap_or_default();
    Ok(match f {
        MasterField::AccountAssignment(v) => ("account assignment".into(), m.account_assignment.to_string(), v.to_string()),
        MasterField::Billing(v) => ("billing".into(), m.billing.to_string(), v.to_string()),
        MasterField::ProfitCenter(v) => ("profit centre".into(), show(&m.profit_center), show(v)),
        MasterField::Plant(v) => ("plant".into(), show(&data.plant), show(v)),
        MasterField::Profile { name, value } => {
            let mut p = data.profiles.clone();
            let old = p.get_mut(name).ok_or_else(|| err(ProjectsRejection::Unknown { what: "profile", id: name.clone() }))?.clone();
            (format!("{name} profile"), show(&old), show(value))
        }
    })
}

/// Whether an element has revenue, revenue plan or sales items (the billing flag is needed).
fn billing_in_use(cfg: &Config, st: &State, w: &str) -> bool {
    let o = Obj::Wbs(w.to_string());
    let revenue = |el: &str| cfg.controlling.cost_elements.get(el).is_some_and(|c| c.category.revenue());
    st.controlling.values.iter().any(|((x, _, _, el), v)| *x == o && revenue(el) && !v.local.is_zero())
        || st.projects.plan.iter().any(|((e, _, _, _, el), v)| e == w && revenue(el) && !v.is_zero())
        || st.documents.values().any(|d| match d.sales.as_deref() {
            Some(crate::sales::SalesRecord::Order(x)) => x.order.items.iter().any(|i| i.wbs.as_deref() == Some(w)),
            _ => false,
        })
}

/// Whether an element has cost values or commitments (the account-assignment flag is needed).
fn assignment_in_use(cfg: &Config, st: &State, w: &str) -> bool {
    let o = Obj::Wbs(w.to_string());
    st.controlling.values.iter().any(|((x, ..), v)| *x == o && !v.local.is_zero()) || !commit::commitment_of(cfg, st, w, None).is_zero()
}

pub(crate) fn change(cfg: &Config, st: &State, c: &MasterChange) -> R<Draft> {
    element(cfg, &c.element)?;
    allowed(cfg, st, &c.element, Business::Master)?;
    let (field, old, new) = describe(cfg, &c.element, &c.field)?;
    if old == new {
        return Err(err(ProjectsRejection::Invalid("master data already has that value")));
    }
    match &c.field {
        MasterField::AccountAssignment(false) if assignment_in_use(cfg, st, &c.element) => {
            return Err(err(ProjectsRejection::FlagInUse { element: c.element.clone(), flag: "account assignment" }));
        }
        MasterField::Billing(false) if billing_in_use(cfg, st, &c.element) => {
            return Err(err(ProjectsRejection::FlagInUse { element: c.element.clone(), flag: "billing" }));
        }
        _ => {}
    }
    let mut rec = ProjectsRecord::new(ProjectsKind::MasterChange);
    rec.master_changes.push(MasterChangeRec { element: c.element.clone(), field: field.clone(), old, new });
    let mut d = draft(cfg, c.date, format!("Master change {} {field}", c.element), rec)?;
    d.event = true;
    Ok(d)
}

/// Store a master change in the configuration (after its change document is posted).
pub fn apply_change(cfg: &mut Config, c: &MasterChange) {
    if let MasterField::Plant(_) | MasterField::Profile { .. } = &c.field {
        let d = cfg.projects.elements.entry(c.element.clone()).or_insert_with(|| ElementData { planning: true, ..ElementData::default() });
        match &c.field {
            MasterField::Plant(v) => d.plant.clone_from(v),
            MasterField::Profile { name, value } => {
                if let Some(slot) = d.profiles.get_mut(name) {
                    slot.clone_from(value);
                }
            }
            _ => {}
        }
        return;
    }
    let Some(m) = cfg.controlling.projects.get_mut(&c.element) else { return };
    match &c.field {
        MasterField::AccountAssignment(v) => m.account_assignment = *v,
        MasterField::Billing(v) => m.billing = *v,
        MasterField::ProfitCenter(v) => m.profit_center.clone_from(v),
        _ => {}
    }
}

/// One change document line of an element (PROJ-017).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeRow {
    pub document: String,
    pub date: Date,
    pub user: Option<String>,
    pub field: String,
    pub old: String,
    pub new: String,
}

/// Change documents of an element in posting order.
pub fn change_documents(st: &State, w: &str) -> Vec<ChangeRow> {
    let mut out = Vec::new();
    for n in &st.order {
        let Some(d) = st.documents.get(n) else { continue };
        let Some(rec) = d.projects.as_deref() else { continue };
        for c in rec.master_changes.iter().filter(|c| c.element == w) {
            out.push(ChangeRow {
                document: n.clone(),
                date: d.date,
                user: d.gl().and_then(|g| g.entered_by.clone()),
                field: c.field.clone(),
                old: c.old.clone(),
                new: c.new.clone(),
            });
        }
    }
    out
}

// ---------------------------------------------------------------- authorisation

/// Project authorisation (PROJ-018): every project a document touches is checked for the areas
/// the document belongs to; an area with a user list admits only those users.
pub(crate) fn authorise(cfg: &Config, d: &Draft, ctx: &Context) -> R<()> {
    if cfg.projects.projects.values().all(|p| p.data.authorisations.is_empty()) || d.reverses.is_some() {
        return Ok(());
    }
    let mut touched: BTreeSet<(String, AuthArea)> = BTreeSet::new();
    if let Some(rec) = &d.projects {
        for b in &rec.budget {
            touched.insert((b.element.clone(), AuthArea::Budget));
        }
        for p in &rec.plan {
            touched.insert((p.line.element.clone(), AuthArea::Costs));
        }
        for c in &rec.master_changes {
            touched.insert((c.element.clone(), AuthArea::Master));
        }
        for f in &rec.flags {
            touched.insert((f.element.clone(), AuthArea::Master));
        }
        for u in &rec.user_status {
            touched.insert((u.element.clone(), AuthArea::Master));
        }
        let nets = rec.milestones.iter().map(|(n, _)| n).chain(rec.networks.iter().map(|(n, _)| n));
        for n in nets {
            if let Some(net) = cfg.projects.networks.get(n) {
                touched.insert((net.element.clone(), AuthArea::Dates));
            }
        }
    }
    if let Some(rec) = &d.controlling {
        for e in rec.entries.iter().filter(|e| !e.statistical) {
            if let Obj::Wbs(w) = &e.object {
                touched.insert((w.clone(), AuthArea::Costs));
            }
        }
    }
    let user = ctx.user.clone().unwrap_or_default();
    for (w, area) in touched {
        let Some((top, p)) = project_of(cfg, &w) else { continue };
        if let Some(users) = p.data.authorisations.get(&area) {
            if !users.contains(&user) {
                return Err(err(ProjectsRejection::NotAuthorised { user, project: top.clone(), area }));
            }
        }
    }
    Ok(())
}
