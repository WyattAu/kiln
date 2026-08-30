//! Menu operations for food-ops brands: daypart availability,
//! prep-time quotes, and 86'ing (sold-out) per product variant.
//!
//! Commerce brands never touch this — routes are gated on
//! `features.food_ops` and the DDL lives in the patch list (migration
//! `1790000020_menu_item_ops.sql` mirrors it for fresh databases).

use chrono::{DateTime, Datelike, Utc, Weekday};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// A variant's menu-ops row.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, sqlx::FromRow)]
pub struct MenuItemOpsRow {
    /// The product variant.
    pub variant_id: Uuid,
    /// Prep time in minutes (quotes).
    pub prep_minutes: i32,
    /// Explicitly sold out (86'd).
    pub sold_out: bool,
    /// When it was 86'd.
    pub sold_out_at: Option<DateTime<Utc>>,
    /// Auto-revival deadline (NULL = manual revival only).
    pub sold_out_until: Option<DateTime<Utc>>,
    /// Daypart start (venue-local HH:MM); NULL = no lower bound.
    pub daypart_start: Option<chrono::NaiveTime>,
    /// Daypart end; NULL = no upper bound.
    pub daypart_end: Option<chrono::NaiveTime>,
    /// ISO weekdays (1=Mon..7=Sun); empty = daily.
    pub days: Vec<i32>,
}

/// Availability verdict for a variant at a point in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub enum Availability {
    /// Orderable now.
    Available,
    /// 86'd — with auto-revival time when set.
    SoldOut {
        /// When the item becomes available again (auto-revival).
        until: Option<DateTime<Utc>>,
    },
    /// Outside its daypart window.
    OutsideDaypart,
}

impl MenuItemOpsRow {
    /// Effective sold-out flag: honours auto-revival deadlines.
    #[must_use]
    pub fn effectively_sold_out(&self, now: DateTime<Utc>) -> bool {
        if !self.sold_out {
            return false;
        }
        self.sold_out_until.is_none_or(|until| now < until)
    }

    /// Whether `now` (given as venue-local wall clock + ISO weekday) is
    /// inside the daypart window.
    #[must_use]
    pub fn in_daypart(&self, local_time: chrono::NaiveTime, weekday: u32) -> bool {
        let weekday_i = i32::try_from(weekday).unwrap_or(1);
        if !self.days.is_empty() && !self.days.contains(&weekday_i) {
            return false;
        }
        if let Some(start) = self.daypart_start
            && local_time < start
        {
            return false;
        }
        if let Some(end) = self.daypart_end
            && local_time > end
        {
            return false;
        }
        true
    }

    /// Availability at a point in time.
    #[must_use]
    pub fn availability(
        &self,
        now: DateTime<Utc>,
        local_time: chrono::NaiveTime,
        weekday: u32,
    ) -> Availability {
        if self.effectively_sold_out(now) {
            return Availability::SoldOut {
                until: self.sold_out_until,
            };
        }
        if !self.in_daypart(local_time, weekday) {
            return Availability::OutsideDaypart;
        }
        Availability::Available
    }

    /// ISO weekday for a UTC timestamp mapped through the venue offset
    /// (food venues want local menu windows, not UTC).
    #[must_use]
    pub fn local_clock(now: DateTime<Utc>, utc_offset_hours: i32) -> (chrono::NaiveTime, u32) {
        let local = now + chrono::Duration::hours(i64::from(utc_offset_hours));
        let weekday = match local.weekday() {
            Weekday::Mon => 1,
            Weekday::Tue => 2,
            Weekday::Wed => 3,
            Weekday::Thu => 4,
            Weekday::Fri => 5,
            Weekday::Sat => 6,
            Weekday::Sun => 7,
        };
        (local.time(), weekday)
    }
}

/// Menu-ops repository.
#[derive(Debug, Clone)]
pub struct MenuItemOpsRepo {
    pool: PgPool,
}

