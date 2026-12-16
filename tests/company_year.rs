//! The sample company (a mid-size machinery manufacturer), fiscal year April 2026 - March 2027, end to end.
//!
//! The generator (company_year/generator.rs) posts the year month by month and checks that
//! every request is accepted or refused as intended and that the audit passes after every
//! month. This file then recomputes the year from the generator's business data with plain
//! arithmetic of its own (`Shadow`: quantities, prices, amounts, dates and the rate table; no
//! engine function and no engine output other than document numbers as identities) and
//! compares: stock per material and plant, open purchase-order receipts (GR/IR), every open
//! item, customer and vendor balances, bank, every account of the trial balance and its
//! totals, the opening balances of 2027, and the line-item report at 31 March.

#[path = "company_year/generator.rs"]
mod generator;

use generator::{fd, last, Ev, Rates, Year};
use ledger_kernel::closing;
use ledger_kernel::payments::PaymentRun;
use ledger_kernel::reports::{self, ItemStatus, Selection};
use ledger_kernel::*;
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{BTreeMap, BTreeSet};

fn r(x: Decimal, dp: u32) -> Decimal {
    x.round_dp_with_strategy(dp, RoundingStrategy::MidpointAwayFromZero)
}

fn z() -> Decimal {
    Decimal::ZERO
}

fn dp(cur: &str) -> u32 {
    if cur == "JPY" {
        0
    } else {
        2
    }
}

fn share(total: Decimal, part: Decimal, whole: Decimal, dp: u32) -> Decimal {
    r(total * part / whole, dp)
}

