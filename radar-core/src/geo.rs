//! Flat-earth projection of lat/lon onto a local km-offset plane, centered on
//! a fixed "home" point. Good to well under 1% error for the tens-of-km
//! ranges this radar displays.

const KM_PER_DEG_LAT: f64 = 110.574;
const KM_PER_DEG_LON_AT_EQUATOR: f64 = 111.320;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
}

impl GeoPoint {
    pub const fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon }
    }
}

/// Longitude spacing is scaled by cos(latitude) so the projection stays
/// roughly isotropic away from the equator.
fn km_per_deg_lon(lat: f64) -> f64 {
    KM_PER_DEG_LON_AT_EQUATOR * lat.to_radians().cos()
}

/// Offset of `target` from `home`, in kilometers, with north = +dy and east = +dx.
pub fn offset_km(home: GeoPoint, target: GeoPoint) -> (f64, f64, f64) {
    let dx_km = (target.lon - home.lon) * km_per_deg_lon(home.lat);
    let dy_km = (target.lat - home.lat) * KM_PER_DEG_LAT;
    let dist_km = (dx_km * dx_km + dy_km * dy_km).sqrt();
    (dx_km, dy_km, dist_km)
}

/// Inverse of `offset_km`: the lat/lon at a given km offset from `home`
/// (east = +dx, north = +dy). Used to label the radar's edge coordinates.
pub fn offset_to_latlon(home: GeoPoint, dx_km: f64, dy_km: f64) -> GeoPoint {
    GeoPoint::new(
        home.lat + dy_km / KM_PER_DEG_LAT,
        home.lon + dx_km / km_per_deg_lon(home.lat),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_offset_at_home() {
        let home = GeoPoint::new(48.3, -122.8);
        let (dx, dy, dist) = offset_km(home, home);
        assert!(dx.abs() < 1e-9 && dy.abs() < 1e-9 && dist.abs() < 1e-9);
    }

    #[test]
    fn one_degree_north_is_about_110km() {
        let home = GeoPoint::new(48.3, -122.8);
        let (dx, dy, _) = offset_km(home, GeoPoint::new(49.3, -122.8));
        assert!(dx.abs() < 1e-6);
        assert!((dy - KM_PER_DEG_LAT).abs() < 0.01);
    }

    #[test]
    fn offset_round_trips_through_inverse() {
        let home = GeoPoint::new(48.4284, -123.3656);
        // 26.7km north-east-ish, like the radar's outer ring.
        let target = offset_to_latlon(home, 26.7, -26.7);
        let (dx, dy, _) = offset_km(home, target);
        assert!((dx - 26.7).abs() < 1e-9, "dx was {dx}");
        assert!((dy + 26.7).abs() < 1e-9, "dy was {dy}");
    }

    #[test]
    fn east_offset_shrinks_with_latitude() {
        // At ~48N, cos(lat) ~= 0.665, so a degree of longitude is ~74km not 111km.
        let home = GeoPoint::new(48.3, -122.8);
        let (dx, _, _) = offset_km(home, GeoPoint::new(48.3, -121.8));
        assert!((dx - 73.9).abs() < 1.0, "dx was {dx}");
    }
}
