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

/// Wraps another store and namespaces every key: `t:<tenant>:<key>` inside a tenant scope and
/// `c:<key>` in the central context. Tenant ids never contain `:`, so no key can collide.
pub struct TenantCacheStore {
    inner: Repository,
}

impl TenantCacheStore {
    pub fn new(inner: Repository) -> Self {
        Self { inner }
    }

    fn key(key: &str) -> String {
        match Tenancy::tenant_id() {
            Some(tenant) => format!("t:{tenant}:{key}"),
            None => format!("c:{key}"),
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
            .get::<serde_json::Value>(&Self::key(key))
            .await?
            .map(|value| match value {
                serde_json::Value::String(text) => text,
                other => other.to_string(),
            }))
    }

    async fn put(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<()> {
        self.inner.put(&Self::key(key), to_inner(&value), ttl).await
    }

    async fn add(&self, key: &str, value: String, ttl: Duration) -> laravel::Result<bool> {
        self.inner.add(&Self::key(key), to_inner(&value), ttl).await
    }

    async fn increment(&self, key: &str, by: i64) -> laravel::Result<Option<i64>> {
        self.inner.increment(&Self::key(key), by).await
    }

    async fn increment_or_add(&self, key: &str, by: i64, ttl: Duration) -> laravel::Result<i64> {
        self.inner.increment_or_add(&Self::key(key), by, ttl).await
    }

    async fn forget(&self, key: &str) -> laravel::Result<bool> {
        self.inner.forget(&Self::key(key)).await
    }

    /// A generic store cannot delete by prefix, so a flush would wipe every tenant's data.
    /// It is refused inside a tenant scope and forwarded in the central context.
    async fn flush(&self) -> laravel::Result<()> {
        if let Some(tenant) = Tenancy::tenant_id() {
            return Err(laravel::Error::msg(format!(
                "cannot flush the shared cache from tenant `{tenant}`: it would delete every tenant's data; \
                 forget the keys one by one, or flush from the central context"
            )));
        }
        self.inner.flush().await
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