/// Accounts managed by open items in this company.
fn open_item_account(a: &str) -> bool {
    matches!(a, "180300" | "220900" | "123600" | "124800")
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct A {
    doc: Decimal,
    local: Decimal,
}

impl A {
    fn neg(self) -> Self {
        A { doc: -self.doc, local: -self.local }
    }
    fn add(self, o: A) -> Self {
        A { doc: self.doc + o.doc, local: self.local + o.local }
    }
    fn sub(self, o: A) -> Self {
        A { doc: self.doc - o.doc, local: self.local - o.local }
    }
    fn part(self, part: Decimal, whole: Decimal, ddp: u32) -> Self {
        if part == whole {
            self
        } else {
            A { doc: share(self.doc, part, whole, ddp), local: share(self.local, part, whole, 2) }
        }
    }
}

#[derive(Clone, Debug)]
struct Item {
    account: String,
    partner: Option<String>,
    cur: String,
    date: Date,
    doc: Decimal,
    local: Decimal,
    group: Decimal,
    terms: Option<String>,
    blocks: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
struct Po {
    cur: String,
    mat: String,
    plant: String,
    qty: Decimal,
    open: A,
    rq: Decimal,
    rec: A,
}

/// What one document did, kept for its reversal.
#[derive(Clone, Debug, Default)]
struct Eff {
    lines: Vec<(String, Decimal)>,
    stock: Vec<(String, String, Decimal, Decimal)>,
    po: Vec<(String, Decimal, A, bool)>,
    items: Vec<ItemRef>,
    cleared: Vec<ItemRef>,
}

impl Eff {
    fn line(&mut self, acc: &str, local: Decimal) {
        self.lines.push((acc.to_string(), local));
    }
}

/// Items paid with their discount percent, and the amount.
type Paid = (Vec<(ItemRef, Decimal)>, Decimal);

struct Shadow<'a> {
    /// Master data only: partner terms, materials (class, price control), reasons.
    cfg: &'a Config,
    rates: &'a Rates,
    bal: BTreeMap<String, Decimal>,
    debit: Decimal,
    stock: BTreeMap<(String, String), (Decimal, Decimal)>,
    pos: BTreeMap<String, Po>,
    open: BTreeMap<ItemRef, Item>,
    docs: BTreeMap<String, Eff>,
    std: BTreeMap<(String, String), Decimal>,
    errs: Vec<String>,
}

impl<'a> Shadow<'a> {
    fn new(cfg: &'a Config, rates: &'a Rates) -> Self {
        Self {
            cfg,
            rates,
            bal: BTreeMap::new(),
            debit: z(),
            stock: BTreeMap::new(),
            pos: BTreeMap::new(),
            open: BTreeMap::new(),
            docs: BTreeMap::new(),
            std: BTreeMap::new(),
            errs: Vec::new(),
        }
    }

    fn tr(&self, cur: &str, date: Date, x: Decimal) -> Decimal {
        r(x * self.rates.local(cur, date), 2)
    }
    fn grp(&self, cur: &str, date: Date, x: Decimal) -> Decimal {
        r(x * self.rates.group(cur, date), 2)
    }
    fn terms_of(&self, partner: &Option<String>) -> Option<String> {
        partner.as_ref().and_then(|p| self.cfg.partners.get(p)).and_then(|p| p.payment_terms.clone())
    }
    fn stock_account(&self, mat: &str) -> &'static str {
        match self.cfg.materials[mat].valuation_class.as_str() {
            "RAW" => "441400",
            "SEMI" => "840300",
            c => panic!("class {c}"),
        }
    }
    fn standard(&self, mat: &str) -> bool {
        self.cfg.materials[mat].price_control == PriceControl::Standard
    }
    fn std_price(&self, mat: &str, plant: &str) -> Decimal {
        self.std.get(&(mat.to_string(), plant.to_string())).copied().or(self.cfg.materials[mat].standard_price).unwrap_or_default()
    }
    fn have(&self, mat: &str, plant: &str) -> (Decimal, Decimal) {
        self.stock.get(&(mat.to_string(), plant.to_string())).copied().unwrap_or_default()
    }
    fn item(&self, account: &str, partner: Option<String>, cur: &str, date: Date, doc: Decimal, local: Decimal) -> Item {
        let partner_kind = matches!(account, "180300" | "220900");
        Item {
            account: account.to_string(),
            terms: if partner_kind { self.terms_of(&partner) } else { None },
            partner,
            cur: cur.to_string(),
            date,
            doc,
            local,
            group: self.grp(cur, date, doc),
            blocks: BTreeSet::new(),
        }
    }
    /// Share of a value difference that stock takes: by coverage of `q`, never below zero.
    fn stock_share(&self, d: A, mat: &str, plant: &str, q: Decimal, standard: bool, ddp: u32) -> A {
        let (hq, hv) = self.have(mat, plant);
        let ratio = if standard || hq <= z() || q <= z() {
            z()
        } else if hq >= q {
            Decimal::ONE
        } else {
            hq / q
        };
        let mut s = A { doc: r(d.doc * ratio, ddp), local: r(d.local * ratio, 2) };
        if hv + s.local < z() {
            s.local = -hv;
        }
        s
    }
    fn issue_value(&self, mat: &str, plant: &str, q: Decimal) -> Decimal {
        let (hq, hv) = self.have(mat, plant);
        if q == hq {
            hv
        } else {
            share(hv, q, hq, 2)
        }
    }

    // ---------------------------------------------------------------- per request

    fn journal(&self, j: &Journal) -> (Eff, Vec<Item>) {
        let tdate = j.translation_date.unwrap_or(j.date);
        let mut e = Eff::default();
        let mut items = Vec::new();
        let mut sum = z();
        for l in &j.lines {
            let local = match j.rate {
                Some(rate) => r(l.amount * rate, 2),
                None => self.tr(&j.currency, tdate, l.amount),
            };
            sum += local;
            e.line(&l.account, local);
            if open_item_account(&l.account) {
                let mut it = self.item(&l.account, l.partner.clone(), &j.currency, j.date, l.amount, local);
                it.group = self.grp(&j.currency, tdate, l.amount);
                items.push(it);
            }
        }
        if !sum.is_zero() {
            e.line("337200", -sum);
        }
        (e, items)
    }

    fn receipt(&self, g: &GoodsReceipt) -> Eff {
        let ddp = dp(&g.currency);
        let po = self.pos.get(&g.po).cloned().unwrap_or_default();
        let (c, owed_part) = if po.qty < z() {
            let owed = -po.qty;
            let c = g.quantity.min(owed);
            (c, po.open.neg().part(c, owed, ddp))
        } else {
            (z(), A::default())
        };
        let rest_doc = r((g.quantity - c) * g.unit_price, ddp);
        let value = owed_part.add(A { doc: rest_doc, local: self.tr(&g.currency, g.date, rest_doc) });
        let mut e = Eff::default();
        let sa = self.stock_account(&g.material);
        let stock_value = if self.standard(&g.material) {
            let sl = r(self.std_price(&g.material, &g.plant) * g.quantity, 2);
            e.line(sa, sl);
            e.line("333300", value.local - sl);
            sl
        } else {
            e.line(sa, value.local);
            value.local
        };
        e.line("270200", -value.local);
        e.stock.push((g.material.clone(), g.plant.clone(), g.quantity, stock_value));
        e.po.push((g.po.clone(), g.quantity, value, true));
        e
    }

    fn issue(&self, mat: &str, plant: &str, q: Decimal, offset: &str) -> Eff {
        let v = self.issue_value(mat, plant, q);
        let mut e = Eff::default();
        e.line(offset, v);
        e.line(self.stock_account(mat), -v);
        e.stock.push((mat.to_string(), plant.to_string(), -q, -v));
        e
    }

    fn movement(&self, g: &GoodsMovement) -> Eff {
        match g.movement_type.as_str() {
            "GI_CC" => self.issue(&g.material, &g.plant, g.quantity, "510900"),
            "GI_SCRAP" => self.issue(&g.material, &g.plant, g.quantity, "516300"),
            "GR_INITIAL" => {
                let ext = g.value.unwrap_or_default();
                let s = if self.standard(&g.material) { r(self.std_price(&g.material, &g.plant) * g.quantity, 2) } else { ext };
                let mut e = Eff::default();
                e.line(self.stock_account(&g.material), s);
                e.line("333300", ext - s);
                e.line("199000", -ext);
                e.stock.push((g.material.clone(), g.plant.clone(), g.quantity, s));
                e
            }
            "TR_PLANT" => {
                let to = g.to_plant.clone().unwrap_or_default();
                let v = self.issue_value(&g.material, &g.plant, g.quantity);
                let mut e = Eff::default();
                let sa = self.stock_account(&g.material);
                e.line(sa, -v);
                e.line(sa, v);
                e.stock.push((g.material.clone(), g.plant.clone(), -g.quantity, -v));
                e.stock.push((g.material.clone(), to, g.quantity, v));
                e
            }
            t => panic!("movement type {t}"),
        }
    }

    fn invoice(&self, v: &VendorInvoice) -> (Eff, Vec<Item>) {
        let po = self.pos[&v.po].clone();
        let ddp = dp(&po.cur);
        let q = v.quantity;
        let received = po.qty.max(z());
        let matched = q.min(received);
        let excess = q - matched;
        let ed = if excess.is_zero() { z() } else { share(v.amount, excess, q, ddp) };
        let el = self.tr(&po.cur, v.date, ed);
        let vl = self.tr(&po.cur, v.date, v.amount);
        let c = if matched.is_zero() { A::default() } else { po.open.part(matched, po.qty, ddp) };
        let diff_d = v.amount - ed - c.doc;
        let diff_l = vl - el - c.local;
        let (hq, hv) = self.have(&po.mat, &po.plant);
        let ratio = if self.standard(&po.mat) || matched.is_zero() || hq <= z() {
            z()
        } else if hq >= matched {
            Decimal::ONE
        } else {
            hq / matched
        };
        let mut s_l = r(diff_l * ratio, 2);
        if hv + s_l < z() {
            s_l = -hv;
        }
        let mut e = Eff::default();
        e.line("270200", c.local + el);
        e.line(self.stock_account(&po.mat), s_l);
        e.line("333300", diff_l - s_l);
        e.line("220900", -vl);
        if !s_l.is_zero() {
            e.stock.push((po.mat.clone(), po.plant.clone(), z(), s_l));
        }
        e.po.push((v.po.clone(), -q, c.add(A { doc: ed, local: el }).neg(), false));
        // Tolerances: price (500 INR either way, +5% / -10%), quantity (1,000 INR, 10%).
        let mut it = self.item("220900", Some(v.vendor.clone()), &po.cur, v.date, -v.amount, -vl);
        if !matched.is_zero() {
            let price_l = self.tr(&po.cur, v.date, diff_d);
            let pct = if c.doc.is_zero() { None } else { Some(diff_d * Decimal::ONE_HUNDRED / c.doc) };
            let abs_hit = price_l > Decimal::from(500) || price_l < Decimal::from(-500);
            let pct_hit = match pct {
                Some(p) => p > Decimal::from(5) || p < Decimal::from(-10),
                None => !price_l.is_zero(),
            };
            if abs_hit || pct_hit {
                it.blocks.insert("Price".into());
            }
        }
        if !excess.is_zero() {
            let pct = if received.is_zero() { None } else { Some(excess * Decimal::ONE_HUNDRED / received) };
            let hit = el > Decimal::from(1000) || pct.is_none_or(|p| p > Decimal::TEN);
            if hit {
                it.blocks.insert("Quantity".into());
            }
        }
        (e, vec![it])
    }

    fn ret(&self, rt: &ReturnToVendor) -> Eff {
        let po = self.pos[&rt.po].clone();
        let ddp = dp(&po.cur);
        let q = rt.quantity;
        let uninvoiced = po.qty.max(z());
        let p1 = q.min(uninvoiced);
        let mut e_val = if p1.is_zero() { A::default() } else { po.open.part(p1, po.qty, ddp) };
        let p2 = q - p1;
        if !p2.is_zero() {
            let invoiced_q = po.rq - po.qty;
            e_val = e_val.add(po.rec.sub(po.open).part(p2, invoiced_q, ddp));
        }
        let (hq, hv) = self.have(&po.mat, &po.plant);
        let sl = if q == hq {
            hv
        } else if self.standard(&po.mat) {
            share(hv, q, hq, 2)
        } else if hv >= e_val.local {
            e_val.local
        } else {
            hv
        };
        let mut e = Eff::default();
        e.line("270200", e_val.local);
        e.line(self.stock_account(&po.mat), -sl);
        e.line("333300", sl - e_val.local);
        e.stock.push((po.mat.clone(), po.plant.clone(), -q, -sl));
        e.po.push((rt.po.clone(), -q, e_val.neg(), true));
        e
    }

    fn credit(&self, v: &VendorCredit) -> (Eff, Vec<Item>) {
        let po = self.pos[&v.po].clone();
        let ddp = dp(&po.cur);
        let q = v.quantity;
        let a = A { doc: v.amount, local: self.tr(&po.cur, v.date, v.amount) };
        let ahead = (-po.qty).max(z());
        let (vendor, grir_line, grir_q, cost) = match v.kind {
            CreditKind::CreditMemo => {
                let pa = q.min(ahead);
                let mut ev = if pa.is_zero() { A::default() } else { po.open.neg().part(pa, ahead, ddp) };
                let rest = q - pa;
                if !rest.is_zero() {
                    ev = ev.add(po.rec.part(rest, po.rq, ddp));
                }
                (a, ev.neg(), q, ev.sub(a))
            }
            _ => {
                let cost = if v.kind == CreditKind::SubsequentDebit { a } else { a.neg() };
                let na = q.min(ahead);
                let mut g = if na.is_zero() { A::default() } else { cost.part(na, q, ddp) };
                if po.open.doc <= z() && g.doc < po.open.doc {
                    g.doc = po.open.doc;
                }
                if po.open.local <= z() && g.local < po.open.local {
                    g.local = po.open.local;
                }
                (cost.neg(), g, z(), cost.sub(g))
            }
        };
        let s = self.stock_share(cost, &po.mat, &po.plant, q, self.standard(&po.mat), ddp);
        let mut e = Eff::default();
        e.line("270200", grir_line.local);
        e.line(self.stock_account(&po.mat), s.local);
        e.line("333300", cost.local - s.local);
        e.line("220900", vendor.local);
        if !s.local.is_zero() {
            e.stock.push((po.mat.clone(), po.plant.clone(), z(), s.local));
        }
        if grir_line != A::default() {
            e.po.push((v.po.clone(), grir_q, grir_line.neg(), false));
        }
        let mut it = self.item("220900", Some(v.vendor.clone()), &po.cur, v.date, vendor.doc, vendor.local);
        it.group = self.grp(&po.cur, v.date, vendor.doc);
        (e, vec![it])
    }

    fn price_change(&self, p: &PriceChange) -> Eff {
        let mut e = Eff::default();
        let same = self.standard(&p.material) && self.std_price(&p.material, &p.plant) == p.price;
        if !same {
            let (hq, hv) = self.have(&p.material, &p.plant);
            let dv = r(hq * p.price, 2) - hv;
            if !dv.is_zero() {
                e.line(self.stock_account(&p.material), dv);
                e.line(if -dv < z() { "336300" } else { "336000" }, -dv);
                e.stock.push((p.material.clone(), p.plant.clone(), z(), dv));
            }
        }
        e
    }

    fn material_value(&self, m: &MaterialValue) -> Eff {
        let a = A { doc: m.amount, local: m.amount };
        let s = self.stock_share(a, &m.material, &m.plant, m.quantity, self.standard(&m.material), 2);
        let mut e = Eff::default();
        e.line(self.stock_account(&m.material), s.local);
        e.line("333300", a.local - s.local);
        e.line(&m.offset_account, -a.local);
        if !s.local.is_zero() {
            e.stock.push((m.material.clone(), m.plant.clone(), z(), s.local));
        }
        e
    }

    fn grir_maintenance(&self, g: &GrirMaintenance) -> Eff {
        let po = self.pos[&g.po].clone();
        let offset = po.open.neg();
        let s = self.stock_share(offset, &po.mat, &po.plant, po.qty.abs(), self.standard(&po.mat) || po.qty.is_zero(), dp(&po.cur));
        let mut e = Eff::default();
        e.line("270200", po.open.local);
        e.line(self.stock_account(&po.mat), s.local);
        e.line("333300", offset.local - s.local);
        if !s.local.is_zero() {
            e.stock.push((po.mat.clone(), po.plant.clone(), z(), s.local));
        }
        e.po.push((g.po.clone(), -po.qty, po.open.neg(), false));
        e
    }

    fn grir_regroup(&self) -> Eff {
        let (mut rl, mut il) = (z(), z());
        for p in self.pos.values() {
            if p.open.local > z() {
                rl += p.open.local;
            } else {
                il += p.open.local;
            }
        }
        let mut e = Eff::default();
        e.line("270600", rl);
        e.line("270800", -rl);
        e.line("270600", il);
        e.line("271000", -il);
        e
    }

    fn clearing(&mut self, c: &Clearing, disc_pct: &[Decimal]) -> (Eff, Vec<Item>) {
        let kind = match c.account.as_str() {
            "180300" => AccountKind::Customer,
            "220900" => AccountKind::Vendor,
            _ => AccountKind::Gl,
        };
        let ddp = dp(&c.currency);
        let mut items = Vec::new();
        for it in &c.items {
            match self.open.get(it) {
                Some(x) => items.push((it.clone(), x.clone())),
                None => self.errs.push(format!("clearing {}: item {it:?} not open in the recomputation", c.date)),
            }
        }
        let sd: Decimal = items.iter().map(|x| x.1.doc).sum();
        let sl: Decimal = items.iter().map(|x| x.1.local).sum();
        let mut e = Eff::default();
        let mut new = Vec::new();
        let mut bdoc = z();
        if let Some((acc, amt)) = &c.bank {
            let inflow = match kind {
                AccountKind::Customer => true,
                AccountKind::Vendor => false,
                AccountKind::Gl => sd >= z(),
            };
            bdoc = if inflow { *amt } else { -*amt };
            let bl = self.tr(&c.currency, c.date, bdoc);
            e.line(acc, bl);
            if open_item_account(acc) {
                new.push(self.item(acc, None, &c.currency, c.date, bdoc, bl));
            }
        }
        match c.mode {
            ClearingMode::Partial | ClearingMode::OnAccount => {
                let bl = self.tr(&c.currency, c.date, bdoc);
                e.line(&c.account, -bl);
                let mut it = self.item(&c.account, c.partner.clone(), &c.currency, c.date, -bdoc, -bl);
                it.group = -self.grp(&c.currency, c.date, bdoc);
                new.push(it);
                return (e, new);
            }
            ClearingMode::Full | ClearingMode::Residual => {}
        }
        e.line(&c.account, -sl);
        let mut disc = z();
        if c.mode == ClearingMode::Full && kind != AccountKind::Gl {
            for (i, (_, x)) in items.iter().enumerate() {
                let pct = disc_pct.get(i).copied().unwrap_or_default();
                disc += r(x.doc * pct / Decimal::ONE_HUNDRED, ddp);
            }
        }
        let diff = sd - bdoc - disc;
        if !disc.is_zero() {
            e.line(if kind == AccountKind::Customer { "564900" } else { "952400" }, self.tr(&c.currency, c.date, disc));
            if !diff.is_zero() {
                self.errs.push(format!("clearing {}: discount and difference together are not modelled", c.date));
            }
        }
        if !diff.is_zero() {
            let dl = self.tr(&c.currency, c.date, diff);
            if c.mode == ClearingMode::Residual {
                e.line(&c.account, dl);
                let first = items.first().map(|x| x.1.clone());
                let mut it = self.item(&c.account, c.partner.clone(), &c.currency, c.date, diff, dl);
                it.terms = first.and_then(|f| f.terms);
                new.push(it);
            } else {
                let reason_acc = c.reason.as_ref().and_then(|x| self.cfg.difference_reasons.get(x)).and_then(|x| x.account.clone());
                let acc = reason_acc.unwrap_or_else(|| (if diff < z() { "408010" } else { "406400" }).to_string());
                e.line(&acc, dl);
            }
        }
        let il = -e.lines.iter().map(|x| x.1).sum::<Decimal>();
        if !il.is_zero() {
            e.line(if il > z() { "330600" } else { "330900" }, il);
        }
        e.cleared = items.into_iter().map(|x| x.0).collect();
        (e, new)
    }

    /// Month-end valuation of one account in one currency: (lines, anything to value).
    fn valuation(&self, v: &FxValuation) -> (Eff, bool) {
        let key = v.key_date;
        let fl = self.rates.local(&v.currency, key);
        let fg = self.rates.group(&v.currency, key);
        let value_local = v.currency != "INR";
        let value_group = v.currency != "USD";
        let mut by_partner: BTreeMap<Option<String>, (Decimal, Decimal)> = BTreeMap::new();
        for it in self.open.values().filter(|x| x.account == v.account && x.cur == v.currency && x.date <= key) {
            let dl = if value_local { r(it.doc * fl, 2) - it.local } else { z() };
            let dg = if value_group { r(it.doc * fg, 2) - it.group } else { z() };
            let e = by_partner.entry(it.partner.clone()).or_default();
            e.0 += dl;
            e.1 += dg;
        }
        let any = by_partner.values().any(|(l, g)| !l.is_zero() || !g.is_zero());
        let adjustment = if v.account == "180300" { "180600" } else { "221800" };
        let mut e = Eff::default();
        for (l, _) in by_partner.values() {
            if !l.is_zero() {
                e.line(adjustment, *l);
                e.line(if *l > z() { "331500" } else { "331200" }, -*l);
            }
        }
        (e, any)
    }

    /// Which vendor items a payment run pays, with which discount (company rules: pay now if
    /// waiting for the next run would miss the discount or the net due date).
    fn run_check(&mut self, run: &PaymentRun, paid: &[generator::RunPayment]) {
        let mut want: BTreeMap<Option<String>, Vec<(ItemRef, Decimal)>> = BTreeMap::new();
        for (r_, it) in &self.open {
            if it.account != "220900" || it.cur != "INR" || !it.blocks.is_empty() {
                continue;
            }
            let invoice_side = it.local < z() || (it.local.is_zero() && it.doc < z());
            let (tier, net) = if invoice_side {
                match it.terms.as_deref() {
                    Some("2-10N30") => (Some((it.date.add_days(10), Decimal::TWO)), it.date.add_days(30)),
                    Some("N30") => (None, it.date.add_days(30)),
                    t => panic!("terms {t:?}"),
                }
            } else {
                (None, it.date)
            };
            let pct = match tier.filter(|(d, _)| *d >= run.date) {
                Some((d, p)) => (d < run.next_date).then_some(p),
                None => (net < run.next_date).then_some(z()),
            };
            if let Some(p) = pct {
                want.entry(it.partner.clone()).or_default().push((r_.clone(), p));
            }
        }
        let mut got: BTreeMap<Option<String>, Paid> = BTreeMap::new();
        for p in paid {
            let mut items = p.items.clone();
            items.sort();
            got.insert(p.partner.clone(), (items, p.amount));
        }
        for (partner, mut items) in want {
            items.sort();
            let sum: Decimal = items.iter().map(|(i, _)| self.open[i].doc).sum();
            let disc: Decimal = items.iter().map(|(i, p)| r(self.open[i].doc * p / Decimal::ONE_HUNDRED, 2)).sum();
            let amount = -(sum - disc);
            if amount < z() {
                continue;
            }
            match got.remove(&partner) {
                Some((g, a)) => {
                    let same = g.len() == items.len() && g.iter().zip(&items).all(|(x, y)| x.0 == y.0 && x.1 == y.1);
                    if !same || a != amount {
                        self.errs.push(format!("payment run {} {partner:?}: engine pays {g:?} = {a}, recomputed {items:?} = {amount}", run.date));
                    }
                }
                None => self.errs.push(format!("payment run {} {partner:?}: not paid, recomputed {items:?}", run.date)),
            }
        }
        for (partner, g) in got {
            self.errs.push(format!("payment run {} {partner:?}: engine pays {g:?}, recomputation pays nothing", run.date));
        }
    }

    fn apply(&mut self, doc: &str, e: Eff, new: Vec<Item>, created: &[ItemRef]) {
        for (a, l) in &e.lines {
            *self.bal.entry(a.clone()).or_default() += *l;
            if *l > z() {
                self.debit += *l;
            }
        }
        for (m, p, q, v) in &e.stock {
            let s = self.stock.entry((m.clone(), p.clone())).or_default();
            s.0 += *q;
            s.1 += *v;
        }
        for (po, q, a, receipt) in &e.po {
            let p = self.pos.get_mut(po).unwrap_or_else(|| panic!("order {po}"));
            p.qty += *q;
            p.open = p.open.add(*a);
            if *receipt {
                p.rq += *q;
                p.rec = p.rec.add(*a);
            }
        }
        for it in &e.cleared {
            if self.open.remove(it).is_none() {
                self.errs.push(format!("{doc}: clears {it:?}, not open in the recomputation"));
            }
        }
        if new.len() != created.len() {
            self.errs.push(format!("{doc}: recomputation opens {} items, engine {}", new.len(), created.len()));
        }
        let mut e = e;
        for (it, r_) in new.into_iter().zip(created) {
            e.items.push(r_.clone());
            self.open.insert(r_.clone(), it);
        }
        self.docs.insert(doc.to_string(), e);
    }

    fn event(&mut self, ev: &Ev) {
        match ev {
            Ev::Run { run, payments } => self.run_check(run, payments),
            Ev::NothingToValue { req } => {
                if let Request::FxValuation(v) = req {
                    if self.valuation(v).1 {
                        self.errs.push(format!(
                            "valuation {} {} {}: engine found nothing to value, recomputation does",
                            v.key_date, v.account, v.currency
                        ));
                    }
                }
            }
            Ev::Posted { req, doc, created, disc } => {
                let (e, new) = match req {
                    Request::Journal(j) => self.journal(j),
                    Request::GoodsReceipt(g) => {
                        self.pos.entry(g.po.clone()).or_insert_with(|| Po {
                            cur: g.currency.clone(),
                            mat: g.material.clone(),
                            plant: g.plant.clone(),
                            ..Po::default()
                        });
                        (self.receipt(g), vec![])
                    }
                    Request::GoodsIssue(g) => (self.issue(&g.material, &g.plant, g.quantity, "510900"), vec![]),
                    Request::GoodsMovement(g) => (self.movement(g), vec![]),
                    Request::VendorInvoice(v) => self.invoice(v),
                    Request::ReturnToVendor(x) => (self.ret(x), vec![]),
                    Request::VendorCredit(x) => self.credit(x),
                    Request::PriceChange(p) => {
                        let e = self.price_change(p);
                        if self.standard(&p.material) {
                            self.std.insert((p.material.clone(), p.plant.clone()), p.price);
                        }
                        (e, vec![])
                    }
                    Request::MaterialValue(x) => (self.material_value(x), vec![]),
                    Request::GrirMaintenance(g) => (self.grir_maintenance(g), vec![]),
                    Request::GrirRegroup(_) => (self.grir_regroup(), vec![]),
                    Request::Clearing(c) => self.clearing(c, disc),
                    Request::ChangeItem(c) => {
                        if let Some(it) = self.open.get_mut(&c.item) {
                            for b in &c.release {
                                it.blocks.remove(&format!("{b:?}"));
                            }
                        }
                        (Eff::default(), vec![])
                    }
                    Request::FxValuation(v) => {
                        let (e, any) = self.valuation(v);
                        if !any {
                            self.errs.push(format!(
                                "valuation {} {} {}: engine posted, recomputation finds nothing to value",
                                v.key_date, v.account, v.currency
                            ));
                        }
                        (e, vec![])
                    }
                    Request::Cheque(_) => {
                        self.errs.push("cheque requests are not modelled by the recomputation".into());
                        (Eff::default(), vec![])
                    }
                    Request::Logistics(_) => {
                        self.errs.push("logistics requests are not modelled by this recomputation".to_string());
                        return;
                    }
                    Request::Controlling(_) => {
                        self.errs.push("controlling requests are not modelled by this recomputation".to_string());
                        return;
                    }
                    Request::Treasury(_) | Request::Lease(_) => {
                        self.errs.push("treasury and lease requests are not modelled by this recomputation".to_string());
                        return;
                    }
                    Request::Reversal(x) => {
                        let Some(orig) = self.docs.get(&x.document).cloned() else {
                            self.errs.push(format!("reversal of unknown {}", x.document));
                            return;
                        };
                        let e = Eff {
                            lines: orig.lines.iter().map(|(a, l)| (a.clone(), -*l)).collect(),
                            stock: orig.stock.iter().map(|(m, p, q, v)| (m.clone(), p.clone(), -*q, -*v)).collect(),
                            po: orig.po.iter().map(|(po, q, a, rc)| (po.clone(), -*q, a.neg(), *rc)).collect(),
                            items: vec![],
                            cleared: orig.items.clone(),
                        };
                        if !orig.cleared.is_empty() {
                            self.errs.push(format!("reversal of clearing {} not modelled", x.document));
                        }
                        (e, vec![])
                    }
                    // Payables/receivables transactions are not generated by the company year.
                    Request::Items(x) => {
                        self.errs.push(format!("unexpected {} in the company year", x.transaction()));
                        return;
                    }
                    Request::Tax(_) => {
                        self.errs.push("tax requests are not modelled".to_string());
                        return;
                    }
                    Request::Sales(_) => {
                        self.errs.push("sales requests are not modelled by the year check".into());
                        return;
                    }
                    Request::Gl(_) => {
                        self.errs.push("general-ledger extension requests are not modelled by the shadow".to_string());
                        (Eff::default(), vec![])
                    }
                    Request::Quality(_) => {
                        self.errs.push("quality requests are not modelled by the year check".into());
                        return;
                    }
                    Request::Asset(_) => {
                        self.errs.push("asset requests are not modelled by the year check".into());
                        return;
                    }
                    Request::Ledger(_) => {
                        self.errs.push("ledger-group postings are not modelled by the shadow".to_string());
                        (Eff::default(), vec![])
                    }
                    // Request kinds added later (controls, dimensions, group, trade, ...) are not
                    // generated by the company year; like the arms above, an unexpected one is an
                    // error, but a new kind no longer breaks this test's build.
                    #[allow(unreachable_patterns)]
                    _ => {
                        self.errs.push("request kind not modelled by the year check".to_string());
                        return;
                    }
                };
                self.apply(doc, e, new, created);
            }
        }
    }
}

