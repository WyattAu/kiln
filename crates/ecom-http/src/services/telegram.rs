//! Telegram notification service for order alerts.
//!
//! Sends a formatted message to a Telegram chat when an order is paid.
//! Uses the Telegram Bot API (<https://core.telegram.org/bots/api#sendmessage>).

use anyhow::Result;
use reqwest::Client;

/// Send an order notification to Telegram.
///
/// # Arguments
///
/// * `bot_token` - Telegram bot token (from `@BotFather`)
/// * `chat_id` - Chat ID to send the message to
/// * `message` - The message text (Markdown format supported)
///
/// # Errors
///
/// Returns an error if the Telegram API call fails.
pub async fn send_telegram_notification(
    bot_token: &str,
    chat_id: &str,
    message: &str,
) -> Result<()> {
    let client = Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;

    let url = format!("https://api.telegram.org/bot{bot_token}/sendMessage");

    let response = client
        .post(&url)
        .json(&serde_json::json!({
            "chat_id": chat_id,
            "text": message,
            "parse_mode": "Markdown",
        }))
        .send()
        .await?;

    if response.status().is_success() {
        tracing::info!(
            chat_id = %chat_id,
            "Telegram notification sent successfully"
        );
        Ok(())
    } else {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        tracing::error!(
            status = %status,
            body = %body,
            "Failed to send Telegram notification"
        );
        Err(anyhow::anyhow!("Telegram API error: {status}"))
    }
}

/// Format an order notification message for Telegram.
///
/// # Arguments
///
/// * `order_number` - The order number (e.g., "KP-20260725-5673")
/// * `customer_email` - Customer email
/// * `items` - List of (`product_name`, `quantity`) tuples
/// * `total` - Order total in GBP
/// * `payment_method` - Payment method used
///
/// # Returns
///
/// A formatted Markdown message for Telegram.
pub fn format_order_message(
    order_number: &str,
    customer_email: &str,
    items: &[(String, i32)],
    total: &str,
    payment_method: &str,
) -> String {
    let items_list = items
        .iter()
        .map(|(name, qty)| format!("  • {name} (x{qty})"))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "*🔔 New Order Received!*\n\n\
         *Order:* `{order_number}`\n\
         *Customer:* {customer_email}\n\
         *Payment:* {payment_method}\n\
         *Total:* £{total}\n\
         \n\
         *Items:*\n{items_list}\n\
         \n\
         _Please process this order._"
    )
}

/// Send an order notification to Telegram with all order details.
///
/// # Arguments
///
/// * `bot_token` - Telegram bot token
/// * `chat_id` - Chat ID
/// * `order_number` - Order number
/// * `customer_email` - Customer email
/// * `items` - List of (`product_name`, `quantity`) tuples
/// * `total` - Order total in GBP
/// * `payment_method` - Payment method used
///
/// # Errors
///
/// Returns an error if the Telegram API call fails.
pub async fn notify_new_order(
    bot_token: &str,
    chat_id: &str,
    order_number: &str,
    customer_email: &str,
    items: &[(String, i32)],
    total: &str,
    payment_method: &str,
) -> Result<()> {
    let message = format_order_message(order_number, customer_email, items, total, payment_method);
    send_telegram_notification(bot_token, chat_id, &message).await
}

/// Send a crypto-specific paid notification to Telegram.
///
/// Message format MUST stay in sync with
/// `ecom-worker::payment_poller::send_telegram_order_paid`, which serves the
/// automatic-confirmation path — this function serves manual confirmations.
///
/// # Errors
///
/// Returns an error if the Telegram API call fails.
#[allow(clippy::too_many_arguments)]
pub async fn notify_crypto_paid(
    bot_token: &str,
    chat_id: &str,
    order_number: &str,
    customer_email: &str,
    coin: &str,
    amount: &str,
    confirmations: i32,
    total: &str,
) -> Result<()> {
    let message = format!(
        "*🔔 Crypto Payment Confirmed!*\n\n\
         *Order:* `{order_number}`\n\
         *Customer:* {customer_email}\n\
         *Paid:* {amount} {coin} ({confirmations} confirmations)\n\
         *Total:* £{total}"
    );
    send_telegram_notification(bot_token, chat_id, &message).await
}
