//! Special procurement of components in the run (PLN-002, PLN-036; build decision 28):
//! direct production and direct procurement (a proposal per requirement, linked to the parent
//! proposal, not netted against stock), item-level stock transfer (a transfer requisition per
//! requirement, the requirement passed to the supplying plant) and withdrawal from an
//! alternative plant (the requirement lands in that plant). A material-level stock-transfer
//! key keeps netting in the receiving plant (PLN-067).

use super::super::bom::{self, Purpose};
use super::*;

impl Ctx<'_> {
    /// Special procurement of a component: the item's key, else the material's key.
    pub(super) fn component_special(&self, c: &bom::ComponentReq) -> Option<SpecialKind> {
        let p = &self.cfg.planning;
        match &c.special {
            Some(k) => p.special_procurement.get(k).map(|s| s.kind.clone()),
            None => p.special(&c.material, &c.plant).cloned(),
        }
    }

    /// The parent of a kept direct proposal is deleted by this run or no longer exists.
    pub(super) fn parent_gone(&self, n: &str) -> bool {
        self.rec.delete_planned.iter().any(|x| x == n)
            || self.rec.delete_requisitions.iter().any(|x| x == n)
            || (!self.st.planning.planned.contains_key(n) && !self.st.planning.requisitions.contains_key(n))
    }

    /// Create the direct proposal of a component requirement; false = an ordinary requirement.
    pub(super) fn direct(&mut self, c: &bom::ComponentReq, seg: &Segment, date: Date, parent: &str) -> R<bool> {
        let item_level = c.special.is_some();
        let kind = self.component_special(c);
        let Some(mp) = self.cfg.planning.material(&c.material, &c.plant).cloned() else { return Ok(false) };
        let today = self.run.date;
        match kind {
            Some(SpecialKind::DirectProduction) => {
                let (start, finish, available) = schedule(today, date, mp.in_house_days, mp.gr_days);
                let e = bom::explode(self.cfg, &c.material, &c.plant, c.quantity, start, seg, Purpose::Planning)?;
                let number = self.number("PL");
                let components = self.dependents(&e.components, seg, start, &number)?;
                self.rec.planned.push(PlannedOrder {
                    number,
                    material: c.material.clone(),
                    plant: c.plant.clone(),
                    segment: seg.clone(),
                    kind: PlannedKind::InHouse,
                    quantity: c.quantity,
                    scrap: e.scrap,
                    start,
                    finish,
                    available,
                    firm: false,
                    converted: Decimal::ZERO,
                    components,
                    parent: Some(parent.to_string()),
                    production_plant: None,
                });
                Ok(true)
            }
            Some(SpecialKind::DirectProcurement) => {
                let (release, delivery, available) = schedule(today, date, mp.delivery_days, mp.gr_days);
                let vendor = mp.vendor.clone().or_else(|| fixed_source(self.cfg, &c.material, &c.plant, release).map(|s| s.vendor.clone()));
                self.requisition(c, seg, RequisitionKind::Standard, (release, delivery, available), vendor, Vec::new(), parent);
                Ok(true)
            }
            Some(SpecialKind::StockTransfer { from_plant }) if item_level => {
                let (release, delivery, available) = schedule(today, date, mp.delivery_days, mp.gr_days);
                let d = DependentReq {
                    material: c.material.clone(),
                    plant: from_plant.clone(),
                    segment: Segment::Plant,
                    quantity: c.quantity,
                    date: release,
                };
                self.add_demand((d.material.clone(), d.plant.clone(), Segment::Plant), d.date, d.quantity, true);
                let kind = RequisitionKind::StockTransfer { from_plant };
                self.requisition(c, seg, kind, (release, delivery, available), None, vec![d], parent);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn requisition(
        &mut self,
        c: &bom::ComponentReq,
        seg: &Segment,
        kind: RequisitionKind,
        dates: (Date, Date, Date),
        vendor: Option<String>,
        components: Vec<DependentReq>,
        parent: &str,
    ) {
        let number = self.number("RQ");
        self.rec.requisitions.push(Requisition {
            number,
            material: c.material.clone(),
            plant: c.plant.clone(),
            segment: seg.clone(),
            kind,
            quantity: c.quantity,
            release: dates.0,
            delivery: dates.1,
            available: dates.2,
            vendor,
            firm: false,
            ordered: Decimal::ZERO,
            components,
            parent: Some(parent.to_string()),
            purchase: None,
        });
    }
}

/// Net requirements by date after a shortage (requirements less receipts of the same day),
/// positive, in date order (optimum lot sizes).
pub(super) fn later_needs(it: impl Iterator<Item = (Date, Decimal)>) -> Vec<(Date, Decimal)> {
    let mut by: BTreeMap<Date, Decimal> = BTreeMap::new();
    for (d, q) in it {
        *by.entry(d).or_default() += q;
    }
    by.into_iter().filter(|(_, q)| *q < Decimal::ZERO).map(|(d, q)| (d, -q)).collect()
}

/// Pairs (material, receiving plant) -> (material, supplying plant) of item-level stock
/// transfers and of withdrawals from an alternative plant: the supplying plant is planned
/// after the receiving one.
pub(super) fn supplying_plants(cfg: &Config) -> Vec<((String, String), (String, String))> {
    let p = &cfg.planning;
    let mut out = Vec::new();
    let kind_of = |k: &Option<String>| k.as_ref().and_then(|k| p.special_procurement.get(k)).map(|s| &s.kind);
    let mut add = |m: &str, plant: &str, kind: Option<&SpecialKind>, item: bool| match kind {
        Some(SpecialKind::Withdrawal { plant: from }) => out.push(((m.to_string(), plant.to_string()), (m.to_string(), from.clone()))),
        Some(SpecialKind::StockTransfer { from_plant }) if item => {
            out.push(((m.to_string(), plant.to_string()), (m.to_string(), from_plant.clone())))
        }
        _ => {}
    };
    for b in &p.boms {
        for i in &b.items {
            add(&i.component, &b.plant, kind_of(&i.special), true);
        }
    }
    for m in &p.materials {
        add(&m.material, &m.plant, kind_of(&m.special), false);
    }
    out
}
