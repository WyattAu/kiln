//! Filter types for paginated list endpoints.

use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::enums::BatchStatus;

/// Filter applied to the batch list endpoint.
///
/// All fields are optional. A `None` value disables the corresponding
/// filter; the SQL layer combines clauses with `IS NULL OR ...` so
/// missing filters degrade to "no filter" without per-field branching.
#[allow(clippy::module_name_repetitions)]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListBatchesFilter {
    /// Free-text substring filter on `batch_number` (case-insensitive).
    pub search: Option<String>,
    /// Restrict to a specific batch status (e.g. `quarantined`).
    pub status: Option<BatchStatus>,
    /// Restrict to a specific product variant.
    pub product_variant_id: Option<Uuid>,
    /// Only batches expiring within 30 days (server-side, pagination-safe).
    #[serde(default)]
    pub expiring_soon: bool,
    /// Only batches without an own purity COA URL.
    #[serde(default)]
    pub missing_purity_coa: bool,
    /// Only batches below 10% remaining stock.
    #[serde(default)]
    pub low_stock: bool,
    /// Sort column. Defaults to [`BatchesSortColumn::CreatedAt`].
    #[serde(default)]
    pub sort_by: BatchesSortColumn,
    /// Sort direction. Defaults to [`SortOrder::Desc`].
    #[serde(default)]
    pub sort_order: SortOrder,
}

/// Columns supported for sorting batch list results.
///
/// The string representations are stable and used in the `?sort_by=`
/// URL parameter and the SQL `CASE WHEN` clauses; do not rename
/// without updating the route layer in `ecom-http` and the
/// `LIST_ACTIVE` / `LIST_ALL` const-SQL strings in
/// `crates/ecom-db/src/repositories/batch_repo.rs`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum BatchesSortColumn {
    /// Sort by batch number.
    BatchNumber,
    /// Sort by expiry date.
    ExpiryDate,
    /// Sort by creation timestamp. Default.
    #[default]
    CreatedAt,
    /// Sort by last-updated timestamp.
    UpdatedAt,
}

impl BatchesSortColumn {
    /// Returns the canonical lowercase string used in the `?sort_by=` URL
    /// parameter and the SQL `CASE WHEN` clauses.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::BatchNumber => "batch_number",
            Self::ExpiryDate => "expiry_date",
            Self::CreatedAt => "created_at",
            Self::UpdatedAt => "updated_at",
        }
    }
}

impl FromStr for BatchesSortColumn {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "batch_number" => Ok(Self::BatchNumber),
            "expiry_date" => Ok(Self::ExpiryDate),
            "created_at" => Ok(Self::CreatedAt),
            "updated_at" => Ok(Self::UpdatedAt),
            other => Err(format!(
                "`{other}` is not a valid sort column. Expected one of \
                 `batch_number`, `expiry_date`, `created_at`, `updated_at`."
            )),
        }
    }
}

/// Direction of sort for batch list results.
///
/// Defaults to [`SortOrder::Desc`] so the most-recently-created batch
/// appears first when no `?sort_order=` parameter is supplied.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SortOrder {
    /// Ascending.
    Asc,
    /// Descending. Default.
    #[default]
    Desc,
}

impl SortOrder {
    /// Returns the canonical lowercase string used in the `?sort_order=`
    /// URL parameter and the SQL `CASE WHEN` clauses.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }
}

impl FromStr for SortOrder {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "asc" => Ok(Self::Asc),
            "desc" => Ok(Self::Desc),
            other => Err(format!(
                "`{other}` is not a valid sort order. Expected `asc` or `desc`."
            )),
        }
    }
}
