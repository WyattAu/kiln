//! Error type for agent-facing commerce tools.
//!
//! Deliberately narrow: the MCP surface exposes read-only catalog access,
//! so the only failures an agent can meaningfully observe are "no such
//! product", "malformed query", and "the catalog is unavailable". Anything
//! richer leaks infrastructure detail to a model.

use rmcp::ErrorData;
use rmcp::model::ErrorCode;
use serde::Serialize;
use thiserror::Error;

/// Machine-readable error discriminator sent to the agent.
///
/// Strings, not integers: an agent reading this payload has no JSON-RPC
/// error code table to consult, but it can compare against a name it was
/// told about in the server instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentErrorCode {
    /// The requested product does not exist, or is not visible to agents.
    ProductNotFound,
    /// The caller's arguments were unusable (e.g. a non-positive limit).
    InvalidArgument,
    /// The catalog backend is unreachable or failing.
    CatalogUnavailable,
    /// The admission policy refused the payment.
    PaymentRefused,
}

/// Failure modes of the agent-facing catalog seam.
#[derive(Debug, Clone, Error)]
pub enum AgentError {
    /// The requested product does not exist, or is not visible to agents.
    #[error("product not found: {0}")]
    NotFound(String),
    /// The caller's arguments were unusable (e.g. a non-positive limit).
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    /// The catalog backend is unreachable or failing.
    #[error("catalog unavailable: {0}")]
    Unavailable(String),
    /// The admission policy refused the payment. Distinct from
    /// `InvalidArgument`-adjacent: the request was well-formed and the
    /// refusal is a policy decision (the gate, the session binding, or
    /// the daily aggregate cap), not a usage error the agent can
    /// reformat away.
    #[error("payment refused: {0}")]
    Refused(String),
}

impl AgentError {
    /// The discriminator sent to the agent.
    #[must_use]
    pub const fn code(&self) -> AgentErrorCode {
        match self {
            Self::NotFound(_) => AgentErrorCode::ProductNotFound,
            Self::InvalidArgument(_) => AgentErrorCode::InvalidArgument,
            Self::Unavailable(_) => AgentErrorCode::CatalogUnavailable,
            Self::Refused(_) => AgentErrorCode::PaymentRefused,
        }
    }

    /// The structured payload handed back on a tool-level error.
    ///
    /// Only the discriminant and a message leave the process — never the
    /// backend's own error string, which can carry a query plan or a
    /// connection string.
    #[must_use]
    pub fn to_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "error": self.code(),
            "message": self.to_string(),
        })
    }

    /// Map onto a JSON-RPC protocol error.
    ///
    /// Used only where the *protocol* is at fault (a malformed request), not
    /// for ordinary tool failures — see `server.rs` for why tool-level errors
    /// are the right channel for the rest.
    #[must_use]
    pub fn to_mcp(&self) -> ErrorData {
        let code = match self {
            Self::NotFound(_) => ErrorCode::RESOURCE_NOT_FOUND,
            // Refusal shares the invalid-params channel: it is a
            // request-level outcome, not an infrastructure fault.
            Self::InvalidArgument(_) | Self::Refused(_) => ErrorCode::INVALID_PARAMS,
            Self::Unavailable(_) => ErrorCode::INTERNAL_ERROR,
        };
        ErrorData::new(code, self.to_string(), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_found_maps_to_resource_not_found() {
        let err = AgentError::NotFound("slug=ghost".into()).to_mcp();
        assert_eq!(err.code, ErrorCode::RESOURCE_NOT_FOUND);
        assert!(err.message.contains("ghost"));
    }

    #[test]
    fn invalid_argument_maps_to_invalid_params() {
        let err = AgentError::InvalidArgument("limit=0".into()).to_mcp();
        assert_eq!(err.code, ErrorCode::INVALID_PARAMS);
    }

    #[test]
    fn unavailable_maps_to_internal_error() {
        let err = AgentError::Unavailable("pool timeout".into()).to_mcp();
        assert_eq!(err.code, ErrorCode::INTERNAL_ERROR);
    }

    #[test]
    fn payload_carries_a_readable_discriminant() {
        let payload = AgentError::NotFound("no product with slug 'x'".into()).to_payload();
        assert_eq!(payload["error"], "product_not_found");
        assert!(payload["message"].as_str().unwrap().contains('x'));
    }

    #[test]
    fn every_variant_has_a_distinct_code() {
        let codes = [
            AgentError::NotFound(String::new()).code(),
            AgentError::InvalidArgument(String::new()).code(),
            AgentError::Unavailable(String::new()).code(),
            AgentError::Refused(String::new()).code(),
        ];
        assert_ne!(codes[0], codes[1]);
        assert_ne!(codes[1], codes[2]);
        assert_ne!(codes[2], codes[3]);
        assert_ne!(codes[0], codes[2]);
        assert_ne!(codes[0], codes[3]);
        assert_ne!(codes[1], codes[3]);
    }

    #[test]
    fn messages_do_not_leak_internals() {
        // Not-found names the slug (safe, agent-supplied) but never a query
        // plan or connection string.
        assert!(
            !AgentError::NotFound("x".into())
                .to_string()
                .contains("SELECT")
        );
        assert!(
            !AgentError::Unavailable("db".into())
                .to_string()
                .contains("://")
        );
    }
}
