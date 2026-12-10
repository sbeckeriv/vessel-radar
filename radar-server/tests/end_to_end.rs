//! Runs the real server on a replayed capture and talks to it the way the
//! Kindle script and the ESP32 do.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

use radar_server::settings::Options;

/// Panel size of the build's (Kindle) profile.
const W: u32 = radar_core::theme::WIDTH as u32;
const H: u32 = radar_core::theme::HEIGHT as u32;

const CAPTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../capture.jsonl");

fn start() -> radar_server::Running {
    let config = radar_core::AppConfig::from_toml_str_host(&format!(
        "home_lat = 48.275\nhome_lon = -122.805\n[source]\nname = \"replay\"\npath = {CAPTURE:?}\ninterval_ms = 1\n"
    ))
    .unwrap();
    let local = SocketAddr::from(([127, 0, 0, 1], 0));
    let running = radar_server::start(
        config,
        Options {
            http_addr: local,
            relay_addr: local,
            range_index: None,
            // Fast ticks so the test doesn't wait on the real 10s schedule.
            schedule: radar_server::schedule::Schedule {
                update: Duration::from_millis(300),
                full_refresh: Duration::from_secs(60),
                ..Default::default()
            },
            // No network in tests.
            snapshot_url: None,
            tides: None,
        },
    )
    .unwrap();
    // Let the replay deliver the capture once.
    let deadline = Instant::now() + Duration::from_secs(5);
    while running.hub.lock().unwrap().state.contacts().count() < 5 {
        assert!(
            Instant::now() < deadline,
            "replay never populated the radar"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    running
}

/// Minimal HTTP/1.0 GET: (status, body).
fn get(addr: SocketAddr, path: &str) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET {path} HTTP/1.0\r\nHost: test\r\n\r\n").unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("no header end");
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, raw[split + 4..].to_vec())
}

struct Update {
    seq: u64,
    kind: String,
    rects: Vec<[u32; 4]>,
}

fn update(addr: SocketAddr, have: Option<u64>) -> Update {
    let path = match have {
        Some(h) => format!("/update?have={h}"),
        None => "/update".to_string(),
    };
    let (status, body) = get(addr, &path);
    assert_eq!(status, 200);
    let body = String::from_utf8(body).unwrap();
    let mut lines = body.lines();
    let head: Vec<&str> = lines.next().unwrap().split(' ').collect();
    assert_eq!(head[0], "seq");
    let rects = lines
        .map(|l| {
            let n: Vec<u32> = l.split(' ').map(|v| v.parse().unwrap()).collect();
            [n[0], n[1], n[2], n[3]]
        })
        .collect();
    Update {
        seq: head[1].parse().unwrap(),
        kind: head[2].to_string(),
        rects,
    }
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    let reader = png::Decoder::new(bytes).read_info().unwrap();
    (reader.info().width, reader.info().height)
}

#[test]
fn kindle_loop_full_then_partial_updates_with_matching_crops() {
    let server = start();
    let addr = server.http_addr;

    // First contact: full screen.
    let first = update(addr, None);
    assert_eq!(first.kind, "full");
    assert_eq!(first.rects, vec![[0, 0, W, H]]);
    let [x, y, w, h] = first.rects[0];
    let (status, body) = get(addr, &format!("/crop/{}/{x}/{y}/{w}/{h}.png", first.seq));
    assert_eq!(status, 200);
    assert_eq!(png_size(&body), (W, H));

    // Already current: the server holds the request until something on
    // screen changes (partial), or answers "none" within the long poll.
    let started = Instant::now();
    let next = update(addr, Some(first.seq));
    assert!(
        started.elapsed() < radar_server::http::LONG_POLL + Duration::from_millis(500),
        "long poll must end before the Kindle's 5s timeout"
    );
    match next.kind.as_str() {
        "partial" => {
            assert!(next.seq > first.seq);
            assert!(!next.rects.is_empty(), "partial names its regions");
            for [x, y, w, h] in &next.rects {
                assert!(x + w <= W && y + h <= H);
                let (status, body) = get(addr, &format!("/crop/{}/{x}/{y}/{w}/{h}.png", next.seq));
                assert_eq!(status, 200);
                assert_eq!(png_size(&body), (*w, *h));
            }
        }
        "none" => {
            assert!(next.seq >= first.seq);
            assert!(next.rects.is_empty());
        }
        other => panic!("unexpected {other} right after a full refresh"),
    }
}

#[test]
fn stale_crops_are_gone_and_bad_requests_are_rejected() {
    let server = start();
    let addr = server.http_addr;
    let u = update(addr, None);
    assert_eq!(
        get(addr, &format!("/crop/{}/0/0/10/10.png", u.seq + 1000)).0,
        410
    );
    assert_eq!(
        get(addr, &format!("/crop/{}/{}/0/20/10.png", u.seq, W - 8)).0,
        400,
        "off screen"
    );
    assert_eq!(get(addr, "/nope").0, 404);
    let (status, body) = get(addr, "/healthz");
    assert_eq!(status, 200);
    assert!(String::from_utf8(body).unwrap().starts_with("ok"));
    let (status, body) = get(addr, "/frame.png");
    assert_eq!(status, 200);
    assert_eq!(png_size(&body), (W, H));
}

#[test]
fn taps_over_http() {
    let running = start();
    let addr = running.http_addr;
    let (status, body) = get(addr, "/tap?x=536&y=1060");
    assert_eq!(status, 200);
    assert!(
        ["miss\n", "radar\n"].contains(&String::from_utf8_lossy(&body).as_ref())
            || body.starts_with(b"detail ")
    );
    assert_eq!(get(addr, "/tap?x=1").0, 400, "needs both coordinates");
    assert_eq!(get(addr, "/tap?x=a&y=2").0, 400);
}

#[test]
fn relay_sends_catchup_then_live_aisstream_json() {
    let server = start();
    let url = format!("ws://{}/ais", server.relay_addr);
    let (mut ws, _) = tungstenite::connect(&url).unwrap();
    // The ESP32 sends its usual subscription; the relay must tolerate it.
    ws.send(tungstenite::Message::text(
        r#"{"APIKey":"unused","BoundingBoxes":[]}"#,
    ))
    .unwrap();
    if let tungstenite::stream::MaybeTlsStream::Plain(tcp) = ws.get_mut() {
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    }

    let mut seen = std::collections::HashSet::new();
    let mut names = 0;
    for _ in 0..40 {
        let text = match ws.read().unwrap() {
            tungstenite::Message::Text(t) => t.to_string(),
            other => panic!("expected text, got {other:?}"),
        };
        // Exactly what radar_core::ais::parse accepts on the ESP32.
        if let Ok(Some(update)) = radar_core::ais::parse(&text) {
            seen.insert(update.mmsi);
            names += update.name.is_some() as usize;
        }
    }
    assert!(seen.len() >= 5, "only {} vessels relayed", seen.len());
    assert!(names > 0, "catch-up includes static data (names)");
    assert_eq!(server.hub.lock().unwrap().relay_clients(), 1);
}
