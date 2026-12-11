//! Courier run route optimization (Wave F8).
//!
//! Pure algorithms — no DB, no I/O: nearest-neighbour construction +
//! 2-opt improvement over stop coordinates. The honest choice for
//! 3–8-stop courier runs; exact TSP is pointless at this size and
//! OR-tools is a dependency we don't want on the kernel.
//!
//! Coordinates come from the locker sites / vendor pins attached to
//! each stop. Stops already completed keep their sequence — the caller
//! only optimizes the pending tail.

/// One optimizable stop (index = position in the caller's list).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RouteStop {
    pub index: usize,
    pub lat: f64,
    pub lng: f64,
}

/// Haversine distance in kilometres.
#[must_use]
pub fn haversine_km(a: &RouteStop, b: &RouteStop) -> f64 {
    const EARTH_KM: f64 = 6371.0;
    let (lat1r, lat2r) = (a.lat.to_radians(), b.lat.to_radians());
    let dlat = (b.lat - a.lat).to_radians();
    let dlng = (b.lng - a.lng).to_radians();
    let h = (dlat / 2.0).sin().mul_add(
        (dlat / 2.0).sin(),
        lat1r.cos() * lat2r.cos() * (dlng / 2.0).sin().powi(2),
    );
    2.0 * EARTH_KM * h.sqrt().asin()
}

/// Total route length through `order` (indices into `stops`).
fn route_length(stops: &[RouteStop], order: &[usize]) -> f64 {
    order
        .windows(2)
        .map(|w| haversine_km(&stops[w[0]], &stops[w[1]]))
        .sum()
}

/// Optimize the visit order: nearest-neighbour from stop 0, then
/// 2-opt until no improving swap remains. Returns the permutation
/// (indices into the input list). Single-stop/empty inputs pass through.
///
/// # Panics
///
/// Never in practice: `order` is seeded with stop 0 and only grows, so
/// the `expect` below documents an invariant rather than a real path.
#[must_use]
pub fn optimize(stops: &[RouteStop]) -> Vec<usize> {
    if stops.len() < 2 {
        return (0..stops.len()).collect();
    }
    // Nearest-neighbour construction.
    let n = stops.len();
    let mut unvisited: Vec<usize> = (1..n).collect();
    let mut order = vec![0];
    while !unvisited.is_empty() {
        let last = *order.last().expect("order is never empty");
        let (best_i, _) = unvisited
            .iter()
            .enumerate()
            .map(|(i, &c)| (i, haversine_km(&stops[last], &stops[c])))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, f64::INFINITY));
        order.push(unvisited.remove(best_i));
    }
    // 2-opt: reverse segments while it shortens the route.
    let mut best_len = route_length(stops, &order);
    let mut improved = true;
    while improved {
        improved = false;
        for i in 1..n - 1 {
            for k in i + 1..n {
                let mut candidate = order.clone();
                candidate[i..=k].reverse();
                let len = route_length(stops, &candidate);
                if len + 1e-9 < best_len {
                    order = candidate;
                    best_len = len;
                    improved = true;
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Glasgow-ish spread: a crossing route that NN alone can miss.
    fn stops() -> Vec<RouteStop> {
        vec![
            RouteStop {
                index: 0,
                lat: 55.8600,
                lng: -4.2500,
            }, // start
            RouteStop {
                index: 1,
                lat: 55.8650,
                lng: -4.2400,
            }, // north-east
            RouteStop {
                index: 2,
                lat: 55.8620,
                lng: -4.2300,
            }, // east
            RouteStop {
                index: 3,
                lat: 55.8580,
                lng: -4.2380,
            }, // south-east
        ]
    }

    #[test]
    fn passthrough_small_inputs() {
        assert!(optimize(&[]).is_empty());
        assert_eq!(optimize(&stops()[..1]), vec![0]);
    }

    #[test]
    fn permutation_is_valid() {
        let s = stops();
        let order = optimize(&s);
        assert_eq!(order.len(), s.len());
        let mut seen = vec![false; s.len()];
        for i in &order {
            seen[*i] = true;
        }
        assert!(seen.iter().all(|v| *v), "permutation covers every stop");
        assert_eq!(order[0], 0, "run starts at the pickup");
    }

    #[test]
    fn optimized_is_never_worse_than_input_order() {
        let s = stops();
        let optimized = route_length(&s, &optimize(&s));
        let input_order = route_length(&s, &(0..s.len()).collect::<Vec<_>>());
        assert!(optimized <= input_order + 1e-6);
    }

    #[test]
    fn obvious_crossing_is_fixed() {
        // Points laid out so the input order crosses itself: west,
        // east-far, east-near, west-far → optimal ends with the two
        // eastern points adjacent.
        let s = vec![
            RouteStop {
                index: 0,
                lat: 51.5000,
                lng: -0.1500,
            },
            RouteStop {
                index: 1,
                lat: 51.5000,
                lng: 0.0500,
            },
            RouteStop {
                index: 2,
                lat: 51.5000,
                lng: 0.0300,
            },
            RouteStop {
                index: 3,
                lat: 51.5000,
                lng: -0.1300,
            },
        ];
        let order = optimize(&s);
        let a = route_length(&s, &order);
        let input = route_length(&s, &(0..4).collect::<Vec<_>>());
        assert!(
            a < input,
            "2-opt must improve the crossing route ({a} !< {input})"
        );
    }
}
