//! Live-database integration tests for the trade-services schema.
//!
//! Prove what unit tests cannot: `apply_service_schema`'s DDL actually
//! runs (including the `btree_gist` exclusion constraint), the
//! constraint really rejects overlapping bookings with `23P01`,
//! cancellation frees the window, CAS transitions claim exactly once,
//! and the quote lifecycle SQL behaves as the state machine claims.
//!
//! Mirror the `brand_chain` / `fresh_chain` role: `#[ignore]`d, run by
//! CI's live-Postgres job via `--ignored` (`--run-ignored all` in
//! nextest). Requires `DATABASE_URL`. Each test boots the same
//! idempotent sequence a trade-service brand binary uses: engine
//! migrations → schema patches (`tax_rates` is patch-only!) → service
//! schema. Cleanup is scoped to the rows each test created, so reruns
//! on a reused CI database stay clean.

use sqlx::PgPool;
use uuid::Uuid;

/// A test-wide mutual-exclusion slot.
///
/// The four tests in this binary run as parallel nextest processes
/// against one database; concurrent `apply_schema_patches` /
/// `apply_service_schema` DDL races itself (ADD CONSTRAINT ... already
/// exists). This guard takes a SESSION advisory lock on a **dedicated,
/// standalone connection** and holds it for the whole test body — the
/// lock releases when the connection closes at test end. Same pinned
/// connection discipline the engine requires everywhere else
/// (AGENTS.md: any advisory lock must pin its connection).
struct TestSlot {
    // Held (never read) so the connection — and therefore the session
    // advisory lock — lives until the end of the test body.
    _conn: sqlx::PgConnection,
}

async fn lock_test_slot(url: &str) -> TestSlot {
    use sqlx::Connection;
    let mut conn = sqlx::PgConnection::connect(url)
        .await
        .expect("open dedicated advisory-lock connection");
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(0x6F_70_73_56_i64) // 'opsSV'
        .execute(&mut conn)
        .await
        .expect("acquire test-slot advisory lock");
    TestSlot { _conn: conn }
}

/// Boot exactly like a trade-service binary: chain, patches, vertical
/// schema (twice — the second run proves idempotency).
async fn boot(pool: &PgPool) {
    ecom_db::run_migrations(pool)
        .await
        .expect("engine migrations must apply");
    // Infallible-by-design: returns the count of failed statements.
    let patch_failures = ecom_db::apply_schema_patches(pool).await;
    assert_eq!(patch_failures, 0, "schema patches must apply cleanly");
    for attempt in 1..=2 {
        let failures = ops_service::schema::apply_service_schema(pool)
            .await
            .expect("service schema must execute");
        assert_eq!(
            failures, 0,
            "apply_service_schema attempt {attempt} must be clean"
        );
    }
}

fn utc(year: i32, month: u32, day: u32, hour: u32) -> chrono::DateTime<chrono::Utc> {
    chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, year, month, day, hour, 0, 0)
        .single()
        .expect("valid test timestamp")
}

async fn insert_job(
    pool: &PgPool,
    resource: Uuid,
    start: chrono::DateTime<chrono::Utc>,
    end: chrono::DateTime<chrono::Utc>,
) -> Result<Uuid, sqlx::Error> {
    ops_service::schema::insert_scheduled_job(
        pool,
        &ops_service::schema::NewScheduledJob {
            job_number: format!("JOB-{}", Uuid::now_v7().simple()),
            quote_id: None,
            user_id: None,
            resource_id: resource,
            starts_at: start,
            ends_at: end,
            location: None,
        },
    )
    .await
}

