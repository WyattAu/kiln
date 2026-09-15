//! Refund quota (store credit) endpoints.
//!
//! Customers read their balance + ledger; admins grant/adjust. Application
//! to orders is automatic at creation for signed-in customers.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use ecom_core::{ApiResponse, CoreError};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::middleware::auth::{AuthUser, RequireAdminOrManager};
use crate::state::AppState;

#[derive(Debug, Serialize)]
pub struct CreditBalanceResponse {
    /// Settlement balance (GBP).
    pub balance: Decimal,
    pub currency: String,
    /// Balance converted to the caller's preferred display currency using
    /// today's FX snapshot (equal to `balance` for GBP).
    pub display_balance: Decimal,
    pub display_currency: String,
}

/// `GET /account/credit` — the caller's refund-quota balance in GBP plus
/// their display currency (from `?currency=` or GBP).
pub async fn balance(
    State(state): State<AppState>,
    auth: AuthUser,
    headers: HeaderMap,
    axum::extract::RawQuery(query): axum::extract::RawQuery,
) -> Result<Json<ApiResponse<CreditBalanceResponse>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let account = state.store_credit().account(user_id).await?;

    // Display currency from ?currency= (proxy-safe) or the
    // x-display-currency header (direct API callers).
    let query_currency = query.as_deref().and_then(|q| {
        q.split('&').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            if k == "currency" {
                Some(percent_decode(v))
            } else {
                None
            }
        })
    });
    let display_currency = query_currency
        .or_else(|| {
            headers
                .get("x-display-currency")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "GBP".to_string())
        .trim()
        .to_uppercase();
    let display_balance = if display_currency == "GBP" {
        account.balance
    } else {
        match state.fx_rates_repo().find_today(&display_currency).await {
            Ok(Some(snapshot)) => (account.balance * snapshot.rate).round_dp(2),
            _ => account.balance,
        }
    };

    Ok(Json(ApiResponse::ok(CreditBalanceResponse {
        balance: account.balance,
        currency: "GBP".to_string(),
        display_balance,
        display_currency,
    })))
}

#[derive(Debug, Serialize)]
pub struct CreditHistoryEntry {
    pub id: String,
    pub amount: Decimal,
    pub balance_after: Decimal,
    pub reason: String,
    pub order_id: Option<String>,
    pub created_at: String,
}

/// `GET /account/credit/history` — the caller's ledger (newest first).
pub async fn history(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<ApiResponse<Vec<CreditHistoryEntry>>>, CoreError> {
    let user_id: Uuid = auth
        .user_id
        .parse()
        .map_err(|_| CoreError::Internal(anyhow::anyhow!("Invalid user ID")))?;
    let entries = state.store_credit().history(user_id, 50).await?;
    Ok(Json(ApiResponse::ok(
        entries
            .into_iter()
            .map(|e| CreditHistoryEntry {
                id: e.id.to_string(),
                amount: e.amount,
                balance_after: e.balance_after,
                reason: e.reason,
                order_id: e.order_id.map(|o| o.to_string()),
                created_at: e.created_at.to_rfc3339(),
            })
            .collect(),
    )))
}

#[derive(Debug, Deserialize)]
pub struct AdminGrantRequest {
    pub user_id: Uuid,
    /// Positive to grant, negative to claw back (bounded at zero).
    pub amount: Decimal,
    pub note: Option<String>,
}

/// `POST /admin/store-credit/grant` — manual issuance/adjustment.
///
/// Not step-up protected by explicit operator decision (2026-09-15): the
/// sudo gate made grants impossible in practice because no UI exists to
/// mint step-up tokens. Admin/manager authorization still applies, and
/// every grant lands in the append-only ledger.
pub async fn admin_grant(
    State(state): State<AppState>,
    _auth: RequireAdminOrManager,
    Json(body): Json<AdminGrantRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    if body.amount == Decimal::ZERO {
        return Err(CoreError::BadRequest("Amount must be non-zero".into()));
    }
    let reason = if body.amount > Decimal::ZERO {
        "admin_grant"
    } else {
        "adjustment"
    };
    let account = state
        .store_credit()
        .issue(
            body.user_id,
            body.amount,
            reason,
            None,
            None,
            body.note.as_deref(),
        )
        .await?;
    tracing::info!(
        user_id = %body.user_id,
        amount = %body.amount,
        balance = %account.balance,
        "Admin store-credit adjustment"
    );
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "user_id": body.user_id,
        "balance": account.balance
    }))))
}

/// `GET /admin/store-credit/{user_id}` — admin view of a customer's credit.
pub async fn admin_view(
    State(state): State<AppState>,
    _auth: RequireAdminOrManager,
    Path(user_id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let account = state.store_credit().account(user_id).await?;
    let history = state.store_credit().history(user_id, 20).await?;
    Ok(Json(ApiResponse::ok(serde_json::json!({
        "balance": account.balance,
        "currency": "GBP",
        "history": history,
    }))))
}

/// Minimal percent-decoding for a single query value.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() + 1 && i + 2 <= bytes.len() - 1 + 1 => {
                let hex = &s[i + 1..i + 3];
                if let Ok(b) = u8::from_str_radix(hex, 16) {
                    out.push(b);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
