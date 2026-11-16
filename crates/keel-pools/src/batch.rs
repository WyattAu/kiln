//! Fractional batch ownership + FIFO landed-cost allocation (K3).
//!
//! Goods in a pooled import batch are merchant property from vessel
//! departure (`BatchShare` - Keel plan Section 10.2 title-transfer
//! firewall). Shared costs allocated in `allocation.rs` roll into
//! each share's landed cost on top of its FOB + duty.

use serde::{Deserialize, Serialize};

/// Fractional title to a physical import batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchShare {
    /// Merchant identifier (opaque to this crate).
    pub merchant_id: String,
    /// Batch identifier (one arrival = one batch).
    pub batch_id: String,
    /// Units of title.
    pub units: u64,
}

/// Per-merchant landed cost for a batch share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareLandedCost {
    /// Merchant identifier.
    pub merchant_id: String,
    /// Units of fractional title.
    pub units: u64,
    /// Goods cost (FOB share), minor units.
    pub goods_minor: u64,
    /// Allocated duty (pro-rata by goods value), minor units.
    pub duty_minor: u64,
    /// Allocated container-side costs (`CBM` share + admin), minor units.
    pub container_minor: u64,
    /// Total landed for this share, minor units.
    pub total_minor: u64,
    /// Landed cost per unit of title, minor units (floored).
    pub landed_per_unit_minor: u64,
}

/// Allocate batch-level costs across shares.
///
/// Duty is allocated pro-rata by each share's goods value (duty scales
/// with what was declared); container-side costs are already `CBM`-
/// weighted from `allocation.rs`. Everything integer, floored.
///
/// `duty_minor` is the batch duty total; `shares` carry the
/// per-merchant goods split (the caller computes FOB per share from
/// its own PO lines). Duty allocates pro-rata by goods with
/// largest-remainder correction.
///
/// # Panics
/// Never - division guards against a zero goods total.
#[must_use]
pub fn allocate_landed(
    batch_duty_minor: u64,
    shares: &[(BatchShare, u64)],
    container_minor_per_share: &[(String, u64)],
) -> Vec<ShareLandedCost> {
    let goods_total: u64 = shares.iter().map(|(_, goods)| *goods).sum();

    // Duty pro-rata by goods value with largest-remainder correction:
    // the per-share allocations must sum to the batch duty EXACTLY.
    // A ledger that loses a cent is a ledger that doesn't reconcile.
    let raw_duty: Vec<(usize, u128, u128)> = shares
        .iter()
        .enumerate()
        .map(|(i, (_, goods))| {
            let product = u128::from(*goods) * u128::from(batch_duty_minor);
            (
                i,
                product / u128::from(goods_total.max(1)),
                product % u128::from(goods_total.max(1)),
            )
        })
        .collect();
    let mut duty_alloc: Vec<u64> = raw_duty
        .iter()
        .map(|(_, q, _)| u64::try_from(*q).unwrap_or(u64::MAX))
        .collect();
    let duty_sum: u128 = duty_alloc.iter().map(|v| u128::from(*v)).sum();
    let mut duty_deficit = u128::from(batch_duty_minor).saturating_sub(duty_sum);
    let mut duty_order: Vec<usize> = (0..raw_duty.len()).collect();
    duty_order.sort_by(|&a, &b| raw_duty[b].2.cmp(&raw_duty[a].2).then(a.cmp(&b)));
    let mut duty_cursor = 0usize;
    while duty_deficit > 0 {
        let i = duty_order[duty_cursor % duty_order.len()];
        duty_alloc[i] += 1;
        duty_deficit -= 1;
        duty_cursor += 1;
    }

    let mut out = Vec::with_capacity(shares.len());
    for (i, (share, goods)) in shares.iter().enumerate() {
        let duty = duty_alloc[i];
        let container = container_minor_per_share
            .iter()
            .find(|(id, _)| *id == share.merchant_id)
            .map_or(0u64, |(_, v)| *v);
        let total = *goods + duty + container;
        out.push(ShareLandedCost {
            merchant_id: share.merchant_id.clone(),
            units: share.units,
            goods_minor: *goods,
            duty_minor: duty,
            container_minor: container,
            total_minor: total,
            landed_per_unit_minor: total / share.units.max(1),
        });
    }
    out
}
