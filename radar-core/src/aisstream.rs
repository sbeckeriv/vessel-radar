//! The live AIS source for host programs (radar-sim, radar-server), in
//! aisstream.io's protocol: Open Waters AIS by default, aisstream.io, or a
//! radar-server relay. A background thread owns the WebSocket (tungstenite)
//! and reconnects forever on its own; parsed updates cross to the consumer
//! over a channel drained by `poll`.
//!
//! A connection is dropped and redialled when it goes quiet:
//! - nothing at all (not even the server's 30s pings) for `DEAD_LINK`:
//!   the link is gone (NAT/proxy timeout, half-open socket);
//! - no AIS data for `NO_DATA`: subscribed but the feed has stalled, the
//!   way aisstream.io wedged in December 2026.
//!
//! Behind the `aisstream` feature, which brings rustls with bundled roots.
//! A binary that also enables tungstenite's `native-tls` gets that instead.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::{HandshakeError, Message};

use crate::ais::ContactUpdate;
use crate::source::{LinkStatus, VesselDataSource};

/// Sent with every connection. Open Waters asks clients to name the app
/// and a contact URL.
pub const USER_AGENT: &str = concat!(
    "vessel-radar/",
    env!("CARGO_PKG_VERSION"),
    " (https://github.com/sbeckeriv/vessel-radar)"
);

/// No bytes at all for this long (Open Waters pings every 30s): dead link.
pub const DEAD_LINK: Duration = Duration::from_secs(90);

/// Connected, but no AIS message for this long: the feed has stalled.
/// Long enough for a quiet night on a small radar area.
pub const NO_DATA: Duration = Duration::from_secs(10 * 60);

/// Why a connection ended without an I/O error.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// Server closed it, or the consumer went away.
    Closed,
    /// No AIS data for `NO_DATA`.
    NoData,
}

pub struct AisStreamSource {
    rx: Receiver<(ContactUpdate, String)>,
    connected: Arc<AtomicBool>,
    /// Sticky once set: distinguishes "still trying the first connection"
    /// (Connecting) from "was up and dropped" (Down) — both look like
    /// `connected == false`, but only the latter is worth an amber warning.
    ever_connected: Arc<AtomicBool>,
}

impl AisStreamSource {
    /// Connect to `uri` (aisstream.io or a radar-server relay — see
    /// `AisStreamConfig::uri`). `subscribe` is the ready-made subscription
    /// message — the source knows nothing about config. Set AIS_DUMP_RAW=1
    /// to print every raw frame (including message types the radar ignores).
    pub fn spawn(uri: &str, subscribe: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let connected = Arc::new(AtomicBool::new(false));
        let ever_connected = Arc::new(AtomicBool::new(false));
        let connected_ws = connected.clone();
        let ever_connected_ws = ever_connected.clone();
        let dump_raw = std::env::var("AIS_DUMP_RAW").is_ok();

        let retry = crate::config::AIS_RECONNECT;
        let uri = uri.to_string();
        // rustls needs a process-wide crypto provider; harmless if the
        // binary installed one already (or uses native-tls).
        #[allow(deprecated)] // ring's provider: no post-quantum suites, fine here
        let _ = rustls::crypto::ring::default_provider().install_default();
        // tungstenite::Error is big, but it's returned once per connection.
        #[allow(clippy::result_large_err)]
        thread::spawn(move || loop {
            let secs = retry.as_secs();
            let feed = Feed {
                tx: &tx,
                connected: &connected_ws,
                ever_connected: &ever_connected_ws,
                dump_raw,
                no_data: NO_DATA,
            };
            match connect(&uri).and_then(|socket| feed.run(socket, &subscribe)) {
                Ok(Ended::Closed) => eprintln!("ais: connection closed, reconnecting in {secs}s"),
                Ok(Ended::NoData) => eprintln!(
                    "ais: no data for {}s, reconnecting in {secs}s",
                    NO_DATA.as_secs()
                ),
                Err(e) => eprintln!("ais: {e}, reconnecting in {secs}s"),
            }
            connected_ws.store(false, Ordering::Relaxed);
            thread::sleep(retry);
        });

        Self {
            rx,
            connected,
            ever_connected,
        }
    }
}

