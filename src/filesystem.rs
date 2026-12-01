//! Tenant-aware file storage (`FilesystemTenancyBootstrapper` in PHP).
//!
//! PHP re-roots the `local` disk at `storage/tenant<id>/` when tenancy starts, so every
//! `Storage::disk()` call is tenant-aware. [`laravel::storage::Disk`] is a concrete type that
//! applications cannot extend, so the same effect needs an explicit wrapper: use
//! [`TenantDisk`] where PHP code would call `Storage::disk('local')`.
//!
//! Inside a tenant scope a [`TenantDisk::disk`] puts every path under `tenants/<id>/`. A
//! [`TenantDisk::for_purpose`] goes further and uses the disk the tenant configured for that
//! purpose (`storage_disks`), falling back to the shared disk. Outside a tenant scope (the
//! central context) paths are used as given, so the central application sees the whole disk.

use crate::storage_disks::TenantStorage;
use crate::tenancy::Tenancy;
use laravel::storage::{self, Bytes, Contents, Disk};

#[derive(Clone)]
enum Source {
    /// One named disk, shared by every tenant and rooted per tenant.
    Fixed(Disk),
    /// Whatever disk the current tenant configured for this purpose.
    Purpose(String),
}

/// A disk whose paths are confined to the current tenant.
#[derive(Clone)]
pub struct TenantDisk {
    source: Source,
}

/// The disk to use for one call, and how to map the caller's path onto it.
struct Backend {
    disk: Disk,
    /// Directory on the disk where the tenant's files live.
    prefix: Option<String>,
    /// Inside a tenant scope paths may not leave the tenant's directory.
    confine: bool,
}

impl Backend {
    fn path(&self, path: &str) -> laravel::Result<String> {
        if !self.confine {
            return Ok(path.to_owned());
        }
        let escapes = path.starts_with('/')
            || path.contains('\\')
            || path.contains('\0')
            || path.split('/').any(|segment| segment == "..");
        if escapes {
            return Err(crate::Error::InvalidPath(path.to_owned()).into());
        }
        let path = path.trim_matches('/');
        Ok(match (&self.prefix, path.is_empty()) {
            (Some(prefix), true) => prefix.clone(),
            (Some(prefix), false) => format!("{prefix}/{path}"),
            (None, _) => path.to_owned(),
        })
    }
}

impl TenantDisk {
    /// Wrap a disk shared by every tenant.
    pub fn new(disk: Disk) -> Self {
        Self {
            source: Source::Fixed(disk),
        }
    }

    /// The configured disk called `name`, shared by every tenant and rooted per tenant.
    pub fn disk(name: &str) -> laravel::Result<Self> {
        Ok(Self::new(storage::disk(name)?))
    }

    /// The disk each tenant configured for `purpose` (`media`, `exports`...), or the shared
    /// `TenancyConfig::storage_disk` rooted at `tenants/<id>/` when it configured none.
    pub fn for_purpose(purpose: impl Into<String>) -> Self {
        Self {
            source: Source::Purpose(purpose.into()),
        }
    }

    /// Directory that holds a tenant's files on the shared disk.
    pub fn root_of(tenant_id: &str) -> String {
        format!("tenants/{tenant_id}")
    }

    async fn backend(&self) -> laravel::Result<Backend> {
        let tenant = Tenancy::tenant_id();
        match (&self.source, tenant) {
            (Source::Fixed(disk), tenant) => Ok(Backend {
                disk: disk.clone(),
                prefix: tenant.as_deref().map(Self::root_of),
                confine: tenant.is_some(),
            }),
            (Source::Purpose(purpose), Some(tenant)) => {
                let resolved = TenantStorage::resolve(&tenant, purpose).await?;
                Ok(Backend {
                    disk: resolved.disk,
                    prefix: resolved.prefix,
                    confine: true,
                })
            }
            (Source::Purpose(_), None) => {
                let config = laravel::config::config()
                    .section::<crate::TenancyConfig>()
                    .clone();
                let name = config.storage_disk.ok_or(crate::Error::NoStorageDisk)?;
                Ok(Backend {
                    disk: storage::disk(&name)?,
                    prefix: None,
                    confine: false,
                })
            }
        }
    }

    /// The file as an inline HTTP response (streamed, with its content type), for the tenant's
    /// own copy of `path`. The path is confined exactly as in every other method.
    pub async fn response(&self, path: &str) -> laravel::Result<laravel::storage::FileResponse> {
        let backend = self.backend().await?;
        backend.disk.response(&backend.path(path)?)
    }

    /// Like [`response`](Self::response), as a download.
    pub async fn download(&self, path: &str) -> laravel::Result<laravel::storage::FileResponse> {
        let backend = self.backend().await?;
        backend.disk.download(&backend.path(path)?)
    }

    pub async fn put(&self, path: &str, contents: impl Contents) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend.disk.put(&backend.path(path)?, contents).await
    }

    pub async fn get(&self, path: &str) -> laravel::Result<Bytes> {
        let backend = self.backend().await?;
        backend.disk.get(&backend.path(path)?).await
    }

    pub async fn json<T: serde::de::DeserializeOwned>(&self, path: &str) -> laravel::Result<T> {
        let backend = self.backend().await?;
        backend.disk.json(&backend.path(path)?).await
    }

    pub async fn exists(&self, path: &str) -> laravel::Result<bool> {
        let backend = self.backend().await?;
        backend.disk.exists(&backend.path(path)?).await
    }

    pub async fn missing(&self, path: &str) -> laravel::Result<bool> {
        let backend = self.backend().await?;
        backend.disk.missing(&backend.path(path)?).await
    }

    pub async fn size(&self, path: &str) -> laravel::Result<u64> {
        let backend = self.backend().await?;
        backend.disk.size(&backend.path(path)?).await
    }

    pub async fn delete(&self, path: &str) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend.disk.delete(&backend.path(path)?).await
    }

    pub async fn copy(&self, path: &str, destination: &str) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend
            .disk
            .copy(&backend.path(path)?, &backend.path(destination)?)
            .await
    }

    pub async fn move_to(&self, path: &str, destination: &str) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend
            .disk
            .move_to(&backend.path(path)?, &backend.path(destination)?)
            .await
    }

    pub async fn make_directory(&self, path: &str) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend.disk.make_directory(&backend.path(path)?).await
    }

    pub async fn directory_exists(&self, path: &str) -> laravel::Result<bool> {
        let backend = self.backend().await?;
        backend.disk.directory_exists(&backend.path(path)?).await
    }

    pub async fn delete_directory(&self, path: &str) -> laravel::Result<()> {
        let backend = self.backend().await?;
        backend.disk.delete_directory(&backend.path(path)?).await
    }
}
