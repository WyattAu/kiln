//! Merchant catalog feeds (G-CHANNELS: feed export).
//!
//! Google Shopping and Facebook (Meta) catalog CSVs generated from the
//! live active-product summary. Scoped like the rest of the public
//! integration surface: an API key with `products:read` (cron/ERP
//! fetchers hold a key; feeds are re-fetched on a schedule).
//!
//! Known limitation: availability is "in stock" for every active
//! product — inventory lives per-variant and the summary query does not
//! aggregate it. When variant stock lands in the summary, feed the
//! real value through `availability()`. Products listed here are
//! active-and-sellable by construction.

use axum::extract::State;
use axum::response::IntoResponse;
use ecom_core::CoreError;
use ecom_db::repositories::product_repo::ProductRepo;

use crate::middleware::auth::ApiKeyAuth;
use crate::state::AppState;

/// Strip HTML tags + collapse whitespace for feed description fields.
#[must_use]
fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// CSV-escape a field (quotes doubled, wrapped when needed).
#[must_use]
fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn absolute(base: &str, path_or_url: &str) -> String {
    if path_or_url.starts_with("http://") || path_or_url.starts_with("https://") {
        path_or_url.to_string()
    } else {
        format!("{}{}", base.trim_end_matches('/'), path_or_url)
    }
}

fn availability(stock: Option<i32>) -> &'static str {
    match stock {
        Some(n) if n > 0 => "in stock",
        Some(_) => "out of stock",
        None => "in stock",
    }
}

/// GET /api/v1/feeds/google-shopping.csv — Google Merchant feed.
pub async fn google_shopping(
    key: ApiKeyAuth,
    State(state): State<AppState>,
) -> Result<impl IntoResponse, CoreError> {
    key.require("products:read")?;
    let repo = ProductRepo::new(state.pool().clone());
    let (products, _total) = repo
        .list_active_summary_filtered(1, 5000, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let base = state.config().public_base_url.clone();
    let brand = &state.brand_config().brand.name;

    let mut csv =
        String::from("id,title,description,link,image_link,availability,price,brand,condition\n");
    for p in &products {
        let price = p.display_price.unwrap_or(p.min_price);
        csv.push_str(&format!(
            "{},{},{},{},{},{},{} {},{},new\n",
            csv_field(&p.id.to_string()),
            csv_field(&p.name),
            csv_field(&strip_html(&p.description)),
            csv_field(&absolute(&base, &format!("/products/{}", p.slug))),
            csv_field(
                &p.display_image
                    .as_deref()
                    .map(|i| absolute(&base, i))
                    .unwrap_or_default()
            ),
            availability(None),
            csv_field(&price.to_string()),
            "GBP",
            csv_field(brand),
        ));
    }
    Ok(csv_response(csv))
}

/// GET /api/v1/feeds/facebook-catalog.csv — Meta catalog feed.
pub async fn facebook_catalog(
    key: ApiKeyAuth,
    State(state): State<AppState>,
) -> Result<impl IntoResponse, CoreError> {
    key.require("products:read")?;
    let repo = ProductRepo::new(state.pool().clone());
    let (products, _total) = repo
        .list_active_summary_filtered(1, 5000, None)
        .await
        .map_err(|e| CoreError::Internal(e.into()))?;
    let base = state.config().public_base_url.clone();
    let brand = &state.brand_config().brand.name;

    let mut csv =
        String::from("id,title,description,availability,condition,price,link,image_link,brand\n");
    for p in &products {
        let price = p.display_price.unwrap_or(p.min_price);
        csv.push_str(&format!(
            "{},{},{},{},new,{} {},{},{},{}\n",
            csv_field(&p.id.to_string()),
            csv_field(&p.name),
            csv_field(&strip_html(&p.description)),
            availability(None),
            csv_field(&price.to_string()),
            "GBP",
            csv_field(&absolute(&base, &format!("/products/{}", p.slug))),
            csv_field(
                &p.display_image
                    .as_deref()
                    .map(|i| absolute(&base, i))
                    .unwrap_or_default()
            ),
            csv_field(brand),
        ));
    }
    Ok(csv_response(csv))
}

fn csv_response(body: String) -> axum::response::Response {
    (
        [(axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8")],
        [(
            axum::http::header::CONTENT_DISPOSITION,
            "attachment; filename=\"catalog.csv\"",
        )],
        body,
    )
        .into_response()
}
