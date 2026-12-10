//! Server settings from a cfg.toml and/or environment variables, so the
//! container can be set up entirely from Unraid's template fields.
//!
//! | Variable | Meaning |
//! |---|---|
//! | `RADAR_CONFIG` | cfg.toml path (default `/config/cfg.toml`); optional |
//! | `AIS_API_KEY` | Open Waters token (overrides the file's) |
//! | `HOME_LAT`, `HOME_LON` | radar center (override the file's) |
//! | `MAX_RANGE_NM`, `ZOOM_LEVELS`, `FEED_RADIUS_NM` | as in cfg.toml |
//! | `RANGE_INDEX` | which zoom level the Kindle shows (0 = tightest) |
//! | `REPLAY_FILE` | play a capture file instead of the live feed (demo) |
//! | `HTTP_PORT` | Kindle endpoint, default 8080 |
//! | `RELAY_PORT` | AIS relay WebSocket for the ESP32, default 8081 |
//! | `UPDATE_SECS`, `FULL_REFRESH_MIN`, `PAGE_SECS` | Kindle timing, as `[display]` |
//! | `NIGHT_HOURS`, `NIGHT_LIGHT`, `NIGHT_REFRESH_MIN` | night mode, as `[display]` |
//!
//! The Kindle's timing lives in an optional `[display]` section of the
//! config file (see `schedule` and cfg.toml.example):
//!
//! ```toml
//! [display]
//! update_secs = 10          # how often changed areas are repainted
//! full_refresh_min = 10     # flashing full refresh (clears ghosting)
//! page_secs = 20            # info panel page turn
//! night = "22:00-07:00"     # local time (TZ); omit for no night mode
//! night_light = 0           # front light 0-24 at night
//! night_refresh_min = 30    # full refresh interval at night
//! tide_station = "9447951"  # NOAA station for the corner ("" = no corner)
//! tide_label = "SUNSET BEACH"
//! snapshot = true           # fill the radar from Open Waters at startup
//! ```
//!
//! Without a config file, `HOME_LAT`, `HOME_LON` and either `AIS_API_KEY`
//! or `REPLAY_FILE` are required.

use std::net::SocketAddr;
use std::time::Duration;

use serde::Deserialize;

use radar_core::config::SourceConfig;
use radar_core::AppConfig;

use crate::schedule::{NightHours, Schedule};

const NEED_KEY: &str =
    "set AIS_API_KEY: a free Open Waters token from https://openwaters.io/ais/token/";

pub const DEFAULT_CONFIG_PATH: &str = "/config/cfg.toml";

#[derive(Debug, Clone)]
pub struct Options {
    pub http_addr: SocketAddr,
    pub relay_addr: SocketAddr,
    pub range_index: Option<usize>,
    pub schedule: Schedule,
    /// Open Waters REST snapshot to fill the radar from (live sources only);
    /// `None` = off.
    pub snapshot_url: Option<String>,
    /// NOAA tide station and the label shown over its tides in the
    /// Kindle's corner; `None` = no corner.
    pub tides: Option<(String, String)>,
}

/// The `[display]` section; every key optional.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DisplaySection {
    update_secs: Option<f64>,
    full_refresh_min: Option<f64>,
    page_secs: Option<f64>,
    night: Option<String>,
    night_light: Option<u8>,
    night_refresh_min: Option<f64>,
    tide_station: Option<String>,
    tide_label: Option<String>,
    snapshot: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct FileDisplay {
    #[serde(default)]
    display: DisplaySection,
}

fn secs(key: &str, v: f64) -> Result<Duration, String> {
    if v.is_finite() && v > 0.0 {
        Ok(Duration::from_secs_f64(v))
    } else {
        Err(format!("{key} = {v} must be more than 0"))
    }
}

