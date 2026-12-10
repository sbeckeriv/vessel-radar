//! Vessel radar firmware: ESP32-C3 Super Mini + GC9A01 round display.
//! Connects to WiFi, subscribes to the live AIS feed (Open Waters AIS, in
//! aisstream.io's protocol) for AIS traffic in the
//! configured bounding box, and renders contacts using the same
//! `radar_core::render::draw_frame` the host simulator uses. The BOOT
//! button (GPIO9) cycles the display range, like the plane-radar original.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use embedded_hal::spi::MODE_0;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::delay::Ets;
use esp_idf_svc::hal::gpio::{Pull, AnyIOPin, PinDriver};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::spi::{config::Config as SpiConfig, SpiDeviceDriver, SpiDriverConfig};
use esp_idf_svc::hal::units::FromValueType;
use esp_idf_svc::io::EspIOError;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::esp_crt_bundle_attach;
use esp_idf_svc::wifi::{AuthMethod, BlockingWifi, ClientConfiguration, Configuration, EspWifi};
use esp_idf_svc::ws::client::{
    EspWebSocketClient, EspWebSocketClientConfig, FrameType, WebSocketEvent, WebSocketEventType,
};

use mipidsi::interface::SpiInterface;
use mipidsi::models::GC9A01;
use mipidsi::options::ColorOrder;
use mipidsi::Builder;

use radar_core::ais::ContactUpdate;
use radar_core::config::SourceConfig;
use radar_core::framebuf::StripRenderer;
use radar_core::source::{LinkStatus, VesselDataSource};
use radar_core::ui::{ButtonEvent, Mode, UiState};
use radar_core::RadarState;

/// Holding BOOT this long is a long press (mode switch); shorter is a tap.
const LONG_PRESS: Duration = Duration::from_millis(700);
/// Ignore presses shorter than this (switch bounce).
const DEBOUNCE: Duration = Duration::from_millis(40);
const WIFI_RETRY_INTERVAL: Duration = Duration::from_secs(10);
/// Radar-mode repaint cadence: fast enough that the rotating sweep arm
/// animates (~9°/frame at the 4s revolution), still well inside what the
/// 40MHz SPI panel push can sustain.
const RENDER_INTERVAL_RADAR: Duration = Duration::from_millis(100);
/// The detail screen has no sweep and is mostly static; repainting it at
/// the radar cadence would waste SPI bandwidth for no visible change.
const RENDER_INTERVAL_DETAIL: Duration = Duration::from_millis(500);
/// How long the blue onboard LED (GPIO8, active-low) stays lit after each
/// received AIS frame — a visible "feed is alive" blip, useful with no
/// display attached.
const LED_BLIP: Duration = Duration::from_millis(60);
/// Baked in at build time: build.rs parses the workspace cfg.toml and emits
/// this struct expression, so the firmware ships no TOML parser at all.
fn load_config() -> radar_core::AppConfig {
    include!(concat!(env!("OUT_DIR"), "/config_generated.rs"))
}

/// Try the configured `[[wifi]]` networks in file order; the first one that
/// connects and gets an IP wins. Errors only if every network failed.
fn connect_wifi(
    wifi: &mut BlockingWifi<EspWifi<'static>>,
    app_config: &radar_core::AppConfig,
) -> anyhow::Result<()> {
    for network in &app_config.wifi {
        // Lengths are validated at config-parse time (in build.rs, via
        // AppConfig), so these conversions into the radio's fixed-size
        // fields shouldn't fail — but a bad entry should try the next
        // network, not reboot the radar.
        let (Ok(ssid), Ok(password)) = (
            network.ssid.as_str().try_into(),
            network.password.as_str().try_into(),
        ) else {
            log::warn!("wifi: \"{}\" has oversized credentials, skipping", network.ssid);
            continue;
        };
        let wifi_config = Configuration::Client(ClientConfiguration {
            ssid,
            bssid: None,
            auth_method: if network.password.is_empty() {
                AuthMethod::None
            } else {
                AuthMethod::WPA2Personal
            },
            password,
            channel: None,
            ..Default::default()
        });
        wifi.set_configuration(&wifi_config)?;
        wifi.start()?;
        log::info!("wifi started, trying \"{}\"", network.ssid);
        match wifi.connect().and_then(|()| wifi.wait_netif_up()) {
            Ok(()) => {
                log::info!("wifi connected to \"{}\", netif up", network.ssid);
                return Ok(());
            }
            Err(e) => log::warn!("wifi: \"{}\" failed: {e}", network.ssid),
        }
    }
    anyhow::bail!("no configured wifi network reachable")
}

