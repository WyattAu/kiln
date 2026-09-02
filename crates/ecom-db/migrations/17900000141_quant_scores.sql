-- Quant desk: per-customer churn risk, next-purchase prediction, segment.
CREATE TABLE IF NOT EXISTS public.customer_quant_scores (
    user_id             UUID PRIMARY KEY REFERENCES public.users(id) ON DELETE CASCADE,
    churn_risk          NUMERIC(4,3) NOT NULL DEFAULT 0,
    next_purchase_days  INTEGER,
    segment             TEXT NOT NULL DEFAULT 'new'
                        CHECK (segment IN ('champion', 'loyal', 'at_risk', 'cant_lose', 'lost', 'new')),
    scored_at           TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_quant_segment ON public.customer_quant_scores (segment);
CREATE INDEX IF NOT EXISTS idx_quant_churn ON public.customer_quant_scores (churn_risk DESC);
