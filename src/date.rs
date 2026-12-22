//! Calendar dates without a time, like an invoice's due date.

use crate::config::Config;
use serde::{Deserialize, Serialize};

pub const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// Days since 1 January 1970. Written as "2026-12-22" in the database and the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Date(i64);

impl Date {
    /// The date in the client's time zone.
    pub fn at(config: &Config, ms: u64) -> Self {
        Self(((ms / 60_000) as i64 + config.client.utc_offset.0).div_euclid(1440))
    }

    pub fn today(config: &Config) -> Self {
        Self::at(config, crate::now_ms())
    }

    pub fn plus_days(self, days: u32) -> Self {
        Self(self.0 + i64::from(days))
    }

    /// Year, month (1 to 12) and day. The standard days-to-date formula.
    pub fn parts(self) -> (i64, usize, i64) {
        let days = self.0 + 719_468;
        let era = days.div_euclid(146_097);
        let doe = days.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 };
        (yoe + era * 400 + i64::from(month <= 2), month as usize, doy - (153 * mp + 2) / 5 + 1)
    }

    fn from_parts(year: i64, month: i64, day: i64) -> Self {
        let y = year - i64::from(month <= 2);
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
        Self(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
    }

    /// Reads "2026-12-22", refusing dates that don't exist.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.trim().split('-');
        let mut number = |digits: usize| {
            let part = parts.next()?;
            (part.len() == digits && part.bytes().all(|b| b.is_ascii_digit())).then(|| part.parse::<i64>().ok())?
        };
        let (year, month, day) = (number(4)?, number(2)?, number(2)?);
        if parts.next().is_some() || !(1900..=2999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
            return None;
        }
        let date = Self::from_parts(year, month, day);
        (date.parts() == (year, month as usize, day)).then_some(date)
    }

    pub fn iso(self) -> String {
        let (y, m, d) = self.parts();
        format!("{y:04}-{m:02}-{d:02}")
    }

    pub fn same_month(self, other: Self) -> bool {
        let ((y1, m1, _), (y2, m2, _)) = (self.parts(), other.parts());
        (y1, m1) == (y2, m2)
    }
}

/// "22 Dec 2026"
impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (y, m, d) = self.parts();
        write!(f, "{d} {} {y}", MONTHS[m - 1])
    }
}

impl TryFrom<String> for Date {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        Self::parse(&text).ok_or_else(|| format!("{text:?} is not a date like 2026-12-22"))
    }
}

impl From<Date> for String {
    fn from(date: Date) -> Self {
        date.iso()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_day_survives_a_round_trip() {
        let mut date = Date::parse("1999-12-31").unwrap();
        for _ in 0..40_000 {
            assert_eq!(Date::parse(&date.iso()), Some(date));
            date = date.plus_days(1);
        }
        assert_eq!(Date::parse("1970-01-01"), Some(Date(0)));
    }

    #[test]
    fn dates_that_do_not_exist_are_refused() {
        for text in ["", "2026-02-29", "2026-13-01", "2026-04-31", "2026-1-1", "22-12-2026", "2026-12-22-1", "2026-+1-01"] {
            assert_eq!(Date::parse(text), None, "{text}");
        }
        assert_eq!(Date::parse("2028-02-29").unwrap().plus_days(1).to_string(), "1 Mar 2028");
    }
}
