//! Test doubles for the catalog seam.
//!
//! Gated behind the `testing` feature rather than `cfg(test)` so brand repos
//! and integration suites (which compile against the crate as a dependency)
//! can build fakes too — dogfooding a tool surface requires being able to
//! stand a fake catalog up in a test.

use async_trait::async_trait;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::AgentError;
use crate::port::{AgentCatalogPort, AgentProduct, AgentVariant};

/// A deterministic in-memory catalog.
///
/// Three behaviours are supported because the tool layer's defensive code
/// needs all of them: normal, *disobedient* (ignores `limit`, to prove the
/// server still clamps), and *failing* (to prove errors surface honestly).
#[derive(Debug, Default)]
pub struct FakeCatalog {
    products: Vec<AgentProduct>,
    mode: Mode,
    calls: AtomicUsize,
    last_query: Mutex<Option<String>>,
}

#[derive(Debug, Default)]
enum Mode {
    /// Serve `products`, honouring `limit`.
    #[default]
    Normal,
    /// Return `products.len()` fresh items regardless of `limit`.
    Disobedient,
    /// Always fail as unavailable.
    Failing,
}

impl FakeCatalog {
    /// A catalog with `n` generated products.
    pub fn with_products(n: usize) -> Self {
        Self {
            products: (0..n).map(Self::product).collect(),
            mode: Mode::Normal,
            calls: AtomicUsize::new(0),
            last_query: Mutex::new(None),
        }
    }

    /// A catalog preloaded with specific products.
    #[must_use]
    #[allow(clippy::missing_const_for_fn, reason = "builds a Vec at runtime")]
    pub fn from_products(products: Vec<AgentProduct>) -> Self {
        Self {
            products,
            mode: Mode::Normal,
            calls: AtomicUsize::new(0),
            last_query: Mutex::new(None),
        }
    }

    /// A catalog that returns `n` products and ignores any `limit` —
    /// exercises the server's own truncation.
    pub fn always_returns(n: usize) -> Self {
        Self {
            products: (0..n).map(Self::product).collect(),
            mode: Mode::Disobedient,
            calls: AtomicUsize::new(0),
            last_query: Mutex::new(None),
        }
    }

    /// A catalog whose every call fails as unavailable.
    #[must_use]
    #[allow(clippy::missing_const_for_fn, reason = "uses AtomicUsize::new")]
    pub fn failing() -> Self {
        Self {
            products: Vec::new(),
            mode: Mode::Failing,
            calls: AtomicUsize::new(0),
            last_query: Mutex::new(None),
        }
    }

    /// The products this catalog serves.
    pub fn products(&self) -> &[AgentProduct] {
        &self.products
    }

    /// How many backend calls have been made.
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// The most recent query string seen by `search`/`suggest`.
    pub fn last_query(&self) -> Option<String> {
        self.last_query.lock().ok().and_then(|q| q.clone())
    }

    /// Names drawn from a real supplement catalog, so a test that searches
    /// for "whey" is testing search behaviour rather than accidentally
    /// matching an index number.
    const CATALOG: [(&str, &str, &str); 6] = [
        ("whey-isolate-1kg", "Whey Isolate 1kg", "Protein"),
        ("whey-concentrate-2kg", "Whey Concentrate 2kg", "Protein"),
        (
            "creatine-monohydrate-500g",
            "Creatine Monohydrate 500g",
            "Performance",
        ),
        ("pre-workout-berry", "Pre-Workout Berry", "Performance"),
        ("casein-1kg", "Casein 1kg", "Protein"),
        ("collagen-powder-500g", "Collagen Powder 500g", "Wellness"),
    ];

    fn product(i: usize) -> AgentProduct {
        let (slug, name, category) = Self::CATALOG[i % Self::CATALOG.len()];
        let price = 10 + (i as u64 % 40);
        AgentProduct {
            slug: format!("{slug}-{i}"),
            name: name.to_string(),
            category: Some(category.to_string()),
            price_from: Some(format!("{price}.99")),
            compare_at_price: None,
            image_url: None,
            rating: None,
            review_count: 0,
            variants: vec![AgentVariant {
                name: "Default".into(),
                price: format!("{price}.99"),
            }],
        }
    }

