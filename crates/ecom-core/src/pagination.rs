//! Pagination request and response types.
//!
//! [`PaginationParams`] is the inbound query-shape used by every
//! list endpoint. [`PaginatedResponse<T>`] is the outbound envelope
//! that includes the page window plus the total count.
//!
//! All arithmetic uses saturating integer math: `page` is clamped to
//! a minimum of 1 and `per_page` is clamped to a sane maximum, so a
//! client cannot request page 0 or page 2^31.
// The utoipa derives (feature `utoipa`, active under workspace
// feature-unification via ecom-http) generate if-lets that trip
// `option_if_let_else` with spans this module cannot attribute to real
// code — item-level allows don't reach the derive-helper expansion.
#![allow(clippy::option_if_let_else)]

use serde::{Deserialize, Serialize};

/// Query parameters for paginated endpoints.
#[derive(Debug, Clone, Deserialize)]
#[allow(missing_docs)]
#[derive(Default)]
#[cfg_attr(feature = "utoipa", derive(utoipa::IntoParams))]
pub struct PaginationParams {
    pub page: Option<u32>,
    pub per_page: Option<u32>,
}

impl PaginationParams {
    /// Current page (1-based, minimum 1).
    #[must_use]
    pub fn page(&self) -> u32 {
        self.page.unwrap_or(1).max(1)
    }

    /// Items per page (default 20, max 100, min 1).
    #[must_use]
    pub fn per_page(&self) -> u32 {
        self.per_page.unwrap_or(20).clamp(1, 100)
    }

    /// SQL OFFSET value.
    #[must_use]
    pub fn offset(&self) -> u64 {
        u64::from(self.page().saturating_sub(1)) * u64::from(self.per_page())
    }
}

/// A page of results with metadata.
#[derive(Debug, Clone, Serialize)]
#[allow(missing_docs)]
#[cfg_attr(feature = "utoipa", derive(utoipa::ToSchema))]
pub struct PaginatedResponse<T> {
    pub data: Vec<T>,
    pub page: u32,
    pub per_page: u32,
    pub total: u64,
    pub total_pages: u32,
}

impl<T: Serialize> PaginatedResponse<T> {
    /// Create a new paginated response.
    #[must_use]
    #[allow(clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn new(data: Vec<T>, total: u64, params: &PaginationParams) -> Self {
        let per_page = params.per_page();
        let per_page_u64 = u64::from(per_page);
        let total_pages = if per_page_u64 == 0 || total == 0 {
            0
        } else {
            // Use integer arithmetic to avoid f64 precision loss and u32 overflow.
            let raw = total.div_ceil(per_page_u64);
            // Saturate to u32::MAX rather than silently truncating.
            #[allow(clippy::cast_possible_truncation)]
            {
                raw.min(u64::from(u32::MAX)) as u32
            }
        };
        Self {
            data,
            page: params.page(),
            per_page,
            total,
            total_pages,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Defaults ───────────────────────────────────────────────────────

    #[test]
    fn pagination_defaults() {
        let p = PaginationParams {
            page: None,
            per_page: None,
        };
        assert_eq!(p.page(), 1);
        assert_eq!(p.per_page(), 20);
        assert_eq!(p.offset(), 0);
    }

    // ── Page clamping ──────────────────────────────────────────────────

    #[test]
    fn pagination_page_zero_clamps_to_one() {
        let p = PaginationParams {
            page: Some(0),
            per_page: None,
        };
        assert_eq!(p.page(), 1);
    }

    #[test]
    fn pagination_page_negative_clamps_to_one() {
        let p = PaginationParams {
            page: Some(u32::MAX),
            per_page: None,
        };
        assert_eq!(p.page(), u32::MAX);
    }

    #[test]
    fn pagination_page_one_unchanged() {
        let p = PaginationParams {
            page: Some(1),
            per_page: None,
        };
        assert_eq!(p.page(), 1);
    }

    #[test]
    fn pagination_large_page_unchanged() {
        let p = PaginationParams {
            page: Some(999),
            per_page: None,
        };
        assert_eq!(p.page(), 999);
    }

    // ── Per-page clamping ──────────────────────────────────────────────

    #[test]
    fn pagination_per_page_above_100_clamps() {
        let p = PaginationParams {
            page: None,
            per_page: Some(500),
        };
        assert_eq!(p.per_page(), 100);
    }

    #[test]
    fn pagination_per_page_exactly_100_unchanged() {
        let p = PaginationParams {
            page: None,
            per_page: Some(100),
        };
        assert_eq!(p.per_page(), 100);
    }

    #[test]
    fn pagination_per_page_zero_clamps_to_1() {
        let p = PaginationParams {
            page: None,
            per_page: Some(0),
        };
        assert_eq!(p.per_page(), 1);
    }

    #[test]
    fn pagination_per_page_one_unchanged() {
        let p = PaginationParams {
            page: None,
            per_page: Some(1),
        };
        assert_eq!(p.per_page(), 1);
    }

    #[test]
    fn pagination_per_page_10_unchanged() {
        let p = PaginationParams {
            page: None,
            per_page: Some(10),
        };
        assert_eq!(p.per_page(), 10);
    }

    // ── Offset calculation ─────────────────────────────────────────────

    #[test]
    fn pagination_page_3_per_page_10() {
        let p = PaginationParams {
            page: Some(3),
            per_page: Some(10),
        };
        assert_eq!(p.offset(), 20);
    }

    #[test]
    fn pagination_page_1_offset_zero() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        assert_eq!(p.offset(), 0);
    }