async fn cleanup_resource(pool: &PgPool, resource: Uuid) {
    // jobs + resource_hours FK resource_id; resources itself is keyed id.
    sqlx::query("DELETE FROM jobs WHERE resource_id = $1")
        .bind(resource)
        .execute(pool)
        .await
        .expect("cleanup jobs");
    sqlx::query("DELETE FROM resource_hours WHERE resource_id = $1")
        .bind(resource)
        .execute(pool)
        .await
        .expect("cleanup hours");
    sqlx::query("DELETE FROM resources WHERE id = $1")
        .bind(resource)
        .execute(pool)
        .await
        .expect("cleanup resources");
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the live-Postgres CI job runs it via --ignored"]
async fn schema_applies_idempotent_and_hours_round_trip() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let _slot = lock_test_slot(&url).await;
    let pool = PgPool::connect(&url).await.expect("connect to database");
    boot(&pool).await;

    let dave = ops_service::schema::create_resource(&pool, "Dave (carpenter)", "individual")
        .await
        .expect("create resource");
    ops_service::schema::set_resource_hours(
        &pool,
        dave,
        &[
            ops_service::schema::ResourceHourRow {
                weekday: 1, // Monday
                starts_at: chrono::NaiveTime::from_hms_opt(8, 0, 0).expect("valid time"),
                ends_at: chrono::NaiveTime::from_hms_opt(17, 0, 0).expect("valid time"),
            },
            // Second row on purpose: proves set_resource_hours is a
            // full replacement (this stale row must vanish below).
            ops_service::schema::ResourceHourRow {
                weekday: 6,
                starts_at: chrono::NaiveTime::from_hms_opt(10, 0, 0).expect("valid time"),
                ends_at: chrono::NaiveTime::from_hms_opt(12, 0, 0).expect("valid time"),
            },
        ],
    )
    .await
    .expect("set hours");
    ops_service::schema::set_resource_hours(
        &pool,
        dave,
        &[ops_service::schema::ResourceHourRow {
            weekday: 1,
            starts_at: chrono::NaiveTime::from_hms_opt(8, 0, 0).expect("valid time"),
            ends_at: chrono::NaiveTime::from_hms_opt(17, 0, 0).expect("valid time"),
        }],
    )
    .await
    .expect("replace hours");
    let hours = ops_service::schema::get_resource_hours(&pool, dave)
        .await
        .expect("read hours");
    assert_eq!(hours.len(), 1, "hours must be a full replacement");
    assert_eq!(hours[0].weekday, 1);
    assert!(
        ops_service::schema::resource_active(&pool, dave)
            .await
            .expect("resource_active")
    );
    assert!(
        !ops_service::schema::resource_active(&pool, Uuid::nil())
            .await
            .expect("resource_active on missing id")
    );

    cleanup_resource(&pool, dave).await;
}

