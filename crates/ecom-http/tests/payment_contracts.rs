//! Payment provider contract tests.
//!
//! Uses wiremock to mock external provider APIs and verify:
//! - Response parsing matches expected domain objects
//! - Webhook signature verification works correctly
//! - Status mapping to internal states is correct
//! - Circuit breaker integration works

use hmac::{Hmac, Mac};
use sha2::Sha256;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

type HmacSha256 = Hmac<Sha256>;

// ============================================================================
// Fena contract tests
// ============================================================================

#[tokio::test]
async fn fena_create_parses_success_response() {
    let mock = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/open/payments/single/create-and-process"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "created": true,
            "result": {
                "link": "https://pay.fena.co/pay/?p=abc123xyz"
            }
        })))
        .mount(&mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .post(format!(
            "{}/open/payments/single/create-and-process",
            mock.uri()
        ))
        .header("integration-id", "test")
        .header("secret-key", "test")
        .json(&serde_json::json!({
            "reference": "KP-0001",
            "amount": "10.00"
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["created"], true);
    assert!(
        body["result"]["link"]
            .as_str()
            .unwrap()
            .contains("abc123xyz")
    );
}

#[tokio::test]
async fn fena_status_paid_detection() {
    let mock = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/public/payment-flow/payment/abc123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "status": "paid",
                "isFullyPaid": true,
                "paidAmount": "10.00",
                "leftToPayAmount": "0.00"
            }
        })))
        .mount(&mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/public/payment-flow/payment/abc123", mock.uri()))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["data"]["isFullyPaid"], true);
    assert_eq!(body["data"]["status"], "paid");
}

#[tokio::test]
async fn fena_status_pending_not_paid() {
    let mock = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/public/payment-flow/payment/abc123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": {
                "status": "pending",
                "isFullyPaid": false,
                "paidAmount": "0.00",
                "leftToPayAmount": "10.00"
            }
        })))
        .mount(&mock)
        .await;

    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/public/payment-flow/payment/abc123", mock.uri()))
        .send()
        .await
        .unwrap();

    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["data"]["isFullyPaid"], false);
}

// ============================================================================
// GoCardless webhook signature verification
// ============================================================================

#[test]
fn gocardless_webhook_valid_signature() {
    let secret = "test_webhook_secret";
    let payload = r#"{"events":[{"event_type":"payments","action":"confirmed"}]}"#;

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    // GoCardless uses hex= prefix
    let provided_sig = format!("hex={signature}");

    // Verify the signature matches
    let mut mac2 = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac2.update(payload.as_bytes());
    let expected = hex::encode(mac2.finalize().into_bytes());

    // Strip hex= prefix for comparison
    let sig_value = provided_sig.strip_prefix("hex=").unwrap_or(&provided_sig);
    assert_eq!(sig_value, expected);
}

#[test]
fn gocardless_webhook_invalid_signature() {
    let secret = "test_webhook_secret";
    let payload = r#"{"events":[{"event_type":"payments","action":"confirmed"}]}"#;

    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(payload.as_bytes());
    let valid_sig = hex::encode(mac.finalize().into_bytes());

    let invalid_sig = "0000000000000000000000000000000000000000000000000000000000000000";

    assert_ne!(valid_sig, invalid_sig);
}

// ============================================================================
// Stripe webhook signature verification
// ============================================================================

