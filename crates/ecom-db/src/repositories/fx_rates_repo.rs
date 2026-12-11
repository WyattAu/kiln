use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;

/// Full `fx_rates_snapshot` row.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct FxRateRow {
    /// Rate-source identifier (`ecb_14:15` | `boe_16:00` | `fallback_static`).
    pub source: String,
    /// Base currency — always `GBP`.
    pub base_currency: String,
    /// Quote currency — any fiat display currency (see `FX_DISPLAY_CURRENCIES`).
    pub quote_currency: String,
    /// Units of quote per 1 GBP.
    pub rate: Decimal,
    /// Business date the rate is valid for.
    pub as_of: NaiveDate,
    /// When the row was written.
    pub fetched_at: DateTime<Utc>,
}

/// Input for an UPSERT into `fx_rates_snapshot`.
#[derive(Debug, Clone)]
pub struct NewFxRateRow<'a> {
    /// Rate-source identifier.
    pub source: &'a str,
    /// Base currency — always `GBP`.
    pub base_currency: &'a str,
    /// Quote currency — any fiat display currency (see `FX_DISPLAY_CURRENCIES`).
    pub quote_currency: &'a str,
    /// Units of quote per 1 GBP.
    pub rate: Decimal,
    /// Business date the rate is valid for.
    pub as_of: NaiveDate,
}

/// Repository for `fx_rates_snapshot` operations.
#[derive(Clone)]
pub struct FxRatesRepo {
    pool: PgPool,
}

impl FxRatesRepo {
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Latest GBP→quote rate for today, if the worker has written one.
    ///
    /// Prefers a real fetched source (`ecb_14:15` / `boe_16:00`) over a
    /// `fallback_static` row, so a later failed fetch cannot shadow a good
    /// earlier ECB/BoE rate for the same day.
    pub async fn find_today(&self, quote_currency: &str) -> Result<Option<FxRateRow>, sqlx::Error> {
        sqlx::query_as::<_, FxRateRow>(
            r"SELECT source, base_currency, quote_currency, rate, as_of, fetched_at
               FROM fx_rates_snapshot
              WHERE quote_currency = $1 AND as_of = CURRENT_DATE
              ORDER BY (source = 'fallback_static') ASC, fetched_at DESC
              LIMIT 1",
        )
        .bind(quote_currency)
        .fetch_optional(&self.pool)
        .await
    }

    /// Insert or update a rate snapshot (idempotent per source/quote/date).
    pub async fn upsert(&self, row: &NewFxRateRow<'_>) -> Result<(), sqlx::Error> {
        sqlx::query(
            r"INSERT INTO fx_rates_snapshot (source, base_currency, quote_currency, rate, as_of)
               VALUES ($1, $2, $3, $4, $5)
               ON CONFLICT (source, base_currency, quote_currency, as_of)
               DO UPDATE SET rate = EXCLUDED.rate, fetched_at = now()",
        )
        .bind(row.source)
        .bind(row.base_currency)
        .bind(row.quote_currency)
        .bind(row.rate)
        .bind(row.as_of)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// All of today's snapshot rows (for the public API).
    ///
    /// Returns exactly one row per quote currency, preferring a real fetched
    /// source (`ecb_14:15` / `ecb_frankfurter` / `boe_16:00`) over a
    /// `fallback_static` row, and the most recent fetch within that source
    /// class. This mirrors `find_today` so the API never surfaces a stale
    /// fallback rate for a currency that had a live fetch today.
    pub async fn list_today(&self) -> Result<Vec<FxRateRow>, sqlx::Error> {
        sqlx::query_as::<_, FxRateRow>(
            r"SELECT DISTINCT ON (quote_currency)
                      source, base_currency, quote_currency, rate, as_of, fetched_at
               FROM fx_rates_snapshot
              WHERE as_of = CURRENT_DATE
              ORDER BY quote_currency,
                       (source = 'fallback_static') ASC,
                       fetched_at DESC",
        )
        .fetch_all(&self.pool)
        .await
    }

    /// Timestamp of the most recently fetched snapshot (health check).
    pub async fn last_fetched(&self) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
        sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            "SELECT MAX(fetched_at) FROM fx_rates_snapshot",
        )
        .fetch_one(&self.pool)
        .await
    }
}
