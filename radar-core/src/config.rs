//! Shared config shape, loaded from the workspace-root `cfg.toml` by both
//! radar-sim (read from disk at runtime) and radar-esp (embedded into the
//! firmware with `include_str!` and parsed at boot — no filesystem needed on
//! the device for settings that "don't change often"). See /cfg.toml.example.

use std::collections::HashMap;

use serde::Deserialize;

use crate::geo::{offset_to_latlon, GeoPoint};
use crate::icon::ShipIcon;

/// Default live feed: Open Waters AIS's aisstream-compatible endpoint
/// (same subscription and JSON as aisstream.io, which shuts down on
/// 2026-12-31). Free personal token: https://openwaters.io/ais/token/.
/// Shared by every client (firmware and simulator) so an endpoint change
/// is a one-place edit.
pub const AIS_STREAM_URI: &str = "wss://ais.openwaters.io/v0/stream";

/// The old aisstream.io endpoint, for `uri = ` if you still have a key
/// there (until it shuts down).
pub const AISSTREAM_IO_URI: &str = "wss://stream.aisstream.io/v0/stream";

/// How long a downed AIS link waits between reconnect attempts. Long
/// enough to be polite through a server-side outage, short enough that
/// the radar comes back promptly once the feed recovers.
pub const AIS_RECONNECT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize)]
pub struct WifiNetwork {
    pub ssid: String,
    /// WPA2 passphrase; empty means an open (passwordless) network.
    pub password: String,
}

impl WifiNetwork {
    /// The ESP32 radio's hard field limits (and WPA2's minimum length),
    /// checked at config-parse time. For the firmware the parse happens in
    /// radar-esp's build.rs, so a bad entry fails the *build* with this
    /// message instead of panicking on-device at boot.
    fn validate(&self) -> Result<(), String> {
        let id = &self.ssid;
        if self.ssid.is_empty() {
            return Err("[[wifi]]: ssid must not be empty".to_string());
        }
        if self.ssid.len() > 32 {
            return Err(format!("[[wifi]] {id:?}: ssid is over 32 bytes"));
        }
        if self.password.len() > 64 {
            return Err(format!("[[wifi]] {id:?}: password is over 64 bytes"));
        }
        if !self.password.is_empty() && self.password.len() < 8 {
            return Err(format!(
                "[[wifi]] {id:?}: WPA2 passwords are at least 8 characters \
                 (leave empty for an open network)"
            ));
        }
        Ok(())
    }
}

/// The `[source]` table: `name` picks the vessel-data source, and the rest
/// of the table is that source's own settings, deserialized into the
/// matching struct below. The consuming trait
/// (`crate::source::VesselDataSource`) knows nothing about config — the
/// platform mains match on this to construct the right source.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "name", rename_all = "lowercase")]
pub enum SourceConfig {
    /// Live AIS from aisstream.io's WebSocket feed.
    AisStream(AisStreamConfig),
    /// Playback of a captured feed file — host/simulator only; the
    /// firmware build rejects it (no filesystem on the device).
    Replay(ReplayConfig),
}

/// `[source]` settings for `name = "aisstream"` (the protocol: Open Waters
/// AIS by default, aisstream.io, or a radar-server relay).
#[derive(Debug, Clone, Deserialize)]
pub struct AisStreamConfig {
    /// Open Waters personal token (free, no account:
    /// https://openwaters.io/ais/token/), or an aisstream.io key with
    /// `uri` set to it. Not needed (any value works) when `uri` points at
    /// a radar-server relay, which holds the real key.
    #[serde(default)]
    pub api_key: String,
    /// Optional WebSocket endpoint overriding Open Waters — e.g.
    /// `ws://unraid.local:8081/ais` to take the feed from a radar-server
    /// relay instead, so every display shares one aisstream connection.
    #[serde(default)]
    pub uri: Option<String>,
}

impl AisStreamConfig {
    /// The endpoint to connect to: the configured one or Open Waters.
    pub fn uri(&self) -> &str {
        self.uri.as_deref().unwrap_or(AIS_STREAM_URI)
    }

    fn validate_uri(&self) -> Result<(), String> {
        match &self.uri {
            Some(uri) if !(uri.starts_with("ws://") || uri.starts_with("wss://")) => {
                Err(format!("[source] uri {uri:?} must start with ws:// or wss://"))
            }
            _ => Ok(()),
        }
    }

