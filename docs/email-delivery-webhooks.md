# Email delivery tracking via Resend webhooks (2026-08-25)

## What happened

`email_log` previously recorded only that Resend **accepted** a message
(`status = "sent"`). Bounces, spam-folder placement, and delivery delays were
invisible: the admin Communications page showed "sent" forever, even for
emails that never reached the customer.

The engine now consumes Resend's delivery lifecycle via a signed webhook:

- **New endpoint**: `POST /api/v1/resend/webhook` (Svix signature-verified,
  CSRF-exempt like all provider webhooks).
- **New columns**: `email_log.delivery_status` (`delivered` / `bounced` /
  `complained` / `delayed`, NULL until an event arrives) and
  `email_log.bounce_reason` (diagnostic message on bounces).
  Migration: `1790000007_email_log_delivery_status.sql`.
- **New repo/port/adapter method**: `update_delivery_status(provider_id,
  status, bounce_reason)`: hexagonal boundary respected.
- **New config**: `RESEND_WEBHOOK_SECRET` (clap env, included in the
  secret-redaction list).
- **Admin UI**: Communications page renders a delivery badge next to the
  send status; bounce diagnostics on hover.

## Why

The audit log is a *send* audit, not a *delivery* report. Order confirmations
and shipping notices that silently bounce cost support tickets and erode
sender reputation. Resend emits lifecycle events (`email.delivered`,
`email.bounced`, `email.complained`, `email.delivery_delayed`) via signed
webhooks; consuming them closes the loop.

## Key implementation details

- **Join key**: Resend webhook payloads carry two ids. `data.email_id` is the
  send-API `id` stored in `email_log.message_id`; `data.message_id` is the
  RFC 5322 Message-ID header. The handler tries `email_id` first, then
  `message_id` (older payload versions), and logs a warning if neither
  matches (row may have been pruned).
- **Signature verification** uses the `svix` crate (Resend signs with the
  Svix scheme; replay-protected via timestamp tolerance). Unsigned or
  stale requests get 401.
- **Unknown event types and unknown ids return 200** so Resend does not
  retry forever; unhandled types (`email.sent/opened/clicked`) are ignored.
- Delivery status is last-write-wins; a rare out-of-order `delayed` after
  `delivered` is accepted at this volume.
- **Bounce/complaint suppression**: a `bounced` or `complained` event also
  stops future mail to the address. The payload carries only provider ids, so
  the handler reads the recipient back from the row it just updated
  (`EmailLogRepo::recipient_for_provider_id`) and calls the same idempotent
  `EmailSuppressionRepo::suppress()` used by the unsubscribe link. `delivered`,
  `delayed`, and unknown event types never suppress. `suppress()` lowercases
  the address, and every audience query compares case-insensitively
  (`lower(es.email) = lower(o.email)`), so a mixed-case `email_log.recipient`
  still excludes the address from campaigns, abandoned-cart reminders, reorder
  reminders, and review nudges. A failed suppression fails the request (500)
  so Resend retries; status updates and suppression are both idempotent.

## Activation (operator steps)

1. Deploy the engine with `RESEND_WEBHOOK_SECRET` set (generate in the
   Resend dashboard when creating the webhook; it starts with `whsec_`).
2. In the Resend dashboard, create a webhook pointing at
   `https://<brand-domain>/api/v1/resend/webhook` and subscribe to
   `email.delivered`, `email.bounced`, `email.complained`,
   `email.delivery_delayed`.

## How it improves the codebase

- Admins see real delivery outcomes instead of a misleading "sent".
- Bounce diagnostics are one hover away: no Resend dashboard round-trip.
- The writer/webhook pair makes `email_log` a complete audit: send attempt,
  provider acceptance, and provider delivery outcome.
