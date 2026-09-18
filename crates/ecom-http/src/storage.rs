//! Product image storage seam — local disk (default) or blobkit-backed.
//!
//! Route handlers write through [`ProductStorage`] instead of touching the
//! filesystem directly. The default `disk` backend preserves the exact
//! on-disk layout (`uploads/products/...`, `uploads/variants/...`) the
//! `/uploads/{*path}` static route serves from.

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;

/// Storage back-end failure modes.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The requested key does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The key is not a valid storage key (empty, absolute, or escaping).
    #[error("invalid key: {0}")]
    InvalidKey(String),
    /// Underlying I/O failure.
    #[error("storage I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Back-end specific failure.
    #[error("storage backend error: {0}")]
    Backend(String),
}

/// Product image storage interface.
///
/// Keys are slash-separated paths relative to the storage root, e.g.
/// `uploads/products/{product_id}/{file_id}_large.webp`.
#[async_trait]
pub trait ProductStorage: Send + Sync {
    /// Store `bytes` at `key`, creating parent prefixes as needed.
    async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), StorageError>;

    /// Read the bytes stored at `key`.
    async fn get(&self, key: &str) -> Result<Vec<u8>, StorageError>;
}

/// Validate a storage key: relative, non-empty, no `..` components.
///
/// Delegates to `blobkit::ObjectKey` so the disk backend enforces the exact
/// same key grammar as the blobkit-backed backends — a key accepted here is
/// guaranteed constructible as an `ObjectKey` later.
fn validate_key(key: &str) -> Result<(), StorageError> {
    blobkit::ObjectKey::try_from(key)
        .map(|_| ())
        .map_err(|e| StorageError::InvalidKey(e.to_string()))
}

/// Local-disk backend. The default — byte-identical to the historical
/// behaviour (writes relative to the process working directory).
#[derive(Debug, Clone)]
pub struct LocalDiskStorage {
    root: PathBuf,
}

impl LocalDiskStorage {
    /// Create a disk backend rooted at `root` (e.g. `.` for the working dir).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
}

#[async_trait]
impl ProductStorage for LocalDiskStorage {
    async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
        validate_key(key)?;
        let path = self.root.join(key);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&path, bytes).await?;
        Ok(())
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>, StorageError> {
        validate_key(key)?;
        let path = self.root.join(key);
        Ok(tokio::fs::read(&path).await?)
    }
}

/// blobkit-backed backend (`MemoryStore` for tests; `S3Store` once the `s3`
/// feature is enabled in the workspace dependency).
pub struct BlobKitStorage {
    store: Arc<dyn blobkit::store::BlobStore>,
}

impl BlobKitStorage {
    /// Wrap any blobkit [`blobkit::store::BlobStore`].
    pub fn new(store: Arc<dyn blobkit::store::BlobStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl ProductStorage for BlobKitStorage {
    async fn put(&self, key: &str, bytes: &[u8]) -> Result<(), StorageError> {
        let object_key = blobkit::types::ObjectKey::new(key)
            .map_err(|e| StorageError::Backend(e.to_string()))?;
        self.store
            .put(object_key, bytes::Bytes::copy_from_slice(bytes))
            .await
            .map(|_: blobkit::types::BlobId| ())
            .map_err(|e| StorageError::Backend(e.to_string()))
    }

    async fn get(&self, key: &str) -> Result<Vec<u8>, StorageError> {
        let object_key = blobkit::types::ObjectKey::new(key)
            .map_err(|e| StorageError::Backend(e.to_string()))?;
        match self.store.get(&object_key).await {
            Ok(data) => Ok(data.to_vec()),
            Err(blobkit::error::BlobError::NotFound(k)) => Err(StorageError::NotFound(k)),
            Err(e) => Err(StorageError::Backend(e.to_string())),
        }
    }
}

/// Construct the configured backend. Unknown values fail fast at boot.
///
/// - `disk` (default): keeps today's local layout.
/// - `blobkit-memory`: tests.
/// - `r2`: product media in a Cloudflare R2 bucket (S3-compatible with
///   endpoint + path-style addressing, per blobkit's R2 guide).
///
/// # Errors
///
/// Returns a message when `STORAGE_BACKEND` names an unknown backend,
/// or when `r2` is selected without the `R2_*` env configuration.
pub async fn from_config(storage_backend: &str) -> Result<Arc<dyn ProductStorage>, String> {
    match storage_backend {
        "disk" => Ok(Arc::new(LocalDiskStorage::new("."))),
        "blobkit-memory" => Ok(Arc::new(BlobKitStorage::new(Arc::new(
            blobkit::memory::MemoryStore::new(),
        )))),
        "r2" => {
            let bucket = std::env::var("R2_BUCKET").map_err(|_| {
                "r2 backend requires R2_BUCKET (e.g. your-media-bucket)".to_string()
            })?;
            let account_id = std::env::var("R2_ACCOUNT_ID").map_err(|_| {
                "r2 backend requires R2_ACCOUNT_ID (Cloudflare account id)".to_string()
            })?;
            // Credentials resolve FromEnv: AWS_ACCESS_KEY_ID / AWS_SECRET_ACCESS_KEY.
            let config = blobkit::s3::S3Config::new(
                blobkit::types::BucketName::new(&bucket)
                    .map_err(|e| format!("invalid R2_BUCKET: {e}"))?,
                "auto",
            )
            .with_endpoint(
                url::Url::parse(&format!("https://{account_id}.r2.cloudflarestorage.com"))
                    .map_err(|e| format!("invalid R2_ACCOUNT_ID endpoint: {e}"))?,
            )
            .with_path_style(true);
            // S3Store::new is async (credential chain resolution).
            let store = blobkit::s3::S3Store::new(config)
                .await
                .map_err(|e| format!("r2 backend init failed: {e}"))?;
            Ok(Arc::new(BlobKitStorage::new(Arc::new(store))))
        }
        other => Err(format!(
            "unsupported STORAGE_BACKEND '{other}' (expected \"disk\", \"blobkit-memory\", or \"r2\")"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_disk_roundtrip_and_rejects_escape() {
        let root = std::env::temp_dir().join(format!("ecom-http-storage-{}", uuid::Uuid::new_v4()));
        let storage = LocalDiskStorage::new(&root);

        let key = "uploads/products/p1/img_large.webp";
        storage.put(key, b"hello").await.expect("put");
        assert_eq!(storage.get(key).await.expect("get"), b"hello");

        assert!(matches!(
            storage.get("../escape.webp").await,
            Err(StorageError::InvalidKey(_))
        ));
        assert!(matches!(
            storage.get("/abs.webp").await,
            Err(StorageError::InvalidKey(_))
        ));
        assert!(matches!(
            storage.get("uploads/products/p1/missing.webp").await,
            Err(StorageError::Io(_))
        ));

        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn blobkit_memory_roundtrip() {
        let storage = BlobKitStorage::new(Arc::new(blobkit::memory::MemoryStore::new()));

        let key = "uploads/variants/v1/img_large.webp";
        storage.put(key, b"webp-bytes").await.expect("put");
        assert_eq!(storage.get(key).await.expect("get"), b"webp-bytes");
        assert!(matches!(
            storage.get("uploads/variants/v1/none.webp").await,
            Err(StorageError::NotFound(_))
        ));
    }
}
