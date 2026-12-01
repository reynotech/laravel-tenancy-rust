//! Tenant-aware cache (`CacheTenancyBootstrapper` in PHP).
//!
//! PHP swaps the cache prefix when tenancy is initialized. Here nothing is swapped: the store
//! reads the tenant id from the context on every call and prefixes the key with it, so it also
//! works inside spawned tasks and queued jobs, which inherit the context.
//!
//! Register the driver once (the package does it) and point a store at it in the application's
//! cache configuration:
//!
//! ```ignore
//! use laravel::config::cache::StoreConfig;
//!
//! cache.add_store("tenant", StoreConfig::custom("tenant").settings(TenantCacheSettings::new("redis")));
//! // CACHE_STORE=tenant
//! ```

use crate::tenancy::Tenancy;
use laravel::cache::{CacheManager, Repository, Store};
use std::time::Duration;

/// Settings of a `tenant` cache store.
#[derive(Clone, Debug)]
pub struct TenantCacheSettings {
    /// Name of the configured store that holds the data (`redis`, `database`, `memory`...).
    pub inner: String,
}

impl TenantCacheSettings {
    pub fn new(inner: impl Into<String>) -> Self {
        Self {
            inner: inner.into(),
        }
    }
}

/// How long a tenant's generation counter lives. It has to outlast every key written under it.
const GENERATION_TTL: Duration = Duration::from_secs(10 * 365 * 24 * 3600);

/// Wraps another store and namespaces every key: `t:<tenant>:<generation>:<key>` inside a tenant
/// scope and `c:<key>` in the central context. Tenant ids never contain `:`, so no key can
/// collide.
///
/// Each tenant has a generation number (`g:<tenant>`). Flushing a tenant adds one to it, which
/// makes every key it wrote unreachable at once, without scanning the store (the PHP package does
/// the same job with cache tags). The orphaned values are not deleted; they expire with their TTL.
/// The price is one extra read of the generation on every operation inside a tenant.
pub struct TenantCacheStore {
    inner: Repository,
}

impl TenantCacheStore {
    pub fn new(inner: Repository) -> Self {
        Self { inner }
    }

    /// The namespaced key for the current scope.
    async fn key(&self, key: &str) -> laravel::Result<String> {
        match Tenancy::tenant_id() {
            Some(tenant) => {
                let generation = self
                    .inner
                    .get::<i64>(&format!("g:{tenant}"))
                    .await?
                    .unwrap_or(0);
                Ok(format!("t:{tenant}:{generation}:{key}"))
            }
            None => Ok(format!("c:{key}")),
        }
    }
}

/// The outer `Repository` hands this store values it already encoded: raw digits for integers,
/// JSON text for everything else. The inner `Repository` encodes again, which would turn `5`
/// into the string `"5"` and break `increment`. So integers go to the inner store as integers,
/// and anything else as a string.
fn to_inner(value: &str) -> serde_json::Value {
    match value.parse::<i64>() {
        Ok(number) => serde_json::Value::from(number),
        Err(_) => serde_json::Value::from(value),
    }
}

impl Store for TenantCacheStore {
    async fn get(&self, key: &str) -> laravel::Result<Option<String>> {
        Ok(self
            .inner
            .get::<serde_json::Value>(&self.key(key).await?)
            .await?
            .map(|value| match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            }))
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.inner
            .put(&self.key(key).await?, to_inner(&value), ttl)
            .await
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.inner
            .add(&self.key(key).await?, to_inner(&value), ttl)
            .await
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        self.inner.increment(&self.key(key).await?, by).await
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> laravel::Result<i64> {
        self.inner
            .increment_or_add(&self.key(key).await?, by, ttl)
            .await
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        self.inner.forget(&self.key(key).await?).await
    }

    /// Inside a tenant scope, forget everything that tenant cached and nothing else. In the
    /// central context it flushes the whole underlying store, every tenant's data included.
    async fn flush(&self) -> laravel::Result<()> {
        match Tenancy::tenant_id() {
            Some(tenant) => {
                self.inner
                    .increment_or_add(&format!("g:{tenant}"), 1, GENERATION_TTL)
                    .await?;
                Ok(())
            }
            None => self.inner.flush().await,
        }
    }
}

/// Register the `tenant` cache driver. Called by the package provider.
pub(crate) fn register(drivers: &mut laravel::cache::Drivers) {
    drivers.extend("tenant", |container, definition| async move {
        let settings = definition.settings::<TenantCacheSettings>()?.clone();
        let manager = container.resolve::<CacheManager>().await?;
        Ok(TenantCacheStore::new(manager.store(&settings.inner)?))
    });
}
