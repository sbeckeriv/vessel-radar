//! Connects to aisstream.io, prints the first N raw messages, then exits.
//! Used to verify the real JSON schema against what `radar_core::ais`
//! expects — no display/window needed, so it runs headless.

use radar_core::config::{AppConfig, SourceConfig};
use tungstenite::Message;

const CONFIG_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../cfg.toml");

fn main() {
    let config = AppConfig::load_from_path(CONFIG_PATH).unwrap_or_else(|e| panic!("{e}"));
    let SourceConfig::AisStream(src) = &config.source else {
        panic!("dump_raw talks to the live feed; cfg.toml needs [source] name = \"aisstream\"");
    };

    eprintln!("api key: {:?} (len {})", src.api_key, src.api_key.len());
    let (mut socket, response) =
        tungstenite::connect(radar_core::config::AIS_STREAM_URI).expect("connect");
    eprintln!("handshake response: {:?}", response.status());

    let subscribe = config.subscribe_json(&src.api_key);
    eprintln!("sending subscribe: {subscribe}");
    socket
        .send(Message::Text(subscribe.to_string()))
        .expect("send subscribe");
    eprintln!("subscribed, waiting for messages...");

    let mut count = 0;
    let limit: usize = std::env::var("DUMP_COUNT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);

    loop {
        let msg = match socket.read() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("read error (connection likely closed): {e}");
                break;
            }
        };
        // aisstream.io sends JSON as Binary frames, not Text frames.
        let text = match msg {
            Message::Text(text) => Some(text.to_string()),
            Message::Binary(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            other => {
                eprintln!("frame (non-data): {other:?}");
                None
            }
        };
        if let Some(text) = text {
            println!("--- message {count} ---\n{text}\n");
            match radar_core::ais::parse(&text) {
                Ok(Some(update)) => println!("parsed: {update:?}\n"),
                Ok(None) => println!("parsed: (ignored message type)\n"),
                Err(e) => println!("PARSE ERROR: {e}\n"),
            }
            count += 1;
            if count >= limit {
                break;
            }
        }
    }
}
