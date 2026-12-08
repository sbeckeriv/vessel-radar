//! The live aisstream.io source for host programs (radar-sim, radar-server):
//! a background thread owns the WebSocket (tungstenite) and reconnects
//! forever on its own; parsed updates cross to the consumer over a channel
//! drained by `poll`.
//!
//! Behind the `aisstream` feature. TLS is picked by the binary: enable
//! tungstenite's `native-tls` or `rustls-tls-webpki-roots` feature in its
//! own Cargo.toml (Cargo unifies it onto this dependency).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use tungstenite::Message;

use crate::ais::ContactUpdate;
use crate::source::{LinkStatus, VesselDataSource};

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
        thread::spawn(move || loop {
            let secs = retry.as_secs();
            match run(&uri, &subscribe, &tx, &connected_ws, &ever_connected_ws, dump_raw) {
                Ok(()) => eprintln!("ais: connection closed, reconnecting in {secs}s"),
                Err(e) => eprintln!("ais: {e}, reconnecting in {secs}s"),
            }
            connected_ws.store(false, Ordering::Relaxed);
            thread::sleep(retry);
        });

        Self { rx, connected, ever_connected }
    }
}

// tungstenite::Error is big, but this returns once per connection.
#[allow(clippy::result_large_err)]
fn run(
    uri: &str,
    subscribe: &str,
    tx: &Sender<(ContactUpdate, String)>,
    connected: &AtomicBool,
    ever_connected: &AtomicBool,
    dump_raw: bool,
) -> Result<(), tungstenite::Error> {
    let (mut socket, _) = tungstenite::connect(uri)?;

    socket.send(Message::Text(subscribe.to_string()))?;
    connected.store(true, Ordering::Relaxed);
    ever_connected.store(true, Ordering::Relaxed);
    eprintln!("ais: subscribed, waiting for messages");

    let connected_at = Instant::now();
    let mut frames_received = 0u64;
    loop {
        let msg = match socket.read() {
            Ok(msg) => msg,
            // Elapsed time + frame count turns "it's just not working" into
            // a diagnosable pattern: instant resets (their server rejecting
            // the connection) look different from ones that die after
            // minutes of good data (a flaky link/proxy timeout).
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
            _ => continue,
        };
        frames_received += 1;
        if dump_raw {
            eprintln!("raw: {text}");
        }
        match crate::ais::parse(&text) {
            Ok(Some(update)) => {
                // Send failure means the consumer is gone: the process is
                // shutting down and this thread dies with it.
                if tx.send((update, text)).is_err() {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(e) => eprintln!("ais: parse error: {e} on {text}"),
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
            LinkStatus::Down { detail: "reconnecting" }
        } else {
            LinkStatus::Connecting
        }
    }
}
