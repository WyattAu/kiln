-- Keel persistence (compliance matrix, gate decisions, landed-cost quotes).
-- The keel-compliance and keel-landed-cost crates define the domain types;
-- these tables persist their outputs so the evidence log and quotes
-- survive restarts.

CREATE TABLE IF NOT EXISTS keel_matrix_entries (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    hs_prefix      text NOT NULL,
    lane           text NOT NULL CHECK (lane IN ('uk', 'us', 'eu')),
    required_docs  jsonb NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_keel_matrix_hs_lane
    ON keel_matrix_entries (hs_prefix, lane);

CREATE TABLE IF NOT EXISTS keel_gate_decisions (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    merchant_id    text NOT NULL,
    hs_code        text NOT NULL,
    lane           text NOT NULL CHECK (lane IN ('uk', 'us', 'eu')),
    outcome        text NOT NULL CHECK (outcome IN ('pass', 'blocked', 'ungated')),
    missing_docs   jsonb,
    provided_docs  jsonb,
    decided_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_keel_gate_merchant
    ON keel_gate_decisions (merchant_id, decided_at DESC);

CREATE TABLE IF NOT EXISTS keel_quotes (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    hs_code           text NOT NULL,
    origin            text NOT NULL,
    units             bigint NOT NULL,
    unit_fob_minor    bigint NOT NULL,
    freight_minor     bigint NOT NULL,
    insurance_bp      integer NOT NULL,
    brokerage_minor   bigint NOT NULL,
    haulage_minor     bigint NOT NULL,
    duty_rate_bp      integer NOT NULL,
    schedule_label    text NOT NULL,
    goods_minor       bigint NOT NULL,
    duty_minor        bigint NOT NULL,
    insurance_minor   bigint NOT NULL,
    total_minor       bigint NOT NULL,
    per_unit_minor    bigint NOT NULL,
    markup_over_fob_bp bigint NOT NULL,
    quoted_at         timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_keel_quotes_hs
    ON keel_quotes (hs_code, quoted_at DESC);
