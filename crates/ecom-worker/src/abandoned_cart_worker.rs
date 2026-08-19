//! Abandoned cart recovery worker.
//!
//! Finds orders stuck in `pending_payment` status for >24 hours, mints a
//! per-order single-use recovery promo code (15% off, 14-day validity),
//! and sends a reminder email showing the customer the code and the
//! store-credit equivalent of the discount **in their own currency**.
//!
//! The recovery code is attached to the order (`orders.abandoned_cart_promo_code_id`)
//! BEFORE the email is sent, and reused on retries — a crash between mint and
//! send (or a failed send retried next cycle) never mints a second code.
//! Redemption happens on the order page via `POST /orders/{token}/redeem-promo`;
//! every payment provider reads `orders.total` at payment-creation time, so the
//! discounted amount flows through every checkout path automatically.

#![allow(clippy::too_many_lines)]

use std::sync::Arc;

use anyhow::Result;
use chrono::{Duration, Utc};
use ecom_db::repositories::order_repo::{AbandonedCartCandidate, OrderRepo, OrderRow};
use ecom_db::repositories::promo_repo::{
    CreatePromoCode, PromoCodeRow, PromoRepo, recovery_credit_amount, validate_recovery_promo,
};
use ecom_email::templates::{self, EmailGlobals, OrderItemData};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::time::Duration as StdDuration;
use tokio::time;
use uuid::Uuid;

use crate::email_queue::EmailSender;
use crate::feature_check::is_cycle_enabled;

/// Configuration for the abandoned cart worker.
#[derive(Debug, Clone)]
pub struct AbandonedCartConfig {
    /// How often to check (seconds). Default: 3600 (1 hour).
    pub interval_secs: u64,
    /// Hours after which an unpaid order is considered abandoned. Default: 24.
    pub abandonment_hours: i64,
    /// Max reminders to send per run. Default: 50.
    pub batch_size: i64,
    /// HMAC secret used to sign the one-click unsubscribe link (`JWT_SECRET`).
    /// Empty = omit the opt-out link from the email.
    pub unsubscribe_secret: String,
    /// Discount percent of the minted recovery promo. Default: 15.
    pub discount_pct: Decimal,
    /// Validity of the minted recovery promo, in days. Default: 14.
    pub promo_valid_days: i64,
}

impl Default for AbandonedCartConfig {
    fn default() -> Self {
        Self {
            interval_secs: 3600,
            abandonment_hours: 24,
            batch_size: 50,
            unsubscribe_secret: String::new(),
            discount_pct: Decimal::new(15, 0),
            promo_valid_days: 14,
        }
    }
}

/// Maximum attempts to insert a recovery promo before giving up on the code
/// generation (collisions against `promo_codes.code UNIQUE` are astronomically
/// rare at 32 bits of entropy, but the retry makes the DB the arbiter).
const MAX_PROMO_MINT_ATTEMPTS: usize = 5;

/// Code alphabet without look-alike characters (no `0/O`, `1/I/L`).
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Generate an 8-character random code suffix (40 bits of entropy).
///
/// The first 5 bytes of a random UUID (40 bits) are split into 5-bit base32
/// groups, so every entry of the 32-char [`CODE_ALPHABET`] is reachable (a
/// hex-nibble mapping could only ever hit the first 16). No RNG dependency
/// needed. Deliberately *not* a hash of the email: a deterministic code would
/// leak PII when screenshotted/shared, and would be guessable for known
/// addresses. Idempotency is handled by the `abandoned_cart_promo_code_id`
/// FK on the order, not by code derivation.
fn promo_code_suffix() -> String {
    let uuid = Uuid::new_v4();
    let bytes = uuid.as_bytes();
    (0..8)
        .map(|i| {
            let bit = i * 5;
            let byte = bit / 8;
            let offset = bit % 8;
            // Extract 5 bits starting at `offset` of `bytes[byte]`, spilling
            // into the next byte when the group crosses a byte boundary.
            let mut idx = bytes[byte] >> offset;
            if offset > 3 {
                idx |= bytes[byte + 1] << (8 - offset);
            }
            CODE_ALPHABET[usize::from(idx & 0x1F)] as char
        })
        .collect()
}

