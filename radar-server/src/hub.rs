//! Shared state: the radar the Kindle frames are drawn from, plus the AIS
//! relay. Every raw AIS message the server receives is re-broadcast to the
//! relay's clients (the ESP32 display), and the latest message of each type
//! per vessel is kept so a newly connected display gets names and types
//! immediately instead of waiting minutes for the next static report.

use std::collections::BTreeMap;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

use radar_core::ais::ContactUpdate;
use radar_core::source::LinkStatus;
use radar_core::RadarState;

/// Messages buffered per relay client before it's considered stuck and
/// dropped (it reconnects and gets a fresh catch-up).
const CLIENT_BACKLOG: usize = 512;

pub struct Hub {
    pub state: RadarState,
    pub link: LinkStatus,
    /// Tides (and the label) for the Kindle's corner.
    pub almanac: crate::almanac::Almanac,
    /// Latest raw message per (MMSI, MessageType).
    catchup: BTreeMap<(u32, String), Arc<str>>,
    clients: Vec<SyncSender<Arc<str>>>,
}

/// aisstream's envelope names the message type; the relay keys on it so a
/// position report doesn't replace the static data for the same vessel.
fn message_type(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    Some(v.get("MessageType")?.as_str()?.to_string())
}

impl Hub {
    pub fn new(state: RadarState) -> Self {
        Self {
            state,
            link: LinkStatus::Connecting,
            almanac: Default::default(),
            catchup: BTreeMap::new(),
            clients: Vec::new(),
        }
    }

    /// Apply one update from the feed and relay its raw form.
    pub fn ingest(&mut self, update: ContactUpdate, raw: &str) {
        let mmsi = update.mmsi;
        self.state.apply_update(update);
        let Some(kind) = message_type(raw) else {
            return; // nothing relayable (sources may pass "")
        };
        let msg: Arc<str> = Arc::from(raw);
        self.catchup.insert((mmsi, kind), msg.clone());
        self.clients.retain(|tx| match tx.try_send(msg.clone()) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                eprintln!("relay: client fell {CLIENT_BACKLOG} messages behind, dropping it");
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        });
    }

    /// New relay client: everything currently known (to send first), and
    /// the channel live messages arrive on. Taken under the same lock as
    /// `ingest`, so nothing falls between the snapshot and the stream.
    pub fn subscribe(&mut self) -> (Vec<Arc<str>>, Receiver<Arc<str>>) {
        let (tx, rx) = sync_channel(CLIENT_BACKLOG);
        self.clients.push(tx);
        (self.catchup.values().cloned().collect(), rx)
    }

    /// Periodic upkeep: expire stale contacts, and forget their catch-up
    /// messages with them.
    pub fn tick(&mut self, link: LinkStatus) {
        self.link = link;
        self.state.prune_stale();
        let state = &self.state;
        self.catchup
            .retain(|(mmsi, _), _| state.contact(*mmsi).is_some());
    }

    pub fn relay_clients(&self) -> usize {
        self.clients.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use radar_core::GeoPoint;

    fn hub() -> Hub {
        Hub::new(RadarState::new(GeoPoint::new(48.275, -122.805)))
    }

    fn msg(kind: &str, mmsi: u32, extra: &str) -> (ContactUpdate, String) {
        let raw =
            format!(r#"{{"MessageType":"{kind}","MetaData":{{"MMSI":{mmsi}}},"x":"{extra}"}}"#);
        let update = ContactUpdate {
            mmsi,
            lat: Some(48.27),
            lon: Some(-122.8),
            ..Default::default()
        };
        (update, raw)
    }

    #[test]
    fn new_client_gets_latest_message_of_each_type_per_vessel() {
        let mut hub = hub();
        for (u, raw) in [
            msg("PositionReport", 1, "old"),
            msg("ShipStaticData", 1, "name"),
            msg("PositionReport", 1, "new"),
            msg("PositionReport", 2, "other"),
        ] {
            hub.ingest(u, &raw);
        }
        let (catchup, _rx) = hub.subscribe();
        assert_eq!(catchup.len(), 3, "two types for vessel 1, one for vessel 2");
        assert!(catchup.iter().any(|m| m.contains("\"new\"")));
        assert!(!catchup.iter().any(|m| m.contains("\"old\"")), "superseded");
    }

    #[test]
    fn live_messages_reach_every_client_after_its_snapshot() {
        let mut hub = hub();
        let (_, a) = hub.subscribe();
        let (_, b) = hub.subscribe();
        let (u, raw) = msg("PositionReport", 7, "live");
        hub.ingest(u, &raw);
        assert_eq!(&*a.try_recv().unwrap(), raw.as_str());
        assert_eq!(&*b.try_recv().unwrap(), raw.as_str());
        assert!(hub.state.contact(7).is_some(), "radar state updated too");
    }

    #[test]
    fn gone_and_stuck_clients_are_dropped() {
        let mut hub = hub();
        let (_, gone) = hub.subscribe();
        drop(gone);
        let (_, _stuck) = hub.subscribe(); // never read
        let (u, raw) = msg("PositionReport", 1, "x");
        hub.ingest(u.clone(), &raw);
        assert_eq!(hub.relay_clients(), 1, "disconnected client removed");
        for _ in 0..CLIENT_BACKLOG {
            hub.ingest(u.clone(), &raw);
        }
        assert_eq!(
            hub.relay_clients(),
            0,
            "client that stopped reading removed"
        );
    }

    #[test]
    fn unparseable_raw_updates_state_but_is_not_relayed() {
        let mut hub = hub();
        let (_, rx) = hub.subscribe();
        let (u, _) = msg("PositionReport", 3, "x");
        hub.ingest(u, "");
        assert!(hub.state.contact(3).is_some());
        assert!(rx.try_recv().is_err());
        assert!(hub.subscribe().0.is_empty());
    }
}
