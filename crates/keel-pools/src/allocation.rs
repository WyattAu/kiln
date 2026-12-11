//! Container-cost allocation (K3 core arithmetic).
//!
//! Pooled container economics from the Keel plan (Section 7.3): N
//! merchants share one container; every shared cost is allocated by
//! each merchant's share of the container, plus a flat per-merchant
//! admin fee. Integer minor units throughout; allocation shares are
//! basis points of the pool total so the sum of allocations always
//! equals the cost exactly (largest-remainder for the rounding drift
//! is applied to the largest share).

use serde::{Deserialize, Serialize};

/// One merchant's participation in a pooled container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PoolMember {
    /// Merchant identifier (opaque to this crate).
    pub merchant_id: String,
    /// Units the merchant takes from the pool.
    pub units: u64,
    /// The merchant's volume share of the container, in milli-`CBM`
    /// (24 `CBM` = 24_000). The sum across members must not exceed the
    /// container's usable capacity.
    pub cbm_milli: u64,
    /// The merchant's weight share, in grams (fallback basis).
    pub weight_g: u64,
}

/// A pooled container: members + fully loaded shared cost.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pool {
    /// Usable capacity in milli-`CBM` (20 ft ~= 33_000).
    pub capacity_cbm_milli: u64,
    /// Shared costs loaded onto the container (freight + origin +
    /// entry + insurance + haulage), minor units.
    pub shared_cost_minor: u64,
    /// Flat per-merchant admin fee, minor units.
    pub admin_fee_minor: u64,
    /// The merchants sharing this container.
    pub members: Vec<PoolMember>,
}

/// Validation failures for a pooled container.
#[derive(Debug, thiserror::Error)]
pub enum PoolError {
    /// The pool has no members.
    #[error("pool has no members")]
    NoMembers,
    /// Member volume exceeds container capacity.
    #[error("member CBM exceeds container capacity")]
    OverCapacity,
    /// Duplicate merchant identifier.
    #[error("duplicate merchant id: {0}")]
    DuplicateMerchant(String),
    /// A member has no units, volume, or weight.
    #[error("a member has zero units, zero CBM, and zero weight")]
    ZeroMember,
}

/// One merchant's allocated share of the pooled container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatedShare {
    /// Merchant identifier.
    pub merchant_id: String,
    /// Units the merchant takes from the pool.
    pub units: u64,
    /// Allocated container cost (`CBM`-weighted share, largest-remainder
    /// corrected), minor units.
    pub allocated_shared_minor: u64,
    /// Flat admin fee.
    pub admin_fee_minor: u64,
    /// Total container-side cost for this merchant.
    pub total_minor: u64,
    /// The merchant's share of the container in basis points.
    pub share_bp: u64,
}

impl Pool {
    /// Validate the pool before allocation.
    ///
    /// # Errors
    /// No members, capacity exceeded, duplicate merchant ids, or a
    /// zero member (no units, no `CBM`, no weight).
    pub fn validate(&self) -> Result<(), PoolError> {
        if self.members.is_empty() {
            return Err(PoolError::NoMembers);
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut cbm_total = 0u64;
        for m in &self.members {
            if !seen.insert(m.merchant_id.as_str()) {
                return Err(PoolError::DuplicateMerchant(m.merchant_id.clone()));
            }
            if m.units == 0 && m.cbm_milli == 0 && m.weight_g == 0 {
                return Err(PoolError::ZeroMember);
            }
            cbm_total += m.cbm_milli;
        }
        if cbm_total > self.capacity_cbm_milli {
            return Err(PoolError::OverCapacity);
        }
        Ok(())
    }

    /// Total `CBM` across members, in milli-CBM.
    #[must_use]
    pub fn total_cbm_milli(&self) -> u64 {
        self.members.iter().map(|m| m.cbm_milli).sum()
    }

    /// Allocate the shared container cost by `CBM` share (largest
    /// remainder: the total of allocations equals the cost exactly,
    /// rounding drift assigned to the largest share), plus the flat
    /// admin fee per member.
    ///
    /// # Errors
    /// Propagates [`Pool::validate`] failures.
    pub fn allocate(&self) -> Result<Vec<AllocatedShare>, PoolError> {
        self.validate()?;
        let total_cbm = self.total_cbm_milli().max(1);
        let mut raw: Vec<(usize, u128)> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let share = u128::from(m.cbm_milli) * u128::from(self.shared_cost_minor);
                (i, share / u128::from(total_cbm))
            })
            .collect();

        // Largest-remainder correction: distribute the rounding deficit
        // (0..=members) one minor unit at a time to the largest remainders.
        let allocated: u128 = raw.iter().map(|(_, v)| *v).sum();
        let target = u128::from(self.shared_cost_minor);
        let mut deficit = target.saturating_sub(allocated);
        let order: Vec<usize> = {
            let mut idx: Vec<usize> = (0..raw.len()).collect();
            idx.sort_by(|&a, &b| {
                let rem_a = u128::from(self.members[a].cbm_milli)
                    * u128::from(self.shared_cost_minor)
                    % u128::from(total_cbm);
                let rem_b = u128::from(self.members[b].cbm_milli)
                    * u128::from(self.shared_cost_minor)
                    % u128::from(total_cbm);
                rem_b.cmp(&rem_a).then(a.cmp(&b))
            });
            idx
        };
        let mut cursor = 0usize;
        while deficit > 0 {
            let i = order[cursor % order.len()];
            raw[i].1 += 1;
            deficit -= 1;
            cursor += 1;
        }

        let members_and_alloc = self.members.iter().zip(raw.iter().map(|(_, v)| *v));
        let shares: Vec<AllocatedShare> = members_and_alloc
            .map(|(m, allocated_shared)| {
                let allocated_shared = u64::try_from(allocated_shared).unwrap_or(u64::MAX);
                AllocatedShare {
                    merchant_id: m.merchant_id.clone(),
                    units: m.units,
                    allocated_shared_minor: allocated_shared,
                    admin_fee_minor: self.admin_fee_minor,
                    total_minor: allocated_shared.saturating_add(self.admin_fee_minor),
                    share_bp: if self.shared_cost_minor == 0 {
                        0
                    } else {
                        u64::try_from(u128::from(m.cbm_milli) * 10_000 / u128::from(total_cbm))
                            .unwrap_or(u64::MAX)
                    },
                }
            })
            .collect();
        Ok(shares)
    }
}