impl MenuItemOpsRepo {
    /// Create a repo handle.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Fetch ops rows for a set of variants (missing rows = defaults:
    /// available, no daypart, 15-min prep — see [`Self::availability_map`]).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn fetch_many(
        &self,
        variant_ids: &[Uuid],
    ) -> Result<Vec<MenuItemOpsRow>, sqlx::Error> {
        if variant_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_as::<_, MenuItemOpsRow>(
            "SELECT variant_id, prep_minutes, sold_out, sold_out_at, sold_out_until, \
                    daypart_start, daypart_end, days \
               FROM menu_item_ops WHERE variant_id = ANY($1)",
        )
        .bind(variant_ids)
        .fetch_all(&self.pool)
        .await
    }

    /// 86 an item (`sold_out_until` NULL = until manually revived).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn mark_sold_out(
        &self,
        variant_id: Uuid,
        until: Option<DateTime<Utc>>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO menu_item_ops (variant_id, sold_out, sold_out_at, sold_out_until) \
             VALUES ($1, true, now(), $2) \
             ON CONFLICT (variant_id) DO UPDATE \
                SET sold_out = true, sold_out_at = now(), sold_out_until = $2, updated_at = now()",
        )
        .bind(variant_id)
        .bind(until)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Revive an item (undo an 86).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn revive(&self, variant_id: Uuid) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE menu_item_ops \
                SET sold_out = false, sold_out_until = NULL, updated_at = now() \
              WHERE variant_id = $1",
        )
        .bind(variant_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Set prep minutes and/or daypart window (upsert).
    ///
    /// # Errors
    ///
    /// Propagates `sqlx::Error`.
    pub async fn set_ops(
        &self,
        variant_id: Uuid,
        prep_minutes: i32,
        daypart_start: Option<chrono::NaiveTime>,
        daypart_end: Option<chrono::NaiveTime>,
        days: Vec<i32>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO menu_item_ops \
                 (variant_id, prep_minutes, daypart_start, daypart_end, days) \
             VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (variant_id) DO UPDATE \
                SET prep_minutes = $2, daypart_start = $3, daypart_end = $4, days = $5, \
                    updated_at = now()",
        )
        .bind(variant_id)
        .bind(prep_minutes)
        .bind(daypart_start)
        .bind(daypart_end)
        .bind(&days)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> MenuItemOpsRow {
        MenuItemOpsRow {
            variant_id: Uuid::new_v4(),
            prep_minutes: 15,
            sold_out: false,
            sold_out_at: None,
            sold_out_until: None,
            daypart_start: None,
            daypart_end: None,
            days: Vec::new(),
        }
    }

    fn noon() -> chrono::NaiveTime {
        chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()
    }

    #[test]
    fn available_by_default() {
        let r = row();
        assert_eq!(
            r.availability(Utc::now(), noon(), 1),
            Availability::Available
        );
    }

    #[test]
    fn sold_out_with_auto_revival() {
        let now = Utc::now();
        let mut r = row();
        r.sold_out = true;
        r.sold_out_until = Some(now + chrono::Duration::hours(2));
        assert!(matches!(
            r.availability(now, noon(), 1),
            Availability::SoldOut { .. }
        ));
        // Past the revival deadline → available again.
        assert_eq!(
            r.availability(now + chrono::Duration::hours(3), noon(), 1),
            Availability::Available
        );
    }

    #[test]
    fn daypart_window_enforced() {
        let mut r = row();
        r.daypart_start = Some(chrono::NaiveTime::from_hms_opt(11, 0, 0).unwrap());
        r.daypart_end = Some(chrono::NaiveTime::from_hms_opt(14, 0, 0).unwrap());
        assert!(r.in_daypart(noon(), 1));
        assert!(!r.in_daypart(chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(), 1));
        // Sold-out beats daypart in the verdict ordering.
        r.sold_out = true;
        assert!(matches!(
            r.availability(Utc::now(), noon(), 1),
            Availability::SoldOut { .. }
        ));
    }

    #[test]
    fn weekday_filtering() {
        let mut r = row();
        r.days = vec![6, 7]; // weekend only
        assert!(!r.in_daypart(noon(), 1)); // Monday
        assert!(r.in_daypart(noon(), 6)); // Saturday
    }

    #[test]
    fn local_clock_maps_offset() {
        // 23:30 UTC on Monday at +2h → Tuesday 01:30 local.
        let base = chrono::NaiveDate::from_ymd_opt(2026, 8, 31)
            .unwrap()
            .and_hms_opt(23, 30, 0)
            .unwrap()
            .and_utc();
        let (time, weekday) = MenuItemOpsRow::local_clock(base, 2);
        assert_eq!(time, chrono::NaiveTime::from_hms_opt(1, 30, 0).unwrap());
        assert_eq!(weekday, 2, "Tuesday");
    }
}
