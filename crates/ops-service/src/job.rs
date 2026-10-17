//! Job (work-order) state machine.
//!
//! A job is the unit of work between quote acceptance and invoice: a
//! crew, a time window, materials, and a billing arrangement. The
//! lifecycle has a fork — a scheduled job can be paused for materials
//! (`AwaitingMaterials`) and resume — and cancellation is reachable
//! from every non-terminal state, so unlike `ops-dispatch`'s linear
//! assignment chain the CAS `WHERE` clause is `status = ANY(predecessors)`
//! rather than a single value.
//!
//! Transitions are claimed with compare-and-set SQL (see
//! [`crate::schema::transition_job`]) — the same discipline as the
//! payment pipeline's `mark_paid_if_unpaid`: exactly one racing caller
//! performs each transition, and losers see zero rows affected.

use uuid::Uuid;

/// Lifecycle of a trade-services job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobStatus {
    /// Quote accepted (or booking created); awaiting scheduling.
    Accepted,
    /// Crew + window booked; materials reserved if procurement is
    /// `at_booking`.
    Scheduled,
    /// Bespoke materials on order (`post_survey` procurement); the
    /// booked window is still held by the resource.
    AwaitingMaterials,
    /// Work on site.
    InProgress,
    /// Work finished; variations priced; ready to invoice.
    Completed,
    /// Invoice issued; awaiting settlement (deposit already taken when
    /// the brand's billing policy is `deposit_balance`).
    Invoiced,
    /// Paid and archived. Terminal.
    Closed,
    /// Cancelled before completion. Terminal.
    Cancelled,
}

impl JobStatus {
    /// The status as stored in the `status` column (and the SQL CHECK
    /// set in [`crate::schema`] — kept in lockstep by a test).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Scheduled => "scheduled",
            Self::AwaitingMaterials => "awaiting_materials",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Invoiced => "invoiced",
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the terminal side of the lifecycle has been reached (no
    /// further transitions; reminder/booking sweeps skip these).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Closed | Self::Cancelled)
    }

    /// The valid source statuses for a CAS transition INTO this status
    /// (the `status = ANY($1)` clause). Empty for the initial status —
    /// there is nothing to transition FROM.
    ///
    /// Edges:
    /// - `accepted → scheduled`
    /// - `scheduled ⇄ awaiting_materials` (pause for post-survey
    ///   procurement, resume when materials land)
    /// - `scheduled → in_progress` (the resume path goes through
    ///   `scheduled`, so the fork joins there)
    /// - `in_progress → completed → invoiced → closed`
    /// - `cancelled` from every non-terminal status
    #[must_use]
    pub const fn predecessors(self) -> &'static [Self] {
        match self {
            Self::Accepted => &[],
            Self::Scheduled => &[Self::Accepted, Self::AwaitingMaterials],
            Self::AwaitingMaterials | Self::InProgress => &[Self::Scheduled],
            Self::Completed => &[Self::InProgress],
            Self::Invoiced => &[Self::Completed],
            Self::Closed => &[Self::Invoiced],
            // Cancellation is reachable from every pre-invoice status.
            // Once invoiced, money flows are refund territory — the only
            // exit from `invoiced` is `closed`.
            Self::Cancelled => &[
                Self::Accepted,
                Self::Scheduled,
                Self::AwaitingMaterials,
                Self::InProgress,
                Self::Completed,
            ],
        }
    }
    /// Is `from → self` a legal CAS edge?
    ///
    /// Match-based rather than `predecessors().contains(&from)`, and the
    /// two are kept in lockstep by `transition_predicate_matches_sql_array`
    /// below. The reason is the hax audit (`docs/RESEARCH_LOOP.md`, cycle 2
    /// iteration 1): aeneas extracts a `&'static [Self]` lookup as an
    /// unprovable `sorry`, but a `match`-shaped predicate extracts as a
    /// real, decidable Lean function. Edge *logic* is provable; edge
    /// *data* is not. [`Self::predecessors`] stays the source for the SQL
    /// `status = ANY($1)` clause in [`crate::schema`].
    #[must_use]
    pub const fn accepts_transition_from(self, from: Self) -> bool {
        matches!(
            (self, from),
            (Self::Scheduled, Self::Accepted | Self::AwaitingMaterials)
                | (Self::AwaitingMaterials | Self::InProgress, Self::Scheduled)
                | (Self::Completed, Self::InProgress)
                | (Self::Invoiced, Self::Completed)
                | (Self::Closed, Self::Invoiced)
                | (
                    Self::Cancelled,
                    Self::Accepted
                        | Self::Scheduled
                        | Self::AwaitingMaterials
                        | Self::InProgress
                        | Self::Completed
                )
        )
    }

    /// Apply a transition, or reject it — the pure form of the
    /// repository's `UPDATE … WHERE status = ANY($1)` guard.
    ///
    /// [`None`] means the CAS would match no rows. Callers that already
    /// issued the `UPDATE` treat `rows_affected == 0` as the same
    /// rejection; this function exists so the decision can be made (and
    /// proved) without a database round-trip.
    #[must_use]
    pub const fn transition(self, to: Self) -> Option<Self> {
        if to.accepts_transition_from(self) {
            Some(to)
        } else {
            None
        }
    }
}

