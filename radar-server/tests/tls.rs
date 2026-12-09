//! The live feed is `wss://`: the TLS stack must be usable. Regression test
//! for rustls built without a crypto provider, which panicked inside the
//! feed thread (so the radar sat at "ais connecting" forever).

use std::net::TcpListener;
use std::time::Duration;

#[test]
fn wss_client_fails_cleanly_instead_of_panicking() {
    radar_server::install_tls_provider();
    // A TCP server that accepts and then says nothing: the TLS handshake
    // starts (so the client builds its rustls config) and then fails.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            std::thread::sleep(Duration::from_millis(200));
            drop(s);
        }
    });
    let outcome = std::thread::spawn(move || {
        tungstenite::connect(format!("wss://localhost:{port}/"))
            .map(|_| ())
            .map_err(|e| e.to_string())
    })
    .join();
    let result = outcome.expect("TLS setup panicked (no rustls crypto provider?)");
    assert!(
        result.is_err(),
        "handshake against a silent server can't succeed"
    );
}
