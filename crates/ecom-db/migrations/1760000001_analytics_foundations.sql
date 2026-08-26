-- Modular analytics foundation. Operational commerce tables remain authoritative.
CREATE TABLE IF NOT EXISTS public.analytics_sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    visitor_id text NOT NULL,
    client_session_id uuid,
    started_at timestamptz NOT NULL DEFAULT now(),
    last_seen_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,
    landing_path text,
    landing_url text,
    referrer_url text,
    referrer_domain text,
    normalized_channel text,
    utm_source text,
    utm_medium text,
    utm_campaign text,
    utm_content text,
    utm_term text,
    utm_id text,
    country_code text,
    city text,
    browser_family text,
    browser_major_version text,
    os_family text,
    device_class text,
    is_mobile boolean,
    screen_bucket text,
    viewport_bucket text,
    locale text,
    timezone text,
    raw_user_agent text,
    client_ip inet,
    analytics_enabled boolean NOT NULL DEFAULT true,
    marketing_enabled boolean NOT NULL DEFAULT false,
    is_internal boolean NOT NULL DEFAULT false,
    is_bot boolean NOT NULL DEFAULT false,
    event_count integer NOT NULL DEFAULT 0,
    converted boolean NOT NULL DEFAULT false,
    UNIQUE (visitor_id, client_session_id)
);
CREATE INDEX IF NOT EXISTS idx_analytics_sessions_started ON public.analytics_sessions (started_at DESC);
CREATE INDEX IF NOT EXISTS idx_analytics_sessions_channel ON public.analytics_sessions (normalized_channel);

CREATE TABLE IF NOT EXISTS public.analytics_touchpoints (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    visitor_id text NOT NULL,
    session_id uuid NOT NULL REFERENCES public.analytics_sessions(id) ON DELETE CASCADE,
    occurred_at timestamptz NOT NULL DEFAULT now(),
    touch_type text NOT NULL,
    channel text NOT NULL,
    source text,
    medium text,
    campaign text,
    content text,
    term text,
    campaign_id text,
    referrer_url text,
    referrer_domain text,
    landing_path text,
    is_direct boolean NOT NULL DEFAULT false,
    is_internal boolean NOT NULL DEFAULT false
);
CREATE INDEX IF NOT EXISTS idx_analytics_touchpoints_visitor ON public.analytics_touchpoints (visitor_id, occurred_at);