/// Open the WebSocket ourselves (rather than `tungstenite::connect`) so the
/// TCP socket gets a read timeout and the request a User-Agent.
// tungstenite::Error is big, but this returns once per connection.
#[allow(clippy::result_large_err)]
fn connect(uri: &str) -> Result<Socket, tungstenite::Error> {
    // user:password@ in the address becomes a Basic auth header (a relay
    // behind a password); the request itself goes to the bare address.
    let target = crate::config::WsTarget::parse(uri);
    let mut request = target.uri.as_str().into_client_request()?;
    request
        .headers_mut()
        .insert("User-Agent", HeaderValue::from_static(USER_AGENT));
    if let Some(auth) = &target.authorization {
        request.headers_mut().insert(
            "Authorization",
            HeaderValue::from_str(auth).map_err(tungstenite::http::Error::from)?,
        );
    }
    let host = request
        .uri()
        .host()
        .ok_or(tungstenite::Error::Url(
            tungstenite::error::UrlError::NoHostName,
        ))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let tls = request.uri().scheme_str() == Some("wss");
    let port = request
        .uri()
        .port_u16()
        .unwrap_or(if tls { 443 } else { 80 });
    let mut last = io::Error::new(io::ErrorKind::NotFound, format!("{host}: no address"));
    let mut stream = None;
    for addr in (host.as_str(), port).to_socket_addrs()? {
        match TcpStream::connect_timeout(&addr, Duration::from_secs(15)) {
            Ok(s) => {
                stream = Some(s);
                break;
            }
            Err(e) => last = e,
        }
    }
    let stream = stream.ok_or(last)?;
    stream.set_nodelay(true)?;
    // Also bounds the TLS and WebSocket handshakes.
    stream.set_read_timeout(Some(DEAD_LINK))?;
    match tungstenite::client_tls(request, stream) {
        Ok((socket, _)) => Ok(socket),
        Err(HandshakeError::Failure(e)) => Err(e),
        Err(HandshakeError::Interrupted(_)) => unreachable!("blocking socket"),
    }
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

/// One connection's worth of state; `run` reads until it ends.
struct Feed<'a> {
    tx: &'a Sender<(ContactUpdate, String)>,
    connected: &'a AtomicBool,
    ever_connected: &'a AtomicBool,
    dump_raw: bool,
    no_data: Duration,
}

impl Feed<'_> {
    #[allow(clippy::result_large_err)]
    fn run<S: io::Read + io::Write>(
        &self,
        mut socket: tungstenite::WebSocket<S>,
        subscribe: &str,
    ) -> Result<Ended, tungstenite::Error> {
        socket.send(Message::Text(subscribe.to_string()))?;
        self.connected.store(true, Ordering::Relaxed);
        self.ever_connected.store(true, Ordering::Relaxed);
        eprintln!("ais: subscribed, waiting for messages");

        let connected_at = Instant::now();
        let mut last_data = Instant::now();
        let mut frames_received = 0u64;
        loop {
            if last_data.elapsed() >= self.no_data {
                let _ = socket.close(None);
                return Ok(Ended::NoData);
            }
            let msg = match socket.read() {
                Ok(msg) => msg,
                Err(tungstenite::Error::ConnectionClosed) => return Ok(Ended::Closed),
                // Elapsed time + frame count turns "it's just not working"
                // into a diagnosable pattern: instant resets (their server
                // rejecting the connection) look different from ones that
                // die after minutes of good data (a flaky link/proxy
                // timeout). A read timeout lands here as an I/O error.
                Err(e) => {
                    eprintln!(
                        "ais: connection lasted {:.1}s, {frames_received} frame(s) received",
                        connected_at.elapsed().as_secs_f32()
                    );
                    return Err(e);
                }
            };
            // aisstream.io sends JSON as Binary frames, not Text frames.
            let text = match msg {
                Message::Text(text) => text.to_string(),
                Message::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                // Pings (answered by tungstenite) prove the link, not the feed.
                _ => continue,
            };
            frames_received += 1;
            if self.dump_raw {
                eprintln!("raw: {text}");
            }
            match crate::ais::parse(&text) {
                Ok(Some(update)) => {
                    last_data = Instant::now();
                    // Send failure means the consumer is gone: the process
                    // is shutting down and this thread dies with it.
                    if self.tx.send((update, text)).is_err() {
                        return Ok(Ended::Closed);
                    }
                }
                Ok(None) => {
                    // The feed's own errors ("Api Key Is Not Valid") come
                    // as a JSON frame before the close: say so.
                    if text.contains("\"error\"") {
                        eprintln!("ais: server says {text}");
                    }
                }
                Err(e) => eprintln!("ais: parse error: {e} on {text}"),
            }
        }
    }
}

impl VesselDataSource for AisStreamSource {
    fn poll(&mut self, sink: &mut dyn FnMut(ContactUpdate, &str)) {
        while let Ok((update, raw)) = self.rx.try_recv() {
            sink(update, &raw);
        }
    }

    fn status(&self) -> LinkStatus {
        if self.connected.load(Ordering::Relaxed) {
            LinkStatus::Up
        } else if self.ever_connected.load(Ordering::Relaxed) {
            LinkStatus::Down {
                detail: "reconnecting",
            }
        } else {
            LinkStatus::Connecting
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A local plain-ws server standing in for the feed.
    #[allow(clippy::result_large_err)]
    fn serve(script: impl FnOnce(tungstenite::WebSocket<TcpStream>) + Send + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut ua = None;
            let ws = tungstenite::accept_hdr(
                stream,
                |req: &tungstenite::handshake::server::Request, resp| {
                    ua = req
                        .headers()
                        .get("User-Agent")
                        .map(|v| v.to_str().unwrap().to_string());
                    Ok(resp)
                },
            )
            .unwrap();
            assert_eq!(ua.as_deref(), Some(USER_AGENT), "sends our User-Agent");
            script(ws);
        });
        format!("ws://{addr}/v0/stream")
    }

