//! Gated dispatch schema + CAS operations (`PostGIS`-backed).
//!
//! **Food-ops binaries only**: call [`apply_dispatch_schema`] from a
//! brand whose `food_ops`/`food_delivery` feature gates are on.
//! Commerce brands (e.g. KP) never invoke this — they carry neither
//! the tables nor the `PostGIS` extension dependency. Every statement is
//! idempotent (`IF NOT EXISTS`), matching the engine's patch regime.

use sqlx::postgres::PgPool;
use uuid::Uuid;

use crate::assignment::AssignmentStatus;

/// Idempotent DDL for the dispatch plane. Returns the number of
/// statements that failed (0 = clean) — callers log, not crash, per
/// the engine's boot-time patch convention.
///
/// # Errors
///
/// Returns the first hard connection/extension failure as `Err`;
/// individual statement failures are counted.
pub async fn apply_dispatch_schema(pool: &PgPool) -> Result<usize, sqlx::Error> {
    let statements = [
        // `PostGIS` powers zone containment + nearest-rider queries.
        "CREATE EXTENSION IF NOT EXISTS postgis",
        "CREATE TABLE IF NOT EXISTS dispatch_zones (
            id         UUID PRIMARY KEY,
            name       TEXT NOT NULL UNIQUE,
            area       geography(Polygon, 4326) NOT NULL,
            created_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE TABLE IF NOT EXISTS rider_locations (
            rider_id   UUID PRIMARY KEY,
            location   geography(Point, 4326) NOT NULL,
            heading    REAL,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
        )",
        "CREATE INDEX IF NOT EXISTS idx_rider_locations_geo
            ON rider_locations USING GIST (location)",
        "CREATE TABLE IF NOT EXISTS dispatch_assignments (
            id           UUID PRIMARY KEY,
            order_id     UUID NOT NULL UNIQUE,
            rider_id     UUID REFERENCES rider_locations (rider_id),
            status       TEXT NOT NULL DEFAULT 'offered',
            offered_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
            accepted_at  TIMESTAMPTZ,
            picked_up_at TIMESTAMPTZ,
            delivered_at TIMESTAMPTZ
        )",
        "CREATE INDEX IF NOT EXISTS idx_dispatch_assignments_status
            ON dispatch_assignments (status)
            WHERE status NOT IN ('delivered', 'cancelled', 'failed')",
    ];

    let mut failures = 0usize;
    for ddl in statements {
        if let Err(error) = sqlx::query(ddl).execute(pool).await {
            if error.to_string().contains("postgis") && ddl.starts_with("CREATE EXTENSION") {
                // Extension unavailable (non-Supabase hosts) — surface
                // loudly; the geography columns below will fail too.
                return Err(error);
            }
            tracing::warn!(%error, "dispatch schema statement failed");
            failures += 1;
        }
    }
    Ok(failures)
}

/// Offer an assignment for an order (idempotent per order).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn offer_assignment(pool: &PgPool, order_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::now_v7();
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO dispatch_assignments (id, order_id)
         VALUES ($1, $2)
         ON CONFLICT (order_id) DO UPDATE SET order_id = EXCLUDED.order_id
         RETURNING id",
    )
    .bind(id)
    .bind(order_id)
    .fetch_one(pool)
    .await?;
    Ok(row.0)
}

/// CAS-claim a transition: `rider_id` claims an `offered` assignment.
///
/// Returns `true` only for the winning caller — two riders tapping
/// accept simultaneously cannot both win.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn claim_assignment(
    pool: &PgPool,
    assignment_id: Uuid,
    rider_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE dispatch_assignments
            SET status = 'accepted', rider_id = $2, accepted_at = now()
          WHERE id = $1 AND status = 'offered'",
    )
    .bind(assignment_id)
    .bind(rider_id)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// CAS-advance a transition (`picked_up` / `delivered` / `failed`).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn advance_assignment(
    pool: &PgPool,
    assignment_id: Uuid,
    to: AssignmentStatus,
) -> Result<bool, sqlx::Error> {
    let Some(from) = to.predecessor() else {
        return Ok(false);
    };
    let stamp_col = match to {
        AssignmentStatus::PickedUp => ", picked_up_at = now()",
        AssignmentStatus::Delivered => ", delivered_at = now()",
        _ => "",
    };
    let sql = format!(
        "UPDATE dispatch_assignments
            SET status = '{}'{} 
          WHERE id = $1 AND status = '{}'",
        to.as_str(),
        stamp_col,
        from.as_str()
    );
    let result = sqlx::query(&sql).bind(assignment_id).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

/// Re-offer assignments that sat unclaimed past the offer timeout
/// (rider no-show). Returns the number re-queued.
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn requeue_stale_offers(
    pool: &PgPool,
    offer_timeout_secs: i64,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE dispatch_assignments
            SET status = 'offered', offered_at = now(), rider_id = NULL
          WHERE status = 'offered'
            AND offered_at < now() - make_interval(secs => $1)",
    )
    .bind(offer_timeout_secs)
    .execute(pool)
    .await?;
    Ok(result.rows_affected())
}

/// Upsert a rider's live position (telemetry fast path).
///
/// # Errors
///
/// Propagates `sqlx::Error` (or a geography parse failure).
pub async fn update_rider_location(
    pool: &PgPool,
    rider_id: Uuid,
    lat: f64,
    lng: f64,
    heading: Option<f64>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO rider_locations (rider_id, location, heading, updated_at)
         VALUES ($1, ST_SetSRID(ST_MakePoint($3, $2)::geography, 4326), $4, now())
         ON CONFLICT (rider_id) DO UPDATE
            SET location = EXCLUDED.location,
                heading = EXCLUDED.heading,
                updated_at = now()",
    )
    .bind(rider_id)
    .bind(lat)
    .bind(lng)
    .bind(heading)
    .execute(pool)
    .await?;
    Ok(())
}

/// Nearest available rider to a point (`PostGIS` KNN).
///
/// # Errors
///
/// Propagates `sqlx::Error`.
pub async fn nearest_rider(pool: &PgPool, lat: f64, lng: f64) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        "SELECT rider_id FROM rider_locations
         ORDER BY location <-> ST_SetSRID(ST_MakePoint($2, $1)::geography, 4326)
         LIMIT 1",
    )
    .bind(lat)
    .bind(lng)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id,)| id))
}
