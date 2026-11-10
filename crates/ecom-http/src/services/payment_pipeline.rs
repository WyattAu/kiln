//! Unified payment confirmation pipeline.
//!
//! Every payment provider (crypto poller, Fena verify, `GoCardless` webhook,
//! Stripe webhook, Wallid webhook) delegates here instead of implementing
//! their own confirmation logic with separate DB calls.
//!
//! This function is **idempotent**: if the order is already `paid`, it
//! returns `Ok` without re-sending emails or invoices.

use uuid::Uuid;

use ecom_core::CoreError;

use crate::state::AppState;

/// Confirm a payment: mark the order as paid, send the payment-received
/// email, and deliver the branded invoice.
///
/// All providers MUST call this instead of manually marking orders paid.
/// The function is idempotent — safe to call multiple times. The ±2% FX
/// drift check is enforced (hard reject) for automated providers.
///
/// # Errors
///
/// Returns an error only if the DB update fails catastrophically. Email
/// and invoice failures are logged as warnings, not propagated.
pub async fn confirm_payment(
    state: &AppState,
    order_id: Uuid,
    provider: &str,
) -> Result<bool, CoreError> {
    confirm_payment_impl(state, order_id, provider, true).await
}

/// Confirm a payment after a human has verified the received funds
/// directly (admin confirming a wire transfer).
///
/// The FX-drift check runs in log-only mode — the admin has already
/// compared the bank statement, so a hard reject would be wrong.
pub async fn confirm_payment_allow_drift(
    state: &AppState,
    order_id: Uuid,
    provider: &str,
) -> Result<bool, CoreError> {
    confirm_payment_impl(state, order_id, provider, false).await
}