    fn feed<'a>(
        tx: &'a Sender<(ContactUpdate, String)>,
        flags: &'a (AtomicBool, AtomicBool),
        no_data: Duration,
    ) -> Feed<'a> {
        Feed {
            tx,
            connected: &flags.0,
            ever_connected: &flags.1,
            dump_raw: false,
            no_data,
        }
    }

    const POSITION: &str = r#"{"MessageType":"PositionReport","MetaData":{"MMSI":366000001,"ShipName":"TEST","latitude":48.3,"longitude":-122.8,"time_utc":"2026-12-09 23:30:00.000000000 +0000 UTC"},"Message":{"PositionReport":{"UserID":366000001,"Latitude":48.3,"Longitude":-122.8,"Sog":5.0,"Cog":90.0,"TrueHeading":90,"NavigationalStatus":0,"Valid":true}}}"#;

    #[test]
    #[allow(clippy::result_large_err)]
    fn subscribes_and_delivers_updates() {
        let uri = serve(|mut ws| {
            let sub = ws.read().unwrap();
            assert!(sub.to_text().unwrap().contains("BoundingBoxes"));
            ws.send(Message::text(r#"{"MessageType":"SubscriptionConfirmation","Message":{"CompressionEnabled":false}}"#)).unwrap();
            ws.send(Message::binary(POSITION.as_bytes().to_vec()))
                .unwrap();
            ws.close(None).unwrap();
            let _ = ws.read();
        });
        let (tx, rx) = mpsc::channel();
        let flags = (AtomicBool::new(false), AtomicBool::new(false));
        let socket = connect(&uri).unwrap();
        let ended = feed(&tx, &flags, NO_DATA).run(socket, r#"{"APIKey":"k","BoundingBoxes":[]}"#);
        assert_eq!(ended.unwrap(), Ended::Closed);
        let (update, _) = rx.try_recv().expect("one position");
        assert_eq!(update.mmsi, 366000001);
        assert!(flags.1.load(Ordering::Relaxed), "was connected");
    }

    #[test]
    fn a_feed_that_only_pings_is_dropped() {
        let uri = serve(|mut ws| {
            let _ = ws.read(); // subscription
            for _ in 0..20 {
                if ws.send(Message::Ping(vec![1])).is_err() {
                    return;
                }
                thread::sleep(Duration::from_millis(50));
                let _ = ws.flush();
            }
        });
        let (tx, _rx) = mpsc::channel();
        let flags = (AtomicBool::new(false), AtomicBool::new(false));
        let socket = connect(&uri).unwrap();
        let started = Instant::now();
        let ended = feed(&tx, &flags, Duration::from_millis(300)).run(socket, "{}");
        assert_eq!(ended.unwrap(), Ended::NoData);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn errors_from_the_feed_are_not_fatal_to_parse() {
        let uri = serve(|mut ws| {
            let _ = ws.read();
            ws.send(Message::text(r#"{"error":"Api Key Is Not Valid"}"#))
                .unwrap();
            ws.close(None).unwrap();
            let _ = ws.read();
        });
        let (tx, rx) = mpsc::channel();
        let flags = (AtomicBool::new(false), AtomicBool::new(false));
        let ended = feed(&tx, &flags, NO_DATA).run(connect(&uri).unwrap(), "{}");
        assert!(matches!(ended, Ok(Ended::Closed) | Err(_)));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn credentials_in_the_address_become_basic_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut seen = (None, String::new());
            #[allow(clippy::result_large_err)]
            let ws = tungstenite::accept_hdr(
                stream,
                |req: &tungstenite::handshake::server::Request, resp| {
                    seen = (
                        req.headers()
                            .get("Authorization")
                            .map(|v| v.to_str().unwrap().to_string()),
                        req.uri().to_string(),
                    );
                    Ok(resp)
                },
            );
            drop(ws);
            seen
        });
        let _ = connect(&format!("ws://radar:s3cret@127.0.0.1:{port}/ais"));
        let (auth, path) = server.join().unwrap();
        assert_eq!(auth.as_deref(), Some("Basic cmFkYXI6czNjcmV0"));
        assert_eq!(path, "/ais");
    }

    #[test]
    fn default_endpoint_is_open_waters() {
        assert_eq!(
            crate::config::AIS_STREAM_URI,
            "wss://ais.openwaters.io/v0/stream"
        );
        assert!(USER_AGENT.starts_with("vessel-radar/") && USER_AGENT.contains("github.com"));
    }
}
