//! Fills the radar from Open Waters AIS's REST snapshot (`/v1/vessels`):
//! every vessel heard in the feed area in the last 30 minutes, with name,
//! type, callsign, length and destination. Without it the radar starts
//! empty after a restart and every vessel shows "type ?" until its next
//! static report, minutes later. Fetched at startup and every `REFRESH`.
//!
//! Positions keep their real age (`ContactUpdate::heard_secs_ago`), so an
//! old snapshot position never replaces a newer one from the live stream.
//! Anonymous: no token, so it uses none of the token's stream slots.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use chrono::{DateTime, Utc};
use radar_core::ais::ContactUpdate;

use crate::hub::Hub;

pub const SNAPSHOT_URL: &str = "https://ais.openwaters.io/v1/vessels";
pub const REFRESH: Duration = Duration::from_secs(10 * 60);
const RETRY: Duration = Duration::from_secs(60);

/// `minLat,minLon,maxLat,maxLon` of a square `radius_km` around home.
pub fn bbox(lat: f64, lon: f64, radius_km: f64) -> [f64; 4] {
    let dlat = radius_km / 111.32;
    let dlon = radius_km / (111.32 * lat.to_radians().cos().max(0.01));
    [lat - dlat, lon - dlon, lat + dlat, lon + dlon]
}

pub fn url(base: &str, bbox: [f64; 4]) -> String {
    format!(
        "{base}?bbox={:.4},{:.4},{:.4},{:.4}&max_age=30m",
        bbox[0], bbox[1], bbox[2], bbox[3]
    )
}

/// Vessel features from a `/v1/vessels` GeoJSON answer. Aids to
/// navigation, base stations and net buoys are left out (the live feed's
/// parser draws vessels only); a kind it doesn't know counts as a vessel,
/// as Open Waters asks.
pub fn parse(json: &str, now: DateTime<Utc>) -> Result<Vec<ContactUpdate>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("bad JSON: {e}"))?;
    let features = v
        .get("features")
        .and_then(|f| f.as_array())
        .ok_or("no features")?;
    let mut out = Vec::with_capacity(features.len());
    for f in features {
        let p = &f["properties"];
        let Some(mmsi) = p["mmsi"].as_u64().and_then(|m| u32::try_from(m).ok()) else {
            continue;
        };
        if matches!(p["kind"].as_str(), Some("aton" | "base" | "gear" | "sar")) {
            continue;
        }
        let coords = f["geometry"]["coordinates"].as_array();
        let (lon, lat) = match coords.map(|c| (c.first(), c.get(1))) {
            Some((Some(lon), Some(lat))) => (lon.as_f64(), lat.as_f64()),
            _ => (None, None),
        };
        let text = |k: &str| {
            p[k].as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let num = |k: &str| p[k].as_f64();
        let heard_secs_ago = p["seen"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|t| {
                (now - t.with_timezone(&Utc))
                    .num_seconds()
                    .clamp(0, u32::MAX as i64) as u32
            })
            // Undated: treat as the oldest an answer can be.
            .or(Some(30 * 60));
        out.push(ContactUpdate {
            mmsi,
            name: text("name"),
            lat,
            lon,
            sog_knots: num("sog").map(|v| v as f32),
            cog_deg: num("cog").map(|v| v as f32),
            true_heading_deg: num("heading").filter(|h| *h < 360.0).map(|v| v as f32),
            ship_type: p["type"]
                .as_u64()
                .and_then(|t| u8::try_from(t).ok())
                .filter(|t| *t != 0),
            length_m: p["length"]
                .as_u64()
                .and_then(|l| u32::try_from(l).ok())
                .filter(|l| *l != 0),
            nav_status: p["nav_status"].as_u64().and_then(|s| u8::try_from(s).ok()),
            destination: text("destination"),
            callsign: text("callsign"),
            heard_secs_ago,
            ..Default::default()
        });
    }
    Ok(out)
}

fn fetch(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    agent
        .get(url)
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())
}

