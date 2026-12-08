//! Server settings from a cfg.toml and/or environment variables, so the
//! container can be set up entirely from Unraid's template fields.
//!
//! | Variable | Meaning |
//! |---|---|
//! | `RADAR_CONFIG` | cfg.toml path (default `/config/cfg.toml`); optional |
//! | `AIS_API_KEY` | aisstream.io key (overrides the file's) |
//! | `HOME_LAT`, `HOME_LON` | radar center (override the file's) |
//! | `MAX_RANGE_NM`, `ZOOM_LEVELS`, `FEED_RADIUS_NM` | as in cfg.toml |
//! | `RANGE_INDEX` | which zoom level the Kindle shows (0 = tightest) |
//! | `REPLAY_FILE` | play a capture file instead of the live feed (demo) |
//! | `HTTP_PORT` | Kindle endpoint, default 8080 |
//! | `RELAY_PORT` | AIS relay WebSocket for the ESP32, default 8081 |
//!
//! Without a config file, `HOME_LAT`, `HOME_LON` and either `AIS_API_KEY`
//! or `REPLAY_FILE` are required.

use std::net::SocketAddr;

use radar_core::config::SourceConfig;
use radar_core::AppConfig;

pub const DEFAULT_CONFIG_PATH: &str = "/config/cfg.toml";

#[derive(Debug, Clone)]
pub struct Options {
    pub http_addr: SocketAddr,
    pub relay_addr: SocketAddr,
    pub range_index: Option<usize>,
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
                (None, None) => {
                    return Err("set AIS_API_KEY (free from https://aisstream.io)".into())
                }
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
        c.validate_key()
            .map_err(|_| "set AIS_API_KEY (free from https://aisstream.io)".to_string())?;
    }

    let port = |key: &str, default: u16| -> Result<u16, String> {
        match int(key)? {
            Some(p) if p <= u16::MAX as u64 => Ok(p as u16),
            Some(p) => Err(format!("{key}={p} is not a port")),
            None => Ok(default),
        }
    };
    let options = Options {
        http_addr: SocketAddr::from(([0, 0, 0, 0], port("HTTP_PORT", 8080)?)),
        relay_addr: SocketAddr::from(([0, 0, 0, 0], port("RELAY_PORT", 8081)?)),
        range_index: int("RANGE_INDEX")?.map(|i| i as usize),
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