/// Shared implementation. `reject_on_drift` controls whether an FX drift
/// beyond ±2% aborts the confirmation (automated providers) or is logged
/// and allowed (manual admin verification).
#[allow(clippy::too_many_lines)]
async fn confirm_payment_impl(
    state: &AppState,
    order_id: Uuid,
    provider: &str,
    reject_on_drift: bool,
) -> Result<bool, CoreError> {
    let repo = state.order_repo();

    // ── Idempotency: skip if already paid ──────────────────────────
    let Some(order) = repo.find_by_id(order_id).await? else {
        tracing::warn!(order_id = %order_id, provider, "confirm_payment: order not found");
        return Ok(false);
    };

    if order.status == "paid" {
        tracing::debug!(order_id = %order_id, "confirm_payment: already paid — idempotent skip");
        return Ok(false);
    }

    // ── v7 FX drift tolerance check ────────────────────────────────
    // Non-GBP orders locked an FX rate at OrderCreate. Before confirming
    // the payment, re-read today's snapshot and reject with 409 if the
    // live rate drifted beyond ±2% of the locked rate. GBP orders (rate
    // 1.0) trivially pass; orders with no snapshot today fail open.
    if order.display_currency != "GBP" {
        match state
            .fx_rates_repo()
            .find_today(&order.display_currency)
            .await
        {
            Ok(Some(snapshot)) => {
                if ecom_core::fx::exceeds_fx_tolerance(order.fx_rate_locked, snapshot.rate) {
                    tracing::warn!(
                        order_id = %order_id,
                        provider,
                        currency = %order.display_currency,
                        locked = %order.fx_rate_locked,
                        live = %snapshot.rate,
                        reject_on_drift,
                        "confirm_payment: FX drift beyond ±2% tolerance"
                    );
                    if reject_on_drift {
                        return Err(CoreError::Conflict(
                            "FX rate drifted beyond ±2% tolerance. Please re-confirm the order."
                                .into(),
                        ));
                    }
                }
            }
            Ok(None) => {
                tracing::warn!(
                    order_id = %order_id,
                    provider,
                    currency = %order.display_currency,
                    "confirm_payment: no FX snapshot today — proceeding without drift check"
                );
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    order_id = %order_id,
                    provider,
                    currency = %order.display_currency,
                    "confirm_payment: FX lookup failed — proceeding without drift check"
                );
            }
        }
    }

    // ── Reservation guard (bank-rail late confirmations) ────────────
    // Open-banking payments can settle after the blind reservation timeout
    // released the stock. Money arriving is a fact — confirm — but never
    // oversell: released lines are atomically re-reserved through the same
    // FIFO service; on shortfall the order parks in under_review for an
    // admin decision instead of silently going negative.
    if let Err(guard_err) = ensure_reservations(state, order_id).await {
        tracing::error!(
            error = %guard_err,
            order_id = %order_id,
            provider,
            "confirm_payment: stock shortfall on late confirmation — order moved to under_review for admin resolution"
        );
        return Ok(false);
    }

    // ── Mark order as paid ─────────────────────────────────────────
    let claimed = repo.mark_paid_if_unpaid(order_id, provider).await.map_err(|e| {
        tracing::error!(error = ?e, order_id = %order_id, "confirm_payment: failed to claim paid transition");
        CoreError::Internal(e.into())
    })?;
    if !claimed {
        tracing::debug!(
            order_id = %order_id,
            provider,
            "confirm_payment: another delivery claimed the order — skipping side effects"
        );
        return Ok(false);
    }

    tracing::info!(
        order_id = %order_id,
        provider,
        order_number = %order.order_number,
        "Payment confirmed — order marked as paid"
    );

    // Outbound merchant webhook (order.paid) — best-effort enqueue.
    {
        let pool = state.pool().clone();
        let oid = order_id;
        tokio::spawn(crate::services::webhook_emit::emit_order_event(
            pool,
            "order.paid",
            oid,
        ));
    }

    // Best-effort status push (new paid order: customer confirmed note +
    // courier run-offer if locker).
    {
        let pool = state.pool().clone();
        let base = state.config().public_base_url.clone();
        tokio::spawn(crate::services::status_push::queue_status_push(
            pool,
            base,
            order_id,
            "paid".to_string(),
        ));
    }

    // ── Emit domain event for realtime hub ─────────────────────────
    // The event publisher will relay this to WebSocket subscribers
    // (dispatch board, order status page). Non-critical: emit failure
    // does not fail the payment.
    if let Err(e) = sqlx::query(
        "INSERT INTO domain_events (id, topic, kind, payload)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(uuid::Uuid::now_v7())
    .bind(format!("order:{order_id}"))
    .bind("order.paid")
    .bind(serde_json::json!({
        "order_id": order_id.to_string(),
        "order_number": order.order_number,
        "provider": provider,
        "total": order.total.to_string(),
    }))
    .execute(state.pool())
    .await
    {
        tracing::warn!(
            error = %e,
            order_id = %order_id,
            "confirm_payment: failed to emit order.paid event (non-fatal)"
        );
    }

    // ── Send payment received email ────────────────────────────────
    // Fetch order items once — used by both email and Telegram.
    // Allergens are joined from the live variant rows (the order_items
    // snapshot predates the disclosure column).
    let items_snapshot = state
        .order_repo()
        .get_items(order_id)
        .await
        .unwrap_or_default();
    let variant_ids: Vec<uuid::Uuid> = items_snapshot
        .iter()
        .map(|i| i.product_variant_id)
        .collect();
    let allergen_map: std::collections::HashMap<uuid::Uuid, Vec<String>> =
        sqlx::query_as::<_, (uuid::Uuid, Option<Vec<String>>)>(
            "SELECT id, allergens FROM product_variants WHERE id = ANY($1)",
        )
        .bind(&variant_ids)
        .fetch_all(state.pool())
        .await
        .map(|rows| {
            rows.into_iter()
                .filter_map(|(id, a)| a.map(|a| (id, a)))
                .collect()
        })
        .unwrap_or_default();
    let order_items: Vec<ecom_email::templates::OrderItemData> =
        match state.order_repo().get_items(order_id).await {
            Ok(rows) => rows
                .into_iter()
                .map(|i| {
                    let line_total = i.price * rust_decimal::Decimal::from(i.quantity);
                    ecom_email::templates::OrderItemData {
                        product_name: i.product_name,
                        variant_name: i.variant_name,
                        price: format!("{0:.2}", i.price),
                        quantity: i.quantity,
                        line_total: format!("{line_total:.2}"),
                        image_url: i.image_url,
                        allergens: allergen_map
                            .get(&i.product_variant_id)
                            .cloned()
                            .unwrap_or_default(),
                        notes: i.notes,
                        extras: i
                            .extras
                            .as_ref()
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
                                    .map(std::string::ToString::to_string)
                                    .collect()
                            })
                            .unwrap_or_default(),
                    }
                })
                .collect(),
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    order_id = %order_id,
                    "confirm_payment: failed to fetch order items"
                );
                vec![]
            }
        };

    if let Some(sender) = state.email_sender() {
        let subtotal = order.subtotal;
        let shipping = order.shipping_cost;
        let total = order.total;
        // Authoritative promo snapshot on the order row (0 when none).
        let promo_discount = order.discount_amount;
        let subtotal_after_promo = (subtotal - promo_discount).max(rust_decimal::Decimal::ZERO);

        let order_date_display = order.created_at.format("%d %b %Y").to_string();
        let shipping_address_display =
            ecom_email::templates::format_shipping_address(order.shipping_address.as_ref());
        let payment_method_key = ecom_email::templates::payment_method_key(&order.payment_method);

        let data = ecom_email::templates::PaymentReceivedData {
            first_name: order.first_name.clone(),
            order_number: order.order_number.clone(),
            order_date: order_date_display,
            coin: provider.to_string(),
            amount: format!("{total:.2}"),
            subtotal: format!("{subtotal:.2}"),
            promo_code: order.promo_code.clone().unwrap_or_default(),
            promo_discount: format!("{promo_discount:.2}"),
            subtotal_after_promo: format!("{subtotal_after_promo:.2}"),
            shipping: format!("{shipping:.2}"),
            gbp_total: format!("{total:.2}"),
            currency: "GBP".to_string(),
            confirmations: 1,
            order_token: order.secure_token.to_string(),
            items: order_items.clone(),
            shipping_address: shipping_address_display,
            payment_method_key,
        };

        // Render with the customer's locale (clamped to the email locale
        // allowlist); the subject tracks the rendered body locale.
        let globals = state
            .email_globals()
            .cloned()
            .map(|g| g.with_locale(order.locale.clone()));
        match globals.as_ref().map(|g| {
            ecom_email::templates::render(
                ecom_email::templates::template_names::PAYMENT_RECEIVED,
                &data,
                g,
            )
        }) {
            Some(Ok(html)) => {
                let subject = globals.as_ref().map_or_else(
                    || format!("Payment Received - {}", order.order_number),
                    |g| {
                        ecom_email::i18n::subject(
                            &g.locale,
                            "subject_payment_received",
                            &[("order_number", &order.order_number)],
                        )
                    },
                );
                if let Err(e) = sender.send(&order.email, &subject, &html).await {
                    tracing::warn!(error = %e, "confirm_payment: failed to send payment received email");
                }
            }
            Some(Err(e)) => {
                tracing::warn!(error = %e, "confirm_payment: failed to render payment received template");
            }
            None => {
                tracing::warn!("confirm_payment: email globals not configured");
            }
        }
    }

    // ── Send branded invoice ───────────────────────────────────────
    if let Err(e) = crate::invoice::send_invoice_for_order(state, order_id).await {
        tracing::warn!(error = %e, order_id = %order_id, "confirm_payment: failed to send invoice");
    }

    // ── Brand post-confirmation hooks ──
    // Brand policy (e.g. Kingston's 10% crypto cashback) lives behind the
    // PaymentConfirmedHook registry, NOT here. The on-chain poller invokes
    // the same registry — parity is structural, not copy-pasted.
    state
        .run_payment_confirmed(&ecom_core::hooks::PaymentConfirmation {
            order_id: order.id,
            order_number: order.order_number.clone(),
            user_id: order.user_id,
            email: order.email.clone(),
            first_name: order.first_name.clone(),
            promo_code: order.promo_code.clone(),
            total: order.total,
            subtotal: order.subtotal,
            discount_amount: order.discount_amount,
            payment_method: order.payment_method.clone(),
            provider: provider.to_string(),
            locale: order.locale.clone(),
            secure_token: order.secure_token,
            confirmed_at: chrono::Utc::now(),
        })
        .await;
    // ── Send Telegram notification ─────────────────────────────────
    let brand = state.brand_config();
    if !brand.server.telegram_bot_token.is_empty() && !brand.server.telegram_chat_id.is_empty() {
        let bot_token = &brand.server.telegram_bot_token;
        let chat_id = &brand.server.telegram_chat_id;

        if provider == "Crypto" {
            // Crypto confirmations use the coin-specific format so ops sees
            // amount + confirmation depth instead of an items list. Falls
            // back to the generic message when no payment row survives.
            let payment_info = state.payment_repo().find_latest_by_order(order_id).await?;
            match payment_info {
                Some((_pay_id, coin, amount, confirmations)) => {
                    if let Err(e) = crate::services::telegram::notify_crypto_paid(
                        bot_token,
                        chat_id,
                        &order.order_number,
                        &order.email,
                        &coin,
                        &amount.to_string(),
                        confirmations,
                        &order.total.to_string(),
                    )
                    .await
                    {
                        tracing::warn!(error = %e, order_id = %order_id, "confirm_payment: failed to send crypto Telegram notification");
                    }
                }
                None => {
                    tracing::warn!(order_id = %order_id, "confirm_payment: crypto ping skipped — no payment row for order");
                }
            }
        } else {
            let items: Vec<(String, i32)> = order_items
                .iter()
                .map(|i| (i.product_name.clone(), i.quantity))
                .collect();
            if let Err(e) = crate::services::telegram::notify_new_order(
                bot_token,
                chat_id,
                &order.order_number,
                &order.email,
                &items,
                &format!("{:.2}", order.total),
                provider,
            )
            .await
            {
                tracing::warn!(error = %e, order_id = %order_id, "confirm_payment: failed to send Telegram notification");
            }
        }
    }

    // Record metrics
    let total_f64: f64 = order.total.try_into().unwrap_or(0.0);
    crate::metrics_registry::record_order_created(provider, total_f64);

    // ── Fulfilment strategy hook (ecom-fulfilment port) ────────────
    // Warn-only, post-side-effects: a fulfilment failure must NEVER
    // fail the payment confirmation. Commerce brands have no strategy
    // registered (map empty → no-op — today's admin-manual flow);
    // collection orders CAS-transition to `ready_for_collection` here.
    if let Err(e) = submit_fulfilment_strategy(state, order_id).await {
        tracing::warn!(
            error = %e,
            order_id = %order_id,
            "confirm_payment: fulfilment strategy submit failed (non-fatal)"
        );
    }

    // ── Push notification ──────────────────────────────────────────
    // Notify the customer that their payment was received. The push
    // port handles platform routing (FCM/APNs); warn-only on failure.
    {
        use ecom_notify::{Platform, PushMessage, PushTarget};
        let order_number = order.order_number.clone();
        let total = format!("{:.2}", order.total);
        let push = state.push_port();
        if let Err(e) = push.send(
            &PushTarget {
                token: String::new(), // Will be filled when device tokens are stored
                platform: Platform::Fcm, // Default; will be determined by user's platform
            },
            &PushMessage {
                title: "Payment received".to_string(),
                body: format!("Order #{order_number} (£{total}) has been confirmed. We're preparing your order."),
                deeplink: Some(format!("homebite://orders/{order_id}")),
                data: std::collections::HashMap::from([
                    ("order_id".to_string(), order_id.to_string()),
                    ("event".to_string(), "payment_confirmed".to_string()),
                ]),
            },
        ).await {
            tracing::debug!(
                error = %e,
                order_id = %order_id,
                "confirm_payment: push notification failed (non-fatal)"
            );
        }
    }

    Ok(true)
}

