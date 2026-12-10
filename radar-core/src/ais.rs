//! Parsing for aisstream.io's WebSocket message envelope.
//!
//! Deliberately parses with `serde_json::Value` lookups instead of a strict
//! typed struct: field presence/casing for AIS message subtypes is easy to
//! get wrong from documentation alone (e.g. the metadata key is `Metadata`,
//! not `MetaData`, and the MMSI is carried as `UserID` *inside* the message
//! payload rather than in metadata) and a strict struct would fail the
//! *entire* message if one field's name were off. Anything present and
//! correctly named gets used; anything missing is left as `None`. Verify
//! against a live feed capture (`cargo run -p radar-sim --example dump_raw`)
//! if a value doesn't populate as expected.

use serde_json::Value;

/// A partial update extracted from one AIS message. Fields are `None` when
/// the message type doesn't carry them (e.g. a ShipStaticData message has no
/// position).
#[derive(Debug, Default, Clone)]
pub struct ContactUpdate {
    pub mmsi: u32,
    pub name: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub sog_knots: Option<f32>,
    pub cog_deg: Option<f32>,
    pub true_heading_deg: Option<f32>,
    pub ship_type: Option<u8>,
    /// Overall length in meters (AIS Dimension A + B), from ShipStaticData.
    pub length_m: Option<u32>,
    /// AIS navigational status code (0 = underway, 1 = at anchor, ...).
    pub nav_status: Option<u8>,
    /// Free-text destination the crew typed in, from static data.
    pub destination: Option<String>,
    /// Radio callsign, from static data.
    pub callsign: Option<String>,
    /// True when this update came from a SAR *aircraft* report — the AIS
    /// type code (51) alone can't tell a helicopter from a rescue boat.
    pub aircraft: bool,
    /// How long ago this was heard, when it isn't live: a snapshot from
    /// a REST API. Its position then only replaces an older one, and the
    /// contact's clocks are backdated so it ages and dead-reckons from the
    /// real report time. `None` = just now.
    pub heard_secs_ago: Option<u32>,
}

fn get_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

fn get_f32(v: &Value, key: &str) -> Option<f32> {
    get_f64(v, key).map(|f| f as f32)
}

fn get_u32(v: &Value, key: &str) -> Option<u32> {
    v.get(key).and_then(Value::as_u64).map(|n| n as u32)
}

fn get_u8(v: &Value, key: &str) -> Option<u8> {
    v.get(key).and_then(Value::as_u64).map(|n| n as u8)
}

/// AIS text fields pad with spaces AND '@' (the AIS null character —
/// "VICTORIA            " and "COASTGUARD@@@@@@@@" both mean trimmed text).
fn get_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim_matches(|c: char| c.is_whitespace() || c == '@').to_string())
        .filter(|s| !s.is_empty())
}

/// Ship-type 0 means "not available" in Class B reports; treat it as absent
/// so a real type arriving later can still resolve the contact.
fn get_ship_type(v: &Value, key: &str) -> Option<u8> {
    get_f64(v, key).map(|t| t as u8).filter(|&t| t != 0)
}

/// AIS sentinel: 511 means "true heading not available".
const HEADING_NOT_AVAILABLE: f32 = 511.0;
/// AIS sentinel: SOG 102.3 means "speed not available" (102.2 is a real
/// value meaning "102.2kn or more").
const SOG_NOT_AVAILABLE: f32 = 102.3;

