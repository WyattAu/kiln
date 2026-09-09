# Chat — design (parked until the pilot proves the loop)

Customer ↔ vendor/kitchen messaging per order over the existing
realtime spine. Deliberately NOT built yet: support email/phone covers
the pilot, and chat adds a moderation + SLA surface we shouldn't carry
until order volume justifies it. This doc fixes the design so the
build is a straight port when triggered.

## Scope

- Per-order threads: customer ↔ the fulfilling vendor's staff.
- No cross-order threads, no broadcast, no marketing channel.
- Text only (no attachments at launch — moderation surface).

## Transport

Reuse `ecom-realtime`: topic `chat:order:{order_id}` on the existing
hub (same spine as `order:{id}` status events; Redis Streams bridge
already fans out cross-replica). Delivery: WS `order:{id}` consumers
subscribe to the sibling topic; REST fallback via `GET after=message`.

## Data model

```sql
CREATE TABLE order_chat_messages (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    order_id UUID NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    sender_role TEXT NOT NULL CHECK (sender_role IN ('customer','vendor','admin')),
    sender_user_id UUID REFERENCES users(id) ON DELETE SET NULL,
    body TEXT NOT NULL CHECK (char_length(body) BETWEEN 1 AND 2000),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX idx_chat_order_created ON order_chat_messages (order_id, created_at DESC);
```

- REST: `GET/POST /api/v1/orders/{token}/chat` (token = customer),
  `GET/POST /api/v1/admin/orders/{id}/chat` (vendor/admin). Same auth
  split as the status endpoints.
- Hub publish on POST (authoritative write → hub broadcast, same
  pattern as status transitions).

## Rules

- Window: opens at `paid`, closes 24 h after `collected` (then read-only).
- Rate limit: 30 messages/hour per sender (reuse the door-open limiter shape).
- Unread counts: `last_read_at` per participant (one small table, or
  derive from message ids — decide at build).
- Moderation: blocklist filter on write; admin hide endpoint (soft delete).
- Notifications: reuse `status_push` — push "New message about your
  order" to the counterpart.

## Build estimate

Engine (table + routes + hub wiring): ~1 session. Web surfaces
(customer thread on the order page, vendor thread on KitchenBoard):
~1 session. Total: 2 sessions when triggered.
