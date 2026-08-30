//! Pure geospatial math for dispatch: distance, containment, ETA.
//!
//! Deliberately dependency-free of `PostGIS` — these operate on plain
//! `lat`/`lng` degrees so zone checks and ETA quotes work in tests,
//! benchmarks, and on replicas without the extension. `PostGIS` powers
//! the persisted zone queries (see [`crate::schema`]); these functions
//! are the in-memory fast path and the fallback.

use std::time::Duration;

/// A WGS-84 coordinate in degrees.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct LatLng {
    /// Latitude in degrees (`-90..=90`).
    pub lat: f64,
    /// Longitude in degrees (`-180..=180`).
    pub lng: f64,
}

impl LatLng {
    /// Construct a coordinate, returning `None` on out-of-range input.
    #[must_use]
    pub fn new(lat: f64, lng: f64) -> Option<Self> {
        #[allow(clippy::cast_precision_loss)]
        let lat_ok = (-90.0..=90.0).contains(&lat);
        let lng_ok = (-180.0..=180.0).contains(&lng);
        (lat_ok && lng_ok && lat.is_finite() && lng.is_finite()).then_some(Self { lat, lng })
    }
}

/// Mean Earth radius in metres.
const EARTH_RADIUS_M: f64 = 6_371_000.0;

/// Great-circle distance between two points (haversine), in metres.
///
/// Accurate to ~0.5% — ample for dispatch ETA and zone proximity.
#[must_use]
#[allow(clippy::similar_names)]
pub fn haversine_meters(a: LatLng, b: LatLng) -> f64 {
    let lat1 = a.lat.to_radians();
    let lat2 = b.lat.to_radians();
    let dlat = (b.lat - a.lat).to_radians();
    let dlng = (b.lng - a.lng).to_radians();
    let h =
        (lat1.cos() * lat2.cos()).mul_add((dlng / 2.0).sin().powi(2), (dlat / 2.0).sin().powi(2));
    2.0 * EARTH_RADIUS_M * h.sqrt().asin()
}

/// Ray-casting point-in-polygon for a convex-or-concave zone polygon.
///
/// Vertices are interpreted in order; the boundary itself is treated
/// as outside (conservative — boundary riders trigger the adjacent
/// zone decision, not both).
#[must_use]
pub fn point_in_polygon(point: LatLng, polygon: &[LatLng]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let mut inside = false;
    let n = polygon.len();
    for (i, a) in polygon.iter().enumerate() {
        let b = &polygon[(i + 1) % n];
        let crosses = (a.lat > point.lat) != (b.lat > point.lat);
        if !crosses {
            continue;
        }
        // x coordinate of the edge at point.lat
        #[allow(clippy::cast_possible_truncation)]
        let lat_ratio = (point.lat - a.lat) / (b.lat - a.lat);
        let edge_width = b.lng - a.lng;
        // Simple form is clearer than mul_add for the ray-casting edge
        // intersection; sub-ulp accuracy is irrelevant to containment.
        #[allow(clippy::suboptimal_flops)]
        let x_at = a.lng + lat_ratio * edge_width;
        if point.lng < x_at {
            inside = !inside;
        }
    }
    inside
}

/// Find the first zone (by list order) containing the point.
#[must_use]
pub fn zone_containing(point: LatLng, zones: &[(String, Vec<LatLng>)]) -> Option<&str> {
    zones
        .iter()
        .find(|(_, poly)| point_in_polygon(point, poly))
        .map(|(name, _)| name.as_str())
}

/// Average urban rider speed (m/s) — ~25 km/h including stops.
#[allow(clippy::cast_precision_loss)]
pub const URBAN_RIDER_SPEED_MPS: f64 = 25_000.0 / 3_600.0;

/// Straight-line ETA estimate for a dispatch leg.
///
/// `distance_m` is straight-line; a 1.3x road factor is applied.
/// Returns at least `min` so co-located points don't promise 0s.
#[must_use]
pub fn eta_estimate(distance_m: f64, min: Duration) -> Duration {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let secs = ((distance_m * 1.3) / URBAN_RIDER_SPEED_MPS).ceil().max(0.0) as u64;
    Duration::from_secs(secs).max(min)
}

#[cfg(test)]
mod tests {
    use super::*;

    // London-ish fixtures
    fn london() -> LatLng {
        LatLng::new(51.5074, -0.1278).unwrap()
    }
    fn paris() -> LatLng {
        LatLng::new(48.8566, 2.3522).unwrap()
    }

    #[test]
    fn rejects_out_of_range_coordinates() {
        assert!(LatLng::new(91.0, 0.0).is_none());
        assert!(LatLng::new(0.0, -181.0).is_none());
        assert!(LatLng::new(f64::NAN, 0.0).is_none());
        assert!(LatLng::new(0.0, 0.0).is_some());
    }

    #[test]
    fn haversine_london_paris_is_about_344km() {
        let d = haversine_meters(london(), paris());
        assert!((330_000.0..=360_000.0).contains(&d), "got {d}m");
    }

    #[test]
    fn haversine_zero_for_identical_points() {
        assert!(haversine_meters(london(), london()).abs() < 1.0);
    }

    #[test]
    fn point_in_square_zone() {
        let zone = vec![
            LatLng::new(0.0, 0.0).unwrap(),
            LatLng::new(0.0, 1.0).unwrap(),
            LatLng::new(1.0, 1.0).unwrap(),
            LatLng::new(1.0, 0.0).unwrap(),
        ];
        assert!(point_in_polygon(LatLng::new(0.5, 0.5).unwrap(), &zone));
        assert!(!point_in_polygon(LatLng::new(1.5, 0.5).unwrap(), &zone));
        assert!(!point_in_polygon(LatLng::new(-0.5, 0.5).unwrap(), &zone));
    }

    #[test]
    fn polygon_needs_three_vertices() {
        let zone = vec![
            LatLng::new(0.0, 0.0).unwrap(),
            LatLng::new(1.0, 1.0).unwrap(),
        ];
        assert!(!point_in_polygon(LatLng::new(0.5, 0.5).unwrap(), &zone));
    }

    #[test]
    fn zone_containing_picks_first_match() {
        let zones = vec![
            (
                "west".to_string(),
                vec![
                    LatLng::new(0.0, 0.0).unwrap(),
                    LatLng::new(0.0, 1.0).unwrap(),
                    LatLng::new(1.0, 1.0).unwrap(),
                    LatLng::new(1.0, 0.0).unwrap(),
                ],
            ),
            (
                "east".to_string(),
                vec![
                    LatLng::new(0.0, 1.0).unwrap(),
                    LatLng::new(0.0, 2.0).unwrap(),
                    LatLng::new(1.0, 2.0).unwrap(),
                    LatLng::new(1.0, 1.0).unwrap(),
                ],
            ),
        ];
        assert_eq!(
            zone_containing(LatLng::new(0.5, 0.5).unwrap(), &zones),
            Some("west")
        );
        assert_eq!(
            zone_containing(LatLng::new(0.5, 1.5).unwrap(), &zones),
            Some("east")
        );
        assert_eq!(
            zone_containing(LatLng::new(5.0, 5.0).unwrap(), &zones),
            None
        );
    }

    #[test]
    fn eta_is_bounded_below_and_scales_with_distance() {
        let near = eta_estimate(100.0, Duration::from_secs(60));
        assert_eq!(
            near,
            Duration::from_secs(60),
            "minimum dominates for short hops"
        );
        let far = eta_estimate(10_000.0, Duration::from_secs(60));
        assert!(far.as_secs() > 60 && far.as_secs() < 3_600, "got {far:?}");
    }
}
