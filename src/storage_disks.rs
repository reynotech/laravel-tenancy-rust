//! A disk per tenant, configured in the central database (the `OrganizationStorageDisk` idea of
//! the ReynoHUB app, on top of `archtechx/tenancy`'s filesystem bootstrapper).
//!
//! A tenant has no rows by default and uses the shared `storage_disk` rooted at
//! `tenants/<id>/` (`managed`). It can instead have its own `local` or `s3` disk, one default per
//! purpose (`media`, `exports`, `backups`...). Settings hold credentials, so they are stored
//! encrypted and are validated both when saved and every time a disk is built.

use crate::config::TenancyConfig;
use crate::tenancy::Tenancy;
use laravel::config::filesystems::{LocalDisk, S3Disk};
use laravel::model::{Changes, Created, Deleted, Draft, Hooks, Updated, create, model, update};
use laravel::storage::Disk;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

pub const DRIVERS: [&str; 3] = ["managed", "local", "s3"];

/// A credential. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// What a tenant's disk is made of, per driver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "driver", rename_all = "snake_case")]
pub enum DiskSettings {
    /// The shared disk, rooted at `tenants/<id>/`. Carries nothing.
    Managed,
    /// A directory on the server, inside one of `TenancyConfig::storage_local_roots`.
    Local { root: PathBuf },
    /// An S3-compatible bucket that belongs to the tenant.
    S3 {
        bucket: String,
        region: String,
        #[serde(default)]
        endpoint: Option<String>,
        key: String,
        secret: Secret,
        #[serde(default)]
        path_style: bool,
        #[serde(default)]
        public_url: Option<String>,
    },
}

impl DiskSettings {
    pub fn driver(&self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::Local { .. } => "local",
            Self::S3 { .. } => "s3",
        }
    }

    pub fn encrypt(&self) -> laravel::Result<String> {
        laravel::crypt::encrypt_string(
            &serde_json::to_string(self).map_err(|error| laravel::Error::msg(error.to_string()))?,
        )
    }

    pub fn decrypt(cipher: &str) -> laravel::Result<Self> {
        serde_json::from_str(&laravel::crypt::decrypt_string(cipher)?)
            .map_err(|error| laravel::Error::msg(error.to_string()))
    }

    /// Refuse settings that would let a tenant reach beyond its own storage. Runs when a disk is
    /// saved and again whenever one is built, so a row written around the model is still checked.
    pub async fn validate(&self, config: &TenancyConfig) -> laravel::Result<()> {
        match self {
            Self::Managed => Ok(()),
            Self::Local { root } => validate_local_root(root, &config.storage_local_roots),
            Self::S3 {
                bucket,
                region,
                endpoint,
                key,
                secret,
                public_url,
                ..
            } => {
                if bucket.trim().is_empty()
                    || region.trim().is_empty()
                    || key.is_empty()
                    || secret.0.is_empty()
                {
                    return Err(invalid(
                        "an S3 disk needs a bucket, a region and credentials",
                    ));
                }
                for url in endpoint.iter().chain(public_url.iter()) {
                    validate_url(url, config.storage_allow_private_endpoints).await?;
                }
                Ok(())
            }
        }
    }

    /// Build the disk these settings describe. `Managed` is resolved by the caller.
    pub(crate) async fn build(&self, config: &TenancyConfig) -> laravel::Result<Disk> {
        self.validate(config).await?;
        let manager = laravel::storage::manager();
        match self {
            Self::Managed => Err(invalid(
                "a managed disk is the shared disk, it is not built from settings",
            )),
            Self::Local { root } => manager.build(LocalDisk::new(root.clone())),
            Self::S3 {
                bucket,
                region,
                endpoint,
                key,
                secret,
                path_style,
                public_url,
            } => {
                let mut disk = S3Disk::new(bucket, region).credentials(key, &secret.0);
                if let Some(endpoint) = endpoint {
                    disk = disk.endpoint(endpoint);
                }
                if *path_style {
                    disk = disk.path_style();
                }
                if let Some(url) = public_url {
                    disk = disk.public_url(url);
                }
                manager.build(disk)
            }
        }
    }
}

fn invalid(reason: &str) -> laravel::Error {
    crate::Error::InvalidStorageDisk(reason.to_owned()).into()
}

