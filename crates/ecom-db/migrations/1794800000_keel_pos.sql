-- Keel POs: purchase orders with compliance gate enforcement.
-- A PO may only exist if a passing gate decision covers its
-- (hs_code, lane); default-deny per keel-compliance. The passing
-- gate decision is linked for the audit trail.

CREATE TABLE IF NOT EXISTS keel_pos (
    id               uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    merchant_id      text NOT NULL,
    po_number        text NOT NULL UNIQUE,
    hs_code          text NOT NULL,
    lane             text NOT NULL CHECK (lane IN ('uk', 'us', 'eu')),
    units            bigint NOT NULL CHECK (units > 0),
    unit_fob_minor   bigint NOT NULL CHECK (unit_fob_minor >= 0),
    gate_decision_id uuid REFERENCES keel_gate_decisions(id),
    status           text NOT NULL DEFAULT 'gate_passed'
                     CHECK (status IN ('gate_passed', 'submitted',
                                       'shipped', 'cancelled')),
    created_at       timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_keel_pos_merchant
    ON keel_pos (merchant_id, created_at DESC);
