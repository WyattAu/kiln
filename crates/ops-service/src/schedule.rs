//! Resource availability: derived bookable windows + booking checks.
//!
//! Availability is DERIVED, never stored: a resource's working hours
//! (admin-maintained in `resource_hours`, localized to UTC by the
//! caller using the brand timezone) minus booked job ranges minus
//! holidays, filtered by lead time and minimum duration. This module is
//! the pure half of that computation — all interval arithmetic, no SQL.
//!
//! The database remains the final arbiter of non-overlap: the
//! `jobs_no_resource_overlap` exclusion constraint (see
//! [`crate::schema`]) makes a double-booking commit impossible even if
//! every app-layer check is wrong or raced. The checks here exist to
//! give the customer a *friendly, specific* rejection before the insert
//! rather than a raw constraint violation — see
//! [`crate::schema::is_double_booking_error`] for the fallback mapping.
//!
//! Interval convention: all windows are half-open `[start, end)` — a
//! job ending at 17:00 and one starting at 17:00 do NOT conflict, and
//! a zero-length window is invalid, not a point.

use chrono::{DateTime, Duration, Utc};

/// A half-open UTC interval `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Inclusive start.
    pub start: DateTime<Utc>,
    /// Exclusive end; must be strictly after `start`.
    pub end: DateTime<Utc>,
}

impl Window {
    /// Construct + validate (`end` must be after `start`).
    ///
    /// # Errors
    ///
    /// [`BookingError::InvalidWindow`] when `end <= start`.
    pub fn new(start: DateTime<Utc>, end: DateTime<Utc>) -> Result<Self, BookingError> {
        if end <= start {
            return Err(BookingError::InvalidWindow);
        }
        Ok(Self { start, end })
    }

    /// Length of the window.
    #[must_use]
    pub fn duration(self) -> Duration {
        self.end - self.start
    }

    /// Half-open overlap test: intervals sharing only an endpoint do
    /// not overlap.
    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }

    /// Whether `other` fits entirely inside `self`.
    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

/// Why a proposed booking was refused. Ordered by specificity: the
/// first failing check in [`validate_booking`] wins, so a customer who
/// picks a Sunday gets "outside working hours", not "too short".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookingError {
    /// `end <= start`.
    InvalidWindow,
    /// The proposal is not fully inside one working window.
    OutsideWorkingHours,
    /// Starts before the earliest bookable moment (now + lead time).
    BeforeLeadTime,
    /// Shorter than the minimum job duration.
    TooShort,
    /// Overlaps a booked job or holiday. The DB constraint would also
    /// reject this — this check just fires first, with a better message.
    ConflictsExistingBooking,
}

/// Clip `w` to `bounds`; `None` when the result would be empty.
fn clipped(w: Window, bounds: Window) -> Option<Window> {
    let start = w.start.max(bounds.start);
    let end = w.end.min(bounds.end);
    if end > start {
        Some(Window { start, end })
    } else {
        None
    }
}

/// The free sub-windows of `working` after removing every range in
/// `occupied`.
///
/// `occupied` may be unsorted, overlapping itself, or hang outside
/// `working` — all handled. Output is sorted, disjoint, and within
/// `working`.
#[must_use]
pub fn free_gaps(working: Window, occupied: &[Window]) -> Vec<Window> {
    let mut blocked: Vec<Window> = occupied
        .iter()
        .copied()
        .filter_map(|o| clipped(o, working))
        .collect();
    blocked.sort_unstable_by_key(|w| w.start);

    let mut gaps = Vec::new();
    let mut cursor = working.start;
    for blocked_window in blocked {
        if blocked_window.end <= cursor {
            continue; // entirely before the frontier
        }
        if blocked_window.start > cursor {
            gaps.push(Window {
                start: cursor,
                end: blocked_window.start,
            });
        }
        cursor = blocked_window.end;
        if cursor >= working.end {
            return gaps; // frontier reached the end — nothing left
        }
    }
    if cursor < working.end {
        gaps.push(Window {
            start: cursor,
            end: working.end,
        });
    }
    gaps
}