/// `root` must be absolute, free of `..`, and inside an allowed root once symlinks are resolved.
fn validate_local_root(root: &Path, allowed: &[PathBuf]) -> laravel::Result<()> {
    if !root.is_absolute() {
        return Err(invalid("a local disk root must be an absolute path"));
    }
    if root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(invalid("a local disk root cannot contain `..`"));
    }
    let inside = |allowed: &PathBuf| {
        root.starts_with(allowed) && real_path(root).starts_with(real_path(allowed))
    };
    if allowed.iter().any(inside) {
        Ok(())
    } else {
        Err(invalid(
            "the local disk root is outside the directories tenants may use",
        ))
    }
}

/// The canonical form of the longest prefix of `path` that exists, with the rest appended, so a
/// symlink inside an allowed root that points elsewhere is seen for what it is.
fn real_path(path: &Path) -> PathBuf {
    let mut missing = Vec::new();
    let mut existing = path.to_path_buf();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => missing.push(name.to_owned()),
            None => break,
        }
        existing.pop();
    }
    let mut real = std::fs::canonicalize(&existing).unwrap_or(existing);
    real.extend(missing.iter().rev());
    real
}

/// An endpoint must be plain `http(s)`, carry no credentials, and not point at this machine or
/// its network. Names are resolved, so `localhost`, `0x7f.1` or a DNS name that maps to a private
/// address are caught too. A name can still be re-pointed after the check (DNS rebinding); the
/// check runs again on every build, which bounds that window to the cache TTL.
async fn validate_url(url: &str, allow_private: bool) -> laravel::Result<()> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| invalid("storage URLs must start with http:// or https://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(invalid(
            "storage URLs cannot contain credentials or be empty",
        ));
    }
    if allow_private {
        return Ok(());
    }
    let (host, port) = split_host_port(authority, if url.starts_with("https") { 443 } else { 80 })?;
    let addresses: Vec<IpAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![ip],
        Err(_) => tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| invalid("the storage endpoint host could not be resolved"))?
            .map(|a| a.ip())
            .collect(),
    };
    if addresses.is_empty() || addresses.iter().any(is_internal) {
        return Err(invalid(
            "the storage endpoint points at a private or local address",
        ));
    }
    Ok(())
}

fn split_host_port(authority: &str, default_port: u16) -> laravel::Result<(String, u16)> {
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, rest) = v6
                .split_once(']')
                .ok_or_else(|| invalid("malformed IPv6 host"))?;
            (host.to_owned(), rest.strip_prefix(':'))
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port)),
            None => (authority.to_owned(), None),
        },
    };
    let port = match port {
        Some(p) => p
            .parse()
            .map_err(|_| invalid("the endpoint port is not a number"))?,
        None => default_port,
    };
    Ok((host, port))
}

pub(crate) fn is_internal(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || (o[0] == 100 && (64..128).contains(&o[1])) // carrier-grade NAT
                || o[0] == 0
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_internal(&IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80 // link local
        }
    }
}

/// One disk of a tenant. `settings` is encrypted: read it with [`StorageDisk::disk_settings`].
#[model(table = "tenant_storage_disks", connection = "central", hooks)]
pub struct StorageDisk {
    pub id: i64,
    pub tenant_id: String,
    pub label: String,
    pub driver: String,
    pub settings: String,
    /// Directory inside the disk where this tenant's files live. Empty means the disk's root.
    pub path_prefix: String,
    pub purpose: String,
    pub is_default: bool,
    pub verified_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

fn check_purpose(purpose: &str) -> laravel::Result<()> {
    let ok = !purpose.is_empty()
        && purpose
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(invalid(
            "a purpose may only contain letters, numbers, `_` and `-`",
        ))
    }
}

fn check_prefix(prefix: &str) -> laravel::Result<()> {
    let bad = prefix.starts_with('/')
        || prefix.contains('\\')
        || prefix.contains('\0')
        || prefix.split('/').any(|segment| segment == "..");
    if bad {
        Err(invalid("a path prefix cannot be absolute or contain `..`"))
    } else {
        Ok(())
    }
}

impl Hooks for StorageDisk {
    async fn creating(disk: &mut Draft<Self>) -> laravel::Result<()> {
        if let Some(driver) = disk.get(StorageDisk::driver)
            && !DRIVERS.contains(&driver.as_str())
        {
            return Err(invalid("unknown disk driver"));
        }
        if let Some(purpose) = disk.get(StorageDisk::purpose) {
            check_purpose(purpose)?;
        }
        if let Some(prefix) = disk.get(StorageDisk::path_prefix) {
            check_prefix(prefix)?;
        }
        Ok(())
    }