/// Build a full recovery code, e.g. `ABCDEFGH`.
#[must_use]
pub fn recovery_promo_code() -> String {
    promo_code_suffix()
}

/// Format a discount percentage for the email copy: `15`, not `15.00`.
/// Money gets two decimals via [`templates::format_amount`]; percentages
/// are rendered without scale.
#[must_use]
fn format_discount_percent(d: Decimal) -> String {
    format!("{}", d.normalize())
}

/// Whether an order is still recoverable right now: still `pending_payment`,
/// no wire transfer reported (customer is waiting on manual confirmation),
/// and no existing discount — either a real one (`discount_amount > 0`) or a
/// free-shipping promo (which leaves `discount_amount` at 0 but occupies the
/// order's single promo slot via the `promo_code` snapshot).
#[must_use]
fn is_still_recoverable(order: &OrderRow) -> bool {
    order.status == "pending_payment"
        && order.wire_payment_reported_at.is_none()
        && order.discount_amount == Decimal::ZERO
        && order.promo_code.is_none()
}

/// Whether a sqlx error is a Postgres unique-violation (`23505`).
fn is_unique_violation(e: &sqlx::Error) -> bool {
    matches!(
        e,
        sqlx::Error::Database(db) if db.code().as_deref() == Some("23505")
    )
}

/// The abandoned cart recovery worker.
#[derive(Clone)]
pub struct AbandonedCartWorker {
    pool: PgPool,
    config: AbandonedCartConfig,
    sender: Option<EmailSender>,
    email_globals: Arc<EmailGlobals>,

    worker_lock: Option<crate::worker_lock::WorkerLock>,
}

impl AbandonedCartWorker {
    /// Create a new abandoned cart worker.
    #[must_use]
    pub const fn new(
        pool: PgPool,
        config: AbandonedCartConfig,
        email_globals: Arc<EmailGlobals>,
    ) -> Self {
        Self {
            pool,
            config,
            sender: None,
            email_globals,
            worker_lock: None,
        }
    }

    /// Set the email sender.
    #[must_use]
    pub fn with_sender(mut self, sender: EmailSender) -> Self {
        self.sender = Some(sender);
        self
    }

    /// Attach a distributed lock so only one instance runs each cycle.
    #[must_use]
    pub fn with_worker_lock(mut self, lock: crate::worker_lock::WorkerLock) -> Self {
        self.worker_lock = Some(lock);
        self
    }

    /// Run the abandoned cart worker loop.
    pub async fn run(&self) -> Result<()> {
        let mut interval = time::interval(StdDuration::from_secs(self.config.interval_secs));

        tracing::info!(
            interval_secs = self.config.interval_secs,
            abandonment_hours = self.config.abandonment_hours,
            "Starting abandoned cart worker"
        );

        loop {
            interval.tick().await;
            // The distributed lock is acquired inside `run_cycle` (not here)
            // so the admin manual-trigger endpoint gets the same protection.
            if let Err(e) = self.run_cycle().await {
                tracing::error!(error = %e, "Abandoned cart worker cycle failed");
            }
        }
    }

