use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::ais::ContactUpdate;
use crate::config::normalize_ship_name;
use crate::contact::Contact;
use crate::geo::{offset_km, GeoPoint};
use crate::icon::ShipIcon;
use crate::range::{RangeCycle, RangePreset};

/// Contacts with no update in this long are dropped: AIS Class A units report
/// every few seconds while underway, so a multi-minute silence means the
/// vessel has left range or gone dark, not just a slow update cycle.
pub const CONTACT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// A vessel that isn't moving (moored, anchored) reports only every few
/// minutes, and aggregated feeds thin that further: keep it this long.
pub const STATIONARY_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Below this speed a contact counts as stationary for expiry.
pub const STATIONARY_KNOTS: f32 = 1.0;

/// Hard cap on tracked contacts. The subscription box bounds traffic in
/// practice, but a generous `feed_radius_nm` near a busy port could
/// otherwise grow the map without limit — on the ESP32-C3 that's a slow
/// heap-exhaustion reboot. When full, the least useful contact is evicted
/// per newcomer (see `evict_one`).
pub const MAX_CONTACTS: usize = 300;

/// Overwrite `dst` when the update carried a value; absent fields leave the
/// contact's current value alone.
fn merge<T>(dst: &mut T, src: Option<T>) {
    if let Some(v) = src {
        *dst = v;
    }
}

fn merge_opt<T>(dst: &mut Option<T>, src: Option<T>) {
    if src.is_some() {
        *dst = src;
    }
}

/// What applying an update changed — lets a UI log pop-in events without
/// radar-core printing anything itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct UpdateOutcome {
    /// The vessel got its first position: it just appeared on the radar.
    pub appeared: bool,
    /// The vessel's type just became known: its color/icon resolved.
    pub type_resolved: bool,
}

pub struct RadarState {
    pub home: GeoPoint,
    contacts: HashMap<u32, Contact>,
    range: RangeCycle,
    /// When we last received *any* AIS message from the feed -- a liveness
    /// heartbeat independent of any single contact, so a stalled connection
    /// is visible even if existing contacts haven't timed out yet.
    last_feed_update: Option<Instant>,
    /// Normalized vessel name -> icon, from cfg.toml's `[icon_overrides]`.
    icon_overrides: HashMap<String, ShipIcon>,
    /// Phase reference for the rotating sweep arm, fixed at construction:
    /// the angle is derived from elapsed time, so every frame (and every
    /// strip within a frame) agrees on it without per-frame bookkeeping.
    sweep_epoch: Instant,
}

impl RadarState {
    pub fn new(home: GeoPoint) -> Self {
        Self {
            home,
            contacts: HashMap::new(),
            range: RangeCycle::default(),
            last_feed_update: None,
            icon_overrides: HashMap::new(),
            sweep_epoch: Instant::now(),
        }
    }

    /// The sweep arm's current angle, degrees clockwise from north. Callers
    /// snapshot this once per frame and pass it to `render::draw_frame` so
    /// strip renderers can't shear the arm mid-frame.
    pub fn sweep_deg(&self) -> f32 {
        sweep_deg_at(self.sweep_epoch.elapsed().as_secs_f32())
    }

    /// Completed sweep revolutions since start. The info panel pages on
    /// this, so its content changes exactly when the arm passes north.
    pub fn sweep_revolution(&self) -> u64 {
        (self.sweep_epoch.elapsed().as_secs_f32() / crate::theme::SWEEP_PERIOD_SECS) as u64
    }

    /// Build from config: home point plus per-name icon overrides. Returns
    /// the state and any unrecognized icon names found in the config (for
    /// the caller to log).
    pub fn from_config(config: &crate::AppConfig) -> (Self, Vec<String>) {
        let mut state = Self::new(config.home());
        state.range = RangeCycle::new(config.presets());
        let (lookup, unknown) = config.icon_lookup();
        state.icon_overrides = lookup;
        (state, unknown)
    }

    /// Icon for a contact: config override by name wins, then the
    /// category/length default.
    pub fn icon_for(&self, contact: &Contact) -> ShipIcon {
        contact
            .name
            .as_deref()
            .and_then(|n| self.icon_overrides.get(&normalize_ship_name(n)).copied())
            .unwrap_or_else(|| contact.default_icon())
    }