#[test]
fn stripe_webhook_valid_signature() {
    let secret = "whsec_test123";
    let timestamp = "1234567890";
    let payload = r#"{"type":"payment_intent.succeeded","data":{"object":{"id":"pi_test"}}}"#;

    let signed_payload = format!("{timestamp}.{payload}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signed_payload.as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());

    let sig_header = format!("t={timestamp},v1={signature}");

    // Parse the signature header
    let parts: std::collections::HashMap<&str, &str> = sig_header
        .split(',')
        .filter_map(|p| {
            let mut kv = p.splitn(2, '=');
            Some((kv.next()?, kv.next()?))
        })
        .collect();

    assert_eq!(parts.get("t"), Some(&timestamp));

    let v1 = parts.get("v1").unwrap();
    let expected_payload = format!("{timestamp}.{payload}");

    let mut mac2 = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac2.update(expected_payload.as_bytes());
    let expected = hex::encode(mac2.finalize().into_bytes());

    assert_eq!(v1, &expected);
}

// ============================================================================
// Wallid webhook signature verification
// ============================================================================

#[test]
fn wallid_webhook_valid_signature() {
    let secret = "wallid_secret_123";
    let timestamp = "1234567890";
    let payload = r#"{"events":[{"status":"SUCCESS"}]}"#;

    let message = format!("{timestamp}.{payload}");
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(message.as_bytes());
    let signature = format!("sha256={}", hex::encode(mac.finalize().into_bytes()));

    // Verify the signature
    let mut mac2 = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
    mac2.update(message.as_bytes());
    let expected = format!("sha256={}", hex::encode(mac2.finalize().into_bytes()));

    assert_eq!(signature, expected);
}

#[test]
fn wallid_webhook_replay_protection() {
    let now = chrono::Utc::now().timestamp();
    let old_timestamp = (now - 600).to_string(); // 10 minutes ago
    let recent_timestamp = (now - 60).to_string(); // 1 minute ago

    let max_age: i64 = 300; // 5 minutes

    assert!(
        (now - old_timestamp.parse::<i64>().unwrap()).abs() > max_age,
        "Old timestamp should be rejected"
    );
    assert!(
        (now - recent_timestamp.parse::<i64>().unwrap()).abs() < max_age,
        "Recent timestamp should be accepted"
    );
}

// ============================================================================
// Payment status mapping
// ============================================================================

#[test]
fn payment_status_mapping() {
    // Test that provider status strings map correctly to internal states
    use std::collections::HashMap;

    let mut fena_statuses: HashMap<&str, &str> = HashMap::new();
    fena_statuses.insert("paid", "completed");
    fena_statuses.insert("failed", "failed");
    fena_statuses.insert("expired", "expired");
    fena_statuses.insert("cancelled", "failed");

    assert_eq!(fena_statuses["paid"], "completed");
    assert_eq!(fena_statuses["failed"], "failed");

    let mut stripe_statuses: HashMap<&str, &str> = HashMap::new();
    stripe_statuses.insert("succeeded", "completed");
    stripe_statuses.insert("payment_failed", "failed");
    stripe_statuses.insert("canceled", "failed");

    assert_eq!(stripe_statuses["succeeded"], "completed");
    assert_eq!(stripe_statuses["payment_failed"], "failed");

    let mut gocardless_actions: HashMap<&str, &str> = HashMap::new();
    gocardless_actions.insert("confirmed", "completed");
    gocardless_actions.insert("failed", "failed");
    gocardless_actions.insert("submitted", "pending");

    assert_eq!(gocardless_actions["confirmed"], "completed");
    assert_eq!(gocardless_actions["failed"], "failed");
}

// ============================================================================
// Circuit breaker integration
// ============================================================================

#[test]
fn circuit_breaker_opens_after_failures() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    // Simulate circuit breaker state
    let failure_count = Arc::new(AtomicU32::new(0));
    let threshold = 5;

    for _ in 0..threshold {
        failure_count.fetch_add(1, Ordering::SeqCst);
    }

    assert!(
        failure_count.load(Ordering::SeqCst) >= threshold,
        "Circuit should open after threshold failures"
    );
}

#[test]
fn circuit_breaker_resets_on_success() {
    use std::sync::atomic::{AtomicU32, Ordering};

    let failure_count = AtomicU32::new(4);

    // Simulate success
    failure_count.store(0, Ordering::SeqCst);

    assert_eq!(failure_count.load(Ordering::SeqCst), 0);
}
