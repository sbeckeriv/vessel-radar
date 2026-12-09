//! HTTP endpoints for the Kindle (and a browser view for checking on it).
//!
//! The Kindle's loop (see `kindle/radar.sh`):
//!
//! 1. `GET /update?have=<seq>` — long-polls (up to `LONG_POLL`) until the
//!    screen needs changing (see `schedule`), then answers with a header
//!    line and the regions to repaint:
//!
//!    ```text
//!    seq 1234 partial
//!    210 30 290 370
//!    598 4 88 28
//!    ```
//!
//!    `full` means repaint everything with a flashing refresh (one region,
//!    the whole screen). `none` means nothing to do; the Kindle keeps its
//!    frame and asks again. `have` omitted or unknown = `full`. During
//!    night hours the header ends with `light <0-24>`, the front light
//!    level to use; its absence means leave the light as the user set it.
//! 2. `GET /crop/<seq>/<x>/<y>/<w>/<h>.png` per region — a grayscale PNG
//!    to paint at x,y. 410 Gone if that frame has been dropped from the
//!    cache; the Kindle then starts over with a full refresh.
//!
//! Plus `GET /frame.png` (the current full frame), `GET /` (a page that
//! shows it, refreshing), and `GET /healthz`.

use std::io::Cursor;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::schedule::{Decision, Schedule};

use embedded_graphics::{prelude::*, primitives::Rectangle};
use radar_core::render::ClockTime;
use radar_core::source::LinkStatus;
use tiny_http::{Header, Method, Request, Response, Server};

use crate::frames::{self, FrameCache, GrayFrame};
use crate::hub::Hub;

pub struct App {
    pub hub: Arc<Mutex<Hub>>,
    pub cache: Mutex<FrameCache>,
    /// Start of tick 0.
    pub epoch: Instant,
    pub clock: fn() -> ClockTime,
    pub schedule: Schedule,
}

/// Longest an `/update` request is held open. Under the Kindle's 5s
/// fetch timeout, so a quiet radar answers `none` rather than timing out.
pub const LONG_POLL: Duration = Duration::from_secs(4);

impl App {
    pub fn current_tick(&self) -> u64 {
        (self.epoch.elapsed().as_secs_f64() / self.schedule.update.as_secs_f64()) as u64
    }

    /// Sleep until tick `tick + 1` begins, but not past `deadline`.
    fn sleep_past(&self, tick: u64, deadline: Instant) {
        let next = self.epoch + self.schedule.update.mul_f64((tick + 1) as f64);
        let until = next.min(deadline);
        let now = Instant::now();
        if until > now {
            thread::sleep(until - now);
        }
    }

    /// Frame `seq`, rendering it if it isn't cached yet.
    pub fn frame(&self, seq: u64) -> Arc<GrayFrame> {
        if let Some(f) = self.cache.lock().unwrap().get(seq) {
            return f;
        }
        let rendered = {
            let hub = self.hub.lock().unwrap();
            frames::render(&hub, seq, self.schedule.page(seq), (self.clock)())
        };
        let mut cache = self.cache.lock().unwrap();
        // Another request may have rendered it meanwhile; keep the first.
        match cache.get(seq) {
            Some(f) => f,
            None => cache.insert(rendered),
        }
    }

    /// Answer `/update?have=<have>`: hold the request until the screen
    /// needs changing or `LONG_POLL` runs out.
    pub fn update(&self, have: Option<u64>) -> String {
        self.update_within(have, LONG_POLL)
    }

    pub fn update_within(&self, mut have: Option<u64>, wait: Duration) -> String {
        let deadline = Instant::now() + wait;
        loop {
            let now = self.current_tick();
            let clock = (self.clock)();
            let light = self.schedule.light(clock);
            let decision = self
                .schedule
                .decide(have, now, self.schedule.is_night(clock));
            let answer = match decision {
                Decision::Full => Some(("full", vec![frames::full_screen()])),
                Decision::Nothing => None,
                Decision::Diff => {
                    let old = have.and_then(|h| self.cache.lock().unwrap().get(h));
                    match old {
                        // Dropped from the cache: start over.
                        None => Some(("full", vec![frames::full_screen()])),
                        Some(old) => {
                            let rects = frames::dirty_rects(&old, &self.frame(now));
                            if rects.is_empty() {
                                // Same picture: the Kindle already shows `now`.
                                have = Some(now);
                                None
                            } else {
                                Some(("partial", rects))
                            }
                        }
                    }
                }
            };
            if let Some((kind, rects)) = answer {
                self.frame(now); // so the crops are there when asked for
                return Self::reply(now, kind, &rects, light);
            }
            if Instant::now() >= deadline {
                // `have` is Some here: None always decides Full.
                return Self::reply(have.unwrap_or(now), "none", &[], light);
            }
            self.sleep_past(now, deadline);
        }
    }

