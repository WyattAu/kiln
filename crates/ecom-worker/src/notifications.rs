//! Email notification service.
//!
//! High-level API for sending transactional emails. Each method renders
//! the appropriate Tera template and enqueues the email for async delivery.

use anyhow::{Context, Result};
use ecom_email::templates;
use std::collections::HashMap;
use std::sync::Arc;

use crate::email_queue::EmailSender;
use crate::job_queue::JobQueue;

/// High-level notification service that combines email template rendering
/// with queue-based delivery.
#[derive(Clone)]
pub struct NotificationService {
    sender: EmailSender,
    job_queue: Option<Arc<JobQueue>>,
    base_url: String,
}

impl NotificationService {
    /// Create a new notification service with a flume-based email sender.
    #[must_use]
    pub const fn new(sender: EmailSender, base_url: String) -> Self {
        Self {
            sender,
            job_queue: None,
            base_url,
        }
    }

    /// Create a new notification service with Redis-backed job queue.
    #[must_use]
    pub const fn with_redis(
        sender: EmailSender,
        job_queue: Arc<JobQueue>,
        base_url: String,
    ) -> Self {
        Self {
            sender,
            job_queue: Some(job_queue),
            base_url,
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
        total: &str,
        shipping: &str,
        item_count: usize,
        items: Vec<templates::OrderItemData>,
        order_token: &str,
    ) -> Result<()> {
        let data = templates::OrderConfirmationData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            total: total.to_string(),
            shipping: shipping.to_string(),
            item_count,
            items,
            order_token: order_token.to_string(),
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "order_number".to_string(),
            serde_json::json!(data.order_number),
        );
        ctx.insert("total".to_string(), serde_json::json!(data.total));
        ctx.insert("shipping".to_string(), serde_json::json!(data.shipping));
        ctx.insert("item_count".to_string(), serde_json::json!(data.item_count));
        ctx.insert("items".to_string(), serde_json::json!(data.items));
        ctx.insert(
            "order_token".to_string(),
            serde_json::json!(data.order_token),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::ORDER_CONFIRMATION, &ctx)
            .context("Failed to render order confirmation template")?;

        self.sender
            .send(
                email,
                &format!("Order Confirmation - {order_number}"),
                &html,
            )
            .await?;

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
        tracking_url: &str,
    ) -> Result<()> {
        let data = templates::OrderShippedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            carrier: carrier.to_string(),
            tracking_number: tracking_number.to_string(),
            tracking_url: tracking_url.to_string(),
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "order_number".to_string(),
            serde_json::json!(data.order_number),
        );
        ctx.insert("carrier".to_string(), serde_json::json!(data.carrier));
        ctx.insert(
            "tracking_number".to_string(),
            serde_json::json!(data.tracking_number),
        );
        ctx.insert(
            "tracking_url".to_string(),
            serde_json::json!(data.tracking_url),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::ORDER_SHIPPED, &ctx)
            .context("Failed to render order shipped template")?;

        self.sender
            .send(
                email,
                &format!("Your Order {order_number} Has Shipped"),
                &html,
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
    ) -> Result<()> {
        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(first_name));
        ctx.insert("order_number".to_string(), serde_json::json!(order_number));
        ctx.insert("base_url".to_string(), serde_json::json!(self.base_url));

        let html = templates::render(templates::template_names::ORDER_DELIVERED, &ctx)
            .context("Failed to render order delivered template")?;