    /// The public feed needs a key; a relay doesn't.
    pub fn validate_key(&self) -> Result<(), String> {
        if self.uri.is_none() && self.api_key.trim().is_empty() {
            return Err(
                "[source] needs api_key: a free Open Waters token from \
                 https://openwaters.io/ais/token/ (or a relay uri)"
                    .to_string(),
            );
        }
        Ok(())
    }
}

/// A WebSocket address split for connecting: the URL without any
/// `user:password@`, and those credentials as an HTTP Basic
/// `Authorization` header value. This is how a relay behind a password
/// (e.g. an Nginx Proxy Manager access list) is reached:
/// `uri = "wss://radar:secret@relay.example.com/ais"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsTarget {
    pub uri: String,
    /// `Basic <base64(user:password)>`, when the URL had credentials.
    pub authorization: Option<String>,
}

impl WsTarget {
    pub fn parse(uri: &str) -> Self {
        let Some((scheme, rest)) = uri.split_once("://") else {
            return Self { uri: uri.to_string(), authorization: None };
        };
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path) = rest.split_at(authority_end);
        match authority.rsplit_once('@') {
            Some((userinfo, host)) => {
                let (user, pass) = userinfo.split_once(':').unwrap_or((userinfo, ""));
                let credentials = format!("{}:{}", percent_decode(user), percent_decode(pass));
                Self {
                    uri: format!("{scheme}://{host}{path}"),
                    authorization: Some(format!("Basic {}", base64(credentials.as_bytes()))),
                }
            }
            None => Self { uri: uri.to_string(), authorization: None },
        }
    }

    /// The address with any password masked, for logs.
    pub fn redacted(uri: &str) -> String {
        let t = Self::parse(uri);
        match (t.authorization, uri.split_once("://")) {
            (Some(_), Some((scheme, rest))) => {
                let user = rest.split('@').next().unwrap_or("").split(':').next().unwrap_or("");
                let host_path = &t.uri[scheme.len() + 3..];
                format!("{scheme}://{user}:***@{host_path}")
            }
            _ => uri.to_string(),
        }
    }
}

/// `%40` style escapes, for passwords with special characters.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// `[source]` settings for `name = "replay"`.
#[derive(Debug, Clone, Deserialize)]
pub struct ReplayConfig {
    /// Captured feed file, one JSON message per line (`dump_raw` output
    /// works as-is).
    pub path: String,
    /// Playback cadence, milliseconds per message.
    #[serde(default = "default_replay_interval_ms")]
    pub interval_ms: u64,
}

fn default_replay_interval_ms() -> u64 {
    100
}

#[derive(Debug, Clone, Deserialize)]
pub struct AppConfig {
    /// `[[wifi]]` networks, tried in file order until one connects; at
    /// least one is required for the firmware (host tools don't use it —
    /// see `from_toml_str_host`).
    #[serde(default)]
    pub wifi: Vec<WifiNetwork>,
    /// `[source]`: where vessel updates come from.
    pub source: SourceConfig,
    pub home_lat: f64,
    pub home_lon: f64,
    /// Optional radius, in nautical miles, of the (square) AIS subscription
    /// box centered on home. When omitted it defaults to the widest range
    /// preset's outer edge plus a slight buffer, so the feed always covers
    /// everything the display can show — and tracks `home` and the presets
    /// automatically. Set it larger for earlier rim-dot warning of traffic
    /// approaching from beyond the widest zoom.
    #[serde(default)]
    pub feed_radius_nm: Option<f64>,
    /// Optional widest zoom level, in nautical miles (its ring-3 label).
    /// Defaults to 10nm.
    #[serde(default)]
    pub max_range_nm: Option<f32>,
    /// Optional number of evenly spaced zoom levels up to `max_range_nm`.
    /// Defaults to 5, i.e. 2/4/6/8/10nm with the default max range.
    #[serde(default)]
    pub zoom_levels: Option<usize>,
    /// Optional `[icon_overrides]` table mapping an icon name ("whale",
    /// "ferry", "cruise", "triangle") to the vessel names that should use
    /// it, e.g. `whale = ["SPIRIT OF ORCA 2", "BLACKFISH"]`. Matching is
    /// case-insensitive and ignores AIS name padding.
    #[serde(default)]
    pub icon_overrides: HashMap<String, Vec<String>>,
}

