//! Tides and sunset for the Kindle's bottom-left corner: the next two
//! high/low tides from NOAA's predictions for a station (Sunset Beach,
//! Whidbey Island by default), and the next sunset or sunrise, worked out
//! here from the radar's position (no service needed).
//!
//! The text only changes when a tide or the sun event passes, a few times
//! a day, so it costs the e-ink panel next to nothing.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Days, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc};

use crate::hub::Hub;

/// NOAA CO-OPS station 9447951: Sunset Beach, Whidbey Island, WA.
pub const DEFAULT_STATION: &str = "9447951";
pub const DEFAULT_LABEL: &str = "SUNSET BEACH";

const REFRESH: Duration = Duration::from_secs(6 * 3600);
const RETRY: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct Tide {
    /// Station local time (NOAA's `lst_ldt`: the server's zone, Pacific).
    pub at: NaiveDateTime,
    pub high: bool,
    pub feet: f32,
}

#[derive(Debug, Clone, Default)]
pub struct Almanac {
    /// Shown above the tides; empty = no corner at all.
    pub label: String,
    pub tides: Vec<Tide>,
}

pub fn tide_url(station: &str, begin: NaiveDate) -> String {
    format!(
        "https://api.tidesandcurrents.noaa.gov/api/prod/datagetter?product=predictions\
         &application=vessel-radar&station={station}&datum=MLLW&interval=hilo&units=english\
         &time_zone=lst_ldt&format=json&begin_date={}&range=48",
        begin.format("%Y%m%d")
    )
}

/// `{"predictions":[{"t":"2026-12-09 03:12","v":"7.987","type":"H"},...]}`
pub fn parse_tides(json: &str) -> Result<Vec<Tide>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("bad JSON: {e}"))?;
    if let Some(err) = v.get("error") {
        return Err(format!(
            "NOAA: {}",
            err["message"].as_str().unwrap_or("error")
        ));
    }
    let list = v["predictions"].as_array().ok_or("no predictions")?;
    let mut tides: Vec<Tide> = list
        .iter()
        .filter_map(|p| {
            Some(Tide {
                at: NaiveDateTime::parse_from_str(p["t"].as_str()?, "%Y-%m-%d %H:%M").ok()?,
                high: p["type"].as_str()? == "H",
                feet: p["v"].as_str()?.parse().ok()?,
            })
        })
        .collect();
    tides.sort_by_key(|t| t.at);
    Ok(tides)
}

/// Sunrise and sunset on `date` (UTC calendar date of the local day; the
/// solar noon for the Pacific Northwest falls on it), from the standard
/// sunrise equation. `None` in polar day or night.
pub fn sun_times(date: NaiveDate, lat: f64, lon: f64) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let unix_days = (date - NaiveDate::from_ymd_opt(1970, 1, 1)?).num_days() as f64;
    let jd = unix_days + 2440587.5;
    let n = (jd - 2451545.0 + 0.0008).ceil();
    let j_star = n - lon / 360.0;
    let m = (357.5291 + 0.98560028 * j_star).rem_euclid(360.0);
    let mr = m.to_radians();
    let c = 1.9148 * mr.sin() + 0.0200 * (2.0 * mr).sin() + 0.0003 * (3.0 * mr).sin();
    let lambda = (m + c + 180.0 + 102.9372).rem_euclid(360.0).to_radians();
    let transit = 2451545.0 + j_star + 0.0053 * mr.sin() - 0.0069 * (2.0 * lambda).sin();
    let decl = (lambda.sin() * 23.4397_f64.to_radians().sin()).asin();
    let phi = lat.to_radians();
    let cos_w =
        ((-0.833_f64).to_radians().sin() - phi.sin() * decl.sin()) / (phi.cos() * decl.cos());
    if !(-1.0..=1.0).contains(&cos_w) {
        return None;
    }
    let w = cos_w.acos().to_degrees();
    let to_utc = |j: f64| {
        Utc.timestamp_opt(((j - 2440587.5) * 86400.0).round() as i64, 0)
            .single()
    };
    Some((to_utc(transit - w / 360.0)?, to_utc(transit + w / 360.0)?))
}

fn hhmm(t: NaiveDateTime) -> String {
    format!("{:02}:{:02}", t.hour(), t.minute())
}

/// The corner's lines at `now`: label, the next two tides, then the next
/// sunset (or sunrise, after dark).
pub fn corner_lines(
    almanac: &Almanac,
    lat: f64,
    lon: f64,
    now: DateTime<FixedOffset>,
) -> Vec<String> {
    if almanac.label.is_empty() {
        return Vec::new();
    }
    let local_now = now.naive_local();
    let mut lines = vec![almanac.label.clone()];
    for t in almanac.tides.iter().filter(|t| t.at > local_now).take(2) {
        let kind = if t.high { "HIGH" } else { "LOW " };
        lines.push(format!("{kind} {} {:.1}ft", hhmm(t.at), t.feet));
    }
    let today = now.date_naive();
    let events = [today, today + Days::new(1)]
        .into_iter()
        .filter_map(|d| sun_times(d, lat, lon))
        .flat_map(|(rise, set)| [("SUNRISE", rise), ("SUNSET", set)]);
    if let Some((name, at)) = events
        .map(|(name, at)| (name, at.with_timezone(now.offset())))
        .filter(|(_, at)| *at > now)
        .min_by_key(|(_, at)| *at)
    {
        lines.push(format!("{name} {}", hhmm(at.naive_local())));
    }
    lines
}