fn year() -> &'static Year {
    use std::sync::OnceLock;
    static Y: OnceLock<Year> = OnceLock::new();
    Y.get_or_init(generator::run)
}

fn shadow(y: &Year) -> Shadow<'_> {
    let mut sh = Shadow::new(&y.k.config, &y.rates);
    for ev in &y.events {
        sh.event(ev);
    }
    sh
}

#[test]
fn every_request_does_what_was_intended_and_audit_holds_every_month() {
    let y = year();
    assert!(y.failures.is_empty(), "failures:\n{}", y.failures.join("\n"));
    assert_eq!(y.audits, 13);
    assert!(y.refusals.len() >= 15, "{:?}", y.refusals);
    check::audit(&y.k.config, &y.k.state).unwrap();
}

#[test]
fn independent_recomputation_matches() {
    let y = year();
    let st = &y.k.state;
    let sh = shadow(y);
    let mut errs = sh.errs.clone();
    let ye = last(11);

    // Every account, from the trial balance.
    let tb = closing::trial_balance(&y.k.config, st, 2026, ye).unwrap();
    let accounts: BTreeSet<String> = sh.bal.keys().cloned().chain(tb.iter().map(|r_| r_.account.clone())).collect();
    for a in &accounts {
        let want = sh.bal.get(a).copied().unwrap_or_default();
        let row = tb.iter().find(|r_| &r_.account == a);
        let got = row.map(|r_| r_.closing).unwrap_or_default();
        if got != want || st.balance(a).local != want {
            errs.push(format!("account {a}: trial balance {got}, ledger {}, recomputed {want}", st.balance(a).local));
        }
    }
    let (td, tc): (Decimal, Decimal) = tb.iter().fold((z(), z()), |a, r_| (a.0 + r_.debit, a.1 + r_.credit));
    if td != tc || td != sh.debit {
        errs.push(format!("trial balance totals: debit {td}, credit {tc}, recomputed {}", sh.debit));
    }

    // Stock per material and plant.
    let keys: BTreeSet<(String, String)> = sh.stock.keys().cloned().chain(st.stock.keys().cloned()).collect();
    for k in keys {
        let want = sh.stock.get(&k).copied().unwrap_or_default();
        let got = st.stock_of(&k.0, &k.1);
        if got.quantity != want.0 || got.local != want.1 {
            errs.push(format!("stock {k:?}: engine {} / {}, recomputed {} / {}", got.quantity, got.local, want.0, want.1));
        }
    }

    // GR/IR per order.
    for (po, p) in &sh.pos {
        let o = st.open_receipts.get(po);
        let (q, l) = o.map(|o| (o.quantity, o.local)).unwrap_or_default();
        if q != p.qty || l != p.open.local {
            errs.push(format!("GR/IR {po}: engine {q} / {l}, recomputed {} / {}", p.qty, p.open.local));
        }
    }

    // Open items: the same set, the same amounts, the same payment blocks.
    let mine: BTreeSet<&ItemRef> = sh.open.keys().collect();
    let theirs: BTreeSet<&ItemRef> = st.open.iter().collect();
    for x in mine.symmetric_difference(&theirs) {
        errs.push(format!("open item {x:?}: only in {}", if mine.contains(x) { "recomputation" } else { "engine" }));
    }
    for (rf, it) in &sh.open {
        if let Some(l) = st.documents.get(&rf.document).and_then(|d| d.lines.iter().find(|l| l.no == rf.line)) {
            let blocks: BTreeSet<String> = st.blocks_of(rf).iter().map(|b| format!("{b:?}")).collect();
            if l.doc != it.doc
                || l.local != it.local
                || l.group != it.group
                || blocks != it.blocks
                || l.account != it.account
                || l.partner != it.partner
            {
                errs.push(format!(
                    "open item {rf:?}: engine {} {} {} {blocks:?}, recomputed {} {} {} {:?}",
                    l.doc, l.local, l.group, it.doc, it.local, it.group, it.blocks
                ));
            }
        }
    }

    // Customer and vendor balances per partner and currency.
    let mut engine_p: BTreeMap<(String, String, String), (Decimal, Decimal)> = BTreeMap::new();
    for rf in &st.open {
        let d = &st.documents[&rf.document];
        let l = d.lines.iter().find(|l| l.no == rf.line).unwrap();
        let e = engine_p.entry((l.account.clone(), l.partner.clone().unwrap_or_default(), d.currency.clone())).or_default();
        e.0 += l.doc;
        e.1 += l.local;
    }
    let mut mine_p: BTreeMap<(String, String, String), (Decimal, Decimal)> = BTreeMap::new();
    for it in sh.open.values() {
        let e = mine_p.entry((it.account.clone(), it.partner.clone().unwrap_or_default(), it.cur.clone())).or_default();
        e.0 += it.doc;
        e.1 += it.local;
    }
    if engine_p != mine_p {
        errs.push(format!("partner balances: engine {engine_p:?}\nrecomputed {mine_p:?}"));
    }
    println!("\nOpen balances at 31 March 2027 (account, partner, currency: document currency / INR)");
    for ((a, p, c), (d, l)) in &mine_p {
        println!("| {a} | {p} | {c} | {d} | {l} |");
    }
    for a in ["111400", "180300", "220900", "270200", "441400", "840300", "860500", "473310"] {
        println!("balance {a}: {}", sh.bal.get(a).copied().unwrap_or_default());
    }
    assert!(errs.is_empty(), "{} differences:\n{}", errs.len(), errs.join("\n"));
}

