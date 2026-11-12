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