        self.sender
            .send(
                email,
                &format!("Your Order {order_number} Has Been Delivered"),
                &html,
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
        email: &str,
        first_name: &str,
        order_number: &str,
        coin: &str,
        amount: &str,
        gbp_total: &str,
        shipping: &str,
        confirmations: i32,
    ) -> Result<()> {
        let data = templates::PaymentReceivedData {
            first_name: first_name.to_string(),
            order_number: order_number.to_string(),
            coin: coin.to_string(),
            amount: amount.to_string(),
            gbp_total: gbp_total.to_string(),
            shipping: shipping.to_string(),
            confirmations,
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "order_number".to_string(),
            serde_json::json!(data.order_number),
        );
        ctx.insert("coin".to_string(), serde_json::json!(data.coin));
        ctx.insert("amount".to_string(), serde_json::json!(data.amount));
        ctx.insert("gbp_total".to_string(), serde_json::json!(data.gbp_total));
        ctx.insert("shipping".to_string(), serde_json::json!(data.shipping));
        ctx.insert(
            "confirmations".to_string(),
            serde_json::json!(data.confirmations),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::PAYMENT_RECEIVED, &ctx)
            .context("Failed to render payment received template")?;

        self.sender
            .send(email, &format!("Payment Received - {order_number}"), &html)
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
    /// generated and payment is due. Includes the order number and
    /// a link to the order page for crypto payment.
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
        order_number: &str,
        order_token: &str,
    ) -> Result<()> {
        let data = templates::SubscriptionInvoiceData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            cycle_number,
            total: total.to_string(),
            order_number: order_number.to_string(),
            order_token: order_token.to_string(),
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "product_name".to_string(),
            serde_json::json!(data.product_name),
        );
        ctx.insert(
            "variant_name".to_string(),
            serde_json::json!(data.variant_name),
        );
        ctx.insert(
            "cycle_number".to_string(),
            serde_json::json!(data.cycle_number),
        );
        ctx.insert("total".to_string(), serde_json::json!(data.total));
        ctx.insert(
            "order_number".to_string(),
            serde_json::json!(data.order_number),
        );
        ctx.insert(
            "order_token".to_string(),
            serde_json::json!(data.order_token),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::SUBSCRIPTION_INVOICE, &ctx)
            .context("Failed to render subscription invoice template")?;

