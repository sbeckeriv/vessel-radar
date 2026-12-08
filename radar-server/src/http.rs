//! HTTP endpoints for the Kindle (and a browser view for checking on it).
//!
//! The Kindle's loop (see `kindle/radar.sh`):
//!
//! 1. `GET /update?have=<seq>` — long-polls until there's a frame newer
//!    than the one the Kindle shows (at most one sweep step, 0.5s), then
//!    answers with a header line and the regions to repaint:
//!
//!    ```text
//!    seq 1234 partial
//!    210 30 290 370
//!    598 4 88 28
//!    ```
//!
//!    `full` means repaint everything with a flashing refresh (one region,
//!    the whole screen). `none` (only when `have` is still current after
//!    the wait) means nothing to do. `have` omitted or unknown = `full`.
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

use embedded_graphics::{prelude::*, primitives::Rectangle};
use radar_core::render::ClockTime;
use radar_core::source::LinkStatus;
use tiny_http::{Header, Method, Request, Response, Server};

use crate::frames::{self, FrameCache, GrayFrame, Plan};
use crate::hub::Hub;

pub struct App {
    pub hub: Arc<Mutex<Hub>>,
    pub cache: Mutex<FrameCache>,
    /// Step 0 of the sweep.
    pub epoch: Instant,
    pub clock: fn() -> ClockTime,
}

impl App {
    pub fn current_step(&self) -> u64 {
        (self.epoch.elapsed().as_secs_f64() / frames::step_duration().as_secs_f64()) as u64
    }

    /// Wait (at most one step) until the step after `step` begins.
    fn wait_past(&self, step: u64) {
        let next = frames::step_duration().as_secs_f64() * (step + 1) as f64;
        let wait = next - self.epoch.elapsed().as_secs_f64();
        if wait > 0.0 {
            thread::sleep(Duration::from_secs_f64(
                wait.min(frames::step_duration().as_secs_f64()),
            ));
        }
    }

    /// Frame `seq`, rendering it if it isn't cached yet.
    pub fn frame(&self, seq: u64) -> Arc<GrayFrame> {
        if let Some(f) = self.cache.lock().unwrap().get(seq) {
            return f;
        }
        let rendered = {
            let hub = self.hub.lock().unwrap();
            frames::render(&hub, seq, (self.clock)())
        };
        let mut cache = self.cache.lock().unwrap();
        // Another request may have rendered it meanwhile; keep the first.
        match cache.get(seq) {
            Some(f) => f,
            None => cache.insert(rendered),
        }
    }

    pub fn update(&self, have: Option<u64>) -> String {
        let mut now = self.current_step();
        if have == Some(now) {
            self.wait_past(now);
            now = self.current_step();
        }
        let plan = frames::plan_update(have, now);
        let (kind, rects) = match plan {
            Plan::None => ("none", vec![]),
            Plan::Full => ("full", vec![frames::full_screen()]),
            Plan::Partial(rects) => ("partial", rects),
        };
        if kind != "none" {
            self.frame(now); // so the crops are there when asked for
        }
        let mut body = format!("seq {now} {kind}\n");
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
        let frame = app.frame(app.current_step());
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