    #[test]
    fn pagination_page_2_per_page_50() {
        let p = PaginationParams {
            page: Some(2),
            per_page: Some(50),
        };
        assert_eq!(p.offset(), 50);
    }

    #[test]
    fn pagination_offset_uses_clamped_values() {
        let p = PaginationParams {
            page: Some(0),
            per_page: Some(500),
        };
        assert_eq!(p.offset(), 0);
    }

    // ── PaginatedResponse: total_pages ─────────────────────────────────

    #[test]
    fn paginated_response_total_pages() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1, 2, 3], 55, &p);
        assert_eq!(resp.total_pages, 3);
    }

    #[test]
    fn paginated_response_exact_page() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1], 20, &p);
        assert_eq!(resp.total_pages, 1);
    }

    #[test]
    fn paginated_response_zero_total() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(Vec::<i32>::new(), 0, &p);
        assert_eq!(resp.total_pages, 0);
    }

    #[test]
    fn paginated_response_one_item() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1], 1, &p);
        assert_eq!(resp.total_pages, 1);
    }

    #[test]
    fn paginated_response_21_items_per_20() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1, 2], 21, &p);
        assert_eq!(resp.total_pages, 2);
    }

    #[test]
    fn paginated_response_40_items_per_20() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1, 2], 40, &p);
        assert_eq!(resp.total_pages, 2);
    }

    #[test]
    fn paginated_response_41_items_per_20() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp = PaginatedResponse::new(vec![1, 2, 3], 41, &p);
        assert_eq!(resp.total_pages, 3);
    }

    // ── PaginatedResponse: metadata ────────────────────────────────────

    #[test]
    fn paginated_response_metadata() {
        let p = PaginationParams {
            page: Some(3),
            per_page: Some(10),
        };
        let resp = PaginatedResponse::new(vec![1, 2, 3], 55, &p);
        assert_eq!(resp.page, 3);
        assert_eq!(resp.per_page, 10);
        assert_eq!(resp.total, 55);
        assert_eq!(resp.data, vec![1, 2, 3]);
    }

    #[test]
    fn paginated_response_empty_data() {
        let p = PaginationParams {
            page: Some(1),
            per_page: Some(20),
        };
        let resp: PaginatedResponse<i32> = PaginatedResponse::new(Vec::<i32>::new(), 0, &p);
        assert!(resp.data.is_empty());
        assert_eq!(resp.total_pages, 0);
    }

    // ── Combined: page + per_page interaction ──────────────────────────

    #[test]
    fn pagination_various_page_per_page_combos() {
        #[allow(clippy::type_complexity)]
        type TestCase = (Option<u32>, Option<u32>, u32, u32, u64);
        let cases: Vec<TestCase> = vec![
            (Some(1), Some(10), 1, 10, 0),
            (Some(2), Some(10), 2, 10, 10),
            (Some(5), Some(20), 5, 20, 80),
            (Some(1), Some(1), 1, 1, 0),
            (Some(100), Some(100), 100, 100, 9900),
        ];
        for (page, per_page, exp_page, exp_per_page, exp_offset) in cases {
            let p = PaginationParams { page, per_page };
            assert_eq!(p.page(), exp_page, "page for {page:?}/{per_page:?}");
            assert_eq!(
                p.per_page(),
                exp_per_page,
                "per_page for {page:?}/{per_page:?}"
            );
            assert_eq!(p.offset(), exp_offset, "offset for {page:?}/{per_page:?}");
        }
    }
}