    /// Naive case-insensitive match over the fields a shopper would expect a
    /// search to consider: name, category and slug.
    fn matches(p: &AgentProduct, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        p.name.to_lowercase().contains(&q)
            || p.slug.to_lowercase().contains(&q)
            || p.category
                .as_deref()
                .is_some_and(|c| c.to_lowercase().contains(&q))
    }

    /// A catalog serving `n` suggestions, for `suggest` tests.
    #[must_use]
    pub fn always_suggests(n: usize) -> Self {
        Self {
            products: (0..n)
                .map(|i| AgentProduct {
                    slug: format!("suggestion-{i}"),
                    ..Self::product(i)
                })
                .collect(),
            mode: Mode::Disobedient,
            calls: AtomicUsize::new(0),
            last_query: Mutex::new(None),
        }
    }
}

#[async_trait]
impl AgentCatalogPort for FakeCatalog {
    async fn search(&self, query: &str, limit: i64) -> Result<Vec<AgentProduct>, AgentError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut q) = self.last_query.lock() {
            *q = Some(query.to_string());
        }
        match self.mode {
            Mode::Failing => Err(AgentError::Unavailable("fake catalog is failing".into())),
            Mode::Disobedient => Ok(self.products.clone()),
            Mode::Normal => Ok(self
                .products
                .iter()
                .filter(|p| Self::matches(p, query))
                .take(usize::try_from(limit).unwrap_or(0))
                .cloned()
                .collect()),
        }
    }

    async fn get_by_slug(&self, slug: &str) -> Result<Option<AgentProduct>, AgentError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            Mode::Failing => Err(AgentError::Unavailable("fake catalog is failing".into())),
            Mode::Disobedient => Ok(self.products.first().cloned()),
            Mode::Normal => Ok(self.products.iter().find(|p| p.slug == slug).cloned()),
        }
    }

    async fn suggest(&self, query: &str, limit: i64) -> Result<Vec<String>, AgentError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut q) = self.last_query.lock() {
            *q = Some(query.to_string());
        }
        match self.mode {
            Mode::Failing => Err(AgentError::Unavailable("fake catalog is failing".into())),
            _ => Ok(self
                .products
                .iter()
                .map(|p| p.slug.clone())
                .take(usize::try_from(limit).unwrap_or(0))
                .collect()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn normal_mode_honours_limit() {
        let c = FakeCatalog::with_products(12);
        assert_eq!(c.search("protein", 3).await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn normal_mode_filters_by_query() {
        let c = FakeCatalog::with_products(6);
        assert_eq!(
            c.search("whey", 10).await.unwrap().len(),
            2,
            "two whey products in the fixture catalog"
        );
        assert_eq!(c.search("creatine", 10).await.unwrap().len(), 1);
        assert_eq!(
            c.search("protein", 10).await.unwrap().len(),
            3,
            "category is searchable, not just the name"
        );
        assert_eq!(c.search("nothing-matches", 10).await.unwrap().len(), 0);
    }

    #[tokio::test]
    async fn calls_are_counted() {
        let c = FakeCatalog::with_products(1);
        assert_eq!(c.calls(), 0);
        let _ = c.get_by_slug(&c.products()[0].slug.clone()).await;
        assert_eq!(c.calls(), 1);
    }

    #[tokio::test]
    async fn last_query_is_captured() {
        let c = FakeCatalog::with_products(1);
        let _ = c.search("whey isolate", 5).await;
        assert_eq!(c.last_query().as_deref(), Some("whey isolate"));
    }

    #[tokio::test]
    async fn failing_mode_fails_every_operation() {
        let c = FakeCatalog::failing();
        assert!(c.search("x", 1).await.is_err());
        assert!(c.get_by_slug("x").await.is_err());
        assert!(c.suggest("x", 1).await.is_err());
    }

    #[tokio::test]
    async fn absent_slug_is_none_not_an_error() {
        let c = FakeCatalog::with_products(2);
        assert!(c.get_by_slug("ghost").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn every_generated_slug_is_unique() {
        // The catalog is built modulo its length, so asking for more products
        // than names would produce duplicate slugs — which would silently
        // break get_by_slug. Assert the property rather than trusting it.
        let c = FakeCatalog::with_products(24);
        let mut slugs: Vec<&str> = c.products().iter().map(|p| p.slug.as_str()).collect();
        slugs.sort_unstable();
        let before = slugs.len();
        slugs.dedup();
        assert_eq!(before, slugs.len(), "fixture generated duplicate slugs");
    }
}
