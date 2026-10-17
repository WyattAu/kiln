//! Property mirrors of `Omni/Stock.lean`.
//!
//! The spec models stock as `List Nat` — a list of batch quantities in
//! drain order — with a recursive `take` that drains head-first. The engine
//! realises the same shape in SQL: batches selected `ORDER BY expiry_date
//! ASC NULLS LAST, created_at ASC … FOR UPDATE`, a `total < needed`
//! refusal, then a loop taking `min(batch_available, remaining)` per batch.
//!
//! This file is the spec's `take` as a Rust reference implementation,
//! property-tested against the spec's five theorems over arbitrary inputs —
//! research loop iteration 26 (2026-10-17). The SQL loop is *asserted*
//! equivalent to this mirror by the live suites; what cannot be asserted
//! there is pinned here: the shape the SQL must implement.
//!
//! One deliberate divergence, recorded in the spec: the engine's batch
//! order is expiry-first (**FEFO**), so the list handed to `take` is sorted
//! by expiry, and the spec's positional FIFO describes behaviour *after
//! that sort*. The batch list's `Nat` entries are also unbounded in the
//! spec and `i32` in the engine (`remaining_quantity`).

use proptest::prelude::*;

/// The spec's `total`: sum of batch quantities.
fn total(stock: &[i32]) -> i64 {
    stock.iter().map(|&q| i64::from(q)).sum()
}

/// The spec's `take`, verbatim: drain head-first, refuse when the total is
/// short, leave a `0` behind for exhausted batches.
fn take(stock: &[i32], n: i64) -> Option<Vec<i32>> {
    match (stock, n) {
        ([], 0) => Some(vec![]),
        ([], _) => None,
        ([head, rest @ ..], _) => {
            if i64::from(*head) >= n {
                let mut out = Vec::with_capacity(stock.len());
                out.push(*head - i32::try_from(n).ok()?);
                out.extend_from_slice(rest);
                Some(out)
            } else {
                let after = take(rest, n - i64::from(*head))?;
                let mut out = Vec::with_capacity(stock.len());
                out.push(0);
                out.extend(after);
                Some(out)
            }
        }
    }
}

proptest! {
    /// `take_le_total`: an accepted take never takes more than exists.
    #[test]
    fn take_le_total(batches in proptest::collection::vec(0i32..1_000, 0..8), n in 0i64..8_000) {
        let Some(after) = take(&batches, n) else { return Ok(()) };
        prop_assert!(n <= total(&batches));
        prop_assert_eq!(i64::try_from(after.len()).unwrap(), i64::try_from(batches.len()).unwrap());
    }

    /// `take_conserves`: stock is moved, never created or destroyed —
    /// `total before = total after + n` for every accepted take.
    #[test]
    fn take_conserves(batches in proptest::collection::vec(0i32..1_000, 0..8), n in 0i64..8_000) {
        let Some(after) = take(&batches, n) else { return Ok(()) };
        prop_assert_eq!(total(&batches), total(&after) + n);
    }

    /// `take_none_when_insufficient`: a request beyond the total is
    /// refused outright — the buyer is told no, not partially shipped.
    #[test]
    fn take_none_when_insufficient(batches in proptest::collection::vec(0i32..1_000, 0..8), over in 1i64..8_000) {
        let n = total(&batches) + over;
        prop_assert!(take(&batches, n).is_none());
    }

    /// `take_zero`: a zero request is a no-op success through the same
    /// total function — there is no special case to diverge.
    #[test]
    fn take_zero(batches in proptest::collection::vec(0i32..1_000, 0..8)) {
        let expected = batches.clone();
        prop_assert_eq!(take(&batches, 0), Some(expected));
    }

    /// `fifo_head_covers`: when the head batch alone covers the request,
    /// exactly the head is decremented and the tail is untouched.
    #[test]
    fn fifo_head_covers(head in 0i32..1_000, rest in proptest::collection::vec(0i32..1_000, 0..7), n in 0i64..1_000) {
        let n = n.min(i64::from(head));
        let expected: Vec<i32> = std::iter::once(head - i32::try_from(n).unwrap())
            .chain(rest.iter().copied())
            .collect();
        prop_assert_eq!(take(&[head], n).map(|mut one| { one.extend(&rest); one }), Some(expected.clone()));
        let mut stock = vec![head];
        stock.extend(&rest);
        prop_assert_eq!(take(&stock, n), Some(expected));
    }

    /// The engine's loop shape, mirrored: repeated `min(batch, remaining)`
    /// drains equals the recursive `take`. This is the property that says
    /// the SQL loop and the spec compute the same function.
    #[test]
    fn engine_loop_matches_spec_take(batches in proptest::collection::vec(1i32..1_000, 1..8), n in 0i64..8_000) {
        // The engine refuses up front when the total is short.
        if total(&batches) < n {
            prop_assert!(take(&batches, n).is_none());
            return Ok(());
        }
        let mut remaining = n;
        let mut after = batches.clone();
        for q in &mut after {
            if remaining == 0 {
                break;
            }
            let t = (*q).min(i32::try_from(remaining).unwrap_or(i32::MAX));
            *q -= t;
            remaining -= i64::from(t);
        }
        prop_assert_eq!(remaining, 0);
        prop_assert_eq!(Some(after), take(&batches, n));
    }
}