    /// Mint (or reuse) the recovery promo for a candidate order.
    ///
    /// Idempotent: if the order already has a promo attached
    /// (`abandoned_cart_promo_code_id`), that code is reused — a failed send
    /// or a crash between mint and send must not mint a duplicate next cycle.
    /// Returns `None` when the promo could not be created (code collisions
    /// exhausted, DB error) — the order is skipped this cycle and retried.
    async fn mint_or_reuse_recovery_promo(
        &self,
        candidate: &AbandonedCartCandidate,
    ) -> Result<Option<PromoCodeRow>> {
        let order_repo = OrderRepo::new(self.pool.clone());
        let promo_repo = PromoRepo::new(self.pool.clone());

        if let Some(id) = candidate.abandoned_cart_promo_code_id
            && let Some(row) = promo_repo.find_by_id(id).await?
        {
            return Ok(Some(row));
        }

        let valid_until = Utc::now() + Duration::days(self.config.promo_valid_days);
        for _ in 0..MAX_PROMO_MINT_ATTEMPTS {
            let input = CreatePromoCode {
                code: recovery_promo_code(),
                // Human-readable label shown in the admin panel and on the
                // order page: identifies whose abandoned cart this code was
                // minted for (the order number is already on the order row).
                description: Some(format!("{}'s abandoned cart", candidate.email)),
                discount_type: "percentage".to_string(),
                discount_value: self.config.discount_pct,
                // No currency-ambiguous caps: `min_order_amount`/`max_discount_amount`
                // are GBP-denominated on the promo row, so a 15% recovery code
                // must be uncapped (15% is self-bounded) to price multi-currency
                // orders correctly.
                min_order_amount: Some(Decimal::ZERO),
                max_discount_amount: None,
                max_uses: Some(1),
                max_uses_per_customer: Some(1),
                valid_from: Some(Utc::now()),
                valid_until: Some(valid_until),
                is_active: true,
                applicable_category: None,
                target_sku: None,
            };
            match promo_repo.create(input).await {
                Ok(row) => {
                    // Attach to the order. If a concurrent cycle attached a
                    // different promo first, use THAT one so the email always
                    // shows the code that will actually redeem.
                    if order_repo
                        .attach_abandoned_promo(candidate.id, row.id)
                        .await?
                    {
                        return Ok(Some(row));
                    }
                    if let Some(id) = order_repo.get_abandoned_promo_id(candidate.id).await?
                        && let Some(existing) = promo_repo.find_by_id(id).await?
                    {
                        return Ok(Some(existing));
                    }
                    // Raced again — fall through to mint a fresh code.
                }
                Err(e) if is_unique_violation(&e) => {
                    tracing::debug!(error = %e, "Recovery promo code collision, retrying");
                }
                Err(e) => return Err(e.into()),
            }
        }
        tracing::error!(
            order_id = %candidate.id,
            attempts = MAX_PROMO_MINT_ATTEMPTS,
            "Failed to mint abandoned-cart recovery promo"
        );
        Ok(None)
    }

    /// Execute one abandoned cart recovery cycle.
    ///
    /// The distributed lock lives here (not in [`Self::run`]) so every caller
    /// — the scheduled loop AND the admin manual-trigger endpoint — gets the
    /// same single-instance protection: a manual run while the hourly tick is
    /// in flight is skipped instead of double-sending the same batch.
    pub async fn run_cycle(&self) -> Result<u64> {
        let locked = if let Some(ref lock) = self.worker_lock {
            if !lock
                .try_acquire("abandoned_cart", self.config.interval_secs * 2)
                .await
                .unwrap_or(false)
            {
                tracing::debug!("abandoned_cart: lock held by another instance, skipping");
                return Ok(0);
            }
            true
        } else {
            false
        };

        let result = self.run_cycle_inner().await;
        if locked && let Some(ref lock) = self.worker_lock {
            lock.release("abandoned_cart").await;
        }
        result
    }

