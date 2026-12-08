//! Host-side preview: renders the same `radar_core::render::draw_frame` the
//! firmware uses, in a desktop window, fed by whichever vessel-data source
//! cfg.toml selects — the live aisstream.io feed or a replay file. This
//! lets us verify the whole pipeline (source, parsing, projection,
//! rendering) before any hardware exists.
//!
//! Build with `--features kindle` to preview the Kindle Paperwhite layout
//! instead of the round TFT (see `radar_core::theme`).
//!
//! Run with `AIS_DUMP_RAW=1 cargo run -p radar-sim` to print raw incoming
//! JSON to stderr — useful for checking aisstream.io's exact field names
//! against what `radar_core::ais` expects.

mod aisstream;

use std::thread;
use std::time::Duration;

use embedded_graphics::pixelcolor::Rgb565;
use embedded_graphics::prelude::*;
use embedded_graphics_simulator::sdl2::Keycode;
use embedded_graphics_simulator::{OutputSettingsBuilder, SimulatorDisplay, SimulatorEvent, Window};

use radar_core::config::{AppConfig, SourceConfig};
use radar_core::source::{ReplaySource, VesselDataSource};
use radar_core::ui::{ButtonEvent, Mode, UiState};
use radar_core::RadarState;

/// Workspace root, resolved at compile time so this works regardless of the
/// directory `cargo run` is invoked from.
const CONFIG_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../cfg.toml");

/// An alternate config can be passed as the first argument
/// (`cargo run -p radar-sim -- cfg.replay.toml`); default is the workspace
/// cfg.toml. Relative paths resolve from the invoking directory.
/// Startup problems (bad config path, bad replay file) print their message
/// and exit — no panic backtrace burying the setup hint.
fn fail(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(1);
}

fn load_config() -> AppConfig {
    let path = std::env::args().nth(1).unwrap_or_else(|| CONFIG_PATH.to_string());
    AppConfig::load_from_path(&path).unwrap_or_else(|e| fail(&e))
}

/// Build the source that cfg.toml's `[source]` table names. The trait knows
/// nothing about config; this match is the whole bridge.
fn make_source(config: &AppConfig) -> Box<dyn VesselDataSource> {
    match &config.source {
        SourceConfig::AisStream(c) => Box::new(aisstream::AisStreamSource::spawn(
            c.uri(),
            config.subscribe_json(&c.api_key).to_string(),
        )),
        SourceConfig::Replay(c) => Box::new(
            ReplaySource::open(&c.path, Duration::from_millis(c.interval_ms))
                .unwrap_or_else(|e| fail(&e)),
        ),
    }
}

/// Local wall-clock time for the display's refresh stamp.
fn local_clock() -> radar_core::render::ClockTime {
    use chrono::Timelike;
    let now = chrono::Local::now();
    radar_core::render::ClockTime::from_secs_of_day(now.num_seconds_from_midnight())
}

/// Digit keys 1-9 -> zoom preset index 0-8.
fn digit_key_index(key: Keycode) -> Option<usize> {
    match key {
        Keycode::Num1 => Some(0),
        Keycode::Num2 => Some(1),
        Keycode::Num3 => Some(2),
        Keycode::Num4 => Some(3),
        Keycode::Num5 => Some(4),
        Keycode::Num6 => Some(5),
        Keycode::Num7 => Some(6),
        Keycode::Num8 => Some(7),
        Keycode::Num9 => Some(8),
        _ => None,
    }
}