#[test]
fn carry_forward_into_2027() {
    let y = year();
    let st = &y.k.state;
    let sh = shadow(y);
    let open = closing::carry_forward(&y.k.config, st, 2027, None).unwrap();
    let (l, g): (Decimal, Decimal) = open.lines.iter().fold((z(), z()), |a, x| (a.0 + x.local, a.1 + x.group));
    assert_eq!((l, g), (z(), z()), "opening balances of 2027 do not net to zero");
    let pl: Decimal = y.k.config.accounts.iter().filter(|(_, a)| a.pl_type.is_some()).map(|(no, _)| st.balance(no).local).sum();
    let mut by_acc: BTreeMap<String, (Decimal, Decimal)> = BTreeMap::new();
    for x in &open.lines {
        let e = by_acc.entry(x.account.clone()).or_default();
        e.0 += x.local;
        e.1 += x.group;
        assert!(y.k.config.accounts[&x.account].pl_type.is_none(), "P&L account {} carried forward", x.account);
    }
    for (no, a) in &y.k.config.accounts {
        if a.pl_type.is_some() {
            continue;
        }
        let got = by_acc.get(no).copied().unwrap_or_default();
        let b = st.balance(no);
        let (want_l, want_g) = if no == "473310" {
            let plg: Decimal = y.k.config.accounts.iter().filter(|(_, a)| a.pl_type.is_some()).map(|(n_, _)| st.balance(n_).group).sum();
            (b.local + pl, b.group + plg)
        } else {
            (b.local, b.group)
        };
        assert_eq!(got, (want_l, want_g), "opening of {no}");
        let recomputed = if no == "473310" {
            sh.bal.iter().filter(|(n_, _)| y.k.config.accounts[*n_].pl_type.is_some() || *n_ == "473310").map(|x| *x.1).sum()
        } else {
            sh.bal.get(no).copied().unwrap_or_default()
        };
        assert_eq!(got.0, recomputed, "opening of {no} against the recomputation");
    }
    // Customers and vendors open per partner and currency, in document currency.
    for x in open.lines.iter().filter(|x| x.account == "180300" || x.account == "220900") {
        let want: Decimal = sh.open.values().filter(|i| i.account == x.account && i.partner == x.partner && i.cur == x.currency).map(|i| i.doc).sum();
        assert_eq!(x.doc, want, "opening {} {:?} {}", x.account, x.partner, x.currency);
    }
    println!("2027 opening: {} lines, retained earnings {}, hash {}", open.lines.len(), by_acc["473310"].0, open.hash);
}