/// `file`: the config file's contents, if there is one. `env`: variable
/// lookup (std::env in main, a map in tests).
pub fn resolve(
    file: Option<&str>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<(AppConfig, Options), String> {
    let num = |key: &str| -> Result<Option<f64>, String> {
        env(key)
            .map(|v| {
                v.trim()
                    .parse::<f64>()
                    .map_err(|_| format!("{key}={v:?} is not a number"))
            })
            .transpose()
    };
    let int = |key: &str| -> Result<Option<u64>, String> {
        env(key)
            .map(|v| {
                v.trim()
                    .parse::<u64>()
                    .map_err(|_| format!("{key}={v:?} is not a whole number"))
            })
            .transpose()
    };

    let mut config = match file {
        Some(raw) => {
            AppConfig::from_toml_str_host(raw).map_err(|e| format!("invalid config file: {e}"))?
        }
        None => {
            let (Some(lat), Some(lon)) = (num("HOME_LAT")?, num("HOME_LON")?) else {
                return Err(format!(
                    "no config file at {DEFAULT_CONFIG_PATH} (or RADAR_CONFIG): set HOME_LAT and HOME_LON"
                ));
            };
            let source = match (env("REPLAY_FILE"), env("AIS_API_KEY")) {
                (Some(path), _) => format!("name = \"replay\"\npath = {path:?}\n"),
                (None, Some(key)) => format!("name = \"aisstream\"\napi_key = {key:?}\n"),
                (None, None) => return Err(NEED_KEY.into()),
            };
            AppConfig::from_toml_str_host(&format!(
                "home_lat = {lat}\nhome_lon = {lon}\n[source]\n{source}"
            ))?
        }
    };

    // Environment wins over the file, so secrets can stay out of it.
    if let Some(v) = num("HOME_LAT")? {
        config.home_lat = v;
    }
    if let Some(v) = num("HOME_LON")? {
        config.home_lon = v;
    }
    if let Some(v) = num("MAX_RANGE_NM")? {
        config.max_range_nm = Some(v as f32);
    }
    if let Some(v) = int("ZOOM_LEVELS")? {
        config.zoom_levels = Some(v as usize);
    }
    if let Some(v) = num("FEED_RADIUS_NM")? {
        config.feed_radius_nm = Some(v);
    }
    if let (Some(key), SourceConfig::AisStream(c)) = (env("AIS_API_KEY"), &mut config.source) {
        c.api_key = key;
    }
    if let SourceConfig::AisStream(c) = &config.source {
        c.validate_key().map_err(|_| NEED_KEY.to_string())?;
    }

    let port = |key: &str, default: u16| -> Result<u16, String> {
        match int(key)? {
            Some(p) if p <= u16::MAX as u64 => Ok(p as u16),
            Some(p) => Err(format!("{key}={p} is not a port")),
            None => Ok(default),
        }
    };
    let display = match file {
        Some(raw) => {
            toml::from_str::<FileDisplay>(raw)
                .map_err(|e| format!("invalid config file [display]: {e}"))?
                .display
        }
        None => DisplaySection::default(),
    };
    let mut schedule = Schedule::default();
    let pick = |key: &str, file_v: Option<f64>| -> Result<Option<f64>, String> {
        Ok(num(key)?.or(file_v))
    };
    if let Some(v) = pick("UPDATE_SECS", display.update_secs)? {
        schedule.update = secs("update_secs", v)?;
    }
    if let Some(v) = pick("FULL_REFRESH_MIN", display.full_refresh_min)? {
        schedule.full_refresh = secs("full_refresh_min", v * 60.0)?;
    }
    if let Some(v) = pick("PAGE_SECS", display.page_secs)? {
        schedule.page = secs("page_secs", v)?;
    }
    if let Some(v) = pick("NIGHT_REFRESH_MIN", display.night_refresh_min)? {
        schedule.night_refresh = secs("night_refresh_min", v * 60.0)?;
    }
    if let Some(hours) = env("NIGHT_HOURS").or(display.night) {
        schedule.night = Some(NightHours::parse(&hours)?);
    }
    match (int("NIGHT_LIGHT")?, display.night_light) {
        (Some(v), _) => schedule.night_light = v.min(255) as u8,
        (None, Some(v)) => schedule.night_light = v,
        _ => {}
    }
    schedule.validate()?;

    let live = matches!(config.source, SourceConfig::AisStream(_));
    let snapshot_url = match env("SNAPSHOT_URL") {
        Some(v) if v == "off" => None,
        Some(v) => Some(v),
        None if live && display.snapshot != Some(false) => {
            Some(crate::snapshot::SNAPSHOT_URL.to_string())
        }
        None => None,
    };
    let station = env("TIDE_STATION")
        .or(display.tide_station)
        .unwrap_or_else(|| crate::almanac::DEFAULT_STATION.to_string());
    let tides = (!station.trim().is_empty() && station != "off").then(|| {
        let label = display
            .tide_label
            .unwrap_or_else(|| crate::almanac::DEFAULT_LABEL.to_string());
        (station.trim().to_string(), label)
    });

    let options = Options {
        http_addr: SocketAddr::from(([0, 0, 0, 0], port("HTTP_PORT", 8080)?)),
        relay_addr: SocketAddr::from(([0, 0, 0, 0], port("RELAY_PORT", 8081)?)),
        range_index: int("RANGE_INDEX")?.map(|i| i as usize),
        schedule,
        snapshot_url,
        tides,
    };
    Ok((config, options))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn env_alone_is_enough() {
        let (cfg, opts) = resolve(
            None,
            &env(&[
                ("HOME_LAT", "48.275"),
                ("HOME_LON", "-122.805"),
                ("AIS_API_KEY", "k"),
                ("HTTP_PORT", "9000"),
            ]),
        )
        .unwrap();
        assert_eq!((cfg.home_lat, cfg.home_lon), (48.275, -122.805));
        assert!(matches!(&cfg.source, SourceConfig::AisStream(c) if c.api_key == "k"));
        assert_eq!(opts.http_addr.port(), 9000);
        assert_eq!(opts.relay_addr.port(), 8081);
    }

    #[test]
    fn env_overrides_the_file() {
        let file = "home_lat = 1.0\nhome_lon = 2.0\n[source]\nname = \"aisstream\"\napi_key = \"file-key\"\n";
        let (cfg, _) = resolve(
            Some(file),
            &env(&[("AIS_API_KEY", "env-key"), ("HOME_LAT", "3.5")]),
        )
        .unwrap();
        assert!(matches!(&cfg.source, SourceConfig::AisStream(c) if c.api_key == "env-key"));
        assert_eq!((cfg.home_lat, cfg.home_lon), (3.5, 2.0));
    }

    #[test]
    fn key_can_come_from_env_when_the_file_omits_it() {
        let file = "home_lat = 1.0\nhome_lon = 2.0\n[source]\nname = \"aisstream\"\n";
        assert!(resolve(Some(file), &env(&[]))
            .unwrap_err()
            .contains("AIS_API_KEY"));
        let (cfg, _) = resolve(Some(file), &env(&[("AIS_API_KEY", "k")])).unwrap();
        assert!(matches!(&cfg.source, SourceConfig::AisStream(c) if c.api_key == "k"));
    }

    #[test]
    fn replay_file_needs_no_key() {
        let (cfg, _) = resolve(
            None,
            &env(&[
                ("HOME_LAT", "1"),
                ("HOME_LON", "2"),
                ("REPLAY_FILE", "/data/c.jsonl"),
            ]),
        )
        .unwrap();
        assert!(matches!(&cfg.source, SourceConfig::Replay(c) if c.path == "/data/c.jsonl"));
    }

    const BASE: &str =
        "home_lat = 1.0\nhome_lon = 2.0\n[source]\nname = \"replay\"\npath = \"x\"\n";

    #[test]
    fn display_defaults_without_a_section() {
        let (_, opts) = resolve(Some(BASE), &env(&[])).unwrap();
        assert_eq!(opts.schedule, Schedule::default());
    }

    #[test]
    fn display_section_and_env_overrides() {
        let file = format!(
            "{BASE}[display]\nupdate_secs = 15\nfull_refresh_min = 20\npage_secs = 30\nnight = \"22:00-07:00\"\nnight_light = 2\nnight_refresh_min = 60\n"
        );
        let (_, opts) = resolve(Some(&file), &env(&[])).unwrap();
        let s = &opts.schedule;
        assert_eq!(s.update, Duration::from_secs(15));
        assert_eq!(s.full_refresh, Duration::from_secs(20 * 60));
        assert_eq!(s.page, Duration::from_secs(30));
        assert_eq!(s.night, Some(NightHours::parse("22:00-07:00").unwrap()));
        assert_eq!(s.night_light, 2);
        assert_eq!(s.night_refresh, Duration::from_secs(3600));

        let (_, opts) = resolve(
            Some(&file),
            &env(&[
                ("NIGHT_HOURS", "23:30-06:00"),
                ("NIGHT_LIGHT", "0"),
                ("UPDATE_SECS", "5"),
            ]),
        )
        .unwrap();
        assert_eq!(
            opts.schedule.night,
            Some(NightHours::parse("23:30-06:00").unwrap())
        );
        assert_eq!(opts.schedule.night_light, 0);
        assert_eq!(opts.schedule.update, Duration::from_secs(5));
    }

    #[test]
    fn snapshot_and_tides_default_on_for_a_live_feed() {
        let live =
            "home_lat = 1.0\nhome_lon = 2.0\n[source]\nname = \"aisstream\"\napi_key = \"k\"\n";
        let (_, opts) = resolve(Some(live), &env(&[])).unwrap();
        assert_eq!(
            opts.snapshot_url.as_deref(),
            Some(crate::snapshot::SNAPSHOT_URL)
        );
        assert_eq!(opts.tides, Some(("9447951".into(), "SUNSET BEACH".into())));

        let off = format!("{live}[display]\nsnapshot = false\ntide_station = \"\"\n");
        let (_, opts) = resolve(Some(&off), &env(&[])).unwrap();
        assert_eq!((opts.snapshot_url, opts.tides), (None, None));

        let other =
            format!("{live}[display]\ntide_station = \"9447130\"\ntide_label = \"SEATTLE\"\n");
        let (_, opts) = resolve(Some(&other), &env(&[("SNAPSHOT_URL", "off")])).unwrap();
        assert_eq!(opts.tides, Some(("9447130".into(), "SEATTLE".into())));
        assert_eq!(opts.snapshot_url, None);

        let (_, replay) = resolve(Some(BASE), &env(&[])).unwrap();
        assert_eq!(
            replay.snapshot_url, None,
            "no snapshot when replaying a capture"
        );
    }

    #[test]
    fn bad_display_settings_explain_themselves() {
        for (extra, want) in [
            ("[display]\nnight = \"late\"\n", "night hours"),
            ("[display]\nnight_light = 30\n", "above 24"),
            ("[display]\nupdate_secs = 0\n", "more than 0"),
            ("[display]\nupdate_sec = 10\n", "unknown field"),
        ] {
            let err = resolve(Some(&format!("{BASE}{extra}")), &env(&[])).unwrap_err();
            assert!(err.contains(want), "{extra:?}: {err}");
        }
    }

    #[test]
    fn missing_or_bad_settings_explain_themselves() {
        let err = resolve(None, &env(&[("AIS_API_KEY", "k")])).unwrap_err();
        assert!(err.contains("HOME_LAT"), "{err}");
        let err = resolve(None, &env(&[("HOME_LAT", "1"), ("HOME_LON", "2")])).unwrap_err();
        assert!(err.contains("AIS_API_KEY"), "{err}");
        let err = resolve(None, &env(&[("HOME_LAT", "north"), ("HOME_LON", "2")])).unwrap_err();
        assert!(err.contains("not a number"), "{err}");
        let err = resolve(
            None,
            &env(&[
                ("HOME_LAT", "1"),
                ("HOME_LON", "2"),
                ("AIS_API_KEY", "k"),
                ("RELAY_PORT", "70000"),
            ]),
        )
        .unwrap_err();
        assert!(err.contains("not a port"), "{err}");
    }
}
