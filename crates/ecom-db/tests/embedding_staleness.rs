//! Live proof that product updates invalidate stale embeddings — and only
//! then.
//!
//! Semantic search retrieves against `products.embedding`; the backfill
//! worker re-embeds rows whose embedding IS NULL. The join between those
//! two facts is this repository's UPDATE rule: when the text a vector was
//! computed FROM changes (name, category, description), the vector must be
//! dropped so the worker's next cycle refreshes it. Without the rule, a
//! renamed dish is retrieved by its old name forever — search results that
//! are still returned and still wrong, the silent failure the embedding
//! pipeline exists to prevent.
//!
//! The converse matters just as much: an update that does not touch the
//! embedded text (images, price, popularity) must NOT drop the vector —
//! otherwise every unrelated edit would enqueue the whole catalog for
//! re-embedding.
//!
//! Requires `DATABASE_URL` on a migrated database (the gate's scratch
//! pgvector). Marked `#[ignore]` like the other live tests — the gate runs
//! it via `--ignored`.

use ecom_db::repositories::product_repo::{ProductRepo, UpdateProduct};
use rust_decimal::Decimal;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

async fn pool() -> sqlx::PgPool {
    let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
    PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("connect")
}

/// Insert a product with a non-NULL embedding, as the backfill would leave
/// it. Returns the id.
async fn embedded_product(pool: &sqlx::PgPool, name: &str) -> Uuid {
    let id: (Uuid,) = sqlx::query_as(
        "INSERT INTO products (name, slug, category, description, embedding, is_active)
         VALUES ($1, $2, 'Japanese', 'katsu', $3::vector, true) RETURNING id",
    )
    .bind(name)
    .bind(format!("EMB-{}", Uuid::new_v4()))
    .bind(format!("[{}]", "0.25,".repeat(383) + "0.25"))
    .fetch_one(pool)
    .await
    .expect("insert product");
    id.0
}

async fn embedding_is_null(pool: &sqlx::PgPool, id: Uuid) -> bool {
    let (n,): (bool,) =
        sqlx::query_as("SELECT embedding::text IS NULL FROM products WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("select embedding");
    n
}

const fn text_update(
    name: Option<String>,
    category: Option<String>,
    description: Option<String>,
) -> UpdateProduct {
    UpdateProduct {
        name,
        slug: None,
        description,
        images: None,
        is_active: None,
        popularity_rank: None,
        long_description: None,
        category,
        other_names: None,
        hidden_names: None,
        properties: None,
        min_price: None,
        purity_label: None,
        assay_constituents: None,
        hs_code: None,
        country_of_origin: None,
        vendor_id: None,
    }
}

/// A renamed product loses its vector — the backfill will re-embed it.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_name_change_drops_the_embedding() {
    let pool = pool().await;
    let repo = ProductRepo::new(pool.clone());
    let id = embedded_product(&pool, "Chicken Katsu Curry").await;
    assert!(
        !embedding_is_null(&pool, id).await,
        "fixture must start embedded"
    );

    repo.update(
        id,
        text_update(Some("Chicken Katsu Don".into()), None, None),
    )
    .await
    .expect("update");
    assert!(
        embedding_is_null(&pool, id).await,
        "a renamed product must not keep the old name's vector"
    );
    let _ = sqlx::query("DELETE FROM products WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
}

/// Setting a field to the value it already has is NOT a change — the vector
/// survives a no-op text update.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_same_text_update_keeps_the_embedding() {
    let pool = pool().await;
    let repo = ProductRepo::new(pool.clone());
    let id = embedded_product(&pool, "Miso Soup").await;
    assert!(!embedding_is_null(&pool, id).await);

    repo.update(id, text_update(Some("Miso Soup".into()), None, None))
        .await
        .expect("update");
    assert!(
        !embedding_is_null(&pool, id).await,
        "re-writing identical text must not enqueue a re-embed"
    );
    let _ = sqlx::query("DELETE FROM products WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
}

/// An unrelated edit (images, price, popularity) keeps the vector — the
/// catalog must not re-embed on every touch.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_non_text_update_keeps_the_embedding() {
    let pool = pool().await;
    let repo = ProductRepo::new(pool.clone());
    let id = embedded_product(&pool, "Tonkotsu Ramen").await;
    assert!(!embedding_is_null(&pool, id).await);

    let mut input = text_update(None, None, None);
    input.images = Some(serde_json::Value::Array(vec![serde_json::Value::String(
        "ramen-2.jpg".into(),
    )]));
    input.min_price = Some(Decimal::new(1299, 2));
    repo.update(id, input).await.expect("update");
    assert!(
        !embedding_is_null(&pool, id).await,
        "a price/image edit must not drop the vector"
    );
    let _ = sqlx::query("DELETE FROM products WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
}

/// A category change is a text change — the category is embedded too.
#[tokio::test]
#[ignore = "needs a live DATABASE_URL; the gate runs it via --ignored"]
async fn a_category_change_drops_the_embedding() {
    let pool = pool().await;
    let repo = ProductRepo::new(pool.clone());
    let id = embedded_product(&pool, "Onigiri").await;
    assert!(!embedding_is_null(&pool, id).await);

    repo.update(id, text_update(None, Some("Snacks".into()), None))
        .await
        .expect("update");
    assert!(
        embedding_is_null(&pool, id).await,
        "category participates in the embedded text"
    );
    let _ = sqlx::query("DELETE FROM products WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await;
}