#[test]
fn line_item_report_at_year_end_equals_open_items() {
    let y = year();
    let st = &y.k.state;
    let ye = last(11);
    let sel = Selection {
        account: None,
        partner: None,
        kind: None,
        status: ItemStatus::Open { key_date: Some(ye) },
        due_from: None,
        due_to: None,
        today: ye,
        offset: 0,
        limit: None,
    };
    let rows = reports::line_items(&y.k.config, st, &sel).unwrap();
    let listed: BTreeSet<ItemRef> = rows.iter().filter(|r_| r_.open).map(|r_| r_.item.clone()).collect();
    let open: BTreeSet<ItemRef> = st.open.iter().filter(|r_| st.documents[&r_.document].date <= ye).cloned().collect();
    assert_eq!(listed, open);
    let mut sums: BTreeMap<String, Decimal> = BTreeMap::new();
    for r_ in rows.iter().filter(|r_| r_.open) {
        *sums.entry(r_.account.clone()).or_default() += r_.local;
    }
    for (a, s_) in &sums {
        assert_eq!(*s_, st.balance(a).local, "report total of {a}");
    }
    assert!(fd(11, 31) == ye);
    // Valuated amount = document amount at the 31 March closing rate (the March valuation).
    for r_ in rows.iter().filter(|r_| r_.open && (r_.account == "180300" || r_.account == "220900")) {
        let want = if r_.currency == "INR" { r_.local } else { r(r_.doc * y.rates.local(&r_.currency, ye), 2) };
        assert_eq!(r_.valuated_local, want, "valuated amount of {:?}", r_.item);
    }
}

