//! Tenant theme overrides (G-STORE-01).
//!
//! A singleton JSONB patch applied over the compiled brand.toml theme
//! at tenant-config time. Values are validated by the admin API before
//! they reach this table.

use serde_json::Value;
use sqlx::postgres::PgPool;

pub struct ThemeRepo {
    pool: PgPool,
}

impl ThemeRepo {
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The stored override patch (`{}` when never customized).
    pub async fn get(&self) -> Result<Value, sqlx::Error> {
        let (v,): (Value,) = sqlx::query_as(
            r"SELECT theme FROM tenant_theme_overrides WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or((serde_json::json!({}),));
        Ok(v)
    }

    /// Replace the override patch and invalidate nothing here (the
    /// tenant-config cache is dropped by the caller).
    pub async fn upsert(
        &self,
        theme: &Value,
        updated_by: Option<&str>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO tenant_theme_overrides (id, theme, updated_by)
                    VALUES (1, $1, $2)
               ON CONFLICT (id) DO UPDATE
                    SET theme = EXCLUDED.theme,
                        updated_by = EXCLUDED.updated_by,
                        updated_at = now()"#,
        )
        .bind(theme)
        .bind(updated_by)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
