//! Ship icon shapes. Each icon is a list of filled triangles in *local*
//! coordinates — `(forward, right)` in pixels relative to the contact's
//! screen position — rotated to the vessel's heading at draw time. Keeping
//! them as triangle lists means no new drawing primitives are needed on
//! either target (the GC9A01 path and the simulator both already fill
//! triangles).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShipIcon {
    /// Default: the classic nose-triangle from the plane radar.
    Triangle,
    /// Whale tail (flukes) — for whale-watching boats via config override.
    Whale,
    /// Double-ended hull, like the regional ferries.
    Ferry,
    /// Long wide hull — passenger ships over the cruise-length threshold.
    Cruise,
    /// Stubby near-square hull — harbor tugs (AIS type 52).
    Tug,
    /// Barge ahead, gap, tug behind — towing/pushing (AIS types 31/32).
    /// The gap is the identity: nothing else on the scope has one.
    Pusher,
    /// Pointed hull with a diagonal slash of background cut through it —
    /// the Coast Guard racing stripe as negative space.
    Cutter,
    /// An X — SAR aircraft, so helicopters stop rendering as boats.
    SarAircraft,
}

impl ShipIcon {
    /// Icon name as written in cfg.toml's `[icon_overrides]` table.
    pub fn from_key(key: &str) -> Option<Self> {
        match key.to_ascii_lowercase().as_str() {
            "triangle" => Some(Self::Triangle),
            "whale" => Some(Self::Whale),
            "ferry" => Some(Self::Ferry),
            "cruise" => Some(Self::Cruise),
            "tug" => Some(Self::Tug),
            "pusher" => Some(Self::Pusher),
            "cutter" => Some(Self::Cutter),
            "sar" => Some(Self::SarAircraft),
            _ => None,
        }
    }

    /// Triangles composing the icon, as (forward, right) local coordinates.
    pub fn triangles(self) -> &'static [[(f32, f32); 3]] {
        match self {
            Self::Triangle => &[[(6.0, 0.0), (-2.0, 3.0), (-2.0, -3.0)]],
            // Two flukes flaring forward-out, small body trailing behind.
            Self::Whale => &[
                [(1.0, 0.0), (9.0, -6.0), (5.0, -1.0)],
                [(1.0, 0.0), (9.0, 6.0), (5.0, 1.0)],
                [(3.0, 0.0), (-6.0, -2.5), (-6.0, 2.5)],
            ],
            // Convex double-ended hull, triangulated as a fan.
            Self::Ferry => &[
                [(8.0, 0.0), (4.0, 4.0), (4.0, -4.0)],
                [(4.0, 4.0), (-4.0, 4.0), (-4.0, -4.0)],
                [(4.0, 4.0), (-4.0, -4.0), (4.0, -4.0)],
                [(-4.0, 4.0), (-8.0, 0.0), (-4.0, -4.0)],
            ],
            // Longer, wider hull with a pointed bow.
            Self::Cruise => &[
                [(12.0, 0.0), (6.0, 5.0), (6.0, -5.0)],
                [(6.0, 5.0), (-9.0, 5.0), (-9.0, -5.0)],
                [(6.0, 5.0), (-9.0, -5.0), (6.0, -5.0)],
                [(-9.0, 5.0), (-11.0, 0.0), (-9.0, -5.0)],
            ],
            // Nearly as wide as it is long, blunt-bowed: a slightly
            // bow-tapered trapezoid with a stub nose.
            Self::Tug => &[
                [(5.0, -3.5), (5.0, 3.5), (7.0, 0.0)],
                [(5.0, -3.5), (5.0, 3.5), (-5.0, 4.5)],
                [(5.0, -3.5), (-5.0, 4.5), (-5.0, -4.5)],
            ],
            // Barge quad forward, 2px gap, tug quad behind.
            Self::Pusher => &[
                [(12.0, -4.0), (12.0, 4.0), (3.0, 4.0)],
                [(12.0, -4.0), (3.0, 4.0), (3.0, -4.0)],
                [(1.0, -3.0), (1.0, 3.0), (-6.0, 3.5)],
                [(1.0, -3.0), (-6.0, 3.5), (-6.0, -3.5)],
            ],
            // Bow tip forward of a slanted 2px gap (the "stripe"), then
            // the main hull with a tapered stern.
            Self::Cutter => &[
                [(11.0, 0.0), (6.0, 4.0), (8.0, -4.0)],
                [(4.0, 4.0), (6.0, -4.0), (-8.0, -4.0)],
                [(4.0, 4.0), (-8.0, -4.0), (-8.0, 4.0)],
                [(-8.0, 4.0), (-10.0, 0.0), (-8.0, -4.0)],
            ],
            // Two crossed diagonal bars.
            Self::SarAircraft => &[
                [(-5.8, -8.2), (-8.2, -5.8), (5.8, 8.2)],
                [(-5.8, -8.2), (5.8, 8.2), (8.2, 5.8)],
                [(-5.8, 8.2), (-8.2, 5.8), (5.8, -8.2)],
                [(-5.8, 8.2), (5.8, -8.2), (8.2, -5.8)],
            ],
        }
    }

    /// Radius (px) of the icon's furthest vertex — used to keep the whole
    /// symbol inside the outer ring and to offset name tags.
    pub fn extent_px(self) -> i32 {
        match self {
            Self::Triangle => 6,
            Self::Whale => 11,
            Self::Ferry => 9,
            Self::Cruise => 13,
            Self::Tug => 7,
            Self::Pusher => 13,
            Self::Cutter => 11,
            Self::SarAircraft => 10,
        }
    }
}

/// Passenger vessels at least this long render as cruise ships rather than
/// ferries. (BC/WA ferries top out around 160m but the big cruise ships
/// running the Inside Passage are 250m+; 180 splits them cleanly.)
pub const CRUISE_LENGTH_M: u32 = 180;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_parse_case_insensitively() {
        assert_eq!(ShipIcon::from_key("Whale"), Some(ShipIcon::Whale));
        assert_eq!(ShipIcon::from_key("FERRY"), Some(ShipIcon::Ferry));
        assert_eq!(ShipIcon::from_key("nonsense"), None);
    }
}
