//! AIS relay for other displays (the round ESP32): a plain WebSocket that
//! looks like aisstream.io to a client. The client may send its usual
//! subscription message (ignored — the server's own subscription decides
//! the area); it then receives the catch-up snapshot followed by every raw
//! AIS message as it arrives, in aisstream's exact JSON.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use tungstenite::{Error, Message};

use crate::hub::Hub;

/// How often a client thread checks its socket for pings/close while idle.
const POLL: Duration = Duration::from_millis(200);

/// Bind and serve forever on a background thread; returns the bound address.
pub fn spawn(addr: SocketAddr, hub: Arc<Mutex<Hub>>) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(addr)?;
    let local = listener.local_addr()?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let hub = hub.clone();
            thread::spawn(move || {
                let peer = stream
                    .peer_addr()
                    .map(|a| a.to_string())
                    .unwrap_or_default();
                match serve(stream, &hub) {
                    Ok(()) | Err(Error::ConnectionClosed) => {
                        eprintln!("relay: {peer} disconnected")
                    }
                    Err(e) => eprintln!("relay: {peer}: {e}"),
                }
            });
        }
    });
    Ok(local)
}

// tungstenite::Error is big, but this returns once per connection.
#[allow(clippy::result_large_err)]
fn serve(stream: TcpStream, hub: &Mutex<Hub>) -> Result<(), Error> {
    stream.set_nodelay(true).ok();
    let mut socket = tungstenite::accept(stream).map_err(|e| match e {
        tungstenite::HandshakeError::Failure(e) => e,
        tungstenite::HandshakeError::Interrupted(_) => Error::ConnectionClosed,
    })?;
    socket.get_ref().set_read_timeout(Some(POLL))?;
    let (catchup, rx) = hub.lock().unwrap().subscribe();
    eprintln!(
        "relay: client connected, sending {} catch-up message(s)",
        catchup.len()
    );
    for msg in catchup {
        socket.send(Message::text(&*msg))?;
    }
    loop {
        match rx.recv_timeout(POLL) {
            Ok(msg) => {
                socket.write(Message::text(&*msg))?;
                // Batch whatever else is queued into one flush.
                while let Ok(more) = rx.try_recv() {
                    socket.write(Message::text(&*more))?;
                }
                socket.flush()?;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()), // hub dropped us
        }
        // Service the read side: answers pings, notices a close, and
        // swallows the client's subscription message.
        match socket.read() {
            Ok(Message::Close(_)) => return Ok(()),
            Ok(_) => {}
            Err(Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
    }
}
