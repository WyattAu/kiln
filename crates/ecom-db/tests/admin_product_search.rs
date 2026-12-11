//! Database-backed integration tests for the admin product search filter
//! (`ProductRepo::search_all`) — the query behind
//! `GET /api/v1/admin/products?search=...`.
//!
//! Each test runs against a throwaway, isolated schema with a faithful
//! (minimal) `products` table, so no migrations are required from the
//! caller and tests never collide with each other or with real data.
//!
//! Run explicitly with:
//! `DATABASE_URL=postgres://... cargo test -p ecom-db --test admin_product_search -- --ignored`

use ecom_db::repositories::product_repo::{ProductRepo, ProductRow};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// The full `products` column surface `search_all` reads, typed to match
/// the migration-derived schema (`crates/ecom-db/migrations`) so `ProductRow`
/// decoding behaves exactly as it does in production. `{schema}` is a format
/// placeholder; literal JSON braces are doubled for `format!`.
fn create_products_ddl(schema: &str) -> String {
    format!(
        r"
CREATE TABLE {schema}.products (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name              text NOT NULL,
    slug              text UNIQUE NOT NULL,
    description       text NOT NULL DEFAULT '',
    images            jsonb NOT NULL DEFAULT '[]'::jsonb,
    is_active         boolean NOT NULL DEFAULT true,
    popularity_rank   integer NOT NULL DEFAULT 0,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now(),
    long_description  text,
    category          text NOT NULL DEFAULT 'Uncategorized',
    other_names       jsonb NOT NULL DEFAULT '[]'::jsonb,
    hidden_names      jsonb NOT NULL DEFAULT '[]'::jsonb,
    properties        jsonb NOT NULL DEFAULT '{{}}'::jsonb,
    min_price         decimal(10,2) NOT NULL DEFAULT 0.00,
    purity_label      varchar(100),
    assay_constituents jsonb NOT NULL DEFAULT '[]'::jsonb,
    hs_code           text,
    country_of_origin text,
    display_image     text,
    display_price     decimal(10,2),
    compare_at_price  numeric,
    masses            text
)"
    )
}

