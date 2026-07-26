//! Telegram notification service for order alerts.
//!
//! Sends a formatted message to a Telegram chat when an order is paid.
//! Uses the Telegram Bot API (https://core.telegram.org/bots/api#sendmessage).

use anyhow::Result;
use reqwest::Client;

/// Send an order notification to Telegram.
///
/// # Arguments
///
/// * `bot_token` - Telegram bot token (from @BotFather)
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

    let url = format!("https://api.telegram.org/bot{}/sendMessage", bot_token);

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
        Err(anyhow::anyhow!("Telegram API error: {}", status))
    }
}

/// Format an order notification message for Telegram.
///
/// # Arguments
///
/// * `order_number` - The order number (e.g., "KP-20260725-5673")
/// * `customer_email` - Customer email
/// * `items` - List of (product_name, quantity) tuples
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
        .map(|(name, qty)| format!("  • {} (x{})", name, qty))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "*🔔 New Order Received!*\n\n\
         *Order:* `{}`\n\
         *Customer:* {}\n\
         *Payment:* {}\n\
         *Total:* £{}\n\
         \n\
         *Items:*\n{}\n\
         \n\
         _Please process this order._",
        order_number, customer_email, payment_method, total, items_list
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
/// * `items` - List of (product_name, quantity) tuples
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