/// What's currently on the panel. The WIFI status screen repaints only on
/// the transition into it — its content never changes, and repainting
/// "reconnecting..." every poll tick would flicker — while the live radar
/// repaints on its own cadence. (An AIS feed outage is NOT a status
/// screen: the radar keeps drawing with an amber "AIS DOWN" label, since
/// that outage is the feed's, not the display's.)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Wifi,
    Live,
}

/// State shared with the WebSocket task's event callback: `connected` and
/// `ever_connected` feed `status()` (see `EspAisSource::status`),
/// `needs_subscribe` makes `poll` (re)send the aisstream subscription
/// after every (re)connect — the client auto-reconnects on its own, and a
/// fresh connection that's never subscribed would sit silent forever.
struct WsShared {
    connected: AtomicBool,
    /// Sticky once set: distinguishes "still trying the first connection"
    /// from "was up and dropped" — both look like `connected == false`,
    /// but only the latter is worth an amber warning on the radar face.
    ever_connected: AtomicBool,
    needs_subscribe: AtomicBool,
    /// Set on every received AIS frame; the main loop consumes it to blip
    /// the activity LED.
    activity: AtomicBool,
}

/// The firmware's aisstream source: wraps the ESP-IDF WebSocket client.
/// The driver task's callback parses frames and queues updates; `poll`
/// runs on the main loop, draining the queue and handling subscription.
struct EspAisSource {
    client: EspWebSocketClient<'static>,
    subscribe: String,
    rx: mpsc::Receiver<ContactUpdate>,
    shared: Arc<WsShared>,
}

impl EspAisSource {
    /// `subscribe` is the ready-made subscription message — the source
    /// knows nothing about config.
    fn connect(uri: &str, subscribe: String) -> anyhow::Result<Self> {
        // user:password@ in the address (a relay behind a password) goes
        // out as a Basic auth header; the bare address is what we dial.
        let target = radar_core::config::WsTarget::parse(uri);
        let headers = target
            .authorization
            .as_ref()
            .map(|auth| format!("Authorization: {auth}\r\n"));
        let ws_config = EspWebSocketClientConfig {
            headers: headers.as_deref(),
            crt_bundle_attach: Some(esp_crt_bundle_attach),
            // Our JSON parsing runs inside the websocket task's event
            // callback; the 4KB default stack is too tight for serde_json.
            task_stack: 12 * 1024,
            // Static-data messages run ~700 bytes; leave headroom over the
            // 1KB default so no frame is ever truncated.
            buffer_size: 4096,
            reconnect_timeout_ms: radar_core::config::AIS_RECONNECT,
            ..Default::default()
        };
        let shared = Arc::new(WsShared {
            connected: AtomicBool::new(false),
            ever_connected: AtomicBool::new(false),
            needs_subscribe: AtomicBool::new(false),
            activity: AtomicBool::new(false),
        });
        // Bounded so a stalled main loop can't grow the heap; the queue
        // drains every 50ms tick and updates are small.
        let (tx, rx) = mpsc::sync_channel(64);
        let shared_ws = shared.clone();
        let client = EspWebSocketClient::new(
            &target.uri,
            &ws_config,
            Duration::from_secs(10),
            move |event| handle_ws_event(&tx, &shared_ws, event),
        )?;
        Ok(Self { client, subscribe, rx, shared })
    }

    /// True once per received AIS frame (parsed or not) — drives the
    /// activity LED. Firmware nicety, deliberately not part of the trait.
    fn take_activity(&self) -> bool {
        self.shared.activity.swap(false, Ordering::Relaxed)
    }
}

impl VesselDataSource for EspAisSource {
    fn poll(&mut self, sink: &mut dyn FnMut(ContactUpdate, &str)) {
        // (Re)subscribe on every fresh websocket connection — aisstream
        // sends nothing until it gets the subscription message.
        if self.shared.needs_subscribe.swap(false, Ordering::Relaxed) {
            match self.client.send(FrameType::Text(false), self.subscribe.as_bytes()) {
                Ok(()) => log::info!("ais: subscribed"),
                Err(e) => {
                    log::warn!("ais: subscribe failed: {e}");
                    self.shared.needs_subscribe.store(true, Ordering::Relaxed);
                }
            }
        }
        // Raw frames aren't retained on-device (memory); sinks get "".
        while let Ok(update) = self.rx.try_recv() {
            sink(update, "");
        }
    }

    fn status(&self) -> LinkStatus {
        if self.shared.connected.load(Ordering::Relaxed) {
            LinkStatus::Up
        } else if self.shared.ever_connected.load(Ordering::Relaxed) {
            LinkStatus::Down { detail: "reconnecting" }
        } else {
            LinkStatus::Connecting
        }
    }
}

