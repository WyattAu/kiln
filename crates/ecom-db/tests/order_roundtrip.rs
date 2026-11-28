//! Order round-trip integration test.
//!
//! The order INSERT is the most-edited query in the engine (every wave
//! adds columns) and sqlx offline mode cannot check git-dep queries —
//! a column/param/bind mismatch compiles clean and 500s in production.
//! This test creates real orders through the repo against a live
//! schema and reads them back, so the column list, VALUES, and bind
//! count can never drift again.
//!
//! Marked `#[ignore]` — the `test-integration` CI job runs it with a
//! live Postgres (`--include-ignored`).

use ecom_db::repositories::create_order_input::CreateOrderInput;
use ecom_db::repositories::order_repo::OrderRepo;
use rust_decimal::Decimal;
use sqlx::postgres::PgPoolOptions;

type Line<'a> = ecom_db::repositories::create_order_input::ItemLine<'a>;

/// Fixture order input. Borrowed fields are leaked — the fixture lives
/// for the test's lifetime and `CreateOrderInput` borrows `&'a str`.
/// Line items reference a real variant (the FK is enforced).
fn fixture_input(
    order_number: &str,
    scheduled_for: Option<chrono::DateTime<chrono::Utc>>,
    variant_id: uuid::Uuid,
) -> CreateOrderInput<'static> {
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let lines: Vec<Line<'static>> = vec![(
        variant_id,
        leak("Test Dish".to_string()),
        leak("Regular".to_string()),
        Decimal::new(1250, 2),
        1,
        None,
        serde_json::json!([{"name": "Chips", "price": "2.50"}]),
    )];
    CreateOrderInput {
        order_number: leak(order_number.to_string()),
        email: leak("integration-test@t.local".to_string()),
        first_name: leak("Integration".to_string()),
        last_name: leak("Test".to_string()),
        phone: None,
        notes: None,
        gift_wrap: false,
        gift_message: None,
        subtotal: Decimal::new(1250, 2),
        shipping_cost: Decimal::ZERO,
        total: Decimal::new(1450, 2),
        shipping_insurance: false,
        consent_age: true,
        consent_research: true,
        consent_terms: true,
        consent_ads: false,
        insurance_fee: Decimal::ZERO,
        secure_token: uuid::Uuid::new_v4(),
        shipping_address: None,
        billing_address: None,
        user_id: None,
        apply_credit: false,
        payment_method: leak("counter".to_string()),
        vendor_id: None,
        fulfilment_method: leak("collection".to_string()),
        locker_site_id: None,
        scheduled_for,
        delivery_address: None,
        tip_amount: Decimal::new(200, 2),
        locale: leak("en".to_string()),
        display_currency: leak("GBP".to_string()),
        display_total: Decimal::new(1450, 2),
        fx_rate_locked: Decimal::ONE,
        fx_rate_locked_at: chrono::Utc::now(),
        fx_rate_source: leak("test".to_string()),
        fx_rate_lock_expires_at: chrono::Utc::now() + chrono::Duration::seconds(1800),
        items: Box::leak(lines.into_boxed_slice()),
        applied_promo: None,
        auto_discount: Decimal::ZERO,
        referral_code: None,
        attribution: None,
    }
}

async fn pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .expect("connect to database")
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; test-integration CI runs it via --include-ignored"]
async fn order_create_roundtrip_with_scheduling_and_tip() {
    let pool = pool().await;
    let repo = OrderRepo::new(pool.clone());

    // A real variant id (order_items carries an FK to product_variants).
    let (variant_id,): (uuid::Uuid,) = sqlx::query_as(
        "SELECT id FROM product_variants WHERE is_active = true ORDER BY created_at DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .expect("at least one active product variant must exist");

    // ASAP order with a tip.
    let asap = fixture_input(
        &format!("IT-{}-A", uuid::Uuid::new_v4().simple()),
        None,
        variant_id,
    );
    let (asap_id, _, _) = repo
        .create_order_with_items(&asap)
        .await
        .expect("ASAP order insert must succeed");
    let asap_row = repo
        .find_by_id(asap_id)
        .await
        .expect("read back")
        .expect("order exists");
    assert_eq!(asap_row.tip_amount, Decimal::new(200, 2));
    assert!(asap_row.scheduled_for.is_none());
    assert!(asap_row.scheduled_release_notified_at.is_none());

    // Scheduled order round-trips the fire-at time.
    let fire = chrono::Utc::now() + chrono::Duration::hours(2);
    let sched = fixture_input(
        &format!("IT-{}-S", uuid::Uuid::new_v4().simple()),
        Some(fire),
        variant_id,
    );
    let (sched_id, _, _) = repo
        .create_order_with_items(&sched)
        .await
        .expect("scheduled order insert must succeed");
    let sched_row = repo
        .find_by_id(sched_id)
        .await
        .expect("read back")
        .expect("order exists");
    assert_eq!(
        sched_row.scheduled_for.map(|t| t.timestamp()),
        Some(fire.timestamp())
    );

    // Clean up (test rows must not pollute admin listings).
    for id in [asap_id, sched_id] {
        let _ = sqlx::query("DELETE FROM order_items WHERE order_id = $1")
            .bind(id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM orders WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await;
    }
}