use ops_service::job::JobStatus;
use ops_service::quote::QuoteStatus;
use ops_service::series::{WeeklySeries, expand};

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the live-Postgres CI job runs it via --ignored"]
async fn exclusion_constraint_rejects_overlap_and_cancellation_frees() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let _slot = lock_test_slot(&url).await;
    let pool = PgPool::connect(&url).await.expect("connect to database");
    boot(&pool).await;

    let dave = ops_service::schema::create_resource(&pool, "Dave (carpenter)", "individual")
        .await
        .expect("create resource");
    let van = ops_service::schema::create_resource(&pool, "Van 1", "vehicle")
        .await
        .expect("create second resource");
    let mon9 = utc(2027, 3, 1, 9); // a Monday

    let first = insert_job(&pool, dave, mon9, utc(2027, 3, 1, 12))
        .await
        .expect("first booking must claim cleanly");

    // Exact overlap → the exclusion constraint fires with 23P01.
    let clash = insert_job(&pool, dave, utc(2027, 3, 1, 11), utc(2027, 3, 1, 14)).await;
    let err = clash.expect_err("overlapping booking must be rejected");
    assert!(
        ops_service::schema::is_double_booking_error(&err),
        "expected 23P01 exclusion violation, got: {err}"
    );

    // Back-to-back (half-open intervals) is NOT a conflict.
    insert_job(&pool, dave, utc(2027, 3, 1, 12), utc(2027, 3, 1, 15))
        .await
        .expect("adjacent booking must succeed");

    // Same window, different resource → fine.
    insert_job(&pool, van, mon9, utc(2027, 3, 1, 12))
        .await
        .expect("same window on another resource must succeed");

    // Booked ranges feed availability: Dave is busy 9-12 and 12-15.
    let ranges =
        ops_service::schema::booked_ranges(&pool, dave, utc(2027, 3, 1, 0), utc(2027, 3, 2, 0))
            .await
            .expect("booked_ranges");
    assert_eq!(ranges.len(), 2, "two booked ranges for Dave on the Monday");

    // ── Cancellation frees the window ───────────────────────────────
    assert!(
        ops_service::schema::transition_job(&pool, first, JobStatus::Cancelled)
            .await
            .expect("cancel from scheduled"),
        "scheduled → cancelled is a legal edge"
    );
    insert_job(&pool, dave, mon9, utc(2027, 3, 1, 12))
        .await
        .expect("cancelled job's window must be rebookable");

    cleanup_resource(&pool, dave).await;
    cleanup_resource(&pool, van).await;
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the live-Postgres CI job runs it via --ignored"]
async fn cas_transitions_claim_exactly_once() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let _slot = lock_test_slot(&url).await;
    let pool = PgPool::connect(&url).await.expect("connect to database");
    boot(&pool).await;

    let dave = ops_service::schema::create_resource(&pool, "Dave (carpenter)", "individual")
        .await
        .expect("create resource");
    let job = insert_job(&pool, dave, utc(2027, 3, 1, 9), utc(2027, 3, 1, 12))
        .await
        .expect("book");

    assert!(
        ops_service::schema::transition_job(&pool, job, JobStatus::InProgress)
            .await
            .expect("transition_job"),
        "scheduled → in_progress must win from the correct status"
    );
    assert!(
        !ops_service::schema::transition_job(&pool, job, JobStatus::InProgress)
            .await
            .expect("transition_job race loser"),
        "second in_progress claim must lose (already in_progress)"
    );
    assert!(
        ops_service::schema::transition_job(&pool, job, JobStatus::Cancelled)
            .await
            .expect("cancel from in_progress"),
        "in_progress → cancelled is a legal edge"
    );
    assert!(
        !ops_service::schema::transition_job(&pool, job, JobStatus::Completed)
            .await
            .expect("transition_job after cancel"),
        "after cancellation the job is terminal — no further transitions"
    );

    // ── Billing hand-off: stage order links + paid marker ───────────
    let stage_order = ops_service::schema::create_job_stage_order(
        &pool,
        job,
        ops_service::billing::BillingStage::Deposit,
        "ORDJOB-1",
        "customer@example.com",
        rust_decimal::Decimal::from(168),
    )
    .await
    .expect("stage order created");
    let billing = ops_service::schema::job_billing(&pool, job)
        .await
        .expect("job_billing")
        .expect("billing row exists");
    assert_eq!(billing.deposit_order_id, Some(stage_order));
    assert!(billing.balance_order_id.is_none());
    assert!(billing.deposit_paid_at.is_none());
    ops_service::schema::mark_job_stage_paid(
        &pool,
        job,
        ops_service::billing::BillingStage::Deposit,
    )
    .await
    .expect("mark deposit paid");
    let billing = ops_service::schema::job_billing(&pool, job)
        .await
        .expect("job_billing")
        .expect("billing row exists");
    assert!(billing.deposit_paid_at.is_some());
    // Job first (it FK-references the stage order), then the order.
    cleanup_resource(&pool, dave).await;
    sqlx::query("DELETE FROM orders WHERE id = $1")
        .bind(stage_order)
        .execute(&pool)
        .await
        .expect("cleanup stage order");
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the live-Postgres CI job runs it via --ignored"]
async fn quote_lifecycle_sql_follows_the_state_machine() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let _slot = lock_test_slot(&url).await;
    let pool = PgPool::connect(&url).await.expect("connect to database");
    boot(&pool).await;

    let quote_id = ops_service::schema::insert_quote(
        &pool,
        &ops_service::schema::NewQuote {
            number: format!("Q-{}", Uuid::now_v7().simple()),
            user_id: None,
            email: "customer@example.com".into(),
            valid_until: chrono::NaiveDate::from_ymd_opt(2027, 4, 1),
            subtotal: rust_decimal::Decimal::from(560),
            total: rust_decimal::Decimal::from(560),
        },
        &[ops_service::schema::NewQuoteLine {
            kind: "labour".into(),
            product_variant_id: None,
            description: "Fit 4 doors".into(),
            quantity: rust_decimal::Decimal::from(4),
            unit_price: rust_decimal::Decimal::from(120),
            line_total: rust_decimal::Decimal::from(480),
        }],
    )
    .await
    .expect("insert quote");
    assert_eq!(
        ops_service::schema::quote_status(&pool, quote_id)
            .await
            .expect("quote_status")
            .as_deref(),
        Some("draft")
    );
    assert!(
        ops_service::schema::transition_quote(&pool, quote_id, QuoteStatus::Sent)
            .await
            .expect("transition_quote"),
        "draft → sent must win"
    );
    ops_service::schema::insert_quote_revision(
        &pool,
        quote_id,
        1,
        serde_json::json!({ "revision": 1 }),
    )
    .await
    .expect("revision snapshot");
    assert!(
        !ops_service::schema::transition_quote(&pool, quote_id, QuoteStatus::Sent)
            .await
            .expect("re-send loses"),
        "sent → sent is not an edge"
    );

    // Scoped cleanup: this quote only.
    for sql in [
        "DELETE FROM quote_revisions WHERE quote_id = $1",
        "DELETE FROM quote_lines WHERE quote_id = $1",
        "DELETE FROM quotes WHERE id = $1",
    ] {
        sqlx::query(sql)
            .bind(quote_id)
            .execute(&pool)
            .await
            .expect("cleanup");
    }
}

