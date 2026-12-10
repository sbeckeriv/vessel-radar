use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::geo::{offset_km, GeoPoint};

/// A tracked vessel, built up from whatever AIS messages have arrived for its
/// MMSI so far. Fields are optional/defaulted because PositionReport and
/// ShipStaticData arrive separately and a contact may only have one so far.
#[derive(Debug, Clone)]
pub struct Contact {
    pub mmsi: u32,
    pub name: Option<String>,
    /// `None` until the first position report arrives — a contact known only
    /// from static data (name/type) is tracked but cannot be drawn yet. A
    /// placeholder coordinate is NOT safe here: (0,0) is a real point in the
    /// Gulf of Guinea ~10,000km away, far enough to overflow the i32 pixel
    /// math at tight zooms.
    pub position: Option<GeoPoint>,
    pub sog_knots: f32,
    pub cog_deg: f32,
    /// True heading in degrees, if the vessel is reporting one (gyro-equipped).
    /// AIS uses 511 as "not available"; small/older vessels often lack this,
    /// in which case course-over-ground doubles as the drawn heading.
    pub true_heading_deg: Option<f32>,
    /// AIS ship-and-cargo-type code from ShipStaticData; see `vessel_type`.
    pub ship_type: Option<u8>,
    /// Overall length in meters (AIS Dimension A + B), from ShipStaticData.
    pub length_m: Option<u32>,
    /// AIS navigational status code (0 = underway, 1 = at anchor, ...).
    pub nav_status: Option<u8>,
    /// Free-text destination the crew typed in.
    pub destination: Option<String>,
    /// Radio callsign.
    pub callsign: Option<String>,
    /// True once any SAR-aircraft report has been heard from this MMSI —
    /// helicopters/planes get the X icon instead of a hull.
    pub aircraft: bool,
    /// When this vessel was first heard, fixed for the contact's lifetime —
    /// shown on the detail screen's "tracked" line.
    pub first_seen: Instant,
    pub last_seen: Instant,
    /// When `position` was last updated (as opposed to `last_seen`, which
    /// any message refreshes) — the dead-reckoning clock.
    pub position_at: Instant,
    /// Earlier reported positions, oldest first, for the trail drawn behind
    /// the vessel (`theme::TRAIL_POINTS`; empty on profiles without
    /// trails). See `record_position`.
    pub trail: VecDeque<(GeoPoint, Instant)>,
}

/// A trail point only after the vessel has moved this far, so a moored
/// boat's GPS jitter doesn't scribble.
pub const TRAIL_MIN_STEP_KM: f64 = 0.05;
/// Trail points older than this are dropped.
pub const TRAIL_MAX_AGE: Duration = Duration::from_secs(20 * 60);
/// A jump longer than this between reports is a glitch (or a long gap):
/// start the trail over rather than draw a line across the chart.
pub const TRAIL_MAX_JUMP_KM: f64 = 5.0;

/// Don't dead-reckon further than this past the last position report: a
/// vessel gone quiet freezes in place rather than ghost-sailing on stale
/// speed until the contact timeout reaps it.
const DEAD_RECKON_MAX: Duration = Duration::from_secs(120);
/// Below this speed, skip projection — anchored/moored vessels report
/// small noisy SOG values that would make them wander.
const DEAD_RECKON_MIN_KNOTS: f32 = 0.2;

impl Contact {
    pub fn new(mmsi: u32) -> Self {
        Self {
            mmsi,
            name: None,
            position: None,
            sog_knots: 0.0,
            cog_deg: 0.0,
            true_heading_deg: None,
            ship_type: None,
            length_m: None,
            nav_status: None,
            destination: None,
            callsign: None,
            aircraft: false,
            first_seen: Instant::now(),
            last_seen: Instant::now(),
            position_at: Instant::now(),
            trail: VecDeque::new(),
        }
    }

    /// How long without a report before this contact is dropped: longer
    /// for a vessel that isn't moving (see `radar_state`).
    pub fn timeout(&self) -> Duration {
        if self.sog_knots < crate::radar_state::STATIONARY_KNOTS {
            crate::radar_state::STATIONARY_TIMEOUT
        } else {
            crate::radar_state::CONTACT_TIMEOUT
        }
    }

