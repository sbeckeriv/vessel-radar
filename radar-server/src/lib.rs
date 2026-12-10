//! radar-server: one AIS feed, every display.
//!
//! - Holds the single live AIS connection, Open Waters AIS by default (or
//!   plays a capture file).
//! - Renders the Kindle Paperwhite radar and serves it as partial-refresh
//!   updates over HTTP (`http`), for `kindle/radar.sh` to paint, on an
//!   e-ink-friendly schedule with night hours (`schedule`).
//! - Relays the raw AIS messages over a WebSocket (`relay`) that looks like
//!   the feed (aisstream.io's format), for the round ESP32 display and
//!   anything else.

pub mod almanac;
pub mod frames;
pub mod http;
pub mod hub;
pub mod relay;
pub mod schedule;
pub mod settings;
pub mod snapshot;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use radar_core::config::SourceConfig;
use radar_core::render::ClockTime;
use radar_core::source::{ReplaySource, VesselDataSource};
use radar_core::{AppConfig, RadarState};

use crate::http::App;
use crate::hub::Hub;

/// How often the feed is drained into the shared state.
const INGEST_TICK: Duration = Duration::from_millis(100);

pub struct Running {
    pub http_addr: SocketAddr,
    pub relay_addr: SocketAddr,
    pub hub: Arc<Mutex<Hub>>,
}

/// Pick rustls' crypto backend (ring) for the whole process. Without one,
/// building the TLS config for aisstream's `wss://` panics. Idempotent.
// rustls deprecates ring's provider in favor of aws-lc-rs (post-quantum
// key exchange), which needs cmake/clang in the image to build; ring's
// classic TLS 1.3 is all a public AIS feed needs.
#[allow(deprecated)]
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Local time of day for the refresh clock (honors `TZ`).
pub fn local_clock() -> ClockTime {
    use chrono::Timelike;
    ClockTime::from_secs_of_day(chrono::Local::now().num_seconds_from_midnight())
}

fn make_source(config: &AppConfig) -> Result<Box<dyn VesselDataSource + Send>, String> {
    Ok(match &config.source {
        SourceConfig::AisStream(c) => Box::new(radar_core::aisstream::AisStreamSource::spawn(
            c.uri(),
            config.subscribe_json(&c.api_key).to_string(),
        )),
        SourceConfig::Replay(c) => Box::new(ReplaySource::open(
            &c.path,
            Duration::from_millis(c.interval_ms),
        )?),
    })
}

/// Start everything on background threads and return the bound addresses.
pub fn start(config: AppConfig, options: settings::Options) -> Result<Running, String> {
    install_tls_provider();
    let (mut state, unknown_icons) = RadarState::from_config(&config);
    for key in unknown_icons {
        eprintln!("config: unknown icon name {key:?} in [icon_overrides]");
    }
    if let Some(i) = options.range_index {
        let _ = state.set_range_index(i);
    }
    let hub = Arc::new(Mutex::new(Hub::new(state)));

    let mut source = make_source(&config)?;
    let ingest_hub = hub.clone();
    thread::spawn(move || loop {
        {
            let mut hub = ingest_hub.lock().unwrap();
            source.poll(&mut |update, raw| hub.ingest(update, raw));
            hub.tick(source.status());
        }
        thread::sleep(INGEST_TICK);
    });

    if let Some(url) = &options.snapshot_url {
        let r = config.feed_radius_km();
        let bbox = snapshot::bbox(config.home_lat, config.home_lon, r);
        snapshot::spawn(hub.clone(), snapshot::url(url, bbox));
    }
    if let Some((station, label)) = &options.tides {
        hub.lock().unwrap().almanac.label = label.clone();
        almanac::spawn(hub.clone(), station.clone());
    }

    let app = Arc::new(App {
        hub: hub.clone(),
        cache: Mutex::default(),
        epoch: Instant::now(),
        clock: local_clock,
        schedule: options.schedule.clone(),
        view: Mutex::default(),
        now: || chrono::Local::now().fixed_offset(),
    });
    let http_addr = http::spawn(options.http_addr, app, 4)?;
    let relay_addr = relay::spawn(options.relay_addr, hub.clone())
        .map_err(|e| format!("relay {}: {e}", options.relay_addr))?;
    Ok(Running {
        http_addr,
        relay_addr,
        hub,
    })
}