pub fn parse(raw: &str) -> serde_json::Result<Option<ContactUpdate>> {
    let envelope: Value = serde_json::from_str(raw)?;

    let message_type = envelope
        .get("MessageType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // aisstream.io's docs and observed payloads disagree in places on
    // metadata capitalization; accept either.
    let metadata = envelope
        .get("Metadata")
        .or_else(|| envelope.get("MetaData"))
        .unwrap_or(&Value::Null);
    let inner = envelope
        .get("Message")
        .and_then(|m| m.get(message_type))
        .unwrap_or(&Value::Null);

    // MMSI rides as `UserID` inside the message payload; metadata is a
    // fallback in case that ever changes.
    let Some(mmsi) = get_u32(inner, "UserID")
        .or_else(|| get_u32(metadata, "MMSI"))
        .or_else(|| get_u32(metadata, "UserID"))
    else {
        return Ok(None);
    };

    let name = get_str(inner, "Name")
        .or_else(|| get_str(inner, "ShipName"))
        .or_else(|| get_str(metadata, "ShipName"));

    let update = match message_type {
        // Class A (message 1/2/3) and Class B (message 18) position reports
        // carry the same core fields.
        "PositionReport" | "StandardClassBPositionReport" => ContactUpdate {
            mmsi,
            name,
            ..position_fields(inner, metadata)
        },
        // Extended Class B (message 19): a position report that also
        // bundles the name, type and size — vessels using it need no
        // separate static-data message to classify.
        "ExtendedClassBPositionReport" => ContactUpdate {
            mmsi,
            name,
            ship_type: get_ship_type(inner, "Type"),
            length_m: length_from_dimension(inner.get("Dimension")),
            ..position_fields(inner, metadata)
        },
        // SAR aircraft (message 9): Coast Guard helicopters/planes. The
        // message has no ship-type field, so synthesize the SAR type code
        // to classify/color them as rescue traffic.
        "StandardSearchAndRescueAircraftReport" => ContactUpdate {
            mmsi,
            name,
            ship_type: Some(crate::vessel_type::SAR_TYPE),
            aircraft: true,
            ..position_fields(inner, metadata)
        },
        "ShipStaticData" => ContactUpdate {
            mmsi,
            name,
            ship_type: get_f64(inner, "Type").map(|t| t as u8),
            length_m: length_from_dimension(inner.get("Dimension")),
            destination: get_str(inner, "Destination"),
            callsign: get_str(inner, "CallSign"),
            ..Default::default()
        },
        // Class B static data (message 24) splits across two part-messages:
        // part A carries the name, part B the type/dimensions. aisstream.io
        // delivers both under ReportA/ReportB sub-objects; read whichever
        // parts are present.
        "StaticDataReport" => {
            let report_a = inner.get("ReportA").unwrap_or(&Value::Null);
            let report_b = inner.get("ReportB").unwrap_or(&Value::Null);
            let name = get_str(report_a, "Name").or(name);
            ContactUpdate {
                mmsi,
                name,
                ship_type: get_ship_type(report_b, "ShipType"),
                length_m: length_from_dimension(report_b.get("Dimension")),
                callsign: get_str(report_b, "CallSign"),
                ..Default::default()
            }
        }
        _ => return Ok(None),
    };

    Ok(Some(update))
}

/// The kinematic fields every position-bearing message shares (lat/lon,
/// speed, course, heading). Callers layer message-specific fields on top
/// with struct-update syntax.
fn position_fields(inner: &Value, metadata: &Value) -> ContactUpdate {
    ContactUpdate {
        // Lat 91 / lon 181 are the "position not available" sentinels.
        lat: get_f64(inner, "Latitude")
            .or_else(|| get_f64(metadata, "latitude"))
            .filter(|l| l.abs() <= 90.0),
        lon: get_f64(inner, "Longitude")
            .or_else(|| get_f64(metadata, "longitude"))
            .filter(|l| l.abs() <= 180.0),
        sog_knots: get_f32(inner, "Sog").filter(|s| *s < SOG_NOT_AVAILABLE),
        cog_deg: get_f32(inner, "Cog"),
        true_heading_deg: get_f32(inner, "TrueHeading").filter(|h| *h < HEADING_NOT_AVAILABLE),
        // Only Class A position reports carry this; 15 = "undefined".
        nav_status: get_u8(inner, "NavigationalStatus").filter(|s| *s != 15),
        ..Default::default()
    }
}

/// Overall length = bow-to-antenna (A) + antenna-to-stern (B). Zero means
/// "not reported", so treat it as absent.
fn length_from_dimension(dimension: Option<&Value>) -> Option<u32> {
    let d = dimension?;
    let a = get_f64(d, "A")?;
    let b = get_f64(d, "B")?;
    let length = (a + b) as u32;
    (length > 0).then_some(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_b_position_report_parses() {
        let raw = r#"{
            "MessageType": "StandardClassBPositionReport",
            "MetaData": {"MMSI": 338123456, "ShipName": "BLACKFISH "},
            "Message": {"StandardClassBPositionReport": {
                "Latitude": 48.4, "Longitude": -123.3,
                "Sog": 22.5, "Cog": 180.0, "TrueHeading": 511,
                "UserID": 338123456, "Valid": true
            }}
        }"#;
        let update = parse(raw).unwrap().unwrap();
        assert_eq!(update.mmsi, 338123456);
        assert_eq!(update.name.as_deref(), Some("BLACKFISH"));
        assert_eq!(update.lat, Some(48.4));
        assert_eq!(update.sog_knots, Some(22.5));
        // 511 = heading not available
        assert_eq!(update.true_heading_deg, None);
    }

    #[test]
    fn extended_class_b_carries_position_and_type_together() {
        let raw = r#"{
            "MessageType": "ExtendedClassBPositionReport",
            "MetaData": {"MMSI": 316099999},
            "Message": {"ExtendedClassBPositionReport": {
                "Latitude": 48.41, "Longitude": -123.39,
                "Sog": 14.0, "Cog": 90.0, "TrueHeading": 88,
                "Name": "SPIRIT OF ORCA 2", "Type": 60,
                "Dimension": {"A": 12, "B": 8, "C": 3, "D": 3},
                "UserID": 316099999, "Valid": true
            }}
        }"#;
        let update = parse(raw).unwrap().unwrap();
        assert_eq!(update.lat, Some(48.41));
        assert_eq!(update.name.as_deref(), Some("SPIRIT OF ORCA 2"));
        assert_eq!(update.ship_type, Some(60));
        assert_eq!(update.length_m, Some(20));
    }

    #[test]
    fn sar_aircraft_report_synthesizes_rescue_type() {
        let raw = r#"{
            "MessageType": "StandardSearchAndRescueAircraftReport",
            "MetaData": {"MMSI": 111316001, "ShipName": "CG RESCUE 51"},
            "Message": {"StandardSearchAndRescueAircraftReport": {
                "Latitude": 48.5, "Longitude": -123.2,
                "Sog": 120.0, "Cog": 270.0, "Altitude": 300,
                "UserID": 111316001, "Valid": true
            }}
        }"#;
        let update = parse(raw).unwrap().unwrap();
        assert_eq!(update.lat, Some(48.5));
        assert_eq!(update.name.as_deref(), Some("CG RESCUE 51"));
        assert_eq!(update.ship_type, Some(51));
        assert!(update.aircraft, "SAR aircraft reports set the aircraft flag");
        assert_eq!(
            crate::vessel_type::classify(update.ship_type),
            crate::vessel_type::VesselCategory::LawOrRescue
        );
    }

    #[test]
    fn not_available_sentinels_are_dropped() {
        // Sog 102.3 = speed N/A, lat 91 / lon 181 = position N/A: all three
        // must come through as None, not as literal values.
        let raw = r#"{
            "MessageType": "PositionReport",
            "MetaData": {"MMSI": 367000001},
            "Message": {"PositionReport": {
                "Latitude": 91.0, "Longitude": 181.0,
                "Sog": 102.3, "Cog": 90.0, "TrueHeading": 511,
                "UserID": 367000001, "Valid": true
            }}
        }"#;
        let update = parse(raw).unwrap().unwrap();
        assert_eq!(update.lat, None);
        assert_eq!(update.lon, None);
        assert_eq!(update.sog_knots, None);
    }

    #[test]
    fn class_b_static_data_report_parses_both_parts() {
        let raw = r#"{
            "MessageType": "StaticDataReport",
            "MetaData": {"MMSI": 338123456},
            "Message": {"StaticDataReport": {
                "ReportA": {"Name": "BLACKFISH 2 ", "Valid": true},
                "ReportB": {
                    "ShipType": 31,
                    "Dimension": {"A": 10, "B": 5, "C": 2, "D": 3},
                    "Valid": true
                },
                "UserID": 338123456, "Valid": true
            }}
        }"#;
        let update = parse(raw).unwrap().unwrap();
        assert_eq!(update.name.as_deref(), Some("BLACKFISH 2"));
        assert_eq!(update.ship_type, Some(31));
        assert_eq!(update.length_m, Some(15));
    }
}