/// Bootstrap an isolated schema and connect a pool whose `search_path`
/// points at it. Returns `(admin_pool, repo_pool, repo, schema)`.
/// `admin_pool` stays on the default search path so teardown can
/// `DROP SCHEMA` cleanly after `repo_pool` is closed.
async fn setup(db_url: &str) -> (PgPool, PgPool, ProductRepo, String) {
    let admin = PgPoolOptions::new()
        .max_connections(2)
        .connect(db_url)
        .await
        .expect("connect admin pool");

    let schema = format!("admin_product_search_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .expect("create isolated schema");

    sqlx::query(&create_products_ddl(&schema))
        .execute(&admin)
        .await
        .expect("create products table");

    let pool = PgPoolOptions::new()
        .max_connections(4)
        .after_connect({
            let schema = schema.clone();
            move |connection, _meta| {
                let schema = schema.clone();
                Box::pin(async move {
                    sqlx::query(&format!("SET search_path TO {schema}"))
                        .execute(&mut *connection)
                        .await?;
                    Ok(())
                })
            }
        })
        .connect(db_url)
        .await
        .expect("connect test pool");

    let repo = ProductRepo::new(pool.clone());
    (admin, pool, repo, schema)
}

/// Insert one product.
async fn insert_product(
    repo_pool: &PgPool,
    name: &str,
    slug: &str,
    is_active: bool,
    other_names: &str,
    hidden_names: &str,
) {
    sqlx::query(
        "INSERT INTO products (name, slug, is_active, other_names, hidden_names) \
         VALUES ($1, $2, $3, $4::jsonb, $5::jsonb)",
    )
    .bind(name)
    .bind(slug)
    .bind(is_active)
    .bind(other_names)
    .bind(hidden_names)
    .execute(repo_pool)
    .await
    .expect("insert product");
}

fn names(rows: &[ProductRow]) -> Vec<&str> {
    rows.iter().map(|row| row.name.as_str()).collect()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn search_matches_name_slug_and_alias_arrays() {
    let db_url = std::env::var("DATABASE_URL").expect("DATABASE_URL required");
    let (admin, pool, repo, schema) = setup(&db_url).await;

    // Name match target — the NAD+ product the original bug report was about.
    insert_product(&pool, "NAD+ 500mg", "nad-500mg", true, "[]", "[]").await;
    // Slug + `other_names` alias match target.
    insert_product(
        &pool,
        "Peptide Blend",
        "bpc-157-tb-500",
        true,
        r#"["BPC 157", "Wolverine"]"#,
        "[]",
    )
    .await;
    // `hidden_names` alias match target.
    insert_product(
        &pool,
        "Melanotan II",
        "melanotan-ii",
        true,
        "[]",
        r#"["MT2", "Melanotan"]"#,
    )
    .await;
    // Controls: a distinct name, and an inactive product that must not leak
    // into other queries.
    insert_product(&pool, "Retatrutide", "retatrutide", false, "[]", "[]").await;
    insert_product(
        &pool,
        "Bacteriostatic Water",
        "bacteriostatic-water",
        true,
        r#"["BAC water"]"#,
        "[]",
    )
    .await;

    // Name, case-insensitively, with the literal `+` intact.
    let (rows, total) = repo.search_all(Some("nad+"), 1, 100).await.unwrap();
    assert_eq!(total, 1, "name ILIKE match must find exactly NAD+ 500mg");
    assert_eq!(names(&rows), vec!["NAD+ 500mg"]);

    // Substring + case folding on name.
    let (rows, total) = repo.search_all(Some("nAd"), 1, 100).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(names(&rows), vec!["NAD+ 500mg"]);

    // Slug match (hyphenated slug, query without hyphen).
    let (rows, total) = repo.search_all(Some("bpc"), 1, 100).await.unwrap();
    assert_eq!(total, 1, "slug ILIKE match must find the bpc-157 slug");
    assert_eq!(names(&rows), vec!["Peptide Blend"]);

    // `other_names` alias array match.
    let (rows, total) = repo.search_all(Some("wolverine"), 1, 100).await.unwrap();
    assert_eq!(total, 1, "other_names alias match must find Peptide Blend");
    assert_eq!(names(&rows), vec!["Peptide Blend"]);

    // `hidden_names` alias array match, case-insensitive.
    let (rows, total) = repo.search_all(Some("mt2"), 1, 100).await.unwrap();
    assert_eq!(total, 1, "hidden_names alias match must find Melanotan II");
    assert_eq!(names(&rows), vec!["Melanotan II"]);

    // Alias arrays stay scoped: the "water" in "BAC water" must not leak to
    // other products nor duplicate the name-matched row.
    let (rows, total) = repo.search_all(Some("water"), 1, 100).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(names(&rows), vec!["Bacteriostatic Water"]);

    // No match → empty result set, honest total.
    let (rows, total) = repo
        .search_all(Some("zzzz-does-not-exist"), 1, 100)
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert_eq!(total, 0);

    // Teardown.
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .expect("drop isolated schema");
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL via DATABASE_URL"]
async fn search_all_unfiltered_returns_every_product_including_inactive() {
    let db_url = std::env::var("DATABASE_URL").expect("DATABASE_URL required");
    let (admin, pool, repo, schema) = setup(&db_url).await;

    insert_product(&pool, "NAD+ 500mg", "nad-500mg", true, "[]", "[]").await;
    insert_product(&pool, "Peptide Blend", "bpc-157-tb-500", true, "[]", "[]").await;
    insert_product(&pool, "Melanotan II", "melanotan-ii", true, "[]", "[]").await;
    // Inactive products must still appear in the admin list.
    insert_product(&pool, "Retatrutide", "retatrutide", false, "[]", "[]").await;
    insert_product(
        &pool,
        "Bacteriostatic Water",
        "bacteriostatic-water",
        true,
        "[]",
        "[]",
    )
    .await;

    // `None` = no filter → all five products, active first then by name.
    let (rows, total) = repo.search_all(None, 1, 100).await.unwrap();
    assert_eq!(total, 5);
    assert_eq!(
        names(&rows),
        vec![
            "Bacteriostatic Water",
            "Melanotan II",
            "NAD+ 500mg",
            "Peptide Blend",
            "Retatrutide",
        ]
    );

    // Pagination: total stays honest while rows respect limit/offset.
    let (rows, total) = repo.search_all(None, 1, 2).await.unwrap();
    assert_eq!(total, 5);
    assert_eq!(names(&rows), vec!["Bacteriostatic Water", "Melanotan II"]);

    // Filtered pagination: four seeded names contain an 'a' (Peptide Blend
    // does not), so page 2 of the filtered set returns rows 3–4 with the
    // inactive product last.
    let (rows, total) = repo.search_all(Some("a"), 2, 2).await.unwrap();
    assert_eq!(total, 4);
    assert_eq!(names(&rows), vec!["NAD+ 500mg", "Retatrutide"]);

    // Teardown.
    pool.close().await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .expect("drop isolated schema");
}