    /// Store a newly reported position, moving the previous one onto the
    /// trail when the vessel has really moved.
    pub fn record_position(&mut self, new: GeoPoint, now: Instant) {
        if crate::theme::TRAIL_POINTS != 0 {
            if let Some(prev) = self.position {
                let jump_km = offset_km(prev, new).2;
                if jump_km > TRAIL_MAX_JUMP_KM {
                    self.trail.clear();
                } else {
                    let last = self.trail.back().map(|(p, _)| *p).unwrap_or(prev);
                    let moved_from_last = offset_km(last, new).2;
                    if moved_from_last >= TRAIL_MIN_STEP_KM {
                        if self.trail.back().map(|(p, _)| *p) != Some(prev) {
                            self.trail.push_back((prev, self.position_at));
                        }
                        while self.trail.len() > crate::theme::TRAIL_POINTS {
                            self.trail.pop_front();
                        }
                    }
                }
            }
            while self
                .trail
                .front()
                .is_some_and(|(_, at)| now.saturating_duration_since(*at) > TRAIL_MAX_AGE)
            {
                self.trail.pop_front();
            }
        }
        self.position = Some(new);
        self.position_at = now;
    }

    /// Where to plot this vessel *now*: the last reported position advanced
    /// along course-over-ground at speed-over-ground for the time since the
    /// report (dead reckoning), so movement looks continuous between AIS
    /// updates. Display-only — the stored position stays as reported.
    pub fn plot_position(&self) -> Option<GeoPoint> {
        let pos = self.position?;
        Some(self.predict_from(pos, self.position_at.elapsed()))
    }

    fn predict_from(&self, pos: GeoPoint, elapsed: Duration) -> GeoPoint {
        if self.sog_knots < DEAD_RECKON_MIN_KNOTS || !(0.0..360.0).contains(&self.cog_deg) {
            return pos;
        }
        let secs = elapsed.min(DEAD_RECKON_MAX).as_secs_f64();
        let dist_km = self.sog_knots as f64 * crate::range::NM_TO_KM as f64 * secs / 3600.0;
        let rad = (self.cog_deg as f64).to_radians();
        crate::geo::offset_to_latlon(pos, dist_km * rad.sin(), dist_km * rad.cos())
    }