fn handle_ws_event(
    tx: &mpsc::SyncSender<ContactUpdate>,
    shared: &WsShared,
    event: &Result<WebSocketEvent, EspIOError>,
) {
    let Ok(event) = event else { return };
    match &event.event_type {
        WebSocketEventType::Connected => {
            log::info!("ais: websocket connected");
            shared.connected.store(true, Ordering::Relaxed);
            shared.ever_connected.store(true, Ordering::Relaxed);
            shared.needs_subscribe.store(true, Ordering::Relaxed);
        }
        WebSocketEventType::Disconnected => {
            log::warn!("ais: websocket disconnected");
            shared.connected.store(false, Ordering::Relaxed);
        }
        WebSocketEventType::Close(reason) => log::warn!("ais: websocket close: {reason:?}"),
        WebSocketEventType::Closed => {
            log::warn!("ais: websocket closed");
            shared.connected.store(false, Ordering::Relaxed);
        }
        // aisstream.io sends JSON as Binary frames, not Text frames.
        WebSocketEventType::Text(text) => {
            shared.activity.store(true, Ordering::Relaxed);
            queue_ais_json(tx, text)
        }
        WebSocketEventType::Binary(bytes) => {
            shared.activity.store(true, Ordering::Relaxed);
            queue_ais_json(tx, &String::from_utf8_lossy(bytes))
        }
        _ => {}
    }
}

fn queue_ais_json(tx: &mpsc::SyncSender<ContactUpdate>, text: &str) {
    match radar_core::ais::parse(text) {
        // A full queue drops the update: position reports repeat every few
        // seconds, so losing one is invisible.
        Ok(Some(update)) => drop(tx.try_send(update)),
        Ok(None) => {}
        Err(e) => log::warn!("ais: parse error: {e}"),
    }
}