/// Fetch the station's predictions now and every few hours into the hub.
pub fn spawn(hub: Arc<Mutex<Hub>>, station: String) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .user_agent(radar_core::aisstream::USER_AGENT)
            .build();
        loop {
            let today = chrono::Local::now().date_naive();
            let got = agent
                .get(&tide_url(&station, today))
                .call()
                .map_err(|e| e.to_string())
                .and_then(|r| r.into_string().map_err(|e| e.to_string()))
                .and_then(|body| parse_tides(&body));
            let wait = match got {
                Ok(tides) => {
                    eprintln!("tides: {} predictions for station {station}", tides.len());
                    hub.lock().unwrap().almanac.tides = tides;
                    REFRESH
                }
                Err(e) => {
                    eprintln!("tides: {e}, retrying in {}m", RETRY.as_secs() / 60);
                    RETRY
                }
            };
            thread::sleep(wait);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACIFIC: i32 = -8 * 3600;

    fn at(s: &str) -> DateTime<FixedOffset> {
        FixedOffset::east_opt(PACIFIC)
            .unwrap()
            .from_local_datetime(&NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M").unwrap())
            .unwrap()
    }

    const NOAA: &str = r#"{"predictions":[
        {"t":"2026-12-09 03:12","v":"7.987","type":"H"},
        {"t":"2026-12-09 09:40","v":"4.512","type":"L"},
        {"t":"2026-12-09 14:02","v":"6.880","type":"H"},
        {"t":"2026-12-09 21:35","v":"-0.412","type":"L"}]}"#;

    #[test]
    fn parses_noaa_predictions() {
        let t = parse_tides(NOAA).unwrap();
        assert_eq!(t.len(), 4);
        assert!(t[0].high && !t[1].high);
        assert_eq!(t[3].feet, -0.412);
        assert_eq!(hhmm(t[2].at), "14:02");
        let err = r#"{"error":{"message":"No Predictions data was found."}}"#;
        assert!(parse_tides(err).unwrap_err().contains("No Predictions"));
    }

    #[test]
    fn sunset_at_whidbey_in_december_is_about_4_17_pm() {
        // Published: Oak Harbor sunset 9 Dec 2026 ~16:16 PST, sunrise ~07:52.
        let (rise, set) = sun_times(
            NaiveDate::from_ymd_opt(2026, 12, 9).unwrap(),
            48.283,
            -122.728,
        )
        .unwrap();
        let pst = FixedOffset::east_opt(PACIFIC).unwrap();
        let set = set.with_timezone(&pst);
        let rise = rise.with_timezone(&pst);
        let mins = |t: DateTime<FixedOffset>| t.hour() as i32 * 60 + t.minute() as i32;
        assert!((mins(set) - (16 * 60 + 16)).abs() <= 4, "sunset {set}");
        assert!((mins(rise) - (7 * 60 + 52)).abs() <= 4, "sunrise {rise}");
        assert_eq!(
            set.date_naive(),
            NaiveDate::from_ymd_opt(2026, 12, 9).unwrap()
        );
    }

    #[test]
    fn summer_sunset_is_late() {
        let (_, set) = sun_times(
            NaiveDate::from_ymd_opt(2026, 6, 21).unwrap(),
            48.283,
            -122.728,
        )
        .unwrap();
        let pdt = FixedOffset::east_opt(-7 * 3600).unwrap();
        let set = set.with_timezone(&pdt);
        assert!(set.hour() == 21 && set.minute() >= 5, "sunset {set}");
    }

    #[test]
    fn corner_shows_the_next_two_tides_and_the_next_sun_event() {
        let almanac = Almanac {
            label: "SUNSET BEACH".into(),
            tides: parse_tides(NOAA).unwrap(),
        };
        let lines = corner_lines(&almanac, 48.283, -122.728, at("2026-12-09 10:00"));
        assert_eq!(lines[0], "SUNSET BEACH");
        assert_eq!(lines[1], "HIGH 14:02 6.9ft");
        assert_eq!(lines[2], "LOW  21:35 -0.4ft");
        assert!(lines[3].starts_with("SUNSET 16:1"), "{}", lines[3]);

        // After dark: the next sun event is tomorrow's sunrise.
        let night = corner_lines(&almanac, 48.283, -122.728, at("2026-12-09 22:00"));
        assert!(
            night.last().unwrap().starts_with("SUNRISE 07:5"),
            "{night:?}"
        );
        assert_eq!(
            night.len(),
            2,
            "no tides left in the fetched window: label + sun"
        );
    }

    #[test]
    fn no_label_no_corner() {
        assert!(corner_lines(&Almanac::default(), 48.2, -122.7, at("2026-12-09 10:00")).is_empty());
    }

    #[test]
    fn url_names_station_and_window() {
        let u = tide_url("9447951", NaiveDate::from_ymd_opt(2026, 12, 9).unwrap());
        assert!(
            u.contains("station=9447951")
                && u.contains("begin_date=20261209")
                && u.contains("interval=hilo")
        );
    }
}
