//! Email notification service.
//!
//! High-level API for sending transactional emails. Each method renders
//! the appropriate Tera template and enqueues the email for async delivery.
//!
//! Every `send_*` method takes a `locale: &str` argument and uses it to:
//! 1. Render the body in the customer's language via
//!    [`EmailGlobals::with_locale`] + the `t()` Tera function
//! 2. Compose the subject line in the customer's language via
//!    [`ecom_email::i18n::subject`]
//!
//! Admin-facing emails (currently `send_refund_requested`) use the
//! customer's `locale` for both subject and body — not a hardcoded `"en"`.
//! This is deliberate: `i18n::subject` and the `t()` function both fall
//! back to the English value when a key is missing in the customer's
//! locale, so for the M6 batch (de/fr/sv don't yet have
//! `subject_refund_requested` / `refund_requested_*` keys) the admin
//! sees English. If/when those keys are added to a locale, the admin
//! will automatically see the customer's language with no code change
//! here.

use anyhow::{Context, Result};
use ecom_email::i18n;
use ecom_email::templates::{self, DEFAULT_ORDER_EMAIL_CURRENCY, EmailGlobals};
use std::sync::Arc;

use crate::email_queue::EmailSender;
use crate::job_queue::JobQueue;

/// High-level notification service that combines email template rendering
/// with queue-based delivery.
#[derive(Clone)]
pub struct NotificationService {
    sender: EmailSender,
    job_queue: Option<Arc<JobQueue>>,
    /// Brand-wide values injected into every email template. Per-customer
    /// `locale` overrides are applied via [`EmailGlobals::with_locale`]
    /// inside each `send_*` method.
    globals: Arc<EmailGlobals>,
}

impl NotificationService {
    /// Create a new notification service with a flume-based email sender.
    #[must_use]
    pub const fn new(sender: EmailSender, globals: Arc<EmailGlobals>) -> Self {
        Self {
            sender,
            job_queue: None,
            globals,
        }
    }

    /// Create a new notification service with Redis-backed job queue.
    #[must_use]
    pub const fn with_redis(
        sender: EmailSender,
        job_queue: Arc<JobQueue>,
        globals: Arc<EmailGlobals>,
    ) -> Self {
        Self {
            sender,
            job_queue: Some(job_queue),
            globals,
        }
    }

