//! The boundary between the radar and wherever its vessel updates come
//! from. `RadarState` consumes `ContactUpdate`s; a `VesselDataSource`
//! produces them — the live aisstream.io feed, a capture file, any future
//! receiver — so everything downstream is source-agnostic. Implementations
//! own their transport and reconnect policy entirely; `status()` is the
//! only externally visible link surface. Which source to build (and its
//! settings) comes from `config::SourceConfig`, but this trait knows
//! nothing about config: the platform mains do that matching.

use std::time::{Duration, Instant};

use crate::ais::ContactUpdate;

/// Link health, driving the radar face's feed-health label. `Connecting`
/// and `Down` are deliberately distinct: a source that has never yet
/// connected (still starting up) is not the same situation as one that
/// was working and dropped, even though both are "not `Up`" — the first
/// is expected briefly on every boot, the second is worth an amber
/// warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStatus {
    Up,
    /// Never yet connected; the first attempt is still in flight. Neutral,
    /// not alarming — every source starts here.
    Connecting,
    /// Was up (or has exhausted its first attempt) and is now retrying on
    /// its own; nothing to do but say so.
    Down { detail: &'static str },
}

pub trait VesselDataSource {
    /// Non-blocking: hand every update that arrived since the last call to
    /// `sink`, together with its raw wire form for audit logging (sources
    /// that don't retain raw frames pass "").
    fn poll(&mut self, sink: &mut dyn FnMut(ContactUpdate, &str));

    /// Current link health. `poll` may deliver nothing while `Up` (a quiet
    /// sea); feed staleness is `RadarState`'s job, not the link's.
    fn status(&self) -> LinkStatus;
}

/// Plays back a captured feed file at a fixed cadence: an offline source
/// for demos, development, and tests — no network or API key. The file has
/// one JSON message per line; anything before a line's first `{` (log
/// prefixes like `raw: `) is skipped, so `dump_raw` output works as-is.
/// Playback loops forever.
pub struct ReplaySource {
    lines: Vec<String>,
    next: usize,
    interval: Duration,
    due_at: Instant,
}

impl ReplaySource {
    pub fn open(path: &str, interval: Duration) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("couldn't read replay file {path}: {e}"))?;
        let lines: Vec<String> = raw
            .lines()
            .filter_map(|l| l.find('{').map(|i| l[i..].to_string()))
            .collect();
        if lines.is_empty() {
            return Err(format!("replay file {path} has no JSON lines"));
        }
        Ok(Self {
            lines,
            next: 0,
            // A zero interval would never let `due_at` catch up to now.
            interval: interval.max(Duration::from_millis(1)),
            due_at: Instant::now(),
        })
    }
}

impl VesselDataSource for ReplaySource {
    fn poll(&mut self, sink: &mut dyn FnMut(ContactUpdate, &str)) {
        while self.due_at <= Instant::now() {
            self.due_at += self.interval;
            let line = &self.lines[self.next];
            self.next = (self.next + 1) % self.lines.len();
            // Malformed/ignored lines still consume their tick, keeping the
            // cadence steady.
            if let Ok(Some(update)) = crate::ais::parse(line) {
                sink(update, line);
            }
        }
    }

    fn status(&self) -> LinkStatus {
        LinkStatus::Up
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position_json(mmsi: u32) -> String {
        format!(
            r#"{{"MessageType":"PositionReport","Message":{{"PositionReport":{{"UserID":{mmsi},"Latitude":48.4,"Longitude":-123.3}}}}}}"#
        )
    }

    #[test]
    fn replay_skips_log_prefixes_and_garbage_and_loops() {
        let path = std::env::temp_dir().join("radar_replay_source_test.jsonl");
        std::fs::write(
            &path,
            format!("raw: {}\n{{not valid json\n{}\n", position_json(111), position_json(222)),
        )
        .unwrap();

        let mut source =
            ReplaySource::open(path.to_str().unwrap(), Duration::from_millis(1)).unwrap();
        let mut got = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        // Two valid lines + one garbage line: a fourth delivery proves the
        // file wrapped around.
        while got.len() < 4 && Instant::now() < deadline {
            source.poll(&mut |update, raw| {
                assert!(raw.starts_with('{'), "prefix not stripped: {raw}");
                got.push(update.mmsi);
            });
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(got.len() >= 4, "replay stalled after {got:?}");
        assert_eq!(&got[..3], &[111, 222, 111]);
        assert_eq!(source.status(), LinkStatus::Up);
    }

    #[test]
    fn replay_open_rejects_missing_or_empty_files() {
        assert!(ReplaySource::open("/nonexistent/capture.jsonl", Duration::from_millis(1))
            .is_err());
        let path = std::env::temp_dir().join("radar_replay_source_empty.jsonl");
        std::fs::write(&path, "no json here\n").unwrap();
        assert!(ReplaySource::open(path.to_str().unwrap(), Duration::from_millis(1)).is_err());
    }
}