    async fn updating(&mut self, changes: &Changes<Self>) -> laravel::Result<()> {
        if changes.has(StorageDisk::driver) && !DRIVERS.contains(&self.driver.as_str()) {
            return Err(invalid("unknown disk driver"));
        }
        if changes.has(StorageDisk::purpose) {
            check_purpose(&self.purpose)?;
        }
        if changes.has(StorageDisk::path_prefix) {
            check_prefix(&self.path_prefix)?;
        }
        Ok(())
    }
}

impl StorageDisk {
    /// Decrypt this disk's settings.
    pub fn disk_settings(&self) -> laravel::Result<DiskSettings> {
        DiskSettings::decrypt(&self.settings)
    }

    /// Validate, encrypt and save a disk for a tenant. When `is_default`, the tenant's previous
    /// default for the same purpose stops being the default (its row is kept, so files that
    /// were written there can still be resolved by whoever recorded that disk).
    pub async fn create_for(
        tenant_id: &str,
        label: &str,
        settings: DiskSettings,
        purpose: &str,
        is_default: bool,
        path_prefix: &str,
    ) -> laravel::Result<StorageDisk> {
        crate::tenants::assert_safe(tenant_id)?;
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        settings.validate(&config).await?;
        let cipher = settings.encrypt()?;
        let driver = settings.driver().to_owned();
        let prefix = path_prefix.trim_matches('/').to_owned();

        Tenancy::central(async {
            if is_default {
                let previous = StorageDisk::query()
                    .filter(
                        StorageDisk::tenant_id.eq(tenant_id.to_owned())
                            & StorageDisk::purpose.eq(purpose.to_owned())
                            & StorageDisk::is_default.eq(true),
                    )
                    .get()
                    .await?;
                for mut disk in previous {
                    update!(disk { is_default: false }).await?;
                }
            }
            create!(StorageDisk {
                tenant_id: tenant_id.to_owned(),
                label: label.to_owned(),
                driver,
                settings: cipher,
                path_prefix: prefix,
                purpose: purpose.to_owned(),
                is_default,
                verified_at: None,
            })
            .await
        })
        .await
    }

    /// Write, read back and delete a probe file on the disk, and record when that worked
    /// (`StorageDiskTester` in ReynoHUB). A failure leaves `verified_at` as it was.
    pub async fn verify(&mut self) -> laravel::Result<()> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let settings = self.disk_settings()?;
        let disk = match settings {
            DiskSettings::Managed => crate::TenantStorage::managed(&config, &self.tenant_id)?.disk,
            other => other.build(&config).await?,
        };
        let probe = format!(
            "{}.tenancy-probe-{}",
            if self.path_prefix.is_empty() {
                String::new()
            } else {
                format!("{}/", self.path_prefix)
            },
            self.id
        );
        disk.put(&probe, "probe").await?;
        let read = disk.get(&probe).await;
        disk.delete(&probe).await?;
        if read?.as_ref() != b"probe" {
            return Err(invalid(
                "the disk returned different contents than were written",
            ));
        }
        let now = Timestamp::now();
        Tenancy::central(async {
            update!(self {
                verified_at: Some(now)
            })
            .await
        })
        .await
    }
}

/// The outcome of checking one disk.
#[derive(Debug)]
pub struct DiskCheck {
    pub disk: StorageDisk,
    /// `None` when the disk works.
    pub error: Option<String>,
}

impl StorageDisk {
    /// Check every disk of a tenant, or of all tenants, with [`verify`](Self::verify). A disk that
    /// fails dispatches [`StorageDiskFailed`](crate::StorageDiskFailed); the others are still
    /// checked.
    pub async fn verify_all(tenant_id: Option<&str>) -> laravel::Result<Vec<DiskCheck>> {
        let disks = Tenancy::central(async {
            match tenant_id {
                Some(id) => {
                    StorageDisk::query()
                        .filter(StorageDisk::tenant_id.eq(id.to_owned()))
                        .get()
                        .await
                }
                None => StorageDisk::query().get().await,
            }
        })
        .await?;
        let mut checks = Vec::with_capacity(disks.len());
        for mut disk in disks {
            let error = match disk.verify().await {
                Ok(()) => None,
                Err(error) => {
                    let message = error.to_string();
                    laravel::event::dispatch(crate::StorageDiskFailed {
                        tenant_id: disk.tenant_id.clone(),
                        disk_id: disk.id,
                        label: disk.label.clone(),
                        message: message.clone(),
                    })
                    .await?;
                    Some(message)
                }
            };
            checks.push(DiskCheck { disk, error });
        }
        Ok(checks)
    }
}