    fn reply(seq: u64, kind: &str, rects: &[Rectangle], light: Option<u8>) -> String {
        let mut body = format!("seq {seq} {kind}");
        if let Some(level) = light {
            body += &format!(" light {level}");
        }
        body.push('\n');
        for r in rects {
            body += &format!(
                "{} {} {} {}\n",
                r.top_left.x, r.top_left.y, r.size.width, r.size.height
            );
        }
        body
    }
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("static header")
}

fn text(status: u16, body: String) -> Response<Cursor<Vec<u8>>> {
    Response::from_data(body.into_bytes())
        .with_status_code(status)
        .with_header(header("Content-Type", "text/plain; charset=utf-8"))
}

fn png(bytes: Vec<u8>) -> Response<Cursor<Vec<u8>>> {
    Response::from_data(bytes)
        .with_header(header("Content-Type", "image/png"))
        .with_header(header("Cache-Control", "no-store"))
}

const INDEX: &str = r#"<!doctype html><meta charset=utf-8><title>Vessel radar</title>
<style>body{margin:0;background:#888;display:grid;place-items:center;min-height:100vh}img{max-height:100vh;box-shadow:0 0 12px #0006}</style>
<img id=f src="/frame.png" alt="radar">
<script>setInterval(()=>{document.getElementById('f').src='/frame.png?'+Date.now()},2000)</script>"#;

/// `/crop/<seq>/<x>/<y>/<w>/<h>.png`
fn parse_crop(path: &str) -> Option<(u64, Rectangle)> {
    let rest = path.strip_prefix("/crop/")?.strip_suffix(".png")?;
    let n: Vec<i64> = rest
        .split('/')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [seq, x, y, w, h] = n[..] else {
        return None;
    };
    if seq < 0 || w <= 0 || h <= 0 {
        return None;
    }
    let rect = Rectangle::new(
        Point::new(x as i32, y as i32),
        Size::new(w as u32, h as u32),
    );
    Some((seq as u64, rect))
}

fn query_param<'a>(url: &'a str, key: &str) -> Option<&'a str> {
    url.split_once('?')?.1.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then_some(v)
    })
}

pub fn handle(app: &App, request: Request) {
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or("");
    let response = if *request.method() != Method::Get {
        text(405, "GET only\n".into())
    } else if path == "/update" {
        let have = query_param(&url, "have").and_then(|v| v.parse::<u64>().ok());
        text(200, app.update(have))
    } else if let Some((seq, rect)) = parse_crop(path) {
        if !frames::on_screen(&rect) {
            text(400, "region is off screen\n".into())
        } else {
            match app.cache.lock().unwrap().get(seq) {
                Some(frame) => png(frames::crop_png(&frame, &rect)),
                None => text(410, format!("frame {seq} is gone; ask /update again\n")),
            }
        }
    } else if path == "/frame.png" {
        let frame = app.frame(app.current_tick());
        png(frames::crop_png(&frame, &frames::full_screen()))
    } else if path == "/healthz" {
        let hub = app.hub.lock().unwrap();
        let link = match hub.link {
            LinkStatus::Up => "up",
            LinkStatus::Connecting => "connecting",
            LinkStatus::Down { .. } => "down",
        };
        text(
            200,
            format!(
                "ok\nais {link}\nvessels {}\nrelay clients {}\n",
                hub.state.contacts().count(),
                hub.relay_clients()
            ),
        )
    } else if path == "/" {
        Response::from_data(INDEX.as_bytes().to_vec())
            .with_header(header("Content-Type", "text/html; charset=utf-8"))
    } else {
        text(404, "not found\n".into())
    };
    let _ = request.respond(response);
}