/// AIS ship names are transmitted uppercase and space-padded; fold config
/// entries and live names to the same form so they compare equal.
pub fn normalize_ship_name(name: &str) -> String {
    name.trim().to_ascii_uppercase()
}

impl AppConfig {
    pub fn from_toml_str(raw: &str) -> Result<Self, String> {
        let config = Self::from_toml_str_host(raw)?;
        if let SourceConfig::AisStream(c) = &config.source {
            c.validate_key()?;
        }
        if config.wifi.is_empty() {
            return Err("config needs at least one [[wifi]] network".to_string());
        }
        for network in &config.wifi {
            network.validate()?;
        }
        Ok(config)
    }

    /// Parse for a host-side program (radar-server) that never joins WiFi
    /// itself: `[[wifi]]` may be omitted, but any listed network is still
    /// validated, as is the source's uri. The API key may come from
    /// elsewhere (an environment variable), so the caller checks it with
    /// `AisStreamConfig::validate_key` once it's final.
    pub fn from_toml_str_host(raw: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(raw).map_err(|e| e.to_string())?;
        for network in &config.wifi {
            network.validate()?;
        }
        if let SourceConfig::AisStream(c) = &config.source {
            c.validate_uri()?;
        }
        Ok(config)
    }

    /// Read and parse a cfg.toml, with the setup hint every consumer
    /// (simulator, examples, firmware build script) wants in its error.
    pub fn load_from_path(path: &str) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| {
            format!(
                "couldn't read {path}: {e}\n\
                 copy cfg.toml.example (at the workspace root) to cfg.toml and fill it in"
            )
        })?;
        Self::from_toml_str(&raw).map_err(|e| format!("invalid {path}: {e}"))
    }

    pub fn home(&self) -> GeoPoint {
        GeoPoint::new(self.home_lat, self.home_lon)
    }

    /// The zoom ladder for this config: `zoom_levels` evenly spaced steps
    /// up to `max_range_nm`, with defaults from `crate::range`.
    pub fn presets(&self) -> Vec<crate::range::RangePreset> {
        crate::range::presets(
            self.max_range_nm
                .unwrap_or(crate::range::DEFAULT_MAX_RANGE_NM),
            self.zoom_levels
                .unwrap_or(crate::range::DEFAULT_ZOOM_LEVELS),
        )
    }

    /// Half-side of the subscription square, in km: the configured
    /// `feed_radius_nm`, or the widest zoom level's outer edge plus 20%.
    pub fn feed_radius_km(&self) -> f64 {
        const DEFAULT_BUFFER: f64 = 1.2;
        match self.feed_radius_nm {
            Some(nm) => nm * f64::from(crate::range::NM_TO_KM),
            None => {
                let widest = self.presets().last().expect("presets never empty").outer_km;
                f64::from(widest) * DEFAULT_BUFFER
            }
        }
    }

    /// aisstream.io's subscribe message wants `[[[lat1, lon1], [lat2, lon2]]]`.
    /// The corners are derived from home + the feed radius, using the same
    /// projection that places ships on screen.
    pub fn bounding_boxes_json(&self) -> serde_json::Value {
        let r = self.feed_radius_km();
        let sw = offset_to_latlon(self.home(), -r, -r);
        let ne = offset_to_latlon(self.home(), r, r);
        serde_json::json!([[[sw.lat, sw.lon], [ne.lat, ne.lon]]])
    }

    /// The full aisstream.io subscription message. Requests:
    /// - Class A (big commercial): PositionReport + ShipStaticData
    /// - Class B (small craft — whale watchers, pleasure boats):
    ///   StandardClassBPositionReport + StaticDataReport, plus
    ///   ExtendedClassBPositionReport which bundles position AND name/type/
    ///   size in one message (vessels using it color in immediately)
    /// - StandardSearchAndRescueAircraftReport: SAR aircraft (Coast Guard
    ///   helicopters/planes) position broadcasts
    pub fn subscribe_json(&self, api_key: &str) -> serde_json::Value {
        serde_json::json!({
            "APIKey": api_key,
            "BoundingBoxes": self.bounding_boxes_json(),
            "FilterMessageTypes": [
                "PositionReport",
                "ShipStaticData",
                "StandardClassBPositionReport",
                "ExtendedClassBPositionReport",
                "StaticDataReport",
                "StandardSearchAndRescueAircraftReport",
            ],
        })
    }

    /// Flatten `[icon_overrides]` into a normalized-name -> icon lookup.
    /// Unknown icon names are skipped (returned alongside, so callers can
    /// log them) rather than failing the whole config.
    pub fn icon_lookup(&self) -> (HashMap<String, ShipIcon>, Vec<String>) {
        let mut lookup = HashMap::new();
        let mut unknown = Vec::new();
        for (key, names) in &self.icon_overrides {
            match ShipIcon::from_key(key) {
                Some(icon) => {
                    for name in names {
                        lookup.insert(normalize_ship_name(name), icon);
                    }
                }
                None => unknown.push(key.clone()),
            }
        }
        (lookup, unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE_BLOCK: &str = "[source]\nname = \"aisstream\"\napi_key = \"x\"\n";

    fn config(extra: &str) -> AppConfig {
        AppConfig::from_toml_str(&format!(
            "home_lat = 48.275\nhome_lon = -122.805\n{extra}{SOURCE_BLOCK}\
             [[wifi]]\nssid = \"x\"\npassword = \"xxxxxxxx\"\n"
        ))
        .unwrap()
    }

    fn wifi_config(ssid: &str, password: &str) -> Result<AppConfig, String> {
        AppConfig::from_toml_str(&format!(
            "home_lat = 48.275\nhome_lon = -122.805\n{SOURCE_BLOCK}\
             [[wifi]]\nssid = {ssid:?}\npassword = {password:?}\n"
        ))
    }

    #[test]
    fn config_without_wifi_networks_is_rejected() {
        let err = AppConfig::from_toml_str(&format!(
            "wifi = []\nhome_lat = 1.0\nhome_lon = 2.0\n{SOURCE_BLOCK}"
        ))
        .unwrap_err();
        assert!(err.contains("[[wifi]]"), "unexpected error: {err}");
    }

    #[test]
    fn host_config_may_omit_wifi_but_firmware_config_may_not() {
        let raw = format!("home_lat = 1.0\nhome_lon = 2.0\n{SOURCE_BLOCK}");
        assert!(AppConfig::from_toml_str_host(&raw).unwrap().wifi.is_empty());
        assert!(AppConfig::from_toml_str(&raw).is_err());
    }

    #[test]
    fn relay_uri_overrides_aisstream_and_replaces_the_key() {
        // The strict (firmware/sim) parser, which also checks the key.
        let cfg = |source: &str| {
            AppConfig::from_toml_str(&format!(
                "home_lat = 1.0\nhome_lon = 2.0\n[source]\n{source}\
                 [[wifi]]\nssid = \"x\"\npassword = \"xxxxxxxx\"\n"
            ))
        };
        let direct = cfg("name = \"aisstream\"\napi_key = \"k\"\n").unwrap();
        let SourceConfig::AisStream(c) = &direct.source else { panic!() };
        assert_eq!(c.uri(), AIS_STREAM_URI);

        let relay = cfg("name = \"aisstream\"\nuri = \"ws://tower:8081/ais\"\n").unwrap();
        let SourceConfig::AisStream(c) = &relay.source else { panic!() };
        assert_eq!(c.uri(), "ws://tower:8081/ais");

        assert!(cfg("name = \"aisstream\"\n").is_err(), "no key and no relay");
        assert!(cfg("name = \"aisstream\"\nuri = \"http://x\"\n").is_err(), "not a ws uri");
        // Host parsing leaves the key to the caller (env may supply it).
        assert!(AppConfig::from_toml_str_host("home_lat = 1.0\nhome_lon = 2.0\n[source]\nname = \"aisstream\"\n").is_ok());
    }

    #[test]
    fn source_name_selects_the_matching_struct() {
        assert!(
            matches!(&config("").source, SourceConfig::AisStream(c) if c.api_key == "x")
        );

        let cfg = AppConfig::from_toml_str(
            "home_lat = 1.0\nhome_lon = 2.0\n\
             [source]\nname = \"replay\"\npath = \"capture.jsonl\"\n\
             [[wifi]]\nssid = \"x\"\npassword = \"xxxxxxxx\"\n",
        )
        .unwrap();
        match &cfg.source {
            SourceConfig::Replay(r) => {
                assert_eq!(r.path, "capture.jsonl");
                assert_eq!(r.interval_ms, 100, "default cadence");
            }
            other => panic!("wrong source: {other:?}"),
        }
    }

    #[test]
    fn wifi_credentials_are_validated_against_radio_limits() {
        // The ESP32 radio's fixed-size fields: 32-byte SSID, 64-byte password.
        let err = wifi_config(&"s".repeat(33), "xxxxxxxx").unwrap_err();
        assert!(err.contains("32 bytes"), "unexpected error: {err}");
        let err = wifi_config("home", &"p".repeat(65)).unwrap_err();
        assert!(err.contains("64 bytes"), "unexpected error: {err}");
        // A 1-7 char password can never pass a WPA2 handshake.
        let err = wifi_config("home", "short").unwrap_err();
        assert!(err.contains("8 characters"), "unexpected error: {err}");
        // Boundary and open-network cases are all fine.
        assert!(wifi_config(&"s".repeat(32), &"p".repeat(64)).is_ok());
        assert!(wifi_config("home", "").is_ok(), "empty password = open network");
    }

    #[test]
    fn default_feed_radius_covers_widest_preset() {
        let cfg = config("");
        let widest = cfg.presets().last().unwrap().outer_km;
        assert!(cfg.feed_radius_km() > f64::from(widest));
    }

    #[test]
    fn zoom_ladder_comes_from_config() {
        let cfg = config("max_range_nm = 12.0\nzoom_levels = 4\n");
        let labels: Vec<f32> = cfg.presets().iter().map(|p| p.ring3_nm).collect();
        assert_eq!(labels, [3.0, 6.0, 9.0, 12.0]);
    }

    #[test]
    fn explicit_feed_radius_overrides_default() {
        let cfg = config("feed_radius_nm = 25.0\n");
        assert!((cfg.feed_radius_km() - 25.0 * 1.852).abs() < 1e-4);
    }

    #[test]
    fn bounding_box_is_centered_on_home() {
        let cfg = config("");
        let boxes = cfg.bounding_boxes_json();
        let (sw, ne) = (&boxes[0][0], &boxes[0][1]);
        let mid_lat = (sw[0].as_f64().unwrap() + ne[0].as_f64().unwrap()) / 2.0;
        let mid_lon = (sw[1].as_f64().unwrap() + ne[1].as_f64().unwrap()) / 2.0;
        assert!((mid_lat - cfg.home_lat).abs() < 1e-9);
        assert!((mid_lon - cfg.home_lon).abs() < 1e-9);
        assert!(sw[0].as_f64().unwrap() < ne[0].as_f64().unwrap());
    }

    #[test]
    fn ws_target_splits_credentials_into_basic_auth() {
        let t = WsTarget::parse("wss://radar:s3cret@mcboatface.example.com/ais");
        assert_eq!(t.uri, "wss://mcboatface.example.com/ais");
        // base64("radar:s3cret")
        assert_eq!(t.authorization.as_deref(), Some("Basic cmFkYXI6czNjcmV0"));
        assert_eq!(
            WsTarget::redacted("wss://radar:s3cret@mcboatface.example.com/ais"),
            "wss://radar:***@mcboatface.example.com/ais"
        );
    }

    #[test]
    fn ws_target_leaves_plain_uris_alone() {
        for uri in ["wss://ais.openwaters.io/v0/stream", "ws://192.168.68.152:8091/ais", "ws://tower:8081"] {
            let t = WsTarget::parse(uri);
            assert_eq!((t.uri.as_str(), t.authorization), (uri, None));
            assert_eq!(WsTarget::redacted(uri), uri);
        }
    }

    #[test]
    fn ws_target_decodes_escapes_and_odd_passwords() {
        // "p@ss:w/rd" written as p%40ss%3Aw%2Frd; the last '@' ends the userinfo.
        let t = WsTarget::parse("ws://me:p%40ss%3Aw%2Frd@host:8091/ais");
        assert_eq!(t.uri, "ws://host:8091/ais");
        assert_eq!(t.authorization.as_deref(), Some(format!("Basic {}", base64(b"me:p@ss:w/rd")).as_str()));
        // No password at all.
        assert_eq!(WsTarget::parse("ws://me@host/").authorization.as_deref(), Some("Basic bWU6"));
    }

    #[test]
    fn base64_matches_known_vectors() {
        for (input, want) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(input.as_bytes()), want);
        }
    }
}
