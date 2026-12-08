use std::fmt::Write as _;
use std::path::Path;

fn main() {
    embuild::espidf::sysenv::output();

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let cfg_path = Path::new(&manifest_dir).join("../cfg.toml");
    println!("cargo:rerun-if-changed={}", cfg_path.display());

    // Parse cfg.toml here, at build time, and emit the config as a plain
    // Rust struct expression the firmware `include!`s. The TOML parser
    // (toml_edit + winnow + serde glue, ~100KB of flash) thus stays on the
    // host. Parse failures abort the build with the friendly setup hint
    // rather than panicking deep in the firmware at boot.
    let config = radar_core::AppConfig::load_from_path(&cfg_path.display().to_string())
        .unwrap_or_else(|e| panic!("{e}"));

    let mut wifi = String::new();
    for network in &config.wifi {
        write!(
            wifi,
            "radar_core::config::WifiNetwork {{ ssid: {:?}.to_string(), \
             password: {:?}.to_string() }}, ",
            network.ssid, network.password
        )
        .unwrap();
    }

    let mut icons = String::new();
    for (key, names) in &config.icon_overrides {
        let list: String = names.iter().map(|n| format!("{n:?}.to_string(), ")).collect();
        write!(icons, "({key:?}.to_string(), vec![{list}]), ").unwrap();
    }

    fn opt<T: std::fmt::Debug>(v: &Option<T>) -> String {
        match v {
            Some(v) => format!("Some({v:?})"),
            None => "None".to_string(),
        }
    }

    // The firmware only speaks aisstream; a replay source needs a
    // filesystem the device doesn't have. Config is baked at build time, so
    // reject it here, where the message can point at cfg.toml.
    let source = match &config.source {
        radar_core::config::SourceConfig::AisStream(c) => format!(
            "radar_core::config::SourceConfig::AisStream(\
             radar_core::config::AisStreamConfig {{ api_key: {:?}.to_string(), uri: {} }})",
            c.api_key,
            match &c.uri {
                Some(uri) => format!("Some({uri:?}.to_string())"),
                None => "None".to_string(),
            }
        ),
        radar_core::config::SourceConfig::Replay(_) => panic!(
            "cfg.toml [source] name = \"replay\" is host-only; \
             the firmware needs name = \"aisstream\""
        ),
    };

    let expr = format!(
        "radar_core::AppConfig {{\n\
             wifi: vec![{wifi}],\n\
             source: {source},\n\
             home_lat: {lat:?},\n\
             home_lon: {lon:?},\n\
             feed_radius_nm: {feed},\n\
             max_range_nm: {max},\n\
             zoom_levels: {levels},\n\
             icon_overrides: [{icons}].into_iter().collect(),\n\
         }}\n",
        lat = config.home_lat,
        lon = config.home_lon,
        feed = opt(&config.feed_radius_nm),
        max = opt(&config.max_range_nm),
        levels = opt(&config.zoom_levels),
    );

    let out_dir = std::env::var("OUT_DIR").unwrap();
    std::fs::write(Path::new(&out_dir).join("config_generated.rs"), expr).unwrap();
}