/// A trade-services job row (the billing + scheduling unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Job id (UUID v7, minted by the caller).
    pub id: Uuid,
    /// Human reference, e.g. `JOB-2026-000042`.
    pub job_number: String,
    /// The accepted quote, when the job originated from one (admin
    /// bookings may be direct).
    pub quote_id: Option<Uuid>,
    /// The customer.
    pub user_id: Option<Uuid>,
    /// Assigned crew/individual/vehicle, once scheduled.
    pub resource_id: Option<Uuid>,
    /// Current status.
    pub status: JobStatus,
    /// Booked window start (`None` until scheduled).
    pub starts_at: Option<String>,
    /// Booked window end.
    pub ends_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [JobStatus; 8] = [
        JobStatus::Accepted,
        JobStatus::Scheduled,
        JobStatus::AwaitingMaterials,
        JobStatus::InProgress,
        JobStatus::Completed,
        JobStatus::Invoiced,
        JobStatus::Closed,
        JobStatus::Cancelled,
    ];

    #[test]
    fn initial_status_has_no_predecessors() {
        assert!(JobStatus::Accepted.predecessors().is_empty());
    }

    #[test]
    fn every_non_initial_status_has_predecessors() {
        for status in ALL {
            if status == JobStatus::Accepted {
                continue;
            }
            assert!(
                !status.predecessors().is_empty(),
                "{status:?} must have a CAS predecessor set"
            );
        }
    }

    #[test]
    fn canonical_spine_is_intact() {
        // The happy path must be a single walk: accepted → scheduled →
        // in_progress → completed → invoiced → closed.
        let spine = [
            JobStatus::Scheduled,
            JobStatus::InProgress,
            JobStatus::Completed,
            JobStatus::Invoiced,
            JobStatus::Closed,
        ];
        let mut current = JobStatus::Accepted;
        for next in spine {
            assert!(
                current.predecessors().is_empty() || next.predecessors().contains(&current),
                "{current:?} must be a valid source for {next:?}"
            );
            current = next;
        }
        assert!(current.is_terminal());
    }

    #[test]
    fn materials_pause_resumes_through_scheduled() {
        // scheduled → awaiting_materials → scheduled (resume) is legal;
        // awaiting_materials → in_progress is NOT (the fork joins at
        // scheduled, keeping every edge's source set honest).
        assert!(
            JobStatus::Scheduled
                .predecessors()
                .contains(&JobStatus::AwaitingMaterials)
        );
        assert!(
            !JobStatus::InProgress
                .predecessors()
                .contains(&JobStatus::AwaitingMaterials)
        );
    }

    #[test]
    fn cancellation_reaches_every_pre_invoice_status() {
        // Cancellable = non-terminal AND not yet invoiced (post-invoice
        // money flows are refunds, not cancellations).
        for status in ALL {
            let cancellable = JobStatus::Cancelled.predecessors().contains(&status);
            assert_eq!(
                cancellable,
                !status.is_terminal() && status != JobStatus::Invoiced,
                "cancellation reachability wrong for {status:?}"
            );
        }
    }

    #[test]
    fn transition_predicate_matches_sql_array() {
        // The match-based `accepts_transition_from` (provable) and the
        // slice-based `predecessors` (which feeds `status = ANY($1)`)
        // must agree on all 64 pairs — see the hax audit in
        // docs/RESEARCH_LOOP.md, cycle 2 iteration 1.
        for to in ALL {
            for from in ALL {
                assert_eq!(
                    to.accepts_transition_from(from),
                    to.predecessors().contains(&from),
                    "predicate disagrees with predecessors for {from:?} → {to:?}"
                );
            }
        }
    }

    #[test]
    fn transition_is_exactly_the_predicate() {
        for from in ALL {
            for to in ALL {
                assert_eq!(
                    from.transition(to),
                    if to.accepts_transition_from(from) {
                        Some(to)
                    } else {
                        None
                    },
                    "transition disagrees with predicate for {from:?} → {to:?}"
                );
            }
        }
    }

    #[test]
    fn terminal_statuses_have_no_successors() {
        for from in [JobStatus::Closed, JobStatus::Cancelled] {
            assert!(from.is_terminal());
            for to in ALL {
                assert_eq!(
                    from.transition(to),
                    None,
                    "{from:?} must not transition to {to:?}"
                );
            }
        }
    }

    #[test]
    fn nothing_transitions_into_accepted() {
        // `Accepted` is the initial status: its predecessor set is empty,
        // so every `from → accepted` must be rejected.
        for from in ALL {
            assert_eq!(from.transition(JobStatus::Accepted), None);
        }
    }

    #[test]
    fn terminal_statuses_are_recognised() {
        assert!(JobStatus::Closed.is_terminal());
        assert!(JobStatus::Cancelled.is_terminal());
        for status in ALL {
            assert_eq!(
                status.is_terminal(),
                matches!(status, JobStatus::Closed | JobStatus::Cancelled)
            );
        }
    }

    #[test]
    fn status_strings_match_the_sql_check_set() {
        // The `jobs.status` CHECK constraint in schema.rs enumerates
        // exactly these strings. If this test fails, the Rust enum and
        // the DDL have drifted — fix whichever is wrong, not the test.
        let mut wire: Vec<&str> = ALL.iter().map(|s| s.as_str()).collect();
        wire.sort_unstable();
        assert_eq!(
            wire,
            vec![
                "accepted",
                "awaiting_materials",
                "cancelled",
                "closed",
                "completed",
                "in_progress",
                "invoiced",
                "scheduled",
            ]
        );
    }

    #[test]
    fn status_strings_are_stable_wire_format() {
        assert_eq!(JobStatus::AwaitingMaterials.as_str(), "awaiting_materials");
        assert_eq!(JobStatus::InProgress.as_str(), "in_progress");
    }
}
