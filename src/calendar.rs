//! Factory calendar: which days a plant (or any other unit) works. A calendar is configuration
//! data only: the working days of the week, single days off (public holidays, shutdowns) and
//! extra working days, valid between two dates. No country's holidays are built in; every
//! company configures its own.
//!
//! Working days are numbered from the first day of the calendar (factory day numbers), so
//! "n working days later" is a plain addition. A date that is not a working day takes the
//! number of the next working day (the count moves forward).

use crate::model::Date;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Longest span of a calendar in days (about 100 years): bounds the work of a lookup.
pub const MAX_SPAN_DAYS: i64 = 36_600;

/// A factory calendar.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactoryCalendar {
    #[serde(default)]
    pub description: String,
    /// First day the calendar covers.
    pub from: Date,
    /// Last day the calendar covers.
    pub to: Date,
    /// Working days of the week: 1 = Monday ... 7 = Sunday.
    pub weekdays: BTreeSet<u8>,
    /// Days off on otherwise working weekdays (public holidays, plant shutdowns).
    #[serde(default)]
    pub days_off: BTreeSet<Date>,
    /// Working days on otherwise free weekdays (special shifts).
    #[serde(default)]
    pub extra_working_days: BTreeSet<Date>,
}

/// Why a calendar lookup fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalendarError {
    /// The calendar itself is not usable (invalid dates, end before start, span too long,
    /// weekday outside 1..7).
    Invalid,
    /// The date, or the working day sought, lies outside the calendar.
    Outside,
}

impl CalendarError {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Invalid => "the factory calendar is not valid",
            Self::Outside => "the date is outside the factory calendar",
        }
    }
}

/// Day of the week: 1 = Monday ... 7 = Sunday.
pub fn weekday(d: Date) -> u8 {
    // Day number 0 (1970-01-01) was a Thursday.
    let n = (d.day_number() + 3).rem_euclid(7) + 1;
    u8::try_from(n).unwrap_or(1)
}

impl FactoryCalendar {
    /// The calendar is usable.
    pub fn check(&self) -> Result<(), CalendarError> {
        let span_ok = self.from <= self.to && self.from.days_until(self.to) <= MAX_SPAN_DAYS;
        let days_ok = self.days_off.iter().chain(&self.extra_working_days).all(Date::valid);
        let weekdays_ok = self.weekdays.iter().all(|w| (1..=7).contains(w));
        if self.from.valid() && self.to.valid() && span_ok && days_ok && weekdays_ok {
            Ok(())
        } else {
            Err(CalendarError::Invalid)
        }
    }

    /// The date lies within the calendar.
    pub fn covers(&self, d: Date) -> bool {
        d.valid() && self.from <= d && d <= self.to
    }

    /// The date is a working day (an extra working day always is; a day off never is).
    pub fn is_working(&self, d: Date) -> bool {
        if self.extra_working_days.contains(&d) {
            return true;
        }
        !self.days_off.contains(&d) && self.weekdays.contains(&weekday(d))
    }

    /// Factory day number of a date: the number of working days from the calendar start up to
    /// the day before it. A date that is not a working day takes the number of the next
    /// working day; there must be one within the calendar.
    pub fn factory_day(&self, d: Date) -> Result<i64, CalendarError> {
        self.check()?;
        if !self.covers(d) {
            return Err(CalendarError::Outside);
        }
        let start = self.from.day_number();
        let n = (start..d.day_number()).filter(|x| self.is_working(Date::from_day_number(*x))).count();
        // The next working day on or after the date must lie within the calendar.
        let mut x = d;
        while !self.is_working(x) {
            x = x.add_days(1);
            if x > self.to {
                return Err(CalendarError::Outside);
            }
        }
        i64::try_from(n).map_err(|_| CalendarError::Outside)
    }

    /// The working day with the factory day number `n`.
    pub fn date_of(&self, n: i64) -> Result<Date, CalendarError> {
        self.check()?;
        if n < 0 {
            return Err(CalendarError::Outside);
        }
        let mut seen = 0i64;
        let mut x = self.from;
        while x <= self.to {
            if self.is_working(x) {
                if seen == n {
                    return Ok(x);
                }
                seen += 1;
            }
            x = x.add_days(1);
        }
        Err(CalendarError::Outside)
    }

    /// The working day `n` working days after `d` (before it when `n` is negative); a date
    /// that is not a working day counts from the next working day.
    pub fn add_working_days(&self, d: Date, n: i64) -> Result<Date, CalendarError> {
        let start = self.factory_day(d)?;
        self.date_of(start.checked_add(n).ok_or(CalendarError::Outside)?)
    }

    /// Working days from `a` to `b` (negative when `b` is earlier).
    pub fn working_days_between(&self, a: Date, b: Date) -> Result<i64, CalendarError> {
        Ok(self.factory_day(b)? - self.factory_day(a)?)
    }
}