/// Derive the bookable windows for a resource over some period.
///
/// `working_windows` are the resource's localized working bounds for
/// the period (one per open day, already converted from
/// `resource_hours` weekday+TIME rows by the caller). `occupied` is
/// every booked job range and holiday in the period. `earliest_start`
/// is the lead-time floor (now + buffer): gaps that begin earlier are
/// CLIPPED to it, not dropped — a long free afternoon is still
/// bookable from the lead time onward. Gaps shorter than `min_duration`
/// are dropped.
///
/// Output is sorted by start and disjoint.
#[must_use]
pub fn bookable_windows(
    working_windows: &[Window],
    occupied: &[Window],
    earliest_start: DateTime<Utc>,
    min_duration: Duration,
) -> Vec<Window> {
    let mut working: Vec<Window> = working_windows.to_vec();
    working.sort_unstable_by_key(|w| w.start);

    let mut out = Vec::new();
    for day in working {
        for gap in free_gaps(day, occupied) {
            let start = gap.start.max(earliest_start);
            if gap.end > start && gap.end - start >= min_duration {
                out.push(Window {
                    start,
                    end: gap.end,
                });
            }
        }
    }
    out
}

/// Full pre-insert check for a proposed booking. The exclusion
/// constraint re-arbitrates at commit; this exists for good errors.
///
/// # Errors
///
/// The first failing check, in order: [`BookingError::InvalidWindow`],
/// [`BookingError::OutsideWorkingHours`], [`BookingError::BeforeLeadTime`],
/// [`BookingError::TooShort`], [`BookingError::ConflictsExistingBooking`].
pub fn validate_booking(
    proposed: Window,
    working_windows: &[Window],
    occupied: &[Window],
    earliest_start: DateTime<Utc>,
    min_duration: Duration,
) -> Result<(), BookingError> {
    if proposed.end <= proposed.start {
        return Err(BookingError::InvalidWindow);
    }
    if !working_windows.iter().any(|day| day.contains(proposed)) {
        return Err(BookingError::OutsideWorkingHours);
    }
    if proposed.start < earliest_start {
        return Err(BookingError::BeforeLeadTime);
    }
    if proposed.duration() < min_duration {
        return Err(BookingError::TooShort);
    }
    if occupied.iter().any(|blocked| proposed.overlaps(*blocked)) {
        return Err(BookingError::ConflictsExistingBooking);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// 2026-10-12 is a Monday; `h` builds UTC hours offset from midnight.
    fn at(day: u32, h: u32, m: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, day, h, m, 0).unwrap()
    }

    fn w(start: DateTime<Utc>, end: DateTime<Utc>) -> Window {
        Window::new(start, end).expect("valid window in tests")
    }

    const MIN_JOB: Duration = Duration::hours(2);

    #[test]
    fn touching_intervals_do_not_overlap() {
        // Half-open [8,12) and [12,17): back-to-back bookings are fine.
        let morning = w(at(12, 8, 0), at(12, 12, 0));
        let afternoon = w(at(12, 12, 0), at(12, 17, 0));
        assert!(!morning.overlaps(afternoon));
        assert!(morning.overlaps(w(at(12, 11, 59), at(12, 13, 0))));
    }

    #[test]
    fn zero_length_windows_are_invalid() {
        assert_eq!(
            Window::new(at(12, 8, 0), at(12, 8, 0)),
            Err(BookingError::InvalidWindow)
        );
    }

    #[test]
    fn free_gaps_unbooked_is_the_whole_day() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        assert_eq!(free_gaps(day, &[]), vec![day]);
    }

    #[test]
    fn free_gaps_split_around_one_booking() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let job = w(at(12, 11, 0), at(12, 14, 0));
        assert_eq!(
            free_gaps(day, &[job]),
            vec![
                w(at(12, 8, 0), at(12, 11, 0)),
                w(at(12, 14, 0), at(12, 17, 0)),
            ]
        );
    }

    #[test]
    fn free_gaps_handle_unsorted_overlapping_and_out_of_range() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let bookings = [
            w(at(12, 13, 0), at(12, 15, 0)), // later
            w(at(12, 7, 0), at(12, 9, 30)),  // hangs before the day
            w(at(12, 14, 0), at(12, 16, 0)), // overlaps the first
        ];
        // Union of blocks: [7:00,9:30) and [13:00,16:00).
        assert_eq!(
            free_gaps(day, &bookings),
            vec![
                w(at(12, 9, 30), at(12, 13, 0)),
                w(at(12, 16, 0), at(12, 17, 0)),
            ]
        );
    }

    #[test]
    fn fully_booked_day_yields_nothing() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let job = w(at(12, 6, 0), at(12, 18, 0));
        assert!(free_gaps(day, &[job]).is_empty());
    }

    #[test]
    fn bookable_windows_clip_to_lead_time_instead_of_dropping() {
        // Day 8:00-17:00; lead time pushes earliest start to 10:00. The
        // morning gap is long enough to survive clipping — a shorter
        // one would be dropped by min_duration instead.
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let earliest = at(12, 10, 0);
        let out = bookable_windows(&[day], &[], earliest, MIN_JOB);
        assert_eq!(out, vec![w(at(12, 10, 0), at(12, 17, 0))]);
    }

    #[test]
    fn bookable_windows_drop_gaps_shorter_than_min_duration() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let job = w(at(12, 9, 0), at(12, 16, 0)); // leaves 1h gaps
        let out = bookable_windows(&[day], &[job], at(12, 0, 0), MIN_JOB);
        assert!(out.is_empty());
    }

    #[test]
    fn bookable_windows_across_days_are_sorted_and_disjoint() {
        let monday = w(at(12, 8, 0), at(12, 12, 0));
        let tuesday = w(at(13, 9, 0), at(13, 17, 0));
        let job = w(at(13, 13, 0), at(13, 15, 0)); // Tuesday afternoon block
        let out = bookable_windows(&[tuesday, monday], &[job], at(12, 0, 0), MIN_JOB);
        assert_eq!(
            out,
            vec![
                w(at(12, 8, 0), at(12, 12, 0)),
                w(at(13, 9, 0), at(13, 13, 0)),
                w(at(13, 15, 0), at(13, 17, 0)),
            ]
        );
    }

    #[test]
    fn validate_booking_happy_path_and_error_order() {
        let day = w(at(12, 8, 0), at(12, 17, 0));
        let booked = w(at(12, 11, 0), at(12, 14, 0));
        let earliest = at(12, 9, 0);
        let ok = w(at(12, 14, 30), at(12, 17, 0));
        assert_eq!(
            validate_booking(ok, &[day], &[booked], earliest, MIN_JOB),
            Ok(())
        );

        // Each rejection, in the documented order.
        // InvalidWindow: built directly — `w()` would panic on it.
        assert_eq!(
            validate_booking(
                Window {
                    start: at(12, 10, 0),
                    end: at(12, 10, 0),
                },
                &[day],
                &[booked],
                earliest,
                MIN_JOB
            ),
            Err(BookingError::InvalidWindow)
        );
        assert_eq!(
            validate_booking(
                w(at(12, 18, 0), at(12, 20, 0)),
                &[day],
                &[booked],
                earliest,
                MIN_JOB
            ),
            Err(BookingError::OutsideWorkingHours)
        );
        assert_eq!(
            validate_booking(
                w(at(12, 8, 30), at(12, 11, 0)),
                &[day],
                &[booked],
                earliest,
                MIN_JOB
            ),
            Err(BookingError::BeforeLeadTime)
        );
        assert_eq!(
            validate_booking(
                w(at(12, 15, 0), at(12, 16, 0)),
                &[day],
                &[booked],
                earliest,
                MIN_JOB
            ),
            Err(BookingError::TooShort)
        );
        assert_eq!(
            validate_booking(
                w(at(12, 13, 0), at(12, 15, 0)),
                &[day],
                &[booked],
                earliest,
                MIN_JOB
            ),
            Err(BookingError::ConflictsExistingBooking)
        );
    }

    #[test]
    fn spanned_booking_across_two_working_windows_is_rejected() {
        // 8:00-12:00 and 13:00-17:00 (lunch break): a 11:00-14:00 job
        // is inside NEITHER single window — it must not book.
        let morning = w(at(12, 8, 0), at(12, 12, 0));
        let afternoon = w(at(12, 13, 0), at(12, 17, 0));
        let spanning = w(at(12, 11, 0), at(12, 14, 0));
        assert_eq!(
            validate_booking(spanning, &[morning, afternoon], &[], at(12, 0, 0), MIN_JOB),
            Err(BookingError::OutsideWorkingHours)
        );
    }
}
