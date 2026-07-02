//! Email rendering and sending via Resend API.

pub mod client;
pub mod templates;

pub use client::{Attachment, EmailClient};
