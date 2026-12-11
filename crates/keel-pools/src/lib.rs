//! # keel-pools
//!
//! K3 pooled-MOQ container economics: shared-cost allocation across
//! merchants (`CBM` share, largest-remainder exact), fractional batch
//! ownership (`batch::BatchShare`), and FIFO landed-cost per share.
//!
//! Money discipline: integer minor units throughout; the allocation
//! sum always equals the shared cost exactly (largest-remainder
//! correction). See `allocation.rs`.
// doc_markdown is too pedantic for domain jargon (CBM, HS codes,
// trade-remedy names); field docs are still written by hand.
#![allow(clippy::doc_markdown)]
pub mod allocation;
pub mod batch;

pub use allocation::{AllocatedShare, Pool, PoolError, PoolMember};
pub use batch::{BatchShare, ShareLandedCost, allocate_landed};
