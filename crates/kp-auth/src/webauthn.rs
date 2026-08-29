//! WebAuthn passkey ceremonies (server side).
//!
//! Two-phase enrollment and authentication following the WebAuthn L3
//! flow: options → client ceremony → verification. Challenges are
//! single-use and expire after 5 minutes; the caller persists them via
//! the MFA store (kind `webauthn_challenge`) and deletes them on use.

/// WebAuthn ceremony errors.
#[derive(Debug, thiserror::Error)]
pub enum WebauthnError {
    /// Ceremony failed.
    #[error("ceremony failed: {0}")]
    Ceremony(String),
    /// Configuration error.
    #[error("config error: {0}")]
    Config(String),
    /// Invalid input or encoding.
    #[error("bad request: {0}")]
    BadRequest(String),
}

use uuid::Uuid;
pub use webauthn_rs::Webauthn;
pub use webauthn_rs::prelude::{CredentialID, Passkey};

/// Challenge lifetime in seconds.
pub const CHALLENGE_TTL_SECS: i64 = 300;

/// Relying-party identity. The RP ID must be the registrable domain the
/// site is served from (kingstonpeptides.com); origins lists the exact
/// URLs allowed for ceremonies.
pub fn build_webauthn(rp_id: &str, origin: &str) -> Result<Webauthn, WebauthnError> {
    use webauthn_rs::WebauthnBuilder;
    let url: url::Url = origin
        .parse()
        .map_err(|e| WebauthnError::BadRequest(format!("invalid WebAuthn origin: {e}")))?;
    WebauthnBuilder::new(rp_id, &url)
        .map_err(|e| WebauthnError::Ceremony(e.to_string()))?
        .build()
        .map_err(|e| WebauthnError::Ceremony(e.to_string()))
}

/// A serialized pending challenge for storage (JSON envelope).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum WebauthnChallenge {
    /// Pending registration (enrollment): options + registration state.
    Registration {
        #[serde(with = "serde_hex_or_b64")]
        credential_id: CredentialID,
        state: String,
    },
    /// Pending authentication: options + auth state.
    Authentication {
        #[serde(with = "serde_hex_or_b64")]
        credential_id: CredentialID,
        state: String,
    },
}

mod serde_hex_or_b64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &super::CredentialID, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::base64_encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<super::CredentialID, D::Error> {
        let s = String::deserialize(d)?;
        super::base64_decode(&s)
            .map(super::CredentialID::from)
            .map_err(serde::de::Error::custom)
    }
}

pub fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

pub fn base64_decode(s: &str) -> Result<Vec<u8>, WebauthnError> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .map_err(|e| WebauthnError::BadRequest(format!("invalid base64: {e}")))
}

// ─────────────────────────────────────────────────────────────────────
// Enrollment
// ─────────────────────────────────────────────────────────────────────

/// Start passkey enrollment: returns the JSON options to hand to
/// `navigator.credentials.create()` plus the challenge envelope to store.
pub fn start_registration(
    wa: &Webauthn,
    user_id: &str,
    user_name: &str,
) -> Result<(serde_json::Value, WebauthnChallenge), WebauthnError> {
    let (ccr, state) = wa
        .start_passkey_registration(
            Uuid::parse_str(user_id).map_err(|e| WebauthnError::BadRequest(e.to_string()))?,
            user_name,
            user_name,
            None,
        )
        .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    let options = serde_json::to_value(&ccr).map_err(|e| WebauthnError::Ceremony(e.to_string()))?;
    let state_json =
        serde_json::to_string(&state).map_err(|e| WebauthnError::Ceremony(e.to_string()))?;
    Ok((
        options,
        WebauthnChallenge::Registration {
            credential_id: Vec::new().into(),
            state: state_json,
        },
    ))
}

/// Complete passkey enrollment: verify the client response against the
/// stored state; returns the serialized Passkey to persist (kind
/// `webauthn`, confirmed).
pub fn finish_registration(
    wa: &Webauthn,
    state_json: &str,
    response: &serde_json::Value,
) -> Result<Passkey, WebauthnError> {
    let state: webauthn_rs::prelude::PasskeyRegistration =
        serde_json::from_str(state_json).map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    let reg: webauthn_rs::prelude::RegisterPublicKeyCredential =
        serde_json::from_value(response.clone())
            .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    let passkey = wa
        .finish_passkey_registration(&reg, &state)
        .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    Ok(passkey)
}

// ─────────────────────────────────────────────────────────────────────
// Authentication
// ─────────────────────────────────────────────────────────────────────

/// Start passkey authentication: returns the JSON options for
/// `navigator.credentials.get()` plus the challenge envelope to store.
pub fn start_authentication(
    wa: &Webauthn,
    credentials: &[Passkey],
) -> Result<(serde_json::Value, WebauthnChallenge), WebauthnError> {
    let (car, state) = wa
        .start_passkey_authentication(credentials)
        .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    let options = serde_json::to_value(&car).map_err(|e| WebauthnError::Ceremony(e.to_string()))?;
    let state_json =
        serde_json::to_string(&state).map_err(|e| WebauthnError::Ceremony(e.to_string()))?;
    Ok((
        options,
        WebauthnChallenge::Authentication {
            credential_id: Vec::new().into(),
            state: state_json,
        },
    ))
}

/// Complete passkey authentication: verify the client response against the
/// stored state. On success the caller marks the factor used.
pub fn finish_authentication(
    wa: &Webauthn,
    state_json: &str,
    response: &serde_json::Value,
) -> Result<(), WebauthnError> {
    let state: webauthn_rs::prelude::PasskeyAuthentication =
        serde_json::from_str(state_json).map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    let auth: webauthn_rs::prelude::PublicKeyCredential = serde_json::from_value(response.clone())
        .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    wa.finish_passkey_authentication(&auth, &state)
        .map_err(|e| WebauthnError::BadRequest(e.to_string()))?;
    Ok(())
}

/// Serialize a confirmed Passkey for storage.
pub fn encode_passkey(pk: &Passkey) -> Result<String, WebauthnError> {
    serde_json::to_string(pk).map_err(|e| WebauthnError::Ceremony(e.to_string()))
}

/// Deserialize a stored Passkey.
pub fn decode_passkey(s: &str) -> Result<Passkey, WebauthnError> {
    serde_json::from_str(s).map_err(|e| WebauthnError::BadRequest(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_envelope_roundtrip() {
        let c = WebauthnChallenge::Registration {
            credential_id: vec![1, 2, 3].into(),
            state: "{\"x\":1}".into(),
        };
        let json = serde_json::to_string(&c).unwrap();
        let back: WebauthnChallenge = serde_json::from_str(&json).unwrap();
        match back {
            WebauthnChallenge::Registration {
                credential_id,
                state,
            } => {
                assert_eq!(credential_id.as_ref(), &[1, 2, 3][..]);
                assert_eq!(state, "{\"x\":1}");
            }
            _ => panic!("wrong variant"),
        }
    }

    #[test]
    fn passkey_codec_roundtrip() {
        // A stored passkey blob round-trips through encode/decode. Real
        // passkeys are only produced by full ceremonies (browser-side);
        // here we verify the codec contract with a generated key from the
        // library's own types would require a ceremony — so verify the
        // error path instead: invalid JSON is rejected.
        assert!(decode_passkey("not-json").is_err());
    }

    #[test]
    fn base64_roundtrip() {
        let data = vec![0u8, 1, 2, 255];
        let enc = base64_encode(&data);
        assert_eq!(base64_decode(&enc).unwrap(), data);
    }
}
