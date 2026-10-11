//! Weekly recurrence, materialized.
//!
//! Rows are truth: a series expands into concrete occurrence dates the
//! caller turns into `jobs` (or class sessions) through the normal
//! claim path — so every generated lesson claims its window through
//! the same exclusion constraint as a hand-made booking, and an
//! existing booking simply skips that week's occurrence.
//!
//! No runtime RRULE engine: the expander is a date walk with one rule
//! (weekly on `weekday`), which is the honest scope of "same time
//! every week" tutoring. More rules are future waves, gated on a real
//! signal.

use chrono::{Datelike, NaiveDate};

/// A weekly series: one weekday, one time window, an inclusive end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WeeklySeries {
    /// First date the series may start on (the first matching weekday
    /// on or after this date).
    pub from: NaiveDate,
    /// Inclusive last date.
    pub until: NaiveDate,
    /// 0 = Sunday … 6 = Saturday (matches `resource_hours.weekday`).
    pub weekday: u32,
}

/// The occurrence dates: every `weekday` from the first match on or
/// after `from` through `until` inclusive. Sorted, ascending, unique.
#[must_use]
pub fn expand(series: &WeeklySeries) -> Vec<NaiveDate> {
    let Some(first) = (0..7)
        .map(|offset| series.from + chrono::Duration::days(offset))
        .find(|date| date.weekday().num_days_from_sunday() == series.weekday)
    else {
        return Vec::new();
    };
    let mut dates = Vec::new();
    let mut date = first;
    while date <= series.until {
        dates.push(date);
        date += chrono::Duration::weeks(1);
    }
    dates
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(from: &str, until: &str, weekday: u32) -> WeeklySeries {
        WeeklySeries {
            from: chrono::NaiveDate::parse_from_str(from, "%Y-%m-%d").expect("valid from"),
            until: chrono::NaiveDate::parse_from_str(until, "%Y-%m-%d").expect("valid until"),
            weekday,
        }
    }

    #[test]
    fn expands_weekly_on_the_matching_weekday() {
        // 2027-03-01 is a Monday; Tuesdays are 2, 9, 16, 23, 30.
        let dates = expand(&series("2027-03-01", "2027-03-31", 2));
        assert_eq!(dates.len(), 5);
        for date in &dates {
            assert_eq!(
                date.weekday().num_days_from_sunday(),
                2,
                "every occurrence is a Tuesday"
            );
        }
        assert_eq!(
            dates[0],
            chrono::NaiveDate::parse_from_str("2027-03-02", "%Y-%m-%d").unwrap()
        );
    }

    #[test]
    fn first_match_may_be_the_start_date_itself() {
        // 2027-03-01 is a Monday; weekday 1 = Monday.
        let dates = expand(&series("2027-03-01", "2027-03-14", 1));
        assert_eq!(dates.len(), 2);
        assert_eq!(
            dates[0],
            chrono::NaiveDate::parse_from_str("2027-03-01", "%Y-%m-%d").unwrap()
        );
    }

    #[test]
    fn until_is_inclusive() {
        // Tuesdays: 2, 9, 16, 23, 30 — 30 must be included.
        let dates = expand(&series("2027-03-01", "2027-03-30", 2));
        assert_eq!(dates.len(), 5);
        assert_eq!(
            dates[4],
            chrono::NaiveDate::parse_from_str("2027-03-30", "%Y-%m-%d").unwrap()
        );
    }

    #[test]
    fn window_shorter_than_one_week_still_yields_first_match() {
        let dates = expand(&series("2027-03-01", "2027-03-02", 2));
        assert_eq!(dates.len(), 1);
    }
}
