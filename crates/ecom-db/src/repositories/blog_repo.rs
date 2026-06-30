use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgPool;
use uuid::Uuid;

/// Database row for the `blog_posts` table.
#[derive(Debug, Clone, Serialize, Deserialize, sqlx::FromRow)]
pub struct BlogPostRow {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub excerpt: Option<String>,
    pub body_md: String,
    pub body_html: String,
    pub author_id: Option<Uuid>,
    pub tags: Vec<String>,
    pub cover_image_url: Option<String>,
    pub og_image_url: Option<String>,
    pub meta_description: Option<String>,
    pub canonical_url: Option<String>,
    pub robots_index: bool,
    pub status: String,
    pub published_at: Option<DateTime<Utc>>,
    pub scheduled_for: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for creating a blog post.
#[derive(Debug, Deserialize)]
pub struct CreateBlogPost {
    pub slug: String,
    pub title: String,
    pub excerpt: Option<String>,
    pub body_md: String,
    pub body_html: String,
    pub author_id: Option<Uuid>,
    pub tags: Option<Vec<String>>,
    pub cover_image_url: Option<String>,
    pub og_image_url: Option<String>,
    pub meta_description: Option<String>,
    pub canonical_url: Option<String>,
    pub robots_index: Option<bool>,
}

/// Input for updating a blog post.
#[derive(Debug, Deserialize)]
pub struct UpdateBlogPost {
    pub slug: Option<String>,
    pub title: Option<String>,
    pub excerpt: Option<String>,
    pub body_md: Option<String>,
    pub body_html: Option<String>,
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

/// Filter parameters for listing blog posts.
#[derive(Debug, Clone, Deserialize)]
pub struct BlogPostFilter {
    pub status: Option<String>,
    pub tag: Option<String>,
    pub search: Option<String>,
}

/// Repository for blog post database operations.
#[derive(Clone)]
pub struct BlogRepo {
    pool: PgPool,
}

impl BlogRepo {
    /// Create a new blog post repository.
    #[must_use]
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// List blog posts with pagination and optional filters.
    pub async fn list(
        &self,
        page: i64,
        limit: i64,
        filter: &BlogPostFilter,
    ) -> Result<(Vec<BlogPostRow>, i64), sqlx::Error> {
        let offset = (page - 1) * limit;
        let mut conditions = Vec::new();
        let mut bind_idx = 1;

        if filter.status.is_some() {
            conditions.push(format!("status = ${bind_idx}"));
            bind_idx += 1;
        }
        if filter.tag.is_some() {
            conditions.push(format!("${bind_idx} = ANY(tags)"));
            bind_idx += 1;
        }
        if filter.search.is_some() {
            conditions.push(format!(
                "(title ILIKE ${bind_idx} OR excerpt ILIKE ${bind_idx})"
            ));
            bind_idx += 1;
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let order_clause = "ORDER BY created_at DESC";
        let limit_idx = bind_idx;
        let offset_idx = bind_idx + 1;

        let sql = format!(
            "SELECT id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at \
             FROM blog_posts {where_clause} {order_clause} \
             LIMIT ${limit_idx} OFFSET ${offset_idx}"
        );

        let mut query = sqlx::query_as::<_, BlogPostRow>(&sql);
        if let Some(ref status) = filter.status {
            query = query.bind(status);
        }
        if let Some(ref tag) = filter.tag {
            query = query.bind(tag);
        }
        if let Some(ref search) = filter.search {
            let pattern = format!("%{search}%");
            query = query.bind(pattern);
        }
        query = query.bind(limit);
        query = query.bind(offset);

        let rows = query.fetch_all(&self.pool).await?;

        // Count query with same filters
        let count_sql = format!("SELECT COUNT(*) FROM blog_posts {where_clause}");
        let mut count_query = sqlx::query_as::<_, (i64,)>(&count_sql);
        if let Some(ref status) = filter.status {
            count_query = count_query.bind(status);
        }
        if let Some(ref tag) = filter.tag {
            count_query = count_query.bind(tag);
        }
        if let Some(ref search) = filter.search {
            let pattern = format!("%{search}%");
            count_query = count_query.bind(pattern);
        }
        let count = count_query.fetch_one(&self.pool).await?;

        Ok((rows, count.0))
    }

    /// Find a blog post by ID.
    pub async fn find_by_id(&self, id: Uuid) -> Result<Option<BlogPostRow>, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "SELECT id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at \
             FROM blog_posts WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Find a blog post by slug.
    pub async fn find_by_slug(&self, slug: &str) -> Result<Option<BlogPostRow>, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "SELECT id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at \
             FROM blog_posts WHERE slug = $1",
        )
        .bind(slug)
        .fetch_optional(&self.pool)
        .await
    }

