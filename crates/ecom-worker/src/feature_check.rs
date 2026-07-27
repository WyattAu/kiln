//! Shared feature-flag gate for marketing-style email workers.
//!
//! Background workers that send "off by default" promotional or lifecycle
//! emails (`AbandonedCartWorker`, `ReorderReminderWorker`, etc.) consult the
//! `feature_overrides` table at the start of every cycle. If an admin has
//! set `is_enabled = false` for that feature key (or the row is absent and
//! the compiled default is `false`), the worker skips the cycle silently
//! instead of sending emails.
//!
//! The DB lookup is intentionally *uncached*: cycles are hourly/daily, the
//! read is a single indexed `SELECT`, and caching would delay the effect of
//! admin panel toggles by up to one cycle window.
//!
//! On DB read error we **fail open** (assume enabled). The very next query
//! the worker performs (candidate lookup on the same pool) will surface any
//! real outage to the per-cycle error log, so failing open here preserves
//! the existing fallback semantics rather than masking the outage twice.

use anyhow::Result;
use ecom_db::repositories::feature_flag_repo::FeatureFlagRepo;
use sqlx::PgPool;

/// Pure decision function: should a worker run its cycle given the override
/// row read from the `feature_overrides` table?
///
/// - `Some(false)` — admin has explicitly disabled the feature → skip.
/// - `Some(true)` — admin has explicitly enabled → run.
/// - `None` — no override present → use the compiled default. Pass `true`
///   for features whose compiled default is on, `false` for off.
///
/// Extracted as a pure sync function so it can be unit-tested without a
/// database.
#[must_use]
pub fn resolve_enabled(override_value: Option<bool>, compiled_default: bool) -> bool {
    override_value.unwrap_or(compiled_default)
}

/// Query `feature_overrides` for `feature_key` and apply [`resolve_enabled`]
/// with the given `compiled_default`. Fails open (returns `compiled_default`)
/// on DB error.
pub async fn is_cycle_enabled(
    pool: &PgPool,
    feature_key: &str,
    compiled_default: bool,
) -> Result<bool> {
    let repo = FeatureFlagRepo::new(pool.clone());
    let override_value = match repo.find_by_key(feature_key).await {
        Ok(Some(row)) => Some(row.is_enabled),
        Ok(None) => None,
        Err(e) => {
            tracing::warn!(
                error = %e,
                feature_key,
                "Failed to read feature override; falling back to compiled default"
            );
            None
        }
    };
    Ok(resolve_enabled(override_value, compiled_default))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_disable_wins() {
        // Admin has explicitly disabled — even if compiled default is on,
        // we must skip.
        assert!(!resolve_enabled(Some(false), true));
        assert!(!resolve_enabled(Some(false), false));
    }

    #[test]
    fn explicit_enable_wins() {
        // Admin has explicitly enabled — even if compiled default is off,
        // we must run.
        assert!(resolve_enabled(Some(true), false));
        assert!(resolve_enabled(Some(true), true));
    }

    #[test]
    fn no_override_falls_back_to_compiled_default() {
        // When there is no DB row, the compiled BrandConfig defaults apply.
        assert!(resolve_enabled(None, true));
        assert!(!resolve_enabled(None, false));
    }
}
