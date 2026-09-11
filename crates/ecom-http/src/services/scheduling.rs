//! Scheduled orders (Wave E2): slot generation + fire-at validation.
//!
//! Pure functions over the vendor `hours` JSON (`[{day, open, close}]`
//! wall-clock rows) so the slot picker and order validation share one
//! implementation — and unit tests never touch the DB.
//!
//! Tuning (code constants; promote to `brand.toml` when vendors ask):
//! - [`SLOT_MINUTES`]: slot granularity on the picker.
//! - [`HORIZON_DAYS`]: how far ahead customers may schedule.
//! - [`LEAD_BUFFER_MINUTES`]: extra buffer beyond vendor prep before
//!   the first bookable slot.

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};

/// Slot granularity in minutes.
pub const SLOT_MINUTES: i64 = 30;
/// Order-ahead horizon in days.
pub const HORIZON_DAYS: i64 = 7;
/// Buffer beyond vendor prep before the first bookable slot.
pub const LEAD_BUFFER_MINUTES: i64 = 15;

/// A bookable fulfilment window (UTC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Parse `HH:MM` to minutes-since-midnight.
fn parse_hm(s: &str) -> Option<i64> {
    let (h, m) = s.trim().split_once(':')?;
    Some(h.trim().parse::<i64>().ok()? * 60 + m.trim().parse::<i64>().ok()?)
}

/// Open/close minutes for a weekday (`Monday`…`Sunday`) from the
/// vendor hours JSON. Missing/unparseable rows mean closed.
pub fn hours_for_day(hours: &serde_json::Value, weekday: &str) -> Option<(i64, i64)> {
    let rows = hours.as_array()?;
    let row = rows
        .iter()
        .find(|r| r.get("day").and_then(|d| d.as_str()) == Some(weekday))?;
    let open = row
        .get("open")
        .and_then(|o| o.as_str())
        .and_then(parse_hm)?;
    let close = row
        .get("close")
        .and_then(|c| c.as_str())
        .and_then(parse_hm)?;
    Some((open, close))
}

/// Weekday name matching the vendor hours JSON.
fn weekday_name(date: NaiveDate) -> &'static str {
    match date.weekday() {
        chrono::Weekday::Mon => "Monday",
        chrono::Weekday::Tue => "Tuesday",
        chrono::Weekday::Wed => "Wednesday",
        chrono::Weekday::Thu => "Thursday",
        chrono::Weekday::Fri => "Friday",
        chrono::Weekday::Sat => "Saturday",
        chrono::Weekday::Sun => "Sunday",
    }
}

/// Generate the bookable slots for one local date.
///
/// `date_local` is the wall-clock date in the deployment zone;
/// `offset_hours` converts back to UTC. Slots starting before
/// `now + prep + buffer` are dropped (today only matters — future
/// dates are always ahead of the lead). Dates beyond the horizon or
/// in the past yield no slots.
#[allow(clippy::too_many_arguments)]
pub fn generate_slots(
    hours: &serde_json::Value,
    prep_minutes: i64,
    date_local: NaiveDate,
    now_utc: DateTime<Utc>,
    offset_hours: i64,
) -> Vec<Slot> {
    let today_local = (now_utc + chrono::Duration::hours(offset_hours)).date_naive();
    let days_out = (date_local - today_local).num_days();
    if !(0..=HORIZON_DAYS).contains(&days_out) {
        return Vec::new();
    }
    let Some((open, close)) = hours_for_day(hours, weekday_name(date_local)) else {
        return Vec::new();
    };
    // Local midnight expressed in UTC (utc = local − offset).
    let Some(midnight_local) = date_local.and_hms_opt(0, 0, 0) else {
        return Vec::new();
    };
    let midnight_utc = DateTime::<Utc>::from_naive_utc_and_offset(
        midnight_local - chrono::Duration::hours(offset_hours),
        Utc,
    );
    let lead_until = now_utc + chrono::Duration::minutes(prep_minutes + LEAD_BUFFER_MINUTES);
    let mut slots = Vec::new();
    let mut start_min = open;
    while start_min + SLOT_MINUTES <= close {
        let start = midnight_utc + chrono::Duration::minutes(start_min);
        if start >= lead_until {
            slots.push(Slot {
                start,
                end: start + chrono::Duration::minutes(SLOT_MINUTES),
            });
        }
        start_min += SLOT_MINUTES;
    }
    slots
}

