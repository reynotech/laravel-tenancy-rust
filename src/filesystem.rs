//! Tenant-aware file storage (`FilesystemTenancyBootstrapper` in PHP).
//!
//! PHP re-roots the `local` disk at `storage/tenant<id>/` when tenancy starts, so every
//! `Storage::disk()` call is tenant-aware. [`laravel::storage::Disk`] is a concrete type that
//! applications cannot extend, so the same effect needs an explicit wrapper: use
//! [`TenantDisk`] where PHP code would call `Storage::disk('local')`.
//!
//! Inside a tenant scope every path lives under `tenants/<id>/`. Outside one (the central
//! context) paths are used as given, so the central application sees the whole disk.

use crate::tenancy::Tenancy;
use laravel::storage::{self, Bytes, Contents, Disk};

/// A [`Disk`] whose paths are rooted at the current tenant's directory.
#[derive(Clone)]
pub struct TenantDisk {
    disk: Disk,
}

impl TenantDisk {
    pub fn new(disk: Disk) -> Self {
        Self { disk }
    }

    /// The configured disk called `name`, wrapped.
    pub fn disk(name: &str) -> laravel::Result<Self> {
        Ok(Self::new(storage::disk(name)?))
    }

    /// Directory that holds a tenant's files on the underlying disk.
    pub fn root_of(tenant_id: &str) -> String {
        format!("tenants/{tenant_id}")
    }

    /// Map a path given by the application to the path on the underlying disk.
    ///
    /// Inside a tenant scope the path must stay inside the tenant's directory, so `..` segments,
    /// absolute paths, backslashes and NUL bytes are rejected: they would let one tenant name
    /// another tenant's files.
    pub fn resolve(path: &str) -> laravel::Result<String> {
        let Some(tenant) = Tenancy::tenant_id() else {
            return Ok(path.to_owned());
        };
        let escapes = path.starts_with('/')
            || path.contains('\\')
            || path.contains('\0')
            || path.split('/').any(|segment| segment == "..");
        if escapes {
            return Err(crate::Error::InvalidPath(path.to_owned()).into());
        }
        let path = path.trim_matches('/');
        Ok(if path.is_empty() {
            Self::root_of(&tenant)
        } else {
            format!("{}/{path}", Self::root_of(&tenant))
        })
    }

    pub async fn put(&self, path: &str, contents: impl Contents) -> laravel::Result<()> {
        self.disk.put(&Self::resolve(path)?, contents).await
    }

    pub async fn get(&self, path: &str) -> laravel::Result<Bytes> {
        self.disk.get(&Self::resolve(path)?).await
    }

    pub async fn json<T: serde::de::DeserializeOwned>(&self, path: &str) -> laravel::Result<T> {
        self.disk.json(&Self::resolve(path)?).await
    }

    pub async fn exists(&self, path: &str) -> laravel::Result<bool> {
        self.disk.exists(&Self::resolve(path)?).await
    }

    pub async fn missing(&self, path: &str) -> laravel::Result<bool> {
        self.disk.missing(&Self::resolve(path)?).await
    }

    pub async fn size(&self, path: &str) -> laravel::Result<u64> {
        self.disk.size(&Self::resolve(path)?).await
    }

    pub async fn delete(&self, path: &str) -> laravel::Result<()> {
        self.disk.delete(&Self::resolve(path)?).await
    }

    pub async fn copy(&self, path: &str, destination: &str) -> laravel::Result<()> {
        self.disk
            .copy(&Self::resolve(path)?, &Self::resolve(destination)?)
            .await
    }

    pub async fn move_to(&self, path: &str, destination: &str) -> laravel::Result<()> {
        self.disk
            .move_to(&Self::resolve(path)?, &Self::resolve(destination)?)
            .await
    }

    pub async fn make_directory(&self, path: &str) -> laravel::Result<()> {
        self.disk.make_directory(&Self::resolve(path)?).await
    }

    pub async fn directory_exists(&self, path: &str) -> laravel::Result<bool> {
        self.disk.directory_exists(&Self::resolve(path)?).await
    }

    pub async fn delete_directory(&self, path: &str) -> laravel::Result<()> {
        self.disk.delete_directory(&Self::resolve(path)?).await
    }
}
