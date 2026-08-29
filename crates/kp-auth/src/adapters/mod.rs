//! Storage adapters for the port traits.

#[cfg(feature = "postgres")]
pub mod postgres;

pub use postgres::{PgIdentityProvider, PgSessionStore};