/// Terminal log of pop-in events: a vessel appearing (first position) or its
/// type resolving (color/icon now known). The raw AIS JSON that triggered
/// the event follows each summary line — it carries every field the vessel
/// transmitted, including ones we don't parse (destination, callsign, nav
/// status, ...), which is useful when auditing the type -> color mapping.
fn log_contact_event(
    state: &RadarState,
    mmsi: u32,
    outcome: radar_core::radar_state::UpdateOutcome,
    raw: &str,
) {
    let Some(contact) = state.contact(mmsi) else { return };
    let name = contact.name.as_deref().unwrap_or("(no name yet)");
    if outcome.appeared {
        // `appeared` implies a position was just set; guard anyway — a log
        // line is not worth a crash if that invariant ever shifts.
        let Some(pos) = contact.position else { return };
        let type_desc = match contact.ship_type {
            Some(t) => format!("type={t} -> {:?}", contact.category()),
            None => "type=?".to_string(),
        };
        eprintln!(
            "+ appeared  {mmsi:>9}  {name:<20}  {:.4},{:.4}  {:.1}kn  {type_desc}",
            pos.lat, pos.lon, contact.sog_knots
        );
    }
    if outcome.type_resolved {
        eprintln!(
            "* typed     {mmsi:>9}  {name:<20}  type={} -> {:?}{}",
            contact.ship_type.unwrap_or(0),
            contact.category(),
            contact
                .length_m
                .map(|l| format!(" len={l}m"))
                .unwrap_or_default()
        );
    }
    eprintln!("  raw: {raw}");
}

fn main() {
    let config = load_config();
    let (mut state, unknown_icons) = RadarState::from_config(&config);
    for key in unknown_icons {
        eprintln!("cfg.toml: unknown icon name {key:?} in [icon_overrides] (expected whale/ferry/cruise/triangle/tug/pusher/cutter/sar)");
    }
    let mut source = make_source(&config);

    use radar_core::theme;
    let mut display = SimulatorDisplay::<Rgb565>::new(Size::new(
        theme::WIDTH as u32,
        theme::HEIGHT as u32,
    ));
    let output_settings = OutputSettingsBuilder::new().scale(theme::SIM_SCALE).build();
    let title = format!(
        "Vessel Radar (sim, {}) - space=tap, M=long press, 1-9 range presets",
        theme::PROFILE_NAME
    );
    let mut window = Window::new(&title, &output_settings);

    let mut ui = UiState::default();
    // Render through the same strip pipeline the firmware uses, so the sim
    // exercises (and pixel-exactly previews) the hardware draw path.
    let mut strips = radar_core::framebuf::StripRenderer::new(theme::STRIP_HEIGHT);

    'running: loop {
        source.poll(&mut |update, raw| {
            let mmsi = update.mmsi;
            let outcome = state.apply_update(update);
            if outcome.appeared || outcome.type_resolved {
                log_contact_event(&state, mmsi, outcome, raw);
            }
        });
        state.prune_stale();

        // Snapshotted once per frame so the strip renderer can't shear the
        // sweep arm across strips. The link status doesn't blank the radar
        // on a down feed — it keeps drawing (sweep turning, last contacts
        // aging out) with a feed-health label, since the outage is the
        // feed's, not the display's.
        let sweep_deg = state.sweep_deg();
        let link = source.status();
        // Snapshotted with the sweep for the same reason. Profiles without
        // an info panel or clock skip those calls internally.
        let page = state.sweep_revolution();
        let refreshed = local_clock();
        match ui.mode() {
            Mode::Radar => strips
                .render(&mut display, |f| {
                    radar_core::render::draw_frame(f, &state, sweep_deg, link)?;
                    radar_core::render::draw_info_panel(f, &state, page)?;
                    radar_core::render::draw_clock(f, refreshed)
                })
                .unwrap(),
            Mode::Detail => strips
                .render(&mut display, |f| {
                    radar_core::render::draw_detail_frame(
                        f,
                        &state,
                        ui.selected_mmsi(),
                        ui.detail_counter(),
                    )
                })
                .unwrap(),
        }
        window.update(&display);

        for event in window.events() {
            match event {
                SimulatorEvent::Quit => break 'running,
                SimulatorEvent::KeyDown { keycode, .. } => match keycode {
                    // The hardware button: Space = tap, M = long press.
                    Keycode::Space => ui.handle_button(ButtonEvent::Tap, &mut state),
                    Keycode::M => ui.handle_button(ButtonEvent::LongPress, &mut state),
                    // Sim-only shortcuts straight to a range preset;
                    // digits past the configured level count are ignored.
                    key => {
                        if let Some(i) = digit_key_index(key) {
                            let _ = state.set_range_index(i);
                        }
                    }
                },
                _ => {}
            }
        }

        // Round: fast enough for the sweep to look continuous. Kindle: one
        // arm step per frame, the e-ink refresh budget.
        thread::sleep(Duration::from_millis(theme::SIM_FRAME_MS));
    }
}