/// A disk and the directory inside it where the tenant's files live.
#[derive(Clone)]
pub(crate) struct Resolved {
    pub disk: Disk,
    pub prefix: Option<String>,
}

/// Resolved disks, kept for `TenancyConfig::storage_cache_ttl`. One per application.
#[derive(Default)]
pub struct StorageCache {
    entries: Mutex<HashMap<(String, String), (Instant, Resolved)>>,
}

impl StorageCache {
    fn get(&self, tenant: &str, purpose: &str, ttl: std::time::Duration) -> Option<Resolved> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (at, resolved) = entries.get(&(tenant.to_owned(), purpose.to_owned()))?;
        (at.elapsed() < ttl).then(|| resolved.clone())
    }

    fn put(&self, tenant: &str, purpose: &str, resolved: Resolved) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                (tenant.to_owned(), purpose.to_owned()),
                (Instant::now(), resolved),
            );
    }

    /// Forget everything resolved for a tenant. Disk rows saved through the model do this by
    /// themselves; call it after bulk writes.
    pub fn forget(&self, tenant: &str) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(t, _), _| t != tenant);
    }
}

pub struct TenantStorage;

impl TenantStorage {
    /// The shared disk, rooted at `tenants/<id>/`.
    pub(crate) fn managed(config: &TenancyConfig, tenant_id: &str) -> laravel::Result<Resolved> {
        let name = config
            .storage_disk
            .as_ref()
            .ok_or(crate::Error::NoStorageDisk)?;
        Ok(Resolved {
            disk: laravel::storage::disk(name)?,
            prefix: Some(crate::TenantDisk::root_of(tenant_id)),
        })
    }

    /// The disk a tenant uses for `purpose`: its default row, or the shared disk without one.
    pub(crate) async fn resolve(tenant_id: &str, purpose: &str) -> laravel::Result<Resolved> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let cache = laravel::resolve::<StorageCache>().await?;
        if let Some(hit) = cache.get(tenant_id, purpose, config.storage_cache_ttl) {
            return Ok(hit);
        }

        let row = Tenancy::central(async {
            StorageDisk::query()
                .filter(
                    StorageDisk::tenant_id.eq(tenant_id.to_owned())
                        & StorageDisk::purpose.eq(purpose.to_owned())
                        & StorageDisk::is_default.eq(true),
                )
                .first()
                .await
        })
        .await?;

        let resolved = match row {
            None => Self::managed(&config, tenant_id)?,
            Some(row) => match row.disk_settings()? {
                DiskSettings::Managed => Self::managed(&config, tenant_id)?,
                settings => Resolved {
                    disk: settings.build(&config).await?,
                    prefix: (!row.path_prefix.is_empty()).then(|| row.path_prefix.clone()),
                },
            },
        };
        cache.put(tenant_id, purpose, resolved.clone());
        Ok(resolved)
    }

    /// Delete every disk row of a tenant. Files on `local` and `s3` disks belong to the tenant
    /// and are left alone.
    pub(crate) async fn delete_rows(tenant_id: &str) -> laravel::Result<()> {
        Tenancy::central(async {
            StorageDisk::query()
                .filter(StorageDisk::tenant_id.eq(tenant_id.to_owned()))
                .delete()
                .await
        })
        .await?;
        laravel::resolve::<StorageCache>().await?.forget(tenant_id);
        Ok(())
    }
}

/// Register the cache and the listeners that keep it honest. Called by the package provider.
pub(crate) fn register(app: &mut laravel::container::Registrar) {
    use laravel::container::Inject;
    use laravel::event::Event;

    app.singleton(|_| async move { Ok(StorageCache::default()) });
    app.events().listen_at_dispatch(
        |event: Event<Created<StorageDisk>>, cache: Inject<StorageCache>| async move {
            cache.forget(&event.model.tenant_id);
            Ok(())
        },
    );
    app.events().listen_at_dispatch(
        |event: Event<Updated<StorageDisk>>, cache: Inject<StorageCache>| async move {
            cache.forget(&event.model.tenant_id);
            Ok(())
        },
    );
    app.events().listen_at_dispatch(
        |event: Event<Deleted<StorageDisk>>, cache: Inject<StorageCache>| async move {
            cache.forget(&event.model.tenant_id);
            Ok(())
        },
    );
}
