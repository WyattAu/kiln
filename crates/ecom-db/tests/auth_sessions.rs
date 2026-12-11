//! Database-backed session-store tests: family rotation + reuse detection.
//!
//! Run explicitly with:
//! `DATABASE_URL=postgres://... cargo test -p ecom-db --test auth_sessions -- --ignored`

use chrono::Utc;
use ecom_auth::{RefreshOutcome, SessionStore};
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn session_rotation_and_reuse_detection() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL required");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();

    // Migrations are expected applied by the caller (sqlx migrate run).
    let repo = ecom_db::repositories::auth_repo::AuthSessionRepo::new(pool.clone());

    let user_id: Uuid = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO users (email, password_hash, role, first_name, last_name) \
         VALUES ($1, 'x', 'customer', 'T', 'T') RETURNING id",
    )
    .bind(format!("auth-test-{}@t.local", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();

    // 1. Create session
    let s = repo
        .create_session(
            &user_id.to_string(),
            Some("test-agent"),
            Some("127.0.0.1"),
            3600,
        )
        .await
        .unwrap();
    assert!(repo.get_session(&s.id).await.unwrap().is_some());

    // 2. First rotation with jti-1 succeeds
    let jti1 = Uuid::new_v4().to_string();
    match repo.rotate_refresh(&s.family_id, &jti1).await.unwrap() {
        RefreshOutcome::Rotated { .. } => {}
        other => panic!("expected Rotated, got {other:?}"),
    }

    // 3. REUSE of jti-1 must be detected and revoke the family
    match repo.rotate_refresh(&s.family_id, &jti1).await.unwrap() {
        RefreshOutcome::ReuseDetected => {}
        other => panic!("expected ReuseDetected, got {other:?}"),
    }
    // Family revoked → session dead, and a fresh jti is now invalid too
    assert!(repo.get_session(&s.id).await.unwrap().is_none());
    match repo
        .rotate_refresh(&s.family_id, &Uuid::new_v4().to_string())
        .await
        .unwrap()
    {
        RefreshOutcome::Invalid => {}
        other => panic!("expected Invalid after family revocation, got {other:?}"),
    }

    // 4. revoke_all_for_user
    let s2 = repo
        .create_session(&user_id.to_string(), None, None, 3600)
        .await
        .unwrap();
    let s3 = repo
        .create_session(&user_id.to_string(), None, None, 3600)
        .await
        .unwrap();
    let n = repo
        .revoke_all_for_user(&user_id.to_string())
        .await
        .unwrap();
    assert!(n >= 2);
    assert!(repo.get_session(&s2.id).await.unwrap().is_none());
    assert!(repo.get_session(&s3.id).await.unwrap().is_none());

    // 5. list_sessions shows only live ones
    assert!(
        repo.list_sessions(&user_id.to_string())
            .await
            .unwrap()
            .is_empty()
    );

    // cleanup
    sqlx::query("DELETE FROM auth_mfa_factors WHERE user_id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM auth_login_attempts WHERE user_id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn login_lockout_cycles() {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL required");
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await
        .unwrap();
    let repo = ecom_db::repositories::auth_repo::LoginAttemptRepo::new(pool.clone());

    let user_id: Uuid = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO users (email, password_hash, role, first_name, last_name) \
         VALUES ($1, 'x', 'customer', 'T', 'T') RETURNING id",
    )
    .bind(format!("lockout-{}@t.local", Uuid::new_v4()))
    .fetch_one(&pool)
    .await
    .unwrap();

    assert!(!repo.is_locked(user_id).await.unwrap());
    let mut locked_at = false;
    for _ in 0..5 {
        locked_at |= repo.record_failure(user_id).await.unwrap();
    }
    assert!(locked_at, "account should lock after repeated failures");
    assert!(repo.is_locked(user_id).await.unwrap());

    // Success clears the lock state
    repo.record_success(user_id).await.unwrap();
    assert!(!repo.is_locked(user_id).await.unwrap());
    assert!(!Utc::now().timestamp() < 0); // sanity

    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&pool)
        .await
        .unwrap();
}
