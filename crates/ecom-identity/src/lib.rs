//! Kiln ID — shared identity service for Kiln commerce deployments.
//!
//! Doctrine (agreed 2026-09): brands are separate deployments with their
//! own business databases; identity is the ONE shared service. Kiln ID
//! owns credentials, sessions, MFA, and OAuth federation. Brand-local
//! data (roles, vendor scoping, orders, processing consent) stays
//! brand-side, keyed by the identity `sub`.
//!
//! Milestones:
//! 1. ✅ crate scaffold + identity/OAuth schema (this change)
//! 2. `/auth/*` compat surface — same JSON shapes brand frontends
//!    already speak (proxy target for brand binaries)
//! 3. OIDC endpoints: `/authorize`, `/token`, `/userinfo`, `/jwks`
//!    (code + PKCE, `prompt=none` silent SSO for second-brand login)
//! 4. Migrations of homebite then KP
//!
//! This module currently exposes the config + pool plumbing; the routers
//! land with milestone 2.
pub mod compat;
pub mod config;

pub use config::IdentityConfig;
