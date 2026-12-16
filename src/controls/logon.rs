//! Logon, session and failed-logon log (the controls spec CTL-075). The service checks
//! the credentials; this log records every attempt, logoff and unlock, and decides from the
//! log alone whether a user is locked after too many failed logons in a row
//! (`Controls.max_failed_logons`). A locked user is refused until a security administrator
//! unlocks it. The log is kept by the service next to the ledger; it is data, never a posting.

use super::auth::{self, Activity};
use super::Controls;
use crate::model::*;
use crate::periods::Context;
use serde::{Deserialize, Serialize};

type R<T> = Result<T, Rejection>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LogonOutcome {
    Success,
    /// Wrong credentials.
    Failed,
    /// Refused although the credentials were right (locked, not valid, technical user, ...).
    Refused(String),
    Logoff,
    /// Unlocked by a security administrator after failed logons.
    Unlocked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogonEvent {
    pub user: String,
    pub date: Date,
    /// Time stamp given by the service.
    pub at: String,
    #[serde(default)]
    pub terminal: Option<String>,
    pub outcome: LogonOutcome,
    /// Administrator of an unlock.
    #[serde(default)]
    pub by: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogonLog {
    pub events: Vec<LogonEvent>,
}

impl LogonLog {
    /// Failed logons of a user since its last successful logon or unlock.
    pub fn failed_in_a_row(&self, user: &str) -> u32 {
        let mut n = 0u32;
        for e in self.events.iter().filter(|e| e.user == user) {
            match e.outcome {
                LogonOutcome::Failed => n = n.saturating_add(1),
                LogonOutcome::Success | LogonOutcome::Unlocked => n = 0,
                _ => {}
            }
        }
        n
    }

    /// Locked by failed logons under the policy.
    pub fn locked(&self, p: &Controls, user: &str) -> bool {
        p.max_failed_logons.is_some_and(|m| m > 0 && self.failed_in_a_row(user) >= m)
    }

    fn push(&mut self, user: &str, ctx: &Context, terminal: Option<&str>, outcome: LogonOutcome, by: Option<&str>) {
        self.events.push(LogonEvent {
            user: user.to_string(),
            date: ctx.today.unwrap_or_default(),
            at: ctx.entered_at.clone().unwrap_or_default(),
            terminal: terminal.map(str::to_string),
            outcome,
            by: by.map(str::to_string),
        });
    }

    /// A logon attempt of `ctx.user` whose credentials the service found right or wrong. Every
    /// attempt is recorded, also a refused one.
    pub fn logon(&mut self, p: &Controls, ctx: &Context, credentials_ok: bool, terminal: Option<&str>) -> R<()> {
        let name = ctx.user.clone().filter(|u| !u.trim().is_empty()).ok_or(Rejection::HeaderFieldRequired { field: "user" })?;
        if self.locked(p, &name) {
            let why = "locked after failed logons".to_string();
            self.push(&name, ctx, terminal, LogonOutcome::Refused(why.clone()), None);
            return Err(Rejection::NotAuthorised(format!("user {name} is {why}")));
        }
        if !credentials_ok {
            self.push(&name, ctx, terminal, LogonOutcome::Failed, None);
            return Err(Rejection::NotAuthorised(format!("wrong credentials for {name}")));
        }
        if let Err(e) = auth::active_user(p, ctx) {
            self.push(&name, ctx, terminal, LogonOutcome::Refused(format!("{e:?}")), None);
            return Err(e);
        }
        self.push(&name, ctx, terminal, LogonOutcome::Success, None);
        Ok(())
    }

    pub fn logoff(&mut self, ctx: &Context, terminal: Option<&str>) -> R<()> {
        let name = ctx.user.clone().ok_or(Rejection::HeaderFieldRequired { field: "user" })?;
        self.push(&name, ctx, terminal, LogonOutcome::Logoff, None);
        Ok(())
    }

    /// Unlock `user` after failed logons: needs security administration on the user; nobody
    /// unlocks themselves.
    pub fn unlock(&mut self, cfg: &Config, p: &Controls, ctx: &Context, user: &str) -> R<()> {
        let admin = auth::require(cfg, p, ctx, Activity::SecurityAdmin, &format!("controls/users/{user}"))?;
        if admin == user {
            return Err(Rejection::NotAuthorised(format!("{admin} cannot unlock themselves")));
        }
        self.push(user, ctx, None, LogonOutcome::Unlocked, Some(&admin));
        Ok(())
    }

    /// Users with a session open: a successful logon after their last logoff.
    pub fn open_sessions(&self) -> Vec<String> {
        let mut open: Vec<String> = Vec::new();
        for e in &self.events {
            match e.outcome {
                LogonOutcome::Success if !open.contains(&e.user) => open.push(e.user.clone()),
                LogonOutcome::Logoff => open.retain(|u| *u != e.user),
                _ => {}
            }
        }
        open.sort();
        open
    }

    /// Events between two dates, optionally of one user (security monitoring).
    pub fn between(&self, from: Date, to: Date, user: Option<&str>) -> Vec<&LogonEvent> {
        self.events.iter().filter(|e| e.date >= from && e.date <= to && user.is_none_or(|u| e.user == u)).collect()
    }
}