/// Resolve the order's fulfilment method and invoke the registered
/// strategy's `submit` (see `ecom-fulfilment`). No strategy registered
/// for the method → `Ok(())` no-op (commerce parity).
async fn submit_fulfilment_strategy(
    state: &crate::state::AppState,
    order_id: uuid::Uuid,
) -> Result<(), anyhow::Error> {
    let method = ecom_worker::fulfilment_adapters::order_fulfilment_method(state.pool(), order_id)
        .await
        .map_err(|e| anyhow::anyhow!("read fulfilment method: {e}"))?;
    let Some(strategy) = state.fulfilment_strategy(&method) else {
        return Ok(());
    };
    // Destination: locker orders carry their site id so strategies can act
    // on the real destination (the old behavior passed "" — the dispatch
    // nearest-rider path was dead code until this was plumbed).
    let destination: String = if method == ecom_fulfilment::FulfilmentMethod::Locker {
        sqlx::query_as::<_, (Option<uuid::Uuid>,)>(
            "SELECT locker_site_id FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_one(state.pool())
        .await
        .ok()
        .and_then(|(sid,)| sid)
        .map(|s| s.to_string())
        .unwrap_or_default()
    } else if method == ecom_fulfilment::FulfilmentMethod::Dispatch {
        // Wave M2: the delivery address snapshot carries the geocode —
        // nearest-rider auto-assign reads it as "lat,lng".
        sqlx::query_as::<_, (Option<serde_json::Value>,)>(
            "SELECT delivery_address FROM orders WHERE id = $1",
        )
        .bind(order_id)
        .fetch_one(state.pool())
        .await
        .ok()
        .and_then(|(addr,)| addr)
        .and_then(|addr| {
            let lat = addr.get("lat")?.as_f64()?;
            let lng = addr.get("lng")?.as_f64()?;
            Some(format!("{lat},{lng}"))
        })
        .unwrap_or_default()
    } else {
        String::new()
    };
    let request = ecom_fulfilment::FulfilmentRequest {
        order_id: order_id.to_string(),
        method: method.clone(),
        destination,
        slot: None,
        items: Vec::new(),
    };
    let outcome = strategy.submit(&request).await?;
    tracing::info!(
        order_id = %order_id,
        method = ?strategy.method(),
        status = ?outcome.status,
        "fulfilment strategy submitted"
    );
    Ok(())
}

/// Ensure every order line holds a batch reservation; re-reserve released
/// lines. On `InsufficientStock` the order is transitioned to
/// `under_review` (a valid transition from both `pending_payment` and
/// `under_review` itself) and an error is returned so the caller skips
/// side effects; the paid claim is never made on a short order.
async fn ensure_reservations(state: &AppState, order_id: Uuid) -> Result<(), CoreError> {
    use crate::services::stock_service::{ReserveItem, StockError};

    let items = state
        .order_repo()
        .get_items(order_id)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;

    let released: Vec<ReserveItem> = items
        .iter()
        .filter(|i| i.batch_id.is_none())
        .map(|i| ReserveItem {
            variant_id: i.product_variant_id,
            quantity: i.quantity,
        })
        .collect();

    if released.is_empty() {
        return Ok(());
    }

    tracing::warn!(
        order_id = %order_id,
        lines = released.len(),
        "confirm_payment: reservation was released before payment arrived — re-reserving"
    );

    match state
        .stock_service()
        .reserve_for_order(order_id, &released)
        .await
    {
        Ok(()) => {
            tracing::info!(order_id = %order_id, "confirm_payment: stock re-reserved successfully");
            Ok(())
        }
        Err(StockError::InsufficientStock { .. }) => {
            // Park for admin resolution — stock will be restocked, the
            // order partially fulfilled, or refunded manually.
            sqlx::query(
                "UPDATE orders SET status = 'under_review', updated_at = now()                  WHERE id = $1 AND status IN ('pending_payment', 'under_review')",
            )
            .bind(order_id)
            .execute(state.pool())
            .await
            .map_err(|e| CoreError::Internal(e.into()))?;
            Err(CoreError::Internal(anyhow::anyhow!(
                "insufficient stock to re-reserve late payment"
            )))
        }
        Err(e) => Err(CoreError::Internal(e.into())),
    }
}