    /// The actual cycle body — runs under the distributed lock (see
    /// [`Self::run_cycle`]).
    async fn run_cycle_inner(&self) -> Result<u64> {
        // Cheap pre-check first: dev / CI instances that never wired up the
        // email sender must not hit the DB just to bail out.
        let Some(ref sender) = self.sender else {
            tracing::debug!("No email sender configured, skipping abandoned cart cycle");
            return Ok(0);
        };

        // Feature gate: respect the admin-panel toggle on
        // `feature_overrides.feature_key = 'abandoned_cart'`. Compiled
        // default is `true` so a missing row is permissive.
        if !is_cycle_enabled(&self.pool, "abandoned_cart", true).await? {
            tracing::info!("Abandoned cart emails disabled via feature flag, skipping cycle");
            return Ok(0);
        }

        let cutoff = Utc::now() - Duration::hours(self.config.abandonment_hours);

        let order_repo = OrderRepo::new(self.pool.clone());

        // Find orders in pending_payment that are older than the cutoff
        // and haven't had a reminder sent yet (structured rows — items are
        // already decoded, no string parsing).
        let orders = order_repo
            .find_abandoned_carts(cutoff, self.config.batch_size)
            .await?;

        let mut count = 0u64;
        for candidate in &orders {
            // Re-check status: the order may have been paid, discounted, or
            // wire-reported between the candidate query and this point.
            let Some(current) = order_repo.find_by_id(candidate.id).await? else {
                continue;
            };
            if !is_still_recoverable(&current) {
                continue;
            }

            // Mint (or reuse) the single-use recovery promo.
            let Some(promo) = self.mint_or_reuse_recovery_promo(candidate).await? else {
                continue;
            };

            // Store-credit amount: computed by the SAME validate_promo the
            // redeem route uses, so the email amount ≡ applied amount by
            // construction (no drift through caps/rounding).
            let validation =
                validate_recovery_promo(&promo, candidate.subtotal, candidate.shipping_cost);
            if !validation.valid {
                tracing::warn!(
                    order_id = %candidate.id,
                    error = ?validation.error,
                    "Minted recovery promo failed validation; skipping order"
                );
                continue;
            }
            let discount = validation.discount_amount.round_dp(2);
            let credit = recovery_credit_amount(discount, candidate.fx_rate_locked);
            let credit_amount = format!(
                "{} {}",
                templates::format_amount(credit),
                candidate.display_currency
            );
            let expiry_date = promo
                .valid_until
                .map(|d| d.format("%d %b %Y").to_string())
                .unwrap_or_default();
            let discount_percent = format_discount_percent(self.config.discount_pct);

            let items: Vec<OrderItemData> = candidate
                .items
                .0
                .iter()
                .map(|item| OrderItemData {
                    product_name: item.product_name.clone(),
                    variant_name: item.variant_name.clone(),
                    price: templates::format_amount(item.price.round_dp(2)),
                    quantity: item.quantity,
                    line_total: templates::format_amount(item.line_total.round_dp(2)),
                })
                .collect();

            // Display-currency total hint, following the order-confirmation
            // convention ("2128.77 SEK"); empty for GBP orders.
            let display_total_hint = if candidate.display_currency == "GBP" {
                String::new()
            } else {
                format!(
                    "{} {}",
                    templates::format_amount(candidate.display_total.round_dp(2)),
                    candidate.display_currency
                )
            };

            let unsubscribe_url = ecom_email::unsubscribe::marketing_unsubscribe_url(
                &candidate.email,
                &self.config.unsubscribe_secret,
                &self.email_globals.base_url,
            );
            let data = templates::AbandonedCartData {
                first_name: candidate.first_name.clone(),
                order_number: candidate.order_number.clone(),
                total: templates::format_amount(candidate.total.round_dp(2)),
                currency: templates::DEFAULT_ORDER_EMAIL_CURRENCY.to_string(),
                display_total_hint,
                credit_amount,
                promo_code: promo.code.clone(),
                discount_percent,
                promo_expiry: expiry_date,
                items,
                order_token: candidate.secure_token.to_string(),
                unsubscribe_url,
            };

            // Per-customer locale: the order row stores the locale that
            // was set at order creation. We build per-email globals so the
            // `t()` function and subject line use the customer's language
            // rather than the brand default.
            let customer_globals = self.email_globals.with_locale(candidate.locale.clone());

            match templates::render(
                templates::template_names::ABANDONED_CART,
                &data,
                &customer_globals,
            ) {
                Ok(html) => {
                    // Re-check before send: the customer may have paid, wire-
                    // reported, or redeemed between the mint and now. Cheap
                    // PK lookup; only runs for orders about to be emailed.
                    let Some(current) = order_repo.find_by_id(candidate.id).await? else {
                        continue;
                    };
                    if !is_still_recoverable(&current) {
                        tracing::debug!(
                            order_id = %candidate.id,
                            "Order changed after promo mint; skipping reminder"
                        );
                        continue;
                    }

                    let subject = ecom_email::i18n::subject(
                        &customer_globals.locale,
                        "subject_abandoned_cart",
                        &[("amount", &data.credit_amount)],
                    );
                    // send_for_order threads order_id + the real template name
                    // into email_log (previously generic transactional/NULL).
                    match sender
                        .send_for_order(
                            candidate.id,
                            &candidate.email,
                            &subject,
                            &html,
                            templates::template_names::ABANDONED_CART,
                        )
                        .await
                    {
                        Ok(()) => {
                            // Mark as sent. On send failure we deliberately do
                            // NOT mark — the next cycle reuses the same promo
                            // and retries the email. A mark failure must be
                            // logged loudly: silently swallowing it would
                            // re-send the reminder next cycle (same promo,
                            // but duplicate nagging).
                            if let Err(e) =
                                order_repo.mark_abandoned_reminder_sent(candidate.id).await
                            {
                                tracing::error!(
                                    order_id = %candidate.id,
                                    error = %e,
                                    "Failed to mark abandoned-cart reminder sent; next cycle will retry"
                                );
                            }

                            tracing::info!(
                                order_id = %candidate.id,
                                order_number = %candidate.order_number,
                                email = %candidate.email,
                                promo_code = %promo.code,
                                "Abandoned cart reminder sent"
                            );
                            count += 1;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "Failed to send abandoned cart email");
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Failed to render abandoned cart template");
                }
            }
        }

        if count > 0 {
            tracing::info!(sent = count, "Abandoned cart cycle complete");
        }

        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abandoned_cart_config_default() {
        let config = AbandonedCartConfig::default();
        assert_eq!(config.interval_secs, 3600);
        assert_eq!(config.abandonment_hours, 24);
        assert_eq!(config.batch_size, 50);
        assert_eq!(config.unsubscribe_secret, "");
        assert_eq!(config.discount_pct, Decimal::new(15, 0));
        assert_eq!(config.promo_valid_days, 14);
    }

    #[test]
    fn recovery_promo_code_is_8_random_chars() {
        let code = recovery_promo_code();
        assert_eq!(code.len(), 8, "got: {code}");
        assert!(!code.contains('-'), "got: {code}");
    }

    #[test]
    fn recovery_promo_code_uses_only_unambiguous_alphabet() {
        for _ in 0..100 {
            let code = recovery_promo_code();
            for ch in code.chars() {
                assert!(
                    CODE_ALPHABET.contains(&(ch as u8)),
                    "look-alike or invalid char in code: {code}"
                );
            }
        }
    }

    #[test]
    fn recovery_promo_codes_are_unique_across_generations() {
        // 40-bit entropy + the UNIQUE constraint backstop; a sample of 1000
        // must have zero collisions (birthday bound ≈ sqrt(2^40) ≈ 1M).
        let codes: std::collections::HashSet<String> =
            (0..1000).map(|_| recovery_promo_code()).collect();
        assert_eq!(codes.len(), 1000);
    }

    #[test]
    fn recovery_promo_code_reaches_full_alphabet() {
        // The base32 mapping must make all 32 alphabet entries reachable
        // (a hex-nibble mapping only ever hits the first 16). With 40 bits
        // of entropy and 2000 samples, every char appears with probability
        // ≈ 1 − 32·(31/32)^2000 ≈ 1; the 28 bound is far below that.
        let mut seen = std::collections::HashSet::new();
        for _ in 0..2000 {
            for ch in promo_code_suffix().chars() {
                seen.insert(ch);
            }
        }
        assert!(
            seen.len() >= 28,
            "expected most of the 32-char alphabet, saw {}",
            seen.len()
        );
    }

    #[test]
    fn format_discount_percent_omits_zero_scale() {
        assert_eq!(format_discount_percent(Decimal::new(15, 0)), "15");
        assert_eq!(format_discount_percent(Decimal::new(125, 1)), "12.5");
        assert_eq!(format_discount_percent(Decimal::new(15, 2)), "0.15");
    }

    #[test]
    fn unique_violation_detection() {
        assert!(!is_unique_violation(&sqlx::Error::RowNotFound));
    }
}
