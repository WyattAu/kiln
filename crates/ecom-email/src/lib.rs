//! Email rendering and sending via Resend API.

// The catalog-coverage snapshot test in `templates::tests` builds a single
// `serde_json::json!({...})` literal with ~60 keys, which trips the default
// 128 macro-recursion limit. 256 is comfortably above that and below the
// hard 1024 compiler ceiling.
#![recursion_limit = "256"]

pub mod client;
pub mod i18n;
pub mod money;
pub mod preview;
pub mod templates;
pub mod unsubscribe;

pub use client::{Attachment, EmailClient};
