-- Email audit log — records every transactional email sent through the system.
-- Covers order confirmations, invoices, shipping notices, refund emails,
-- subscription events, and any future email type.
CREATE TABLE IF NOT EXISTS public.email_log (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    message_id      text,                    -- Resend's ID (for delivery tracking cross-ref)
    template_name   text NOT NULL,           -- "order_confirmation", "invoice", "payment_received", etc.
    recipient       text NOT NULL,           -- customer email address
    subject         text NOT NULL,           -- email subject line
    order_id        uuid REFERENCES public.orders(id) ON DELETE SET NULL,
    status          text NOT NULL DEFAULT 'sent',  -- sent | failed
    attempts        integer NOT NULL DEFAULT 1,
    error_message   text,
    sent_at         timestamptz NOT NULL DEFAULT now(),
    metadata        jsonb                    -- arbitrary context (invoice_number, tracking_url, etc.)
);

-- Indexes for common admin-panel queries
CREATE INDEX IF NOT EXISTS idx_email_log_sent_at ON public.email_log (sent_at DESC);
CREATE INDEX IF NOT EXISTS idx_email_log_recipient ON public.email_log (recipient);
CREATE INDEX IF NOT EXISTS idx_email_log_order_id ON public.email_log (order_id) WHERE order_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_email_log_status ON public.email_log (status) WHERE status = 'failed';
CREATE INDEX IF NOT EXISTS idx_email_log_template ON public.email_log (template_name);
