//! Golden tests: pooled container economics from the Keel plan
//! (Section 7.3) and the MOQ-split fractional ownership example.

use keel_pools::{BatchShare, Pool, PoolError, PoolMember, allocate_landed};

/// Six merchants, 24 CBM in one 20 ft (33 CBM usable), container
/// all-in $2,525: freight $1,650 + origin $450 + entry $190 +
/// insurance $60 + haulage $175. Admin $75/merchant.
fn six_member_pool() -> Pool {
    Pool {
        capacity_cbm_milli: 33_000,
        shared_cost_minor: 252_500,
        admin_fee_minor: 7_500,
        members: vec![
            member_with_cbm("A", 6_000),  // 6 CBM
            member_with_cbm("B", 8_000),  // 8 CBM
            member_with_cbm("C", 10_000), // 10 CBM = 24 total
        ],
    }
}

fn member_with_cbm(id: &str, cbm_milli: u64) -> PoolMember {
    PoolMember {
        merchant_id: id.to_string(),
        units: 0,
        cbm_milli,
        weight_g: 0,
    }
}

#[test]
fn pooled_container_split_exact_and_admin() {
    let pool = six_member_pool();
    pool.validate().unwrap();
    let shares = pool.allocate().unwrap();
    assert_eq!(shares.len(), 3);

    // Exact allocation: no drift, sum equals the shared cost.
    let total: u64 = shares.iter().map(|s| s.allocated_shared_minor).sum();
    assert_eq!(total, 252_500);

    // CBM shares: 6/24 = 63,125 exact, 8/24 = 84,166.67, 10/24 =
    // 105,208.33. Largest-remainder assigns the drift cent to B
    // (remainder .67): 63,125 + 84,167 + 105,208 = 252,500 exactly.
    let a = shares.iter().find(|s| s.merchant_id == "A").unwrap();
    let b = shares.iter().find(|s| s.merchant_id == "B").unwrap();
    let c = shares.iter().find(|s| s.merchant_id == "C").unwrap();
    assert_eq!(a.allocated_shared_minor, 63_125);
    assert_eq!(b.allocated_shared_minor, 84_167);
    assert_eq!(c.allocated_shared_minor, 105_208);
    assert_eq!(
        total,
        a.allocated_shared_minor + b.allocated_shared_minor + c.allocated_shared_minor
    );
    assert_eq!(a.total_minor, a.allocated_shared_minor + 7_500);
}

#[test]
fn over_capacity_rejected() {
    let mut pool = six_member_pool();
    pool.members[2].cbm_milli = 30_000; // 6+8+30 = 44 > 33
    assert!(matches!(pool.validate(), Err(PoolError::OverCapacity)));
}

#[test]
fn duplicate_merchant_rejected() {
    let mut pool = six_member_pool();
    pool.members[1].merchant_id = pool.members[0].merchant_id.clone();
    assert!(matches!(
        pool.validate(),
        Err(PoolError::DuplicateMerchant(_))
    ));
}

#[test]
fn zero_member_rejected() {
    let mut pool = six_member_pool();
    pool.members[0].units = 0;
    pool.members[0].cbm_milli = 0;
    pool.members[0].weight_g = 0;
    assert!(matches!(pool.validate(), Err(PoolError::ZeroMember)));
}

fn share(merchant_id: &str, units: u64, goods_minor: u64) -> (BatchShare, u64) {
    (
        BatchShare {
            merchant_id: merchant_id.to_string(),
            batch_id: "B-001".to_string(),
            units,
        },
        goods_minor,
    )
}

#[test]
fn moq_split_duty_fully_allocated() {
    // Speaker, MOQ 1,200: A(400) / B(300) / C(500) -> one PO, three
    // BatchShares. Duty $29,140 over $144,000 goods allocated pro-rata.
    let shares = vec![
        share("A", 400, 48_000),
        share("B", 300, 36_000),
        share("C", 500, 60_000),
    ];
    let landed = allocate_landed(29_140, &shares, &[]);
    let total_duty: u64 = landed.iter().map(|l| l.duty_minor).sum();
    assert_eq!(total_duty, 29_140);
    let a = &landed[0];
    assert_eq!(a.duty_minor, 29_140 * 48_000 / 144_000); // 9,713
    assert_eq!(a.goods_minor, 48_000);
}

#[test]
fn container_costs_land_per_share() {
    let shares = vec![
        share("A", 400, 48_000),
        share("B", 300, 36_000),
        share("C", 500, 60_000),
    ];
    let container = vec![
        ("A".to_string(), 63_125u64),
        ("B".to_string(), 84_167u64),
        ("C".to_string(), 105_208u64),
    ];
    let landed = allocate_landed(29_140, &shares, &container);
    let a = &landed[0];
    // A: goods 48,000 + duty 9,713 + container 63,125 = 120,838.
    assert_eq!(a.container_minor, 63_125);
    assert_eq!(a.total_minor, 48_000 + 9_713 + 63_125);
}

#[test]
fn per_unit_is_floored_not_zero_for_small_shares() {
    let shares = vec![share("Tiny", 1, 100)];
    let landed = allocate_landed(0, &shares, &[]);
    assert_eq!(landed[0].landed_per_unit_minor, 100); // 100c / 1 unit
}