/// Serve on `workers` threads; returns the bound address.
pub fn spawn(
    addr: std::net::SocketAddr,
    app: Arc<App>,
    workers: usize,
) -> Result<std::net::SocketAddr, String> {
    let server = Arc::new(Server::http(addr).map_err(|e| format!("http {addr}: {e}"))?);
    let local = server
        .server_addr()
        .to_ip()
        .ok_or_else(|| "http server has no IP address".to_string())?;
    for _ in 0..workers {
        let (server, app) = (server.clone(), app.clone());
        thread::spawn(move || {
            for request in server.incoming_requests() {
                handle(&app, request);
            }
        });
    }
    Ok(local)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schedule::NightHours;
    use radar_core::ais::ContactUpdate;
    use radar_core::{GeoPoint, RadarState};

    fn noon() -> ClockTime {
        ClockTime {
            hour: 12,
            minute: 0,
            second: 0,
        }
    }

    fn midnight() -> ClockTime {
        ClockTime {
            hour: 0,
            minute: 30,
            second: 0,
        }
    }

    fn app(clock: fn() -> ClockTime) -> App {
        App {
            hub: Arc::new(Mutex::new(Hub::new(RadarState::new(GeoPoint::new(
                48.275, -122.805,
            ))))),
            cache: Mutex::default(),
            epoch: Instant::now(),
            clock,
            schedule: Schedule {
                update: Duration::from_millis(100),
                full_refresh: Duration::from_secs(60),
                night_refresh: Duration::from_secs(60),
                night: Some(NightHours::parse("22:00-07:00").unwrap()),
                night_light: 3,
                ..Default::default()
            },
        }
    }

    fn head(body: &str) -> Vec<String> {
        body.lines()
            .next()
            .unwrap()
            .split(' ')
            .map(String::from)
            .collect()
    }

    fn seq_of(body: &str) -> u64 {
        head(body)[1].parse().unwrap()
    }

    #[test]
    fn quiet_radar_answers_none_and_keeps_the_frame() {
        let app = app(noon);
        let first = app.update(None);
        assert_eq!(head(&first)[2], "full");
        let have = seq_of(&first);
        let next = app.update_within(Some(have), Duration::from_millis(400));
        assert_eq!(head(&next)[2], "none", "{next}");
        assert_eq!(next.lines().count(), 1, "no regions");
        assert_eq!(head(&next).len(), 3, "no light by day");
        // The Kindle may claim the newer seq: same picture, still cached.
        assert!(app.cache.lock().unwrap().get(seq_of(&next)).is_some());
    }

    #[test]
    fn a_new_vessel_repaints_only_around_it() {
        let app = app(noon);
        let have = seq_of(&app.update(None));
        app.hub.lock().unwrap().state.apply_update(ContactUpdate {
            mmsi: 366_000_001,
            lat: Some(48.30),
            lon: Some(-122.78),
            name: Some("TEST".into()),
            ..Default::default()
        });
        let body = app.update_within(Some(have), Duration::from_millis(400));
        assert_eq!(head(&body)[2], "partial", "{body}");
        let area: u64 = body
            .lines()
            .skip(1)
            .map(|l| {
                let n: Vec<u64> = l.split(' ').map(|v| v.parse().unwrap()).collect();
                n[2] * n[3]
            })
            .sum();
        let screen = (frames::full_screen().size.width * frames::full_screen().size.height) as u64;
        assert!(
            area > 0 && area < screen / 2,
            "repainted {area} of {screen} px"
        );
    }

    #[test]
    fn night_sets_the_light_and_skips_partials() {
        let app = app(midnight);
        let first = app.update(None);
        assert_eq!(head(&first)[2..], ["full", "light", "3"]);
        let have = seq_of(&first);
        app.hub.lock().unwrap().state.apply_update(ContactUpdate {
            mmsi: 366_000_002,
            lat: Some(48.30),
            lon: Some(-122.78),
            ..Default::default()
        });
        let next = app.update_within(Some(have), Duration::from_millis(400));
        assert_eq!(
            head(&next)[1..],
            [have.to_string().as_str(), "none", "light", "3"]
        );
    }

    #[test]
    fn a_full_refresh_comes_round_on_schedule() {
        let mut app = app(noon);
        app.schedule.full_refresh = Duration::from_millis(300); // every 3 ticks
        let have = seq_of(&app.update(None));
        let mut kinds = Vec::new();
        let mut have = have;
        while kinds.len() < 6 {
            let body = app.update_within(Some(have), Duration::from_millis(150));
            let h = head(&body);
            if h[2] != "none" {
                kinds.push(h[2].clone());
            }
            have = seq_of(&body);
        }
        assert!(
            kinds.iter().all(|k| k == "full"),
            "quiet radar: only the scheduled fulls, {kinds:?}"
        );
    }

    #[test]
    fn crop_paths_parse_strictly() {
        let (seq, r) = parse_crop("/crop/12/30/40/50/60.png").unwrap();
        assert_eq!(seq, 12);
        assert_eq!(r, Rectangle::new(Point::new(30, 40), Size::new(50, 60)));
        assert!(parse_crop("/crop/12/30/40/50.png").is_none());
        assert!(parse_crop("/crop/12/30/40/0/60.png").is_none());
        assert!(parse_crop("/crop/x/30/40/50/60.png").is_none());
        assert!(parse_crop("/crop/12/30/40/50/60").is_none());
    }

    #[test]
    fn query_params() {
        assert_eq!(query_param("/update?have=42", "have"), Some("42"));
        assert_eq!(query_param("/update?x=1&have=7", "have"), Some("7"));
        assert_eq!(query_param("/update", "have"), None);
    }
}
