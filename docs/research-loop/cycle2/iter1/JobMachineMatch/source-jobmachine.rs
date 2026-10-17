//! Control experiment for the hax trial: a *fully local* engine type.
//!
//! `JobStatus` is copied verbatim from
//! `crates/ops-service/src/job.rs` (the trade-services CAS lifecycle).
//! Unlike `Amounted<C>`, every type it touches — the enum, `&'static str`,
//! `&'static [Self]` — is engine-owned, so charon has no foreign types to
//! stub. This file exists to answer one question: does the Lean backend
//! extract engine state-machine logic that the money extraction lost?
//!
//! The `Job` row struct and its UUID/String fields are deliberately
//! omitted: they add foreign types without adding transition logic.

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
    /// The status as stored in the `status` column.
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
            Self::Cancelled => &[
                Self::Accepted,
                Self::Scheduled,
                Self::AwaitingMaterials,
                Self::InProgress,
                Self::Completed,
            ],
        }
    }

    /// Is `from → self` a legal CAS edge? Match-based — the implementation
    /// as landed in `crates/ops-service/src/job.rs` (iteration 19/20 of
    /// docs/RESEARCH_LOOP.md). Iteration 19 claimed this shape extracts
    /// as decidable Lean while the slice form did not; this run is the
    /// check of that claim.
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

    /// Apply a transition, or reject it. This is the pure core of the
    /// repository's `UPDATE … WHERE status = ANY($1)` guard, and the
    /// function a Lean proof would want to reason about.
    pub fn transition(self, to: Self) -> Option<Self> {
        if to.accepts_transition_from(self) {
            Some(to)
        } else {
            None
        }
    }
}

/// Every status, in lifecycle order — the universe the guards range over.
pub const ALL_STATUSES: [JobStatus; 8] = [
    JobStatus::Accepted,
    JobStatus::Scheduled,
    JobStatus::AwaitingMaterials,
    JobStatus::InProgress,
    JobStatus::Completed,
    JobStatus::Invoiced,
    JobStatus::Closed,
    JobStatus::Cancelled,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_is_legal() {
        let path = [
            JobStatus::Accepted,
            JobStatus::Scheduled,
            JobStatus::InProgress,
            JobStatus::Completed,
            JobStatus::Invoiced,
            JobStatus::Closed,
        ];
        for pair in path.windows(2) {
            assert_eq!(
                pair[0].transition(pair[1]),
                Some(pair[1]),
                "{} → {} must be legal",
                pair[0].as_str(),
                pair[1].as_str()
            );
        }
    }

    #[test]
    fn invoiced_only_exits_to_closed() {
        for to in ALL_STATUSES {
            let expected = to == JobStatus::Closed;
            assert_eq!(
                JobStatus::Invoiced.transition(to).is_some(),
                expected,
                "invoiced → {} legality",
                to.as_str()
            );
        }
    }

    #[test]
    fn terminal_states_have_no_successors() {
        for from in [JobStatus::Closed, JobStatus::Cancelled] {
            assert!(from.is_terminal());
            for to in ALL_STATUSES {
                assert_eq!(from.transition(to), None);
            }
        }
    }

    #[test]
    fn no_transition_targets_accepted() {
        for from in ALL_STATUSES {
            assert_eq!(from.transition(JobStatus::Accepted), None);
        }
    }

    #[test]
    fn awaiting_materials_resumes_via_scheduled() {
        assert_eq!(
            JobStatus::AwaitingMaterials.transition(JobStatus::Scheduled),
            Some(JobStatus::Scheduled)
        );
        assert_eq!(
            JobStatus::AwaitingMaterials.transition(JobStatus::InProgress),
            None
        );
    }
}