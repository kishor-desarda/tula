//! Forecast of a material's requirements (PLN-076): a forecast model applied to the
//! consumption history of past periods gives the quantities of the coming periods, recorded
//! as planned independent requirements (one per period, dated on the first day of the
//! period) that the requirements run plans like any other (build decision 29).
//!
//! Models (history oldest first, `n` periods):
//! * constant: average of the last `periods` values (moving average);
//! * trend: least-squares line through (1, x1) … (n, xn), value of period n + k is
//!   a + b x (n + k) with b = (n Σ t x − Σ t Σ x) / (n Σ t² − (Σ t)²), a = (Σ x − b Σ t) / n;
//! * exponential smoothing (first order): s1 = x1, s(t) = α x(t) + (1 − α) s(t − 1); every
//!   future period gets s(n).
//!
//! Values are rounded up to three decimals; a negative value is zero. A forecast replaces the
//! requirements of an earlier forecast with the same id.

use super::*;

/// Forecast model (PLN-076).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Model {
    /// Moving average of the last `periods` history values.
    Constant { periods: u32 },
    /// Linear trend by least squares.
    Trend,
    /// First-order exponential smoothing with factor `alpha` (0 < alpha <= 1).
    Smoothing { alpha: Decimal },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forecast {
    /// Id of the forecast; its requirements are `<id>/1`, `<id>/2`, ...
    pub id: String,
    /// Forecast date: the first forecast period is the one after the period of this date.
    pub date: Date,
    pub material: String,
    pub plant: String,
    /// Week or month.
    pub period: Period,
    /// Consumption of the past periods, oldest first.
    pub history: Vec<Decimal>,
    pub model: Model,
    /// Number of future periods forecast.
    pub periods: u32,
}

/// Forecast values of the coming periods.
pub fn values(history: &[Decimal], model: &Model, periods: u32) -> R<Vec<Decimal>> {
    use crate::engine::{div, mul};
    if history.is_empty() {
        return Err(rule("forecast", "a forecast needs consumption history"));
    }
    let n = Decimal::from(history.len() as u64);
    let raw: Vec<Decimal> = match model {
        Model::Constant { periods: p } => {
            if *p == 0 {
                return Err(rule("forecast", "the moving average needs at least one period"));
            }
            let take = (*p as usize).min(history.len());
            let avg = div(history.iter().skip(history.len() - take).copied().sum(), Decimal::from(take as u64))?;
            vec![avg; periods as usize]
        }
        Model::Trend => {
            let (mut st, mut sx, mut stx, mut stt) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
            for (i, x) in history.iter().enumerate() {
                let t = Decimal::from(i as u64 + 1);
                st += t;
                sx += *x;
                stx += mul(t, *x)?;
                stt += t * t;
            }
            let den = n * stt - st * st;
            let b = if den.is_zero() { Decimal::ZERO } else { div(mul(n, stx)? - mul(st, sx)?, den)? };
            let a = div(sx - mul(b, st)?, n)?;
            (1..=periods).map(|k| Ok(a + mul(b, n + Decimal::from(k))?)).collect::<R<Vec<_>>>()?
        }
        Model::Smoothing { alpha } => {
            if *alpha <= Decimal::ZERO || *alpha > Decimal::ONE {
                return Err(rule("forecast", "the smoothing factor lies above 0 and up to 1"));
            }
            let mut s = history.first().copied().unwrap_or_default();
            for x in history.iter().skip(1) {
                s = mul(*alpha, *x)? + mul(Decimal::ONE - *alpha, s)?;
            }
            vec![s; periods as usize]
        }
    };
    Ok(raw.into_iter().map(|v| round_up(v.max(Decimal::ZERO))).collect())
}

/// First day of the period after the one holding `date`, and of the following ones.
fn period_starts(p: Period, date: Date, count: u32) -> R<Vec<Date>> {
    let mut out = Vec::new();
    match p {
        Period::Month => {
            let mut d = Date::new(date.y, date.m, 1);
            for _ in 0..count {
                d = d.add_months(1, Some(1));
                out.push(d);
            }
        }
        Period::Week => {
            // Day number 0 (1 Jan 1970) was a Thursday; weeks run Monday to Sunday.
            let monday = (date.day_number() + 3).div_euclid(7) * 7 - 3;
            for k in 1..=i64::from(count) {
                out.push(Date::from_day_number(monday + 7 * k));
            }
        }
        _ => return Err(rule("forecast", "forecast periods are weeks or months")),
    }
    Ok(out)
}

pub(crate) fn build(cfg: &Config, st: &State, f: &Forecast) -> R<Draft> {
    if f.id.trim().is_empty() || f.id.contains('/') {
        return Err(rule(&f.id, "a forecast id is given and holds no '/'"));
    }
    crate::engine::material(cfg, &f.material)?;
    let mp = cfg.planning.material(&f.material, &f.plant).ok_or_else(|| rule(&f.material, "no planning data in the plant"))?;
    if mp.blocked.contains(&Blocked::Planning) {
        return Err(rule(&f.material, "material blocked for planning"));
    }
    if f.periods == 0 || f.periods > 520 {
        return Err(rule(&f.id, "a forecast covers 1 to 520 periods"));
    }
    if f.history.iter().any(|x| *x < Decimal::ZERO || *x > crate::engine::MAX_AMOUNT) {
        return Err(rule(&f.id, "history values lie between zero and the amount limit"));
    }
    let vals = values(&f.history, &f.model, f.periods)?;
    let dates = period_starts(f.period, f.date, f.periods)?;
    let mut independent = Vec::new();
    let prefix = format!("{}/", f.id);
    let mut ids = BTreeSet::new();
    for (k, (v, d)) in vals.iter().zip(dates).enumerate() {
        let id = format!("{prefix}{}", k + 1);
        ids.insert(id.clone());
        independent.push(IndependentReq { id, material: f.material.clone(), plant: f.plant.clone(), segment: Segment::Plant, date: d, quantity: *v });
    }
    // Requirements of an earlier forecast with this id beyond the new horizon are deleted.
    for (id, old) in st.planning.independent.range(prefix.clone()..) {
        if !id.starts_with(&prefix) {
            break;
        }
        if !ids.contains(id) {
            independent.push(IndependentReq { quantity: Decimal::ZERO, ..old.clone() });
        }
    }
    let rec = PlanningRecord { independent, next: st.planning.next, ..Default::default() };
    Ok(draft(cfg, f.date, format!("Forecast {} {}", f.id, f.material), rec))
}
