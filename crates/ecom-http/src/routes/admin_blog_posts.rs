use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use ecom_core::{ApiResponse, CoreError, PaginatedResponse, PaginationParams};
use ecom_db::repositories::blog_repo::{
    BlogPostFilter, BlogPostRow, CreateBlogPost, UpdateBlogPost,
};
use pulldown_cmark::{Options, html};
use uuid::Uuid;

use crate::middleware::auth::RequireAdminOrManager;
use crate::state::AppState;

/// Convert Markdown to HTML using pulldown-cmark with GFM support.
fn markdown_to_html(md: &str) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_FOOTNOTES);
    options.insert(Options::ENABLE_HEADING_ATTRIBUTES);

    let parser = pulldown_cmark::Parser::new_ext(md, options);
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);
    html_output
}

/// Input for creating a blog post (client sends `body_md`, server generates `body_html`).
#[derive(Debug, serde::Deserialize)]
pub struct CreateBlogPostRequest {
    pub slug: String,
    pub title: String,
    pub excerpt: Option<String>,
    pub body_md: String,
    pub author_id: Option<Uuid>,
    pub tags: Option<Vec<String>>,
    pub cover_image_url: Option<String>,
    pub og_image_url: Option<String>,
    pub meta_description: Option<String>,
    pub canonical_url: Option<String>,
    pub robots_index: Option<bool>,
}

/// Input for updating a blog post (client sends `body_md`, server generates `body_html`).
#[derive(Debug, serde::Deserialize)]
pub struct UpdateBlogPostRequest {
    pub slug: Option<String>,
    pub title: Option<String>,
    pub excerpt: Option<String>,
    pub body_md: Option<String>,
    pub tags: Option<Vec<String>>,
    pub cover_image_url: Option<String>,
    pub og_image_url: Option<String>,
    pub meta_description: Option<String>,
    pub canonical_url: Option<String>,
    pub robots_index: Option<bool>,
    pub status: Option<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub scheduled_for: Option<DateTime<Utc>>,
}

/// GET /api/v1/admin/blog - list all blog posts with optional filters
pub async fn list_blog_posts(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Query(params): Query<PaginationParams>,
    Query(filter): Query<BlogPostFilter>,
) -> Result<Json<PaginatedResponse<BlogPostRow>>, CoreError> {
    let repo = state.blog_repo();
    let (posts, total) = repo
        .list(
            i64::from(params.page()),
            i64::from(params.per_page()),
            &filter,
        )
        .await?;
    Ok(Json(PaginatedResponse::new(
        posts,
        total.cast_unsigned(),
        &params,
    )))
}

/// GET /api/v1/admin/blog/:id - get a single blog post by ID
pub async fn get_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<BlogPostRow>>, CoreError> {
    let repo = state.blog_repo();
    let post = repo
        .find_by_id(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Blog post not found".into()))?;
    Ok(Json(ApiResponse::ok(post)))
}

/// POST /api/v1/admin/blog - create a new blog post
pub async fn create_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Json(body): Json<CreateBlogPostRequest>,
) -> Result<Json<ApiResponse<BlogPostRow>>, CoreError> {
    let body_html = markdown_to_html(&body.body_md);
    let input = CreateBlogPost {
        slug: body.slug,
        title: body.title,
        excerpt: body.excerpt,
        body_md: body.body_md,
        body_html,
        author_id: body.author_id,
        tags: body.tags,
        cover_image_url: body.cover_image_url,
        og_image_url: body.og_image_url,
        meta_description: body.meta_description,
        canonical_url: body.canonical_url,
        robots_index: body.robots_index,
    };
    let repo = state.blog_repo();
    let post = repo.create(input).await?;
    Ok(Json(ApiResponse::ok(post)))
}

/// PUT /api/v1/admin/blog/:id - update an existing blog post
pub async fn update_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<UpdateBlogPostRequest>,
) -> Result<Json<ApiResponse<BlogPostRow>>, CoreError> {
    let body_html = body.body_md.as_ref().map(|md| markdown_to_html(md));
    let input = UpdateBlogPost {
        slug: body.slug,
        title: body.title,
        excerpt: body.excerpt,
        body_md: body.body_md,
        body_html,
        tags: body.tags,
        cover_image_url: body.cover_image_url,
        og_image_url: body.og_image_url,
        meta_description: body.meta_description,
        canonical_url: body.canonical_url,
        robots_index: body.robots_index,
        status: body.status,
        published_at: body.published_at,
        scheduled_for: body.scheduled_for,
    };
    let repo = state.blog_repo();
    let post = repo.update(id, input).await?;
    Ok(Json(ApiResponse::ok(post)))
}

/// POST /api/v1/admin/blog/:id/publish - publish a blog post immediately
pub async fn publish_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<BlogPostRow>>, CoreError> {
    let repo = state.blog_repo();
    let post = repo
        .publish(id)
        .await?
        .ok_or_else(|| CoreError::NotFound("Blog post not found".into()))?;
    Ok(Json(ApiResponse::ok(post)))
}

/// POST /api/v1/admin/blog/:id/schedule - schedule a blog post for future publication
pub async fn schedule_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(body): Json<ScheduleRequest>,
) -> Result<Json<ApiResponse<BlogPostRow>>, CoreError> {
    let repo = state.blog_repo();
    let post = repo
        .schedule(id, body.scheduled_for)
        .await?
        .ok_or_else(|| CoreError::NotFound("Blog post not found".into()))?;
    Ok(Json(ApiResponse::ok(post)))
}

/// DELETE /api/v1/admin/blog/:id - soft delete (archive) a blog post
pub async fn delete_blog_post(
    _auth: RequireAdminOrManager,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<ApiResponse<serde_json::Value>>, CoreError> {
    let repo = state.blog_repo();
    let deleted = repo.delete(id).await?;
    if !deleted {
        return Err(CoreError::NotFound("Blog post not found".into()));
    }
    Ok(Json(ApiResponse::ok(serde_json::json!({"deleted": true}))))
}

#[derive(Debug, serde::Deserialize)]
pub struct ScheduleRequest {
    pub scheduled_for: DateTime<Utc>,
}
