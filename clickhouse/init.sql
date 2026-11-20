CREATE DATABASE IF NOT EXISTS analytics;

-- ClickHouse mirrors (G-ANALYTICS-02 slice 1).
-- ReplacingMergeTree(updated_at): re-synced rows from the rolling
-- window dedupe on merge; queries use FINAL.

CREATE TABLE IF NOT EXISTS analytics.orders_mirror
(
    id            UUID,
    order_number  String,
    status        LowCardinality(String),
    total         Decimal(10, 2),
    currency      LowCardinality(String),
    -- Pseudonymized customer key (lowercased email, '' when unknown).
    -- Enables cohort/retention aggregation without storing PII.
    customer_key  String,
    created_at    DateTime('UTC'),
    updated_at    DateTime('UTC')
)
ENGINE = ReplacingMergeTree(updated_at)
ORDER BY id;

CREATE TABLE IF NOT EXISTS analytics.page_views_mirror
(
    id         UUID,
    page_type  LowCardinality(String),
    created_at DateTime('UTC')
)
ENGINE = ReplacingMergeTree
ORDER BY (id, created_at);

CREATE TABLE IF NOT EXISTS analytics.order_items_mirror
(
    order_id     UUID,
    product_name String,
    variant_name String,
    price        Decimal(10, 2),
    quantity     UInt32,
    status       LowCardinality(String),
    synced_at    DateTime('UTC')
)
ENGINE = ReplacingMergeTree(synced_at)
ORDER BY (order_id, product_name, variant_name);

CREATE TABLE IF NOT EXISTS analytics.catalog_mirror
(
    id             UUID,
    slug           String,
    name           String,
    display_price  Nullable(Decimal(10, 2)),
    is_active      Bool,
    synced_at      DateTime('UTC')
)
ENGINE = ReplacingMergeTree(synced_at)
ORDER BY slug;
