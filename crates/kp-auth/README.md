# kp-auth

Production-grade authentication and identity library. Extracted from [Kingston Peptides'](https://kingstonpeptides.com) e-commerce engine — battle-tested in production with real payments, MFA-enforced admin, and WebAuthn passkeys.

## What's inside

| Module | Feature | Description |
|--------|---------|-------------|
| `tokens` | default | 7 typed JWT types with **cross-purpose rejection** — a refresh token cannot be used as an access token, a reset token cannot be used for step-up |
| `password` | default | Argon2id hashing + strength policy validation |
| `totp` | default | TOTP generation/verification + 8 single-use recovery codes (SHA-256 hashed) |
| `secrets` | default | AES-256-GCM envelope encryption for TOTP secrets at rest |
| `webauthn` | `webauthn` | Full WebAuthn/passkey ceremonies via `webauthn-rs` |
| `api_keys` | default | Scoped API key generation (`kp_live_*`) + SHA-256 constant-time hashing |
| `policy` | default | Declarative auth policy: staff vs customer pipelines, MFA gates, step-up operations |
| `port` | default | `SessionStore` + `IdentityProvider` traits — plug in any storage backend |
| postgres | `postgres` | Postgres adapter implementing the port traits (coming soon) |

## Quick start

### Typed tokens

```rust
use kp_auth::{TokenSecrets, Claims};

let secrets = TokenSecrets::builder()
    .session("your-32-byte-session-secret-minimum")
    .reset("your-32-byte-reset-secret-minimumxxx")
    .verification("your-32-byte-verification-secret-mi")
    .step_up("your-32-byte-step-up-secret-minimumxx")
    .build()?;

let claims = Claims::new("user-uuid", "user@example.com", "admin", Some("session-id"), Some("family-id"));
let token = kp_auth::generate_access_token(&claims, "session-id", &secrets.session)?;

// Validation rejects cross-purpose usage
let decoded: Claims = kp_auth::validate_access_token(&token, &secrets.session, true)?;
```

### Password hashing

```rust
use kp_auth::{hash_password, verify_password, validate_password_policy};

validate_password_policy("MyStr0ng!Pass")?; // ≥8 chars, upper+lower+digit
let hash = hash_password("MyStr0ng!Pass")?;
assert!(verify_password("MyStr0ng!Pass", &hash)?);
```

### TOTP MFA

```rust
use kp_auth::{generate_totp_enrollment, verify_totp, generate_recovery_codes};

let enrollment = generate_totp_enrollment("user@example.com", "MyApp")?;
// enrollment.secret_base32 → store (encrypted via `secrets::seal`)
// enrollment.otpauth_url → render as QR code

let recovery = generate_recovery_codes(8)?; // show once, store SHA-256 hashes
```

### API keys

```rust
use kp_auth::{generate_api_key, hash_api_key, Scope};

let (raw_key, hash) = generate_api_key(&[Scope::ReadProducts, Scope::WriteOrders])?;
// raw_key: "kp_live_abc..." — show once
// hash: SHA-256 — store in DB

// Later: constant-time verification
let verified = hash_api_key(&raw_key) == stored_hash;
```

## Design principles

1. **Typed tokens, not stringly-typed** — each purpose has its own Claims struct; the type system prevents misuse
2. **Cross-purpose rejection** — a refresh token used as an access token is rejected at validation, not discovered in production
3. **Secrets are per-purpose** — no shared signing key across token types
4. **Fail-closed** — missing secrets, short secrets, and expired tokens are errors, not warnings
5. **Port/adapter** — storage is a trait; swap Postgres for Redis, in-memory, or an external IdP

## License

MIT