/// Fetch now and every `REFRESH` (sooner after a failure), applying each
/// answer to the radar.
pub fn spawn(hub: Arc<Mutex<Hub>>, url: String) {
    thread::spawn(move || {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(20))
            .user_agent(radar_core::aisstream::USER_AGENT)
            .build();
        loop {
            let wait = match fetch(&agent, &url).and_then(|body| parse(&body, Utc::now())) {
                Ok(updates) => {
                    let n = updates.len();
                    let mut hub = hub.lock().unwrap();
                    for u in updates {
                        hub.state.apply_update(u);
                    }
                    eprintln!("snapshot: {n} vessels from Open Waters");
                    REFRESH
                }
                Err(e) => {
                    eprintln!("snapshot: {e}, retrying in {}s", RETRY.as_secs());
                    RETRY
                }
            };
            thread::sleep(wait);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shape and field names as served by /v1/vessels (aiscast vessels.go).
    const ANSWER: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","id":367480010,"geometry":{"type":"Point","coordinates":[-122.70,48.24]},
       "properties":{"mmsi":367480010,"kind":"vessel","name":"WSF SALISH  ","callsign":"WDF6992","type":60,
         "length":110,"sog":13.1,"cog":49.5,"heading":48,"nav_status":0,"destination":"PORT TOWNSEND",
         "seen":"2026-12-09T23:58:30Z","msg_type":"PositionReport","source":"aishub","station":""}},
      {"type":"Feature","id":338205436,"geometry":{"type":"Point","coordinates":[-122.71,48.29]},
       "properties":{"mmsi":338205436,"kind":"vessel","name":"RACHEL PRINGLE","sog":0,"heading":511,
         "seen":"2026-12-09T23:40:00Z","msg_type":"StandardClassBPositionReport","source":"aishub","station":""}},
      {"type":"Feature","id":993672001,"geometry":{"type":"Point","coordinates":[-122.75,48.27]},
       "properties":{"mmsi":993672001,"kind":"aton","name":"SB","seen":"2026-12-09T23:59:00Z",
         "msg_type":"AidsToNavigationReport","source":"aishub","station":""}}
    ]}"#;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn parses_vessels_with_their_age() {
        let v = parse(ANSWER, now()).unwrap();
        assert_eq!(v.len(), 2, "the aid to navigation is left out");
        let ferry = &v[0];
        assert_eq!(ferry.mmsi, 367480010);
        assert_eq!(ferry.name.as_deref(), Some("WSF SALISH"));
        assert_eq!(ferry.callsign.as_deref(), Some("WDF6992"));
        assert_eq!((ferry.lat, ferry.lon), (Some(48.24), Some(-122.70)));
        assert_eq!(ferry.ship_type, Some(60));
        assert_eq!(ferry.length_m, Some(110));
        assert_eq!(ferry.true_heading_deg, Some(48.0));
        assert_eq!(ferry.destination.as_deref(), Some("PORT TOWNSEND"));
        assert_eq!(ferry.heard_secs_ago, Some(90));

        let moored = &v[1];
        assert_eq!(moored.true_heading_deg, None, "511 = not available");
        assert_eq!(moored.ship_type, None);
        assert_eq!(moored.heard_secs_ago, Some(20 * 60));
    }

    #[test]
    fn bbox_and_url() {
        let b = bbox(48.275, -122.805, 20.0);
        assert!(b[0] < 48.275 && b[2] > 48.275 && b[1] < -122.805 && b[3] > -122.805);
        assert!((b[2] - b[0] - 2.0 * 20.0 / 111.32).abs() < 1e-9);
        assert!(
            b[3] - b[1] > b[2] - b[0],
            "longitude degrees are shorter up here"
        );
        assert_eq!(
            url("https://x/v1/vessels", [48.1, -123.0, 48.4, -122.6]),
            "https://x/v1/vessels?bbox=48.1000,-123.0000,48.4000,-122.6000&max_age=30m"
        );
    }

    #[test]
    fn junk_is_an_error_not_a_panic() {
        assert!(parse("<html>busy</html>", now()).is_err());
        assert!(parse("{}", now()).is_err());
        assert_eq!(
            parse(r#"{"features":[{"properties":{}}]}"#, now())
                .unwrap()
                .len(),
            0
        );
    }
}