#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the live-Postgres CI job runs it via --ignored"]
async fn checks_classes_and_series_generalisations() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let _slot = lock_test_slot(&url).await;
    let pool = PgPool::connect(&url).await.expect("connect");
    boot(&pool).await;
    let tutor = ops_service::schema::create_resource(&pool, "Tutor A", "individual")
        .await
        .expect("create tutor");

    // Credential checks: add, valid while unexpired, gone once expired.
    ops_service::schema::add_resource_check(
        &pool,
        tutor,
        "dbs",
        utc(2027, 1, 1, 0),
        Some(utc(2028, 1, 1, 0)),
    )
    .await
    .expect("add dbs");
    let valid = ops_service::schema::resource_valid_checks(&pool, tutor, utc(2027, 6, 1, 0))
        .await
        .expect("valid checks");
    assert_eq!(valid, vec!["dbs".to_string()]);
    let expired = ops_service::schema::resource_valid_checks(&pool, tutor, utc(2028, 6, 1, 0))
        .await
        .expect("valid checks after expiry");
    assert!(expired.is_empty());

    // Class session claims the tutor window; seats claim to capacity.
    // Monday 2027-03-08 09:00 — deliberately colliding with one series
    // occurrence below.
    let session = ops_service::schema::create_class_session(
        &pool,
        tutor,
        "GCSE Maths",
        utc(2027, 3, 8, 9),
        utc(2027, 3, 8, 10),
        2,
    )
    .await
    .expect("create class session");
    let tutor_busy = insert_job(&pool, tutor, utc(2027, 3, 8, 9), utc(2027, 3, 8, 10)).await;
    assert!(
        ops_service::schema::is_double_booking_error(
            &tutor_busy.expect_err("class must block a 1:1 booking")
        ),
        "class session's job claim must exclude 1:1 overlap"
    );
    assert!(
        ops_service::schema::book_class_seat(&pool, session, None, "s1@x.com")
            .await
            .expect("seat 1")
    );
    assert!(
        ops_service::schema::book_class_seat(&pool, session, None, "s2@x.com")
            .await
            .expect("seat 2")
    );
    assert!(
        !ops_service::schema::book_class_seat(&pool, session, None, "s3@x.com")
            .await
            .expect("seat 3 → full"),
        "capacity must be enforced"
    );

    // Weekly series materialization: existing booking skips the week.
    let occurrences = expand(&WeeklySeries {
        from: chrono::NaiveDate::from_ymd_opt(2027, 3, 1).expect("date"),
        until: chrono::NaiveDate::from_ymd_opt(2027, 3, 29).expect("date"),
        weekday: 1, // Mondays
    });
    assert_eq!(occurrences.len(), 5);
    let mut claimed = 0;
    for date in &occurrences {
        let start = chrono::TimeZone::from_utc_datetime(
            &chrono::Utc,
            &chrono::NaiveDateTime::new(*date, chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap()),
        );
        if insert_job(&pool, tutor, start, start + chrono::Duration::hours(1))
            .await
            .is_ok()
        {
            claimed += 1;
        }
    }
    assert_eq!(claimed, 4, "one Monday blocked by the class session");

    // Scoped cleanup.
    for sql in [
        "DELETE FROM class_bookings WHERE session_id = $1",
        "DELETE FROM class_sessions WHERE id = $1",
        "DELETE FROM resource_checks WHERE resource_id = $1",
    ] {
        sqlx::query(sql)
            .bind(session)
            .execute(&pool)
            .await
            .expect("cleanup");
    }
    cleanup_resource(&pool, tutor).await;
}