    /// Merge a partial update into the contact for its MMSI, creating one if
    /// this is the first message seen for that vessel. Position-less updates
    /// (e.g. ShipStaticData arriving before any PositionReport) are held
    /// without being placed on the radar until a position arrives.
    pub fn apply_update(&mut self, update: ContactUpdate) -> UpdateOutcome {
        if self.contacts.len() >= MAX_CONTACTS && !self.contacts.contains_key(&update.mmsi) {
            self.evict_one();
        }
        let is_new = !self.contacts.contains_key(&update.mmsi);
        let contact = self
            .contacts
            .entry(update.mmsi)
            .or_insert_with(|| Contact::new(update.mmsi));

        let now = Instant::now();
        let heard_at = update
            .heard_secs_ago
            .and_then(|s| now.checked_sub(Duration::from_secs(s.into())))
            .unwrap_or(now);
        let mut outcome = UpdateOutcome::default();
        // A snapshot's older position must not replace a newer live one
        // (nor its speed and course, which belong with it).
        let fresher = contact.position.is_none() || heard_at >= contact.position_at;
        if let (Some(lat), Some(lon), true) = (update.lat, update.lon, fresher) {
            outcome.appeared = contact.position.is_none();
            contact.record_position(GeoPoint::new(lat, lon), heard_at);
        }
        let (sog, cog) = if fresher {
            (update.sog_knots, update.cog_deg)
        } else {
            (None, None)
        };
        if update.ship_type.is_some() && contact.ship_type.is_none() {
            outcome.type_resolved = true;
        }
        merge_opt(&mut contact.name, update.name);
        merge(&mut contact.sog_knots, sog);
        merge(&mut contact.cog_deg, cog);
        merge_opt(&mut contact.true_heading_deg, update.true_heading_deg);
        merge_opt(&mut contact.ship_type, update.ship_type);
        merge_opt(&mut contact.length_m, update.length_m);
        merge_opt(&mut contact.nav_status, update.nav_status);
        merge_opt(&mut contact.destination, update.destination);
        merge_opt(&mut contact.callsign, update.callsign);
        // Sticky: once an aircraft, always an aircraft.
        contact.aircraft |= update.aircraft;
        // Backdated for snapshots, but never moved backwards.
        if is_new || contact.last_seen < heard_at || update.heard_secs_ago.is_none() {
            contact.last_seen = heard_at;
        }
        if update.heard_secs_ago.is_none() {
            self.last_feed_update = Some(contact.last_seen);
        }
        outcome
    }

    /// Drop the least useful contact to make room: one with no position if
    /// any exists (it can't even be drawn), else the farthest from home;
    /// oldest `last_seen` breaks ties.
    fn evict_one(&mut self) {
        let victim = self
            .contacts
            .values()
            .map(|c| {
                let dist = c
                    .position
                    .map_or(f64::INFINITY, |p| offset_km(self.home, p).2);
                (c.mmsi, dist, c.last_seen)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.2.cmp(&a.2)))
            .map(|(mmsi, ..)| mmsi);
        if let Some(mmsi) = victim {
            self.contacts.remove(&mmsi);
        }
    }

    pub fn contact(&self, mmsi: u32) -> Option<&Contact> {
        self.contacts.get(&mmsi)
    }

    /// Seconds since the last AIS message of any kind was received, or
    /// `None` if nothing has arrived yet this session.
    pub fn seconds_since_update(&self) -> Option<u64> {
        self.last_feed_update.map(|t| t.elapsed().as_secs())
    }

    /// Drop contacts that haven't reported in `CONTACT_TIMEOUT`. Call this
    /// once per render tick.
    pub fn prune_stale(&mut self) {
        self.contacts
            .retain(|_, c| c.last_seen.elapsed() < c.timeout());
    }

    pub fn contacts(&self) -> impl Iterator<Item = &Contact> {
        self.contacts.values()
    }

    /// Contacts that have a position, nearest to home first — the ordering
    /// the detail screen cycles through, so the boat you can see out the
    /// window comes up first. The UI snapshots this list on entering detail
    /// mode, so nothing renumbers while browsing even as vessels move.
    /// (MMSI tie-break for determinism.)
    pub fn positioned_nearest_first(&self) -> Vec<&Contact> {
        let mut list: Vec<(f64, &Contact)> = self
            .contacts
            .values()
            .filter_map(|c| c.position.map(|p| (offset_km(self.home, p).2, c)))
            .collect();
        // total_cmp: a NaN distance (pathological feed coords) sorts last
        // instead of panicking.
        list.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.mmsi.cmp(&b.1.mmsi)));
        list.into_iter().map(|(_, c)| c).collect()
    }

    pub fn current_range(&self) -> RangePreset {
        self.range.current()
    }

    pub fn cycle_range(&mut self) -> RangePreset {
        self.range.next()
    }

    pub fn set_range_index(&mut self, index: usize) -> RangePreset {
        self.range.set_index(index)
    }

    pub fn range_count(&self) -> usize {
        self.range.len()
    }
}

