-- Customer referral codes use an opaque encrypted token plus a keyed blind
-- index. The plaintext email is never stored in this table.
CREATE TABLE IF NOT EXISTS customer_referral_codes (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    email_ciphertext BYTEA NOT NULL,
    email_blind_index BYTEA NOT NULL UNIQUE,
    promo_code_id UUID NOT NULL REFERENCES promo_codes(id) ON DELETE RESTRICT,
    discount_percent NUMERIC(5,2) NOT NULL DEFAULT 10,
    is_active BOOLEAN NOT NULL DEFAULT true,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ,
    CONSTRAINT customer_referral_discount_range
        CHECK (discount_percent >= 0 AND discount_percent <= 100)
);

CREATE INDEX IF NOT EXISTS idx_customer_referral_codes_active
    ON customer_referral_codes (code)
    WHERE is_active = true;
