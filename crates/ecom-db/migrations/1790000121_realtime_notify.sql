-- Realtime push bridge: NOTIFY on payment/order status changes.
--
-- The payment SSE endpoint (`GET /payments/{id}/stream`) historically
-- polled the DB every 5s per connection. A `PgListener` task now
-- subscribes to these channels and wakes watchers the moment a status
-- flips (the 5s/30s poll remains as a backstop for missed notifies).
-- Payload: {"payment_id"|"order_id": "<uuid>", "status": "<text>"}.

CREATE OR REPLACE FUNCTION public.notify_payment_status()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_notify(
        'payments',
        json_build_object('payment_id', NEW.id, 'status', NEW.status)::text
    );
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS payments_status_notify ON public.payments;
CREATE TRIGGER payments_status_notify
    AFTER UPDATE OF status ON public.payments
    FOR EACH ROW
    WHEN (OLD.status IS DISTINCT FROM NEW.status)
    EXECUTE FUNCTION public.notify_payment_status();

CREATE OR REPLACE FUNCTION public.notify_order_status()
RETURNS trigger
LANGUAGE plpgsql
AS $$
BEGIN
    PERFORM pg_notify(
        'orders',
        json_build_object('order_id', NEW.id, 'status', NEW.status)::text
    );
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS orders_status_notify ON public.orders;
CREATE TRIGGER orders_status_notify
    AFTER UPDATE OF status ON public.orders
    FOR EACH ROW
    WHEN (OLD.status IS DISTINCT FROM NEW.status)
    EXECUTE FUNCTION public.notify_order_status();
