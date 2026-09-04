use axum::extract::{Path, State};
use axum::http::header;
use axum::response::Response;

/// GET /og/{slug}.svg - Dynamic OG image for a product
pub async fn og_image(
    State(state): State<crate::state::AppState>,
    Path(slug): Path<String>,
) -> Response {
    let name = slug.replace('-', " ");
    let brand = &state.brand_config().brand.name;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="630">
            <rect width="1200" height="630" fill="#1e40af"/>
            <text x="600" y="280" font-family="sans-serif" font-size="48" fill="white" text-anchor="middle">{brand}</text>
            <text x="600" y="360" font-family="sans-serif" font-size="32" fill="#93c5fd" text-anchor="middle">{name}</text>
        </svg>"##
    );

    Response::builder()
        .header(header::CONTENT_TYPE, "image/svg+xml")
        .header(header::CACHE_CONTROL, "public, max-age=86400")
        .body(svg.into())
        .expect("Response builder with valid headers is infallible")
}