CREATE TABLE IF NOT EXISTS public.analytics_identity_links (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    visitor_id text NOT NULL,
    customer_id uuid,
    email_key text,
    linked_by text NOT NULL,
    source_type text NOT NULL,
    source_id text NOT NULL,
    confidence numeric NOT NULL DEFAULT 0,
    first_linked_at timestamptz NOT NULL DEFAULT now(),
    last_confirmed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_analytics_identity_visitor ON public.analytics_identity_links (visitor_id);

CREATE TABLE IF NOT EXISTS public.order_attribution (
    order_id uuid PRIMARY KEY REFERENCES public.orders(id) ON DELETE CASCADE,
    visitor_id text,
    client_session_id uuid,
    customer_id uuid,
    email_key text,
    first_touch_channel text,
    last_touch_channel text,
    last_non_direct_channel text,
    first_touch_campaign_id text,
    last_touch_campaign_id text,
    last_non_direct_campaign_id text,
    touchpoint_count integer NOT NULL DEFAULT 0,
    touchpoints jsonb NOT NULL DEFAULT '[]'::jsonb,
    captured_at timestamptz NOT NULL DEFAULT now(),
    schema_version smallint NOT NULL DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_order_attribution_channels ON public.order_attribution (last_non_direct_channel);

CREATE TABLE IF NOT EXISTS public.order_status_history (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    from_status text,
    to_status text NOT NULL,
    changed_at timestamptz NOT NULL DEFAULT now(),
    changed_by uuid,
    source text NOT NULL DEFAULT 'system',
    metadata jsonb NOT NULL DEFAULT '{}'::jsonb
);
CREATE INDEX IF NOT EXISTS idx_order_status_history_order ON public.order_status_history (order_id, changed_at);

CREATE TABLE IF NOT EXISTS public.inventory_movements (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    product_variant_id uuid NOT NULL REFERENCES public.product_variants(id),
    batch_id uuid REFERENCES public.batches(id),
    movement_type text NOT NULL,
    quantity_delta integer NOT NULL,
    quantity_before integer,
    quantity_after integer,
    unit_cost numeric,
    source_type text,
    source_id text,
    reason text,
    actor_id uuid,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_inventory_movements_variant ON public.inventory_movements (product_variant_id, created_at);

CREATE TABLE IF NOT EXISTS public.order_tax_lines (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id uuid NOT NULL REFERENCES public.orders(id) ON DELETE CASCADE,
    tax_type text NOT NULL,
    country_code text,
    region_code text,
    taxable_base numeric NOT NULL DEFAULT 0,
    rate numeric NOT NULL DEFAULT 0,
    tax_amount numeric NOT NULL DEFAULT 0,
    exemption_reason text,
    captured_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_order_tax_lines_order ON public.order_tax_lines (order_id);

CREATE TABLE IF NOT EXISTS public.rfm_scores (
    customer_key text NOT NULL,
    window_end date NOT NULL,
    window_start date NOT NULL,
    recency_days integer NOT NULL,
    frequency_orders integer NOT NULL,
    monetary_net_revenue numeric NOT NULL,
    recency_score smallint NOT NULL,
    frequency_score smallint NOT NULL,
    monetary_score smallint NOT NULL,
    rfm_code text NOT NULL,
    segment text NOT NULL,
    model_version text NOT NULL,
    scored_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (customer_key, window_end, model_version)
);

CREATE TABLE IF NOT EXISTS public.ltv_predictions (
    customer_key text NOT NULL,
    model_name text NOT NULL,
    model_version text NOT NULL,
    horizon_days integer NOT NULL,
    predicted_orders numeric NOT NULL DEFAULT 0,
    predicted_revenue numeric NOT NULL DEFAULT 0,
    predicted_contribution_margin numeric,
    repeat_probability numeric NOT NULL DEFAULT 0,
    predicted_next_order_at timestamptz,
    lower_bound numeric,
    upper_bound numeric,
    confidence_level text NOT NULL,
    trained_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (customer_key, model_name, model_version, horizon_days)
);

CREATE TABLE IF NOT EXISTS public.marketing_spend (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    spend_date date NOT NULL,
    source text NOT NULL,
    medium text,
    campaign_id text,
    currency text NOT NULL,
    spend numeric NOT NULL CHECK (spend >= 0),
    imported_at timestamptz NOT NULL DEFAULT now(),
    import_source text NOT NULL DEFAULT 'manual_csv',
    UNIQUE (spend_date, source, medium, campaign_id, currency, import_source)
);

-- ── Order status history trigger ─────────────────────────────────
-- Every order INSERT and status transition is recorded into
-- order_status_history by the database itself, so all transition paths
-- (creation, payment confirmation, admin changes, cancellation, refunds)
-- are captured exactly once.
CREATE OR REPLACE FUNCTION public.record_order_status_history()
RETURNS trigger AS $$
BEGIN
    INSERT INTO public.order_status_history (order_id, from_status, to_status, source, metadata)
    VALUES (
        NEW.id,
        CASE WHEN TG_OP = 'UPDATE' THEN OLD.status::text ELSE NULL END,
        NEW.status::text,
        CASE WHEN TG_OP = 'INSERT' THEN 'order_create' ELSE 'system' END,
        jsonb_build_object('order_number', NEW.order_number)
    );
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_orders_status_history ON public.orders;
CREATE TRIGGER trg_orders_status_history
AFTER INSERT OR UPDATE OF status ON public.orders
FOR EACH ROW EXECUTE FUNCTION public.record_order_status_history();
