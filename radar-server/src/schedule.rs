//! When the Kindle repaints, chosen to be gentle on the e-ink panel.
//!
//! - A new frame every `update` (10s by default). Only the parts that
//!   changed since the frame on the Kindle are repainted (a quick partial
//!   refresh, no flash), so a quiet radar costs nothing.
//! - A flashing full refresh every `full_refresh` (10 min) to clear the
//!   ghosting partial refreshes leave behind.
//! - The info panel turns its page every `page` (20s).
//! - During `night` hours: no partial updates, just a full refresh every
//!   `night_refresh` (30 min), and the front light set to `night_light`.
//!
//! Time is counted in ticks of `update` since the server started; the
//! frame for tick N is "seq N" in the Kindle protocol.

use std::time::Duration;

use radar_core::render::ClockTime;

/// Night hours, e.g. "22:00-07:00" (may wrap past midnight), in the
/// server's local time (`TZ`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightHours {
    /// Minutes after midnight.
    pub start: u32,
    pub end: u32,
}

impl NightHours {
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("night hours {s:?}: expected like \"22:00-07:00\"");
        let minutes = |hm: &str| -> Result<u32, String> {
            let (h, m) = hm.trim().split_once(':').ok_or_else(bad)?;
            let (h, m): (u32, u32) = (h.parse().map_err(|_| bad())?, m.parse().map_err(|_| bad())?);
            if h > 23 || m > 59 {
                return Err(bad());
            }
            Ok(h * 60 + m)
        };
        let (a, b) = s.split_once('-').ok_or_else(bad)?;
        let hours = Self {
            start: minutes(a)?,
            end: minutes(b)?,
        };
        if hours.start == hours.end {
            return Err(format!("night hours {s:?}: start and end are the same"));
        }
        Ok(hours)
    }

    pub fn contains(&self, t: ClockTime) -> bool {
        let m = t.hour as u32 * 60 + t.minute as u32;
        if self.start < self.end {
            (self.start..self.end).contains(&m)
        } else {
            m >= self.start || m < self.end
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    pub update: Duration,
    pub full_refresh: Duration,
    pub page: Duration,
    pub night: Option<NightHours>,
    /// Front light level (0-24) during night hours.
    pub night_light: u8,
    pub night_refresh: Duration,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            update: Duration::from_secs(10),
            full_refresh: Duration::from_secs(10 * 60),
            page: Duration::from_secs(20),
            night: None,
            night_light: 0,
            night_refresh: Duration::from_secs(30 * 60),
        }
    }
}

/// What a Kindle showing frame `have` needs to get to frame `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Repaint everything with a flashing refresh.
    Full,
    /// Repaint what differs between the two frames (may be nothing).
    Diff,
    /// Leave the screen alone.
    Nothing,
}

impl Schedule {
    pub fn validate(&self) -> Result<(), String> {
        if self.update.is_zero() {
            return Err("update interval must be more than 0".into());
        }
        if self.night_light > 24 {
            return Err(format!("night light {} is above 24", self.night_light));
        }
        Ok(())
    }

    /// Whole ticks in `d` (at least one).
    fn ticks(&self, d: Duration) -> u64 {
        ((d.as_secs_f64() / self.update.as_secs_f64()).round() as u64).max(1)
    }

    /// Info panel page shown at tick `seq`.
    pub fn page(&self, seq: u64) -> u64 {
        seq / self.ticks(self.page)
    }

    pub fn is_night(&self, t: ClockTime) -> bool {
        self.night.is_some_and(|n| n.contains(t))
    }

    /// The front light level the Kindle should use now: `Some` at night,
    /// `None` by day (leave it as the user set it).
    pub fn light(&self, t: ClockTime) -> Option<u8> {
        self.is_night(t).then_some(self.night_light)
    }

