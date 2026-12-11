//! Public blog endpoints — read-only access to published posts.

use axum::Json;
use axum::extract::{Path, Query, State};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::blog_repo::{BlogPostFilter, BlogPostRow};
use uuid::Uuid;

use crate::state::AppState;

/// Filter parameters for public blog listing.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PublicBlogFilter {
    pub tag: Option<String>,
    pub search: Option<String>,
}

/// A slimmed-down response shape for the public blog listing (omits `body_md`/`body_html`).
#[derive(Debug, serde::Serialize)]
pub struct PublicBlogPost {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub excerpt: Option<String>,
    pub tags: Vec<String>,
    pub cover_image_url: Option<String>,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
}

impl From<BlogPostRow> for PublicBlogPost {
    fn from(row: BlogPostRow) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            title: row.title,
            excerpt: row.excerpt,
            tags: row.tags,
            cover_image_url: row.cover_image_url,
            published_at: row.published_at,
        }
    }
}

/// A full blog post response for the public single-post endpoint (includes `body_html`).
#[derive(Debug, serde::Serialize)]
pub struct PublicBlogPostDetail {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub excerpt: Option<String>,
    pub body_html: String,
    pub tags: Vec<String>,
    pub cover_image_url: Option<String>,
    pub og_image_url: Option<String>,
    pub meta_description: Option<String>,
    pub canonical_url: Option<String>,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl From<BlogPostRow> for PublicBlogPostDetail {
    fn from(row: BlogPostRow) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            title: row.title,
            excerpt: row.excerpt,
            body_html: row.body_html,
            tags: row.tags,
            cover_image_url: row.cover_image_url,
            og_image_url: row.og_image_url,
            meta_description: row.meta_description,
            canonical_url: row.canonical_url,
            published_at: row.published_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// GET /api/v1/blog — list published posts (paginated, public).
pub async fn list_blog_posts(
    State(state): State<AppState>,
    Query(params): Query<PaginationParams>,
    Query(filter): Query<PublicBlogFilter>,
) -> Result<Json<PaginatedResponse<PublicBlogPost>>, CoreError> {
    let repo = state.blog_repo();
    let db_filter = BlogPostFilter {
        status: Some("published".to_string()),
        tag: filter.tag,
        search: filter.search,
    };
    let (posts, total) = repo
        .list(
            i64::from(params.page()),
            i64::from(params.per_page()),
            &db_filter,
        )
        .await?;
    let public_posts: Vec<PublicBlogPost> = posts.into_iter().map(Into::into).collect();
    Ok(Json(PaginatedResponse::new(
        public_posts,
        total.cast_unsigned(),
        &params,
    )))
}

/// GET /api/v1/blog/{slug} — get a single published post by slug (public).
pub async fn get_blog_post(
    State(state): State<AppState>,
    Path(slug): Path<String>,
) -> Result<Json<ApiResponse<PublicBlogPostDetail>>, CoreError> {
    let repo = state.blog_repo();
    let post = repo
        .find_by_slug(&slug)
        .await?
        .ok_or_else(|| CoreError::NotFound("Blog post not found".into()))?;

    // Only serve published posts publicly.
    if post.status != "published" {
        return Err(CoreError::NotFound("Blog post not found".into()));
    }

    Ok(Json(ApiResponse::ok(post.into())))
}