    /// Send an order confirmation email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or queue enqueueing fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_order_confirmation(
        &self,
        order_id: uuid::Uuid,
        email: &str,
        first_name: &str,
        order_number: &str,
        order_date: &str,
        total: &str,
        shipping: &str,
        insurance_fee: &str,
        insurance_selected: bool,
        subtotal: &str,
        discount: &str,
        item_count: usize,
        items: Vec<templates::OrderItemData>,
        order_token: &str,
        wire_transfer: bool,
        locale: &str,
        shipping_address: Option<String>,
        payment_method_key: &str,
        display_total_hint: &str,
        notes: Option<String>,
        gift_wrap: bool,
        gift_message: Option<String>,
    ) -> Result<()> {
        let globals = self.globals.with_locale(locale.to_string());
        // Built from the clamped globals so the link matches the rendered locale.
        let wire_payment_url = if wire_transfer {
            format!(
                "{}/payment/wire?token={order_token}&order_id={order_id}",
                globals.storefront_base_url,
            )
        } else {
            String::new()
        };
        let data = templates::OrderConfirmationData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            order_date: order_date.to_string(),
            total: total.to_string(),
            shipping: shipping.to_string(),
            insurance_fee: insurance_fee.to_string(),
            insurance_selected,
            subtotal: subtotal.to_string(),
            discount: discount.to_string(),
            item_count,
            items,
            order_token: order_token.to_string(),
            wire_payment_url,
            shipping_address,
            payment_method_key: payment_method_key.to_string(),
            currency: DEFAULT_ORDER_EMAIL_CURRENCY.to_string(),
            display_total_hint: display_total_hint.to_string(),
            notes,
            gift_wrap,
            gift_message,
        };

        let html = templates::render(
            templates::template_names::ORDER_CONFIRMATION,
            &data,
            &globals,
        )
        .context("Failed to render order confirmation template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_order_confirmation",
            &[("order_number", order_number)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(
            order_id = %order_id,
            email = %email,
            "Order confirmation email enqueued"
        );

        Ok(())
    }

    /// Send an order shipped email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or queue enqueueing fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_order_shipped(
        &self,
        order_id: uuid::Uuid,
        email: &str,
        first_name: &str,
        order_number: &str,
        carrier: &str,
        tracking_number: &str,
        tracking_url: Option<&str>,
        locale: &str,
        order_token: &str,
    ) -> Result<()> {
        let globals = self.globals.with_locale(locale.to_string());
        let data = templates::OrderShippedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            carrier: carrier.to_string(),
            tracking_number: tracking_number.to_string(),
            // Real tracking URL when supplied; otherwise the storefront base
            // from the clamped globals (matching rendered locale).
            tracking_url: tracking_url
                .map_or_else(|| globals.storefront_base_url.clone(), str::to_string),
            order_token: order_token.to_string(),
        };

        let html = templates::render(templates::template_names::ORDER_SHIPPED, &data, &globals)
            .context("Failed to render order shipped template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_order_shipped",
            &[("order_number", order_number)],
        );
        self.sender
            .send_for_order(
                order_id,
                email,
                &subject,
                &html,
                templates::template_names::ORDER_SHIPPED,
            )
            .await?;

        tracing::info!(
            order_id = %order_id,
            email = %email,
            "Order shipped email enqueued"
        );

        Ok(())
    }

    /// Send an order delivered email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or queue enqueueing fails.
    pub async fn send_order_delivered(
        &self,
        order_id: uuid::Uuid,
        email: &str,
        first_name: &str,
        order_number: &str,
        order_token: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::OrderDeliveredData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            order_token: order_token.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::ORDER_DELIVERED, &data, &globals)
            .context("Failed to render order delivered template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_order_delivered",
            &[("order_number", order_number)],
        );
        self.sender
            .send_for_order(
                order_id,
                email,
                &subject,
                &html,
                templates::template_names::ORDER_DELIVERED,
            )
            .await?;

        tracing::info!(
            order_id = %order_id,
            email = %email,
            "Order delivered email enqueued"
        );

        Ok(())
    }

    /// Send a payment received email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or queue enqueueing fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_payment_received(
        &self,
        payment_id: uuid::Uuid,
        order_id: uuid::Uuid,
        email: &str,
        first_name: &str,
        order_number: &str,
        order_date: &str,
        coin: &str,
        amount: &str,
        subtotal: &str,
        promo_code: &str,
        promo_discount: &str,
        subtotal_after_promo: &str,
        gbp_total: &str,
        shipping: &str,
        currency: &str,
        confirmations: i32,
        order_token: &str,
        items: Vec<templates::OrderItemData>,
        locale: &str,
        shipping_address: Option<String>,
        payment_method_key: &str,
    ) -> Result<()> {
        let data = templates::PaymentReceivedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            order_date: order_date.to_string(),
            coin: coin.to_string(),
            amount: amount.to_string(),
            subtotal: subtotal.to_string(),
            promo_code: promo_code.to_string(),
            promo_discount: promo_discount.to_string(),
            subtotal_after_promo: subtotal_after_promo.to_string(),
            gbp_total: gbp_total.to_string(),
            shipping: shipping.to_string(),
            currency: currency.to_string(),
            confirmations,
            order_token: order_token.to_string(),
            items,
            shipping_address,
            payment_method_key: payment_method_key.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::PAYMENT_RECEIVED, &data, &globals)
            .context("Failed to render payment received template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_payment_received",
            &[("order_number", order_number)],
        );
        self.sender
            .send_for_order(
                order_id,
                email,
                &subject,
                &html,
                templates::template_names::PAYMENT_RECEIVED,
            )
            .await?;

        tracing::info!(
            payment_id = %payment_id,
            email = %email,
            "Payment received email enqueued"
        );

        Ok(())
    }

    /// Enqueue a generic job via the Redis job queue.
    ///
    /// Only available when Redis is configured.
    ///
    /// # Errors
    ///
    /// Returns an error if Redis is not configured or enqueueing fails.
    pub async fn enqueue_job(
        &self,
        job_type: &str,
        payload: serde_json::Value,
    ) -> Result<uuid::Uuid> {
        let queue = self
            .job_queue
            .as_ref()
            .context("Redis job queue not configured")?;
        queue.enqueue_job(job_type, payload).await
    }

    /// Send a subscription cycle invoice email.
    ///
    /// Notifies the customer that a new subscription cycle has been
    /// generated and payment is due.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or email sending fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_subscription_invoice(
        &self,
        email: &str,
        first_name: &str,
        product_name: &str,
        variant_name: &str,
        cycle_number: i32,
        total: &str,
        due_date: &str,
        order_number: &str,
        order_token: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::SubscriptionInvoiceData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            cycle_number,
            total: total.to_string(),
            due_date: due_date.to_string(),
            order_number: order_number.to_string(),
            order_token: order_token.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(
            templates::template_names::SUBSCRIPTION_INVOICE,
            &data,
            &globals,
        )
        .context("Failed to render subscription invoice template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_subscription_invoice",
            &[("order_number", order_number)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(
            email = %email,
            order_number = %order_number,
            cycle_number,
            "Subscription invoice email enqueued"
        );

        Ok(())
    }

    /// Send a subscription paused confirmation email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or email sending fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_subscription_paused(
        &self,
        email: &str,
        first_name: &str,
        product_name: &str,
        variant_name: &str,
        quantity: i32,
        price: &str,
        resume_date: Option<&str>,
        locale: &str,
    ) -> Result<()> {
        let data = templates::SubscriptionPausedData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            quantity,
            price: price.to_string(),
            resume_date: resume_date.map(str::to_string),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(
            templates::template_names::SUBSCRIPTION_PAUSED,
            &data,
            &globals,
        )
        .context("Failed to render subscription paused template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_subscription_paused",
            &[("product_name", product_name)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(
            email = %email,
            product_name = %product_name,
            "Subscription paused email enqueued"
        );

        Ok(())
    }

    /// Send a subscription cancelled confirmation email.
    ///
    /// # Errors
    ///
    /// Returns an error if template rendering or email sending fails.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_subscription_cancelled(
        &self,
        email: &str,
        first_name: &str,
        product_name: &str,
        variant_name: &str,
        quantity: i32,
        price: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::SubscriptionCancelledData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            quantity,
            price: price.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(
            templates::template_names::SUBSCRIPTION_CANCELLED,
            &data,
            &globals,
        )
        .context("Failed to render subscription cancelled template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_subscription_cancelled",
            &[("product_name", product_name)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(
            email = %email,
            product_name = %product_name,
            "Subscription cancelled email enqueued"
        );

        Ok(())
    }

    /// Send a refund-requested notification to the admin.
    ///
    /// The general locale contract (uses customer's `locale` for both
    /// subject and body, not hardcoded `"en"`) is documented at the
    /// module level. Method-specific note: for the M6 batch,
    /// `subject_refund_requested` / `refund_requested_*` are not
    /// translated to de/fr/sv, so the i18n lookup falls back to the
    /// English value and the admin sees English. When those keys are
    /// added to a locale, the admin will automatically see the
    /// customer's language with no code change here.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_refund_requested(
        &self,
        admin_email: &str,
        order_number: &str,
        customer_email: &str,
        amount: &str,
        reason_category: &str,
        customer_message: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::RefundRequestedData {
            order_number: order_number.to_string(),
            customer_email: customer_email.to_string(),
            amount: amount.to_string(),
            reason_category: reason_category.to_string(),
            customer_message: customer_message.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::REFUND_REQUESTED, &data, &globals)
            .context("Failed to render refund_requested template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_refund_requested",
            &[("order_number", order_number)],
        );
        self.sender.send(admin_email, &subject, &html).await?;

        tracing::info!(order_number = %order_number, "Refund requested email enqueued to admin");
        Ok(())
    }

    /// Send a refund-approved notification to the customer.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_refund_approved(
        &self,
        email: &str,
        first_name: &str,
        order_number: &str,
        amount: &str,
        refund_method: &str,
        return_instructions: &str,
        timeline: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::RefundApprovedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            amount: amount.to_string(),
            refund_method: refund_method.to_string(),
            return_instructions: return_instructions.to_string(),
            timeline: timeline.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::REFUND_APPROVED, &data, &globals)
            .context("Failed to render refund_approved template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_refund_approved",
            &[("order_number", order_number)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(email = %email, order_number = %order_number, "Refund approved email enqueued");
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    /// Send a refund-processed (completed) notification to the customer.
    pub async fn send_refund_processed(
        &self,
        email: &str,
        first_name: &str,
        order_number: &str,
        amount: &str,
        refund_method: &str,
        transaction_reference: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::RefundProcessedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            amount: amount.to_string(),
            refund_method: refund_method.to_string(),
            transaction_reference: transaction_reference.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::REFUND_PROCESSED, &data, &globals)
            .context("Failed to render refund_processed template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_refund_processed",
            &[("order_number", order_number)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(email = %email, order_number = %order_number, "Refund processed email enqueued");
        Ok(())
    }

    /// Send a refund-rejected notification to the customer.
    pub async fn send_refund_rejected(
        &self,
        email: &str,
        first_name: &str,
        order_number: &str,
        amount: &str,
        reason: &str,
        locale: &str,
    ) -> Result<()> {
        let data = templates::RefundRejectedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            amount: amount.to_string(),
            reason: reason.to_string(),
        };

        let globals = self.globals.with_locale(locale.to_string());
        let html = templates::render(templates::template_names::REFUND_REJECTED, &data, &globals)
            .context("Failed to render refund_rejected template")?;

        let subject = i18n::subject(
            &globals.locale,
            "subject_refund_rejected",
            &[("order_number", order_number)],
        );
        self.sender.send(email, &subject, &html).await?;

        tracing::info!(email = %email, order_number = %order_number, "Refund rejected email enqueued");
        Ok(())
    }
}
