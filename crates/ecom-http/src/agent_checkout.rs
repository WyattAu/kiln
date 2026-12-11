//! Bridges the engine's allowance admission pipeline onto the
//! agent-facing [`ecom_mcp::AllowanceCheckoutPort`].
//!
//! Same hexagonal rule as `agent_catalog.rs`: this is deliberately
//! thin. Every decision belongs to the admission pipeline
//! (`services::allowance_checkout`) and to `ecom-mcp::tools`; the
//! adapter only translates the error vocabulary
//! (`CoreError` to [`AgentError`]) so infrastructure detail never
//! reaches a model.

use async_trait::async_trait;
use ecom_mcp::{AgentError, AllowanceCheckoutOutcome, AllowanceCheckoutPort, AllowancePayload};
use uuid::Uuid;

use crate::services::allowance_checkout::{AllowanceCheckoutPayload, admit_allowance};
use crate::state::AppState;

/// Adapter exposing the admission pipeline to MCP tool handlers.
///
/// Holds the application state (it is `Clone`) and forwards into the
/// same pipeline the REST route uses: one admission, two front doors.
#[derive(Clone)]
pub struct AllowanceCheckoutAdapter {
    state: AppState,
}

impl AllowanceCheckoutAdapter {
    /// Wrap the application state.
    #[must_use]
    pub const fn new(state: AppState) -> Self {
        Self { state }
    }
}

/// Translate the pipeline's error into the agent vocabulary.
///
/// A `BadRequest` is a policy refusal (the message is the reason);
/// `NotFound` means the token does not resolve; everything else is
/// infrastructure. Internal detail (SQL, connection strings) never
/// travels: `CoreError`'s `Internal` variants are collapsed to a
/// fixed unavailable line before they can.
fn map_error(err: &ecom_core::CoreError) -> AgentError {
    use ecom_core::CoreError;
    match err {
        CoreError::BadRequest(msg) | CoreError::Validation(msg) => AgentError::Refused(msg.clone()),
        CoreError::NotFound(msg) => AgentError::NotFound(msg.clone()),
        _ => AgentError::Unavailable("admission site unavailable".into()),
    }
}

#[async_trait]
impl AllowanceCheckoutPort for AllowanceCheckoutAdapter {
    async fn checkout_with_allowance(
        &self,
        order_token: Uuid,
        allowance: &AllowancePayload,
    ) -> Result<AllowanceCheckoutOutcome, AgentError> {
        let payload = AllowanceCheckoutPayload {
            reason: allowance.reason.clone(),
            max_amount: allowance.max_amount,
            currency: allowance.currency.clone(),
            checkout_session_id: allowance.checkout_session_id.clone(),
            merchant_id: allowance.merchant_id.clone(),
            expires_at: allowance.expires_at.clone(),
        };
        let out = admit_allowance(&self.state, order_token, &payload)
            .await
            .map_err(|e| map_error(&e))?;
        Ok(AllowanceCheckoutOutcome {
            payment_intent_id: out.payment_intent_id,
            client_secret: out.client_secret,
            amount: out.amount,
            currency: out.currency,
        })
    }
}