    /// Create a new blog post.
    pub async fn create(&self, input: CreateBlogPost) -> Result<BlogPostRow, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "INSERT INTO blog_posts \
             (slug, title, excerpt, body_md, body_html, author_id, tags, \
              cover_image_url, og_image_url, meta_description, canonical_url, robots_index) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             RETURNING id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at",
        )
        .bind(&input.slug)
        .bind(&input.title)
        .bind(&input.excerpt)
        .bind(&input.body_md)
        .bind(&input.body_html)
        .bind(input.author_id)
        .bind(input.tags.unwrap_or_default())
        .bind(&input.cover_image_url)
        .bind(&input.og_image_url)
        .bind(&input.meta_description)
        .bind(&input.canonical_url)
        .bind(input.robots_index.unwrap_or(true))
        .fetch_one(&self.pool)
        .await
    }

    /// Update an existing blog post.
    pub async fn update(
        &self,
        id: Uuid,
        input: UpdateBlogPost,
    ) -> Result<BlogPostRow, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "UPDATE blog_posts SET \
             slug = COALESCE($2, slug), \
             title = COALESCE($3, title), \
             excerpt = COALESCE($4, excerpt), \
             body_md = COALESCE($5, body_md), \
             body_html = COALESCE($6, body_html), \
             tags = COALESCE($7, tags), \
             cover_image_url = COALESCE($8, cover_image_url), \
             og_image_url = COALESCE($9, og_image_url), \
             meta_description = COALESCE($10, meta_description), \
             canonical_url = COALESCE($11, canonical_url), \
             robots_index = COALESCE($12, robots_index), \
             status = COALESCE($13, status), \
             published_at = COALESCE($14, published_at), \
             scheduled_for = COALESCE($15, scheduled_for), \
             updated_at = now() \
             WHERE id = $1 \
             RETURNING id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at",
        )
        .bind(id)
        .bind(&input.slug)
        .bind(&input.title)
        .bind(&input.excerpt)
        .bind(&input.body_md)
        .bind(&input.body_html)
        .bind(&input.tags)
        .bind(&input.cover_image_url)
        .bind(&input.og_image_url)
        .bind(&input.meta_description)
        .bind(&input.canonical_url)
        .bind(input.robots_index)
        .bind(&input.status)
        .bind(input.published_at)
        .bind(input.scheduled_for)
        .fetch_one(&self.pool)
        .await
    }

    /// Soft-delete a blog post (set status = 'archived').
    pub async fn delete(&self, id: Uuid) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE blog_posts SET status = 'archived', updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .execute(&self.pool)
        .await?;

        Ok(result.rows_affected() > 0)
    }

    /// Publish a blog post immediately.
    pub async fn publish(&self, id: Uuid) -> Result<Option<BlogPostRow>, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "UPDATE blog_posts \
             SET status = 'published', published_at = now(), scheduled_for = NULL, updated_at = now() \
             WHERE id = $1 \
             RETURNING id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Schedule a blog post for future publication.
    pub async fn schedule(
        &self,
        id: Uuid,
        scheduled_for: DateTime<Utc>,
    ) -> Result<Option<BlogPostRow>, sqlx::Error> {
        sqlx::query_as::<_, BlogPostRow>(
            "UPDATE blog_posts \
             SET status = 'scheduled', scheduled_for = $2, updated_at = now() \
             WHERE id = $1 \
             RETURNING id, slug, title, excerpt, body_md, body_html, author_id, tags, \
             cover_image_url, og_image_url, meta_description, canonical_url, robots_index, \
             status, published_at, scheduled_for, created_at, updated_at",
        )
        .bind(id)
        .bind(scheduled_for)
        .fetch_optional(&self.pool)
        .await
    }
}