/// Validate a customer-chosen fire-at time. Fails closed with a
/// human-readable reason: past/inside-lead, beyond horizon, or
/// outside the vendor's hours that day.
pub fn validate_scheduled_for(
    hours: &serde_json::Value,
    prep_minutes: i64,
    fire_at: DateTime<Utc>,
    now_utc: DateTime<Utc>,
    offset_hours: i64,
) -> Result<(), String> {
    let lead_until = now_utc + chrono::Duration::minutes(prep_minutes + LEAD_BUFFER_MINUTES);
    if fire_at < lead_until {
        return Err("Choose a time at least an hour ahead".into());
    }
    if fire_at > now_utc + chrono::Duration::days(HORIZON_DAYS) {
        return Err(format!(
            "Orders can be scheduled up to {HORIZON_DAYS} days ahead"
        ));
    }
    let local = fire_at + chrono::Duration::hours(offset_hours);
    let local_minutes = i64::from(local.hour()) * 60 + i64::from(local.minute());
    let weekday = weekday_name(local.date_naive());
    let Some((open, close)) = hours_for_day(hours, weekday) else {
        return Err("The restaurant is closed on that day".into());
    };
    if local_minutes < open || local_minutes >= close {
        return Err("That time is outside opening hours".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn hours_fixture() -> serde_json::Value {
        serde_json::json!([
            {"day": "Monday", "open": "11:00", "close": "23:00"},
            {"day": "Friday", "open": "11:00", "close": "23:00"},
        ])
    }

    /// Monday 2026-09-14 10:00 UTC (= 11:00 local at +1).
    fn monday_morning() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 9, 14, 10, 0, 0).unwrap()
    }

    #[test]
    fn slots_slice_open_hours() {
        // Monday, prep 20 → lead 10:35 UTC; slots from 11:00 local.
        let slots = generate_slots(
            &hours_fixture(),
            20,
            NaiveDate::from_ymd_opt(2026, 9, 14).unwrap(),
            monday_morning(),
            1,
        );
        assert!(!slots.is_empty());
        assert!(
            slots
                .iter()
                .all(|s| s.end - s.start == chrono::Duration::minutes(30))
        );
        // 11:00–23:00 local = 24 half-hour slots; the 10:35 UTC lead
        // cuts the 10:00 and 10:30 starts → 22 remain.
        assert_eq!(slots.len(), 22);
        assert_eq!(
            slots[0].start,
            Utc.with_ymd_and_hms(2026, 9, 14, 11, 0, 0).unwrap()
        );
    }

    #[test]
    fn slots_empty_when_closed() {
        // Tuesday has no row → closed.
        let slots = generate_slots(
            &hours_fixture(),
            20,
            NaiveDate::from_ymd_opt(2026, 9, 15).unwrap(),
            monday_morning(),
            1,
        );
        assert!(slots.is_empty());
    }

    #[test]
    fn slots_empty_beyond_horizon() {
        let slots = generate_slots(
            &hours_fixture(),
            20,
            NaiveDate::from_ymd_opt(2026, 9, 22).unwrap(),
            monday_morning(),
            1,
        );
        assert!(slots.is_empty());
    }

    #[test]
    fn valid_fire_at_passes() {
        // Monday 12:00 local = 11:00 UTC.
        let fire = Utc.with_ymd_and_hms(2026, 9, 14, 11, 0, 0).unwrap();
        assert!(validate_scheduled_for(&hours_fixture(), 20, fire, monday_morning(), 1).is_ok());
    }

    #[test]
    fn inside_lead_rejected() {
        let fire = Utc.with_ymd_and_hms(2026, 9, 14, 10, 20, 0).unwrap();
        assert!(validate_scheduled_for(&hours_fixture(), 20, fire, monday_morning(), 1).is_err());
    }

    #[test]
    fn closed_day_rejected() {
        let fire = Utc.with_ymd_and_hms(2026, 9, 15, 11, 0, 0).unwrap();
        assert!(validate_scheduled_for(&hours_fixture(), 20, fire, monday_morning(), 1).is_err());
    }

    #[test]
    fn outside_hours_rejected() {
        // Monday 23:30 local — past close.
        let fire = Utc.with_ymd_and_hms(2026, 9, 14, 22, 30, 0).unwrap();
        assert!(validate_scheduled_for(&hours_fixture(), 20, fire, monday_morning(), 1).is_err());
    }
}