    /// Human word for the AIS navigational status, when it's one worth
    /// showing (skips the reserved/undefined codes).
    pub fn nav_status_desc(&self) -> Option<&'static str> {
        Some(match self.nav_status? {
            0 => "underway",
            1 => "anchored",
            2 => "not under command",
            3 => "restricted",
            4 => "constrained",
            5 => "moored",
            6 => "aground",
            7 => "fishing",
            8 => "sailing",
            14 => "SART!",
            _ => return None,
        })
    }

    /// Heading to point the ship symbol in: true heading if available, else COG.
    pub fn nose_deg(&self) -> f32 {
        self.true_heading_deg.unwrap_or(self.cog_deg)
    }

    pub fn category(&self) -> crate::vessel_type::VesselCategory {
        crate::vessel_type::classify(self.ship_type)
    }

    #[cfg(test)]
    pub fn predict_for_test(&self, pos: GeoPoint, elapsed: Duration) -> GeoPoint {
        self.predict_from(pos, elapsed)
    }

    /// Icon this contact gets when no config override names it: passenger
    /// vessels split into ferry vs cruise by hull length, tugs split into
    /// pushing/towing vs harbor tug by AIS type, law/rescue hulls get the
    /// cutter, SAR aircraft get the X, everything else keeps the classic
    /// triangle.
    pub fn default_icon(&self) -> crate::icon::ShipIcon {
        use crate::icon::{ShipIcon, CRUISE_LENGTH_M};
        use crate::vessel_type::VesselCategory;
        if self.aircraft {
            return ShipIcon::SarAircraft;
        }
        match self.category() {
            VesselCategory::Passenger => {
                if self.length_m.unwrap_or(0) >= CRUISE_LENGTH_M {
                    ShipIcon::Cruise
                } else {
                    ShipIcon::Ferry
                }
            }
            // 31/32 = towing/pushing; 52 = harbor tug.
            VesselCategory::Tug => match self.ship_type {
                Some(31 | 32) => ShipIcon::Pusher,
                _ => ShipIcon::Tug,
            },
            VesselCategory::LawOrRescue => ShipIcon::Cutter,
            _ => ShipIcon::Triangle,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::theme::TRAIL_POINTS;

    fn at(c: &mut Contact, lat: f64, lon: f64, t: Instant) {
        c.record_position(GeoPoint::new(lat, lon), t);
    }

    /// ~111 m per 0.001 deg of latitude.
    #[test]
    fn trail_keeps_real_moves_and_ignores_jitter() {
        let t0 = Instant::now();
        let mut c = Contact::new(1);
        at(&mut c, 48.000, -122.8, t0);
        at(&mut c, 48.0001, -122.8, t0 + Duration::from_secs(10)); // 11 m: jitter
        at(&mut c, 48.001, -122.8, t0 + Duration::from_secs(20)); // 111 m: a move
        at(&mut c, 48.002, -122.8, t0 + Duration::from_secs(30));
        if TRAIL_POINTS == 0 {
            assert!(c.trail.is_empty(), "no trails on this profile");
            return;
        }
        let lats: Vec<f64> = c.trail.iter().map(|(p, _)| p.lat).collect();
        assert_eq!(lats, vec![48.0001, 48.001], "points the vessel moved on from");
        assert_eq!(c.position.unwrap().lat, 48.002);
    }

    #[test]
    fn trail_is_capped_and_ages_out() {
        let t0 = Instant::now();
        let mut c = Contact::new(1);
        for i in 0..40 {
            at(&mut c, 48.0 + 0.001 * i as f64, -122.8, t0 + Duration::from_secs(i * 10));
        }
        if TRAIL_POINTS == 0 {
            assert!(c.trail.is_empty());
            return;
        }
        assert_eq!(c.trail.len(), TRAIL_POINTS);
        // Oldest first, newest just behind the vessel.
        assert!(c.trail.iter().zip(c.trail.iter().skip(1)).all(|(a, b)| a.0.lat < b.0.lat));
        // An hour later, one more report: everything old is gone.
        at(&mut c, 48.05, -122.8, t0 + Duration::from_secs(3600));
        assert!(c.trail.len() <= 1, "{:?}", c.trail.len());
    }

    #[test]
    fn a_position_glitch_restarts_the_trail() {
        let t0 = Instant::now();
        let mut c = Contact::new(1);
        at(&mut c, 48.000, -122.8, t0);
        at(&mut c, 48.001, -122.8, t0 + Duration::from_secs(10));
        at(&mut c, 48.002, -122.8, t0 + Duration::from_secs(20));
        at(&mut c, 50.0, -122.8, t0 + Duration::from_secs(30)); // 220 km jump
        assert!(c.trail.is_empty());
        assert_eq!(c.position.unwrap().lat, 50.0);
    }
    use super::*;
    use crate::geo::offset_km;

    #[test]
    fn dead_reckoning_advances_along_cog_and_caps() {
        let mut c = Contact::new(1);
        c.sog_knots = 10.0;
        c.cog_deg = 90.0; // due east
        let start = GeoPoint::new(48.4, -123.3);

        // 10kn east for 6 minutes = 1.852km east... but capped at 2 minutes,
        // so expect 10kn * 120s = 0.617km east.
        let capped = c.predict_for_test(start, Duration::from_secs(360));
        let (dx, dy, _) = offset_km(start, capped);
        assert!((dx - 0.617).abs() < 0.01, "dx was {dx}");
        assert!(dy.abs() < 0.001, "dy was {dy}");

        // Within the cap: 60s at 10kn = 0.3087km.
        let within = c.predict_for_test(start, Duration::from_secs(60));
        let (dx, _, _) = offset_km(start, within);
        assert!((dx - 0.3087).abs() < 0.01, "dx was {dx}");

        // Anchored (SOG ~0) never moves.
        c.sog_knots = 0.05;
        let anchored = c.predict_for_test(start, Duration::from_secs(60));
        assert_eq!(anchored, start);
    }

    #[test]
    fn default_icon_follows_ais_type_rules() {
        use crate::icon::ShipIcon;
        let mut c = Contact::new(1);
        assert_eq!(c.default_icon(), ShipIcon::Triangle, "unknown type");

        c.ship_type = Some(52);
        assert_eq!(c.default_icon(), ShipIcon::Tug, "harbor tug");
        c.ship_type = Some(31);
        assert_eq!(c.default_icon(), ShipIcon::Pusher, "towing");
        c.ship_type = Some(55);
        assert_eq!(c.default_icon(), ShipIcon::Cutter, "law enforcement");
        c.ship_type = Some(51);
        assert_eq!(c.default_icon(), ShipIcon::Cutter, "SAR vessel");

        // The aircraft flag wins over everything: same type 51, X icon.
        c.aircraft = true;
        assert_eq!(c.default_icon(), ShipIcon::SarAircraft);
    }
}