#[test]
fn summary_of_the_year() {
    let y = year();
    let st = &y.k.state;
    let mut by_type: BTreeMap<String, usize> = BTreeMap::new();
    for d in st.documents.values() {
        *by_type.entry(d.doc_type.clone()).or_default() += 1;
    }
    println!("\n| Document type | Documents |\n|---|---|");
    for (t, c) in &by_type {
        println!("| {t} | {c} |");
    }
    println!("| total | {} |", st.documents.len());
    let reversals = st.documents.values().filter(|d| d.reverses.is_some()).count();
    println!("reversal documents: {reversals}; open items at year end: {}; events: {}", st.open.len(), y.events.len());
    println!("\nDeliberate refusals:");
    for (what, why) in &y.refusals {
        println!("| {what} | {why} |");
    }
    let tb = closing::trial_balance(&y.k.config, st, 2026, last(11)).unwrap();
    println!("\n| Account | Name | Debit | Credit | Closing |\n|---|---|---|---|---|");
    for r_ in &tb {
        println!("| {} | {} | {} | {} | {} |", r_.account, y.k.config.accounts[&r_.account].name, r_.debit, r_.credit, r_.closing);
    }
    for ((m, p), s_) in &st.stock {
        println!("stock {m} {p}: {} units, INR {}", s_.quantity, s_.local);
    }
}
