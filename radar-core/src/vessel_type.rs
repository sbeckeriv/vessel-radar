//! Coarse vessel classification from the AIS "ship and cargo type" code
//! (ITU-R M.1371-5 Table 53), reported in ShipStaticData, and a color per
//! category so different kinds of traffic are visually distinct on the radar.

use embedded_graphics::pixelcolor::Rgb565;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VesselCategory {
    Cargo,
    Tanker,
    Passenger,
    Fishing,
    Pleasure,
    Tug,
    HighSpeed,
    LawOrRescue,
    Other,
    Unknown,
}

/// AIS ship-type code for search-and-rescue vessels. Also synthesized by
/// the parser for SAR *aircraft* reports (which carry no type field) so
/// they classify as rescue traffic below.
pub const SAR_TYPE: u8 = 51;

pub fn classify(ais_type: Option<u8>) -> VesselCategory {
    match ais_type {
        None | Some(0) => VesselCategory::Unknown,
        Some(40..=49) => VesselCategory::HighSpeed,
        Some(30) => VesselCategory::Fishing,
        Some(36 | 37) => VesselCategory::Pleasure,
        Some(31 | 32 | 52) => VesselCategory::Tug,
        Some(50 | 51 | 54 | 55) => VesselCategory::LawOrRescue,
        Some(60..=69) => VesselCategory::Passenger,
        Some(70..=79) => VesselCategory::Cargo,
        Some(80..=89) => VesselCategory::Tanker,
        Some(_) => VesselCategory::Other,
    }
}

pub fn color(category: VesselCategory) -> Rgb565 {
    match category {
        VesselCategory::Cargo => Rgb565::new(31, 40, 0),      // amber
        VesselCategory::Tanker => Rgb565::new(31, 0, 0),      // red
        VesselCategory::Passenger => Rgb565::new(8, 50, 31),  // cyan
        VesselCategory::Fishing => Rgb565::new(0, 50, 10),    // green
        VesselCategory::Pleasure => Rgb565::new(31, 10, 31),  // magenta/pink
        VesselCategory::Tug => Rgb565::new(31, 63, 0),        // yellow
        VesselCategory::HighSpeed => Rgb565::new(10, 30, 31), // light blue
        VesselCategory::LawOrRescue => Rgb565::new(4, 4, 31), // blue
        VesselCategory::Other => Rgb565::new(20, 20, 20),     // dim grey
        VesselCategory::Unknown => Rgb565::new(18, 36, 18),   // neutral green-grey
    }
}
