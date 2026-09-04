//! Kiln ID process configuration (clap, env-prefixed `KILN_ID_`).
//!
//! Secrets follow the engine's purpose-separation convention:
//! `IDENTITY_JWT_SECRET` signs identity JWTs (OIDC id_tokens); session
//! tokens reuse it via `ecom_auth::token_secrets` semantics. MFA sealing
//! uses `MFA_SECRET` (AES-256-GCM envelope, same as brand deployments).

use clap::Parser;

/// Kiln ID service configuration.
#[derive(Debug, Parser)]
#[command(name = "kiln-id", about = "Kiln ID shared identity service")]
pub struct IdentityConfig {
    /// Postgres URL of the DEDICATED identity database (second Supabase
    /// project). Never a brand's business database.
    #[arg(long, env = "IDENTITY_DATABASE_URL")]
    pub database_url: String,

    /// Listen port.
    #[arg(long, env = "KILN_ID_PORT", default_value_t = 4100)]
    pub port: u16,

    /// Public base URL (OIDC issuer, e.g. `https://id.kiln.dev`).
    #[arg(
        long,
        env = "IDENTITY_PUBLIC_BASE_URL",
        default_value = "http://localhost:4100"
    )]
    pub public_base_url: String,

    /// Identity JWT signing secret (32+ bytes).
    #[arg(long, env = "IDENTITY_JWT_SECRET")]
    pub jwt_secret: String,

    /// MFA payload sealing key (base64, 32 bytes). Absent = plaintext
    /// payloads with a startup warning, matching brand behavior.
    #[arg(long, env = "MFA_SECRET")]
    pub mfa_secret: Option<String>,

    /// Staff-style MFA enforcement inside Kiln ID (admins of brands sync
    /// their policy here; default matches the engine: required).
    #[arg(long, env = "IDENTITY_STAFF_MFA_REQUIRED", default_value_t = true)]
    pub staff_mfa_required: bool,
}

impl IdentityConfig {
    /// Redacted debug — never log secrets.
    #[must_use]
    pub fn summary(&self) -> String {
        format!(
            "kiln-id: base={} port={} db=…{} staff_mfa={}",
            self.public_base_url,
            self.port,
            self.database_url.rsplit('/').next().unwrap_or("?"),
            self.staff_mfa_required
        )
    }
}