fn main() -> anyhow::Result<()> {
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    let config = load_config();
    let peripherals = Peripherals::take()?;
    let sys_loop = EspSystemEventLoop::take()?;
    let nvs = EspDefaultNvsPartition::take()?;

    // Display comes up FIRST so WiFi progress/trouble is visible on screen.
    // GC9A01 1.28" round display, ESP32-C3 Super Mini pinout (matches the
    // original ESP32-Plane-Radar's config.h).
    let rst = PinDriver::output(peripherals.pins.gpio0)?;
    let dc = PinDriver::output(peripherals.pins.gpio10)?;
    let sclk = peripherals.pins.gpio4;
    let mosi = peripherals.pins.gpio3;
    let cs = peripherals.pins.gpio1;

    let spi_config = SpiConfig::new().baudrate(40u32.MHz().into()).data_mode(MODE_0);
    let spi_device = SpiDeviceDriver::new_single(
        peripherals.spi2,
        sclk,
        mosi,
        None::<AnyIOPin>,
        Some(cs),
        &SpiDriverConfig::new(),
        &spi_config,
    )?;

    // mipidsi batches pixel data through this buffer; at 512 bytes a
    // full-screen push is ~225 chunked SPI transactions. Leaked so it
    // doesn't eat into the (already once-overflowed) main task stack.
    let buffer = Box::leak(Box::new([0_u8; 4096]));
    let di = SpiInterface::new(spi_device, dc, buffer);
    let mut delay = Ets;
    let mut display = Builder::new(GC9A01, di)
        .reset_pin(rst)
        .color_order(ColorOrder::Bgr)
        .display_size(240, 240)
        .init(&mut delay)
        .map_err(|e| anyhow::anyhow!("display init failed: {e:?}"))?;
    log::info!("display initialized");

    let boot_button = PinDriver::input(peripherals.pins.gpio9, Pull::Up)?;

    // Blue onboard LED, active-low: high = off. Dark until AIS frames flow.
    let mut activity_led = PinDriver::output(peripherals.pins.gpio8)?;
    activity_led.set_high()?;
    let mut led_on_until: Option<Instant> = None;

    // Frames are composed in RAM strip by strip and pushed as contiguous
    // writes, so the panel never shows a half-drawn scene (drawing straight
    // to it would visibly blank-and-repaint every frame). 40 rows = 19.2KB.
    let mut strips = StripRenderer::new(40);

    strips
        .render(&mut display, |f| {
            radar_core::render::draw_status_frame(f, "WIFI", "connecting...")
        })
        .map_err(|_| anyhow::anyhow!("display draw failed"))?;
    let mut wifi = BlockingWifi::wrap(
        EspWifi::new(peripherals.modem, sys_loop.clone(), Some(nvs))?,
        sys_loop,
    )?;
    connect_wifi(&mut wifi, &config)?;

    let (mut state, unknown_icons) = RadarState::from_config(&config);
    for key in unknown_icons {
        log::warn!("cfg.toml: unknown icon name {key:?} in [icon_overrides]");
    }

    // build.rs rejects non-aisstream sources at build time, so this match
    // is exhaustive in practice; it stays a match so a future on-device
    // source only needs a new arm.
    // `uri` is Open Waters AIS, or a radar-server relay on the LAN (which
    // ignores the subscription and streams the same JSON).
    let (uri, subscribe) = match &config.source {
        SourceConfig::AisStream(c) => (c.uri(), config.subscribe_json(&c.api_key).to_string()),
        SourceConfig::Replay(_) => anyhow::bail!("replay source is host-only"),
    };
    log::info!(
        "ais: connecting to {}",
        radar_core::config::WsTarget::redacted(&uri)
    );
    let mut source = EspAisSource::connect(uri, subscribe)?;

    let mut ui = UiState::default();
    let mut press_started: Option<Instant> = None;
    let mut long_press_fired = false;
    let mut last_wifi_retry = Instant::now();
    let mut last_render = Instant::now() - RENDER_INTERVAL_DETAIL;
    let mut needs_redraw = true;
    // The boot-time "WIFI connecting" screen is already up.
    let mut shown = Screen::Wifi;

    loop {
        // BOOT button: release before the threshold = tap; holding past it
        // fires a long press immediately (no need to let go).
        let pressed = boot_button.is_low();
        let event = match (pressed, press_started) {
            (true, None) => {
                press_started = Some(Instant::now());
                long_press_fired = false;
                None
            }
            (true, Some(start)) if !long_press_fired && start.elapsed() >= LONG_PRESS => {
                long_press_fired = true;
                Some(ButtonEvent::LongPress)
            }
            (false, Some(start)) => {
                press_started = None;
                (!long_press_fired && start.elapsed() >= DEBOUNCE).then_some(ButtonEvent::Tap)
            }
            _ => None,
        };
        if let Some(event) = event {
            ui.handle_button(event, &mut state);
            log::info!("button {event:?} -> mode {:?}", ui.mode());
            needs_redraw = true;
        }

        // Activity LED: light for LED_BLIP after each received AIS frame.
        if source.take_activity() {
            activity_led.set_low()?;
            led_on_until = Some(Instant::now() + LED_BLIP);
        }
        if led_on_until.is_some_and(|t| t <= Instant::now()) {
            activity_led.set_high()?;
            led_on_until = None;
        }

        // WiFi trouble gets its own screen (painted once per outage); retry
        // in the background of it.
        if !wifi.is_up().unwrap_or(false) {
            if shown != Screen::Wifi {
                strips
                    .render(&mut display, |f| {
                        radar_core::render::draw_status_frame(f, "WIFI", "reconnecting...")
                    })
                    .map_err(|_| anyhow::anyhow!("display draw failed"))?;
                shown = Screen::Wifi;
            }
            if last_wifi_retry.elapsed() >= WIFI_RETRY_INTERVAL {
                last_wifi_retry = Instant::now();
                if let Err(e) = connect_wifi(&mut wifi, &config) {
                    log::warn!("wifi reconnect failed: {e}");
                }
            }
        } else {
            // Drain the source into the radar state (and let it handle its
            // own subscription bookkeeping). A down feed keeps the radar
            // on screen — sweep turning, last contacts aging out — with an
            // amber "AIS DOWN" label; the source reconnects on its own.
            source.poll(&mut |update, _raw| {
                state.apply_update(update);
            });

            // Repaint on the render cadence or right after a button press
            // (or on leaving a status screen) — the button poll runs every
            // 50ms but repainting the whole panel over SPI that often is
            // wasted work.
            if shown != Screen::Live {
                shown = Screen::Live;
                needs_redraw = true;
            }
            let render_interval = match ui.mode() {
                Mode::Radar => RENDER_INTERVAL_RADAR,
                Mode::Detail => RENDER_INTERVAL_DETAIL,
            };
            if needs_redraw || last_render.elapsed() >= render_interval {
                needs_redraw = false;
                last_render = Instant::now();
                state.prune_stale();
                // Snapshotted once per frame so the strip renderer can't
                // shear the sweep arm across strips.
                let sweep_deg = state.sweep_deg();
                let link = source.status();
                match ui.mode() {
                    Mode::Radar => strips.render(&mut display, |f| {
                        radar_core::render::draw_frame(f, &state, sweep_deg, link)
                    }),
                    Mode::Detail => strips.render(&mut display, |f| {
                        radar_core::render::draw_detail_frame(
                            f,
                            &state,
                            ui.selected_mmsi(),
                            ui.detail_counter(),
                        )
                    }),
                }
                .map_err(|_| anyhow::anyhow!("display draw failed"))?;
            }
        }

        // One shared tick for every path, so button timing stays 50ms even
        // during WIFI/LINK trouble (per-branch 200ms sleeps used to make
        // long-press detection coarse there).
        std::thread::sleep(Duration::from_millis(50));
    }
}