/// Sweep angle `secs` after the epoch, degrees clockwise from north. With
/// `theme::SWEEP_STEPS > 0` (e-ink) the arm snaps to whole steps so each
/// frame moves it a fixed angle; otherwise it turns continuously.
pub fn sweep_deg_at(secs: f32) -> f32 {
    use crate::theme::{SWEEP_PERIOD_SECS, SWEEP_STEPS};
    let deg = secs % SWEEP_PERIOD_SECS / SWEEP_PERIOD_SECS * 360.0;
    if SWEEP_STEPS == 0 {
        return deg;
    }
    let step = 360.0 / SWEEP_STEPS as f32;
    ((deg / step).floor() * step) % 360.0
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshot_positions_never_replace_newer_live_ones() {
        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        // Live report: here, moving.
        state.apply_update(ContactUpdate { mmsi: 7, lat: Some(48.30), lon: Some(-122.80), sog_knots: Some(9.0), ..Default::default() });
        // Snapshot from 5 minutes ago: older position, but it knows the name.
        state.apply_update(ContactUpdate {
            mmsi: 7, lat: Some(48.20), lon: Some(-122.90), sog_knots: Some(1.0),
            name: Some("SNAPSHOT NAME".into()), callsign: Some("WDX1234".into()),
            heard_secs_ago: Some(300), ..Default::default()
        });
        let c = state.contact(7).unwrap();
        assert_eq!(c.position.unwrap().lat, 48.30, "live position kept");
        assert_eq!(c.sog_knots, 9.0, "live speed kept");
        assert_eq!(c.name.as_deref(), Some("SNAPSHOT NAME"), "static data filled in");
        assert_eq!(c.callsign.as_deref(), Some("WDX1234"));
        assert!(c.last_seen.elapsed() < Duration::from_secs(5), "not aged by the snapshot");
    }

    #[test]
    fn snapshot_contacts_carry_their_real_age() {
        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        state.apply_update(ContactUpdate {
            mmsi: 8, lat: Some(48.30), lon: Some(-122.80), sog_knots: Some(8.0),
            heard_secs_ago: Some(240), ..Default::default()
        });
        let c = state.contact(8).unwrap();
        assert!(c.last_seen.elapsed() >= Duration::from_secs(239));
        assert!(c.position_at.elapsed() >= Duration::from_secs(239), "dead-reckons from the report time");
        assert!(state.seconds_since_update().is_none(), "a snapshot is not live feed activity");
    }

    #[test]
    fn stationary_vessels_outlast_moving_ones() {
        let mut state = RadarState::new(GeoPoint::new(48.275, -122.805));
        let ago = |s: u32| Some(s);
        state.apply_update(ContactUpdate { mmsi: 1, lat: Some(48.30), lon: Some(-122.80), sog_knots: Some(0.1), heard_secs_ago: ago(20 * 60), ..Default::default() });
        state.apply_update(ContactUpdate { mmsi: 2, lat: Some(48.31), lon: Some(-122.80), sog_knots: Some(12.0), heard_secs_ago: ago(20 * 60), ..Default::default() });
        state.apply_update(ContactUpdate { mmsi: 3, lat: Some(48.32), lon: Some(-122.80), sog_knots: Some(0.0), heard_secs_ago: ago(40 * 60), ..Default::default() });
        state.prune_stale();
        let left: Vec<u32> = { let mut v: Vec<u32> = state.contacts().map(|c| c.mmsi).collect(); v.sort(); v };
        assert_eq!(left, vec![1], "moored 20 min ago stays; moving 20 min ago and moored 40 min ago go");
    }

    #[test]
    fn sweep_angle_wraps_and_steps_per_profile() {
        use crate::theme::{SWEEP_PERIOD_SECS, SWEEP_STEPS};
        let a = super::sweep_deg_at(SWEEP_PERIOD_SECS * 0.25);
        assert!((a - 90.0).abs() < 0.01, "quarter period = 90°, got {a}");
        let wrapped = super::sweep_deg_at(SWEEP_PERIOD_SECS * 3.25);
        assert!((wrapped - 90.0).abs() < 0.01);
        if SWEEP_STEPS != 0 {
            let step = 360.0 / SWEEP_STEPS as f32;
            let period_per_step = SWEEP_PERIOD_SECS / SWEEP_STEPS as f32;
            // Just before the next step boundary the arm hasn't moved yet.
            let held = super::sweep_deg_at(period_per_step * 0.99);
            assert_eq!(held, 0.0);
            let next = super::sweep_deg_at(period_per_step * 1.01);
            assert!((next - step).abs() < 0.01);
        }
    }

    use super::*;

    fn update(mmsi: u32, lat: f64, lon: f64) -> ContactUpdate {
        ContactUpdate {
            mmsi,
            lat: Some(lat),
            lon: Some(lon),
            ..Default::default()
        }
    }

    #[test]
    fn new_contact_appears_after_position_report() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.apply_update(update(111, 48.31, -122.81));
        assert_eq!(state.contacts().count(), 1);
        assert_eq!(state.contacts().next().unwrap().mmsi, 111);
    }

    #[test]
    fn later_updates_merge_into_same_contact() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.apply_update(update(111, 48.31, -122.81));
        state.apply_update(ContactUpdate {
            mmsi: 111,
            name: Some("TEST VESSEL".into()),
            ..Default::default()
        });
        assert_eq!(state.contacts().count(), 1);
        assert_eq!(
            state.contacts().next().unwrap().name.as_deref(),
            Some("TEST VESSEL")
        );
    }

    #[test]
    fn static_data_only_contact_has_no_position() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.apply_update(ContactUpdate {
            mmsi: 555,
            name: Some("NAME ONLY SO FAR".into()),
            ship_type: Some(70),
            ..Default::default()
        });
        let contact = state.contacts().next().unwrap();
        assert_eq!(contact.position, None);
    }

    #[test]
    fn icon_override_matches_padded_ais_name_case_insensitively() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.icon_overrides.insert(
            crate::config::normalize_ship_name("Spirit of Orca 2"),
            ShipIcon::Whale,
        );
        // AIS names arrive uppercase with trailing padding.
        state.apply_update(ContactUpdate {
            mmsi: 222,
            name: Some("SPIRIT OF ORCA 2   ".trim().to_string()),
            lat: Some(48.31),
            lon: Some(-122.81),
            ..Default::default()
        });
        let contact = state.contacts().next().unwrap();
        assert_eq!(state.icon_for(contact), ShipIcon::Whale);
    }

    #[test]
    fn passenger_icon_splits_ferry_vs_cruise_by_length() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.apply_update(ContactUpdate {
            mmsi: 333,
            lat: Some(48.31),
            lon: Some(-122.81),
            ship_type: Some(60),
            length_m: Some(100),
            ..Default::default()
        });
        state.apply_update(ContactUpdate {
            mmsi: 444,
            lat: Some(48.32),
            lon: Some(-122.82),
            ship_type: Some(60),
            length_m: Some(300),
            ..Default::default()
        });
        let ferry = state.contacts().find(|c| c.mmsi == 333).unwrap();
        let cruise = state.contacts().find(|c| c.mmsi == 444).unwrap();
        assert_eq!(state.icon_for(ferry), ShipIcon::Ferry);
        assert_eq!(state.icon_for(cruise), ShipIcon::Cruise);
    }

    #[test]
    fn positioned_nearest_first_orders_by_distance_from_home() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        state.apply_update(update(1, 48.33, -122.8)); // ~3.3km
        state.apply_update(update(2, 48.31, -122.8)); // ~1.1km
        state.apply_update(update(3, 48.32, -122.8)); // ~2.2km
        let order: Vec<u32> = state.positioned_nearest_first().iter().map(|c| c.mmsi).collect();
        assert_eq!(order, [2, 3, 1]);
    }

    #[test]
    fn contact_cap_evicts_positionless_then_farthest() {
        let mut state = RadarState::new(GeoPoint::new(48.3, -122.8));
        // Fill to the cap with positioned contacts at increasing distance.
        for i in 1..=MAX_CONTACTS as u32 {
            state.apply_update(update(i, 48.3 + 0.001 * i as f64, -122.8));
        }
        assert_eq!(state.contacts().count(), MAX_CONTACTS);

        // A positionless newcomer displaces the farthest positioned contact.
        state.apply_update(ContactUpdate {
            mmsi: 9999,
            name: Some("STATIC ONLY".into()),
            ..Default::default()
        });
        assert_eq!(state.contacts().count(), MAX_CONTACTS);
        assert!(state.contact(9999).is_some());
        assert!(state.contact(MAX_CONTACTS as u32).is_none(), "farthest evicted");

        // The next positioned newcomer displaces the positionless contact
        // before any drawable one.
        state.apply_update(update(8888, 48.301, -122.8));
        assert_eq!(state.contacts().count(), MAX_CONTACTS);
        assert!(state.contact(8888).is_some());
        assert!(state.contact(9999).is_none(), "positionless evicted first");
    }

    #[test]
    fn range_cycles_and_wraps() {
        let mut state = RadarState::new(GeoPoint::new(0.0, 0.0));
        let first = state.current_range();
        let second = state.cycle_range();
        assert_ne!(first.outer_km, second.outer_km);
        for _ in 0..state.range_count() - 1 {
            state.cycle_range();
        }
        assert_eq!(state.current_range().outer_km, first.outer_km);
    }
}