        self.sender
            .send(
                email,
                &format!("Subscription Invoice - {order_number}"),
                &html,
            )
            .await?;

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
    ) -> Result<()> {
        let data = templates::SubscriptionPausedData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            quantity,
            price: price.to_string(),
            resume_date: resume_date.map(str::to_string),
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "product_name".to_string(),
            serde_json::json!(data.product_name),
        );
        ctx.insert(
            "variant_name".to_string(),
            serde_json::json!(data.variant_name),
        );
        ctx.insert("quantity".to_string(), serde_json::json!(data.quantity));
        ctx.insert("price".to_string(), serde_json::json!(data.price));
        ctx.insert(
            "resume_date".to_string(),
            serde_json::json!(data.resume_date),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::SUBSCRIPTION_PAUSED, &ctx)
            .context("Failed to render subscription paused template")?;

        self.sender
            .send(email, "Subscription Paused", &html)
            .await?;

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
    pub async fn send_subscription_cancelled(
        &self,
        email: &str,
        first_name: &str,
        product_name: &str,
        variant_name: &str,
        quantity: i32,
        price: &str,
    ) -> Result<()> {
        let data = templates::SubscriptionCancelledData {
            first_name: first_name.to_string(),
            product_name: product_name.to_string(),
            variant_name: variant_name.to_string(),
            quantity,
            price: price.to_string(),
            base_url: self.base_url.clone(),
        };

        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(data.first_name));
        ctx.insert(
            "product_name".to_string(),
            serde_json::json!(data.product_name),
        );
        ctx.insert(
            "variant_name".to_string(),
            serde_json::json!(data.variant_name),
        );
        ctx.insert("quantity".to_string(), serde_json::json!(data.quantity));
        ctx.insert("price".to_string(), serde_json::json!(data.price));
        ctx.insert("base_url".to_string(), serde_json::json!(data.base_url));

        let html = templates::render(templates::template_names::SUBSCRIPTION_CANCELLED, &ctx)
            .context("Failed to render subscription cancelled template")?;

        self.sender
            .send(email, "Subscription Cancelled", &html)
            .await?;

        tracing::info!(
            email = %email,
            product_name = %product_name,
            "Subscription cancelled email enqueued"
        );

        Ok(())
    }

    /// Send a refund-requested notification to the admin.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_refund_requested(
        &self,
        admin_email: &str,
        order_number: &str,
        customer_email: &str,
        amount: &str,
        reason_category: &str,
        customer_message: &str,
    ) -> Result<()> {
        let mut ctx = HashMap::new();
        ctx.insert("order_number".to_string(), serde_json::json!(order_number));
        ctx.insert(
            "customer_email".to_string(),
            serde_json::json!(customer_email),
        );
        ctx.insert("amount".to_string(), serde_json::json!(amount));
        ctx.insert(
            "reason_category".to_string(),
            serde_json::json!(reason_category),
        );
        ctx.insert(
            "customer_message".to_string(),
            serde_json::json!(customer_message),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(self.base_url));

        let html = templates::render(templates::template_names::REFUND_REQUESTED, &ctx)
            .context("Failed to render refund_requested template")?;

        self.sender
            .send(
                admin_email,
                &format!("New refund request — {order_number}"),
                &html,
            )
            .await?;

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
    ) -> Result<()> {
        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(first_name));
        ctx.insert("order_number".to_string(), serde_json::json!(order_number));
        ctx.insert("amount".to_string(), serde_json::json!(amount));
        ctx.insert(
            "refund_method".to_string(),
            serde_json::json!(refund_method),
        );
        ctx.insert(
            "return_instructions".to_string(),
            serde_json::json!(return_instructions),
        );
        ctx.insert("timeline".to_string(), serde_json::json!(timeline));
        ctx.insert("base_url".to_string(), serde_json::json!(self.base_url));

        let html = templates::render(templates::template_names::REFUND_APPROVED, &ctx)
            .context("Failed to render refund_approved template")?;

        self.sender
            .send(email, &format!("Refund Approved — {order_number}"), &html)
            .await?;

        tracing::info!(email = %email, order_number = %order_number, "Refund approved email enqueued");
        Ok(())
    }

    /// Send a refund-processed (completed) notification to the customer.
    pub async fn send_refund_processed(
        &self,
        email: &str,
        first_name: &str,
        order_number: &str,
        amount: &str,
        refund_method: &str,
        transaction_reference: &str,
    ) -> Result<()> {
        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(first_name));
        ctx.insert("order_number".to_string(), serde_json::json!(order_number));
        ctx.insert("amount".to_string(), serde_json::json!(amount));
        ctx.insert(
            "refund_method".to_string(),
            serde_json::json!(refund_method),
        );
        ctx.insert(
            "transaction_reference".to_string(),
            serde_json::json!(transaction_reference),
        );
        ctx.insert("base_url".to_string(), serde_json::json!(self.base_url));

        let html = templates::render(templates::template_names::REFUND_PROCESSED, &ctx)
            .context("Failed to render refund_processed template")?;

        self.sender
            .send(email, &format!("Refund Processed — {order_number}"), &html)
            .await?;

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
    ) -> Result<()> {
        let mut ctx = HashMap::new();
        ctx.insert("first_name".to_string(), serde_json::json!(first_name));
        ctx.insert("order_number".to_string(), serde_json::json!(order_number));
        ctx.insert("amount".to_string(), serde_json::json!(amount));
        ctx.insert("reason".to_string(), serde_json::json!(reason));
        ctx.insert("base_url".to_string(), serde_json::json!(self.base_url));

        let html = templates::render(templates::template_names::REFUND_REJECTED, &ctx)
            .context("Failed to render refund_rejected template")?;

        self.sender
            .send(
                email,
                &format!("Update on your refund — {order_number}"),
                &html,
            )
            .await?;

        tracing::info!(email = %email, order_number = %order_number, "Refund rejected email enqueued");
        Ok(())
    }
}
