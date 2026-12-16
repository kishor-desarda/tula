//! Progress of project activities weighted into the project elements (PROJ-068).
//!
//! Progress is entered per activity (percentage complete at a date). The progress of an element
//! is its own entered progress when it has one (`ProgressEntry`, unchanged); otherwise the
//! weighted average of the latest progress of the activities assigned to the element and to the
//! elements below it, so it rolls up the hierarchy. The weight of an activity is configured in
//! `ProjectsConfig.progress_weights` (network -> activity -> weight, e.g. its planned cost or work);
//! an activity without a weight counts 1. Activities without entered progress count 0 %.
//! The progress method of project result valuation and the earned value use this progress.

use super::*;
use crate::engine::{fiscal, round_to};

/// Progress of a project activity at a date (percent).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityProgress {
    pub network: String,
    pub activity: String,
    pub date: Date,
    pub percent: Decimal,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityProgressDelta {
    pub network: String,
    pub activity: String,
    pub fiscal_year: i32,
    pub period: u32,
    pub percent: Decimal,
}

pub(crate) fn enter(cfg: &Config, _st: &State, p: &ActivityProgress) -> R<Draft> {
    let net = cfg.projects.networks.get(&p.network).ok_or_else(|| err(ProjectsRejection::Unknown { what: "network", id: p.network.clone() }))?;
    if !net.activities.contains_key(&p.activity) {
        return Err(err(ProjectsRejection::Unknown { what: "activity", id: p.activity.clone() }));
    }
    if p.percent < Decimal::ZERO || p.percent > Decimal::ONE_HUNDRED {
        return Err(err(ProjectsRejection::Invalid("progress outside 0-100 %")));
    }
    let (fiscal_year, period) = fiscal(cfg, p.date)?;
    let mut rec = ProjectsRecord::new(ProjectsKind::Progress);
    rec.activity_progress.push(ActivityProgressDelta {
        network: p.network.clone(),
        activity: p.activity.clone(),
        fiscal_year,
        period,
        percent: p.percent,
    });
    let mut d = draft(cfg, p.date, format!("Progress {} {} {}%", p.network, p.activity, p.percent), rec)?;
    d.event = true;
    Ok(d)
}

/// Latest entered progress of an activity up to a period.
pub fn activity(st: &State, network: &str, activity: &str, upto: (i32, u32)) -> Option<Decimal> {
    st.projects
        .activity_progress
        .get(&(network.to_string(), activity.to_string()))
        .and_then(|v| v.iter().filter(|(fy, p, _)| (*fy, *p) <= upto).max_by_key(|(fy, p, _)| (*fy, *p)).map(|(_, _, x)| *x))
}

fn weight(cfg: &Config, network: &str, activity: &str) -> Decimal {
    cfg.projects.progress_weights.get(network).and_then(|m| m.get(activity)).copied().unwrap_or(Decimal::ONE)
}

/// Weighted progress of the activities assigned to the element and the elements below it
/// (none when no activity of the subtree has progress entered).
pub fn weighted(cfg: &Config, st: &State, w: &str, upto: (i32, u32)) -> Option<Decimal> {
    let sub = controlling::subtree(cfg, w);
    let (mut total, mut done, mut any) = (Decimal::ZERO, Decimal::ZERO, false);
    for (nid, net) in &cfg.projects.networks {
        for (aid, act) in &net.activities {
            if !sub.contains(&network::activity_element(net, act)) {
                continue;
            }
            let wt = weight(cfg, nid, aid);
            total += wt;
            if let Some(p) = activity(st, nid, aid, upto) {
                any = true;
                done += wt * p;
            }
        }
    }
    if !any || total <= Decimal::ZERO {
        return None;
    }
    Some(round_to(done / total, 4))
}

/// Progress of an element: its own entered progress, else the weighted activity progress.
pub fn of(cfg: &Config, st: &State, w: &str, upto: (i32, u32)) -> Option<Decimal> {
    ra::progress(st, w, upto).or_else(|| weighted(cfg, st, w, upto))
}