    pub fn decide(&self, have: Option<u64>, now: u64, night: bool) -> Decision {
        let Some(have) = have else {
            return Decision::Full;
        };
        if have == now {
            return Decision::Nothing;
        }
        if have > now {
            return Decision::Full; // the server restarted under the Kindle
        }
        let interval = if night {
            self.night_refresh
        } else {
            self.full_refresh
        };
        let period = self.ticks(interval);
        if have / period != now / period {
            Decision::Full
        } else if night {
            Decision::Nothing
        } else {
            Decision::Diff
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(h: u8, m: u8) -> ClockTime {
        ClockTime {
            hour: h,
            minute: m,
            second: 0,
        }
    }

    #[test]
    fn night_hours_parse_and_wrap_midnight() {
        let n = NightHours::parse("22:00-07:30").unwrap();
        assert!(n.contains(at(22, 0)) && n.contains(at(23, 59)) && n.contains(at(0, 0)));
        assert!(n.contains(at(7, 29)));
        assert!(!n.contains(at(7, 30)) && !n.contains(at(12, 0)) && !n.contains(at(21, 59)));

        let day = NightHours::parse(" 01:00 - 05:00 ").unwrap();
        assert!(day.contains(at(3, 0)) && !day.contains(at(23, 0)) && !day.contains(at(5, 0)));

        for bad in [
            "22-07",
            "22:00",
            "25:00-07:00",
            "22:00-07:60",
            "07:00-07:00",
            "",
        ] {
            assert!(NightHours::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn light_is_only_set_at_night() {
        let s = Schedule {
            night: Some(NightHours::parse("22:00-07:00").unwrap()),
            night_light: 3,
            ..Default::default()
        };
        assert_eq!(s.light(at(23, 0)), Some(3));
        assert_eq!(s.light(at(12, 0)), None);
        assert_eq!(
            Schedule::default().light(at(23, 0)),
            None,
            "no night configured"
        );
    }

    #[test]
    fn day_full_refresh_every_ten_minutes_partials_between() {
        let s = Schedule::default(); // 10s ticks, 10 min full = 60 ticks
        assert_eq!(s.decide(None, 5, false), Decision::Full);
        assert_eq!(s.decide(Some(5), 5, false), Decision::Nothing);
        assert_eq!(
            s.decide(Some(9), 5, false),
            Decision::Full,
            "server restarted"
        );
        assert_eq!(s.decide(Some(5), 6, false), Decision::Diff);
        assert_eq!(s.decide(Some(58), 59, false), Decision::Diff);
        assert_eq!(s.decide(Some(59), 60, false), Decision::Full);
        assert_eq!(
            s.decide(Some(10), 70, false),
            Decision::Full,
            "missed a full refresh"
        );
        // Count them over an hour.
        let fulls = (0..360)
            .filter(|&t| s.decide(Some(t), t + 1, false) == Decision::Full)
            .count();
        assert_eq!(fulls, 6, "six full refreshes an hour");
    }

    #[test]
    fn night_only_does_the_slow_full_refresh() {
        let s = Schedule::default(); // 30 min night refresh = 180 ticks
        let changes: Vec<u64> = (0..1080)
            .filter(|&t| s.decide(Some(t), t + 1, true) != Decision::Nothing)
            .collect();
        assert_eq!(changes, vec![179, 359, 539, 719, 899, 1079]);
        assert!(changes
            .iter()
            .all(|&t| s.decide(Some(t), t + 1, true) == Decision::Full));
    }

    #[test]
    fn pages_turn_every_page_interval() {
        let s = Schedule::default(); // 20s pages = 2 ticks
        assert_eq!((s.page(0), s.page(1), s.page(2), s.page(5)), (0, 0, 1, 2));
    }

    #[test]
    fn validation() {
        assert!(Schedule::default().validate().is_ok());
        let zero = Schedule {
            update: Duration::ZERO,
            ..Default::default()
        };
        assert!(zero.validate().is_err());
        let bright = Schedule {
            night_light: 25,
            ..Default::default()
        };
        assert!(bright.validate().is_err());
    }
}
