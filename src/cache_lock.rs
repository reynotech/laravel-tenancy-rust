//! Cache locks per tenant.
//!
//! The `tenant` cache store cannot take locks: it would have to acquire on the underlying store for
//! an owner the framework chose, and `Repository` has no way to do that. These functions take a
//! normal lock on the underlying store instead, under a name that carries the tenant.
//!
//! ```ignore
//! // "redis" is the store behind the `tenant` store, not the `tenant` store itself.
//! let lock = tenancy::cache_lock_on("redis", "invoice-run", 30.seconds())?;
//! if lock.acquire().await? {
//!     // Only one holder per tenant.
//!     lock.release().await?;
//! }
//! ```

use crate::tenancy::Tenancy;
use laravel::cache::Lock;
use laravel::time::ZonedDateTimeArithmetic;

/// A lock on `store` that belongs to the current tenant (or to the central context outside one).
///
/// The tenant is read now: the lock keeps it wherever it is later used.
pub fn cache_lock_on(
    store: &str,
    name: &str,
    ttl: impl Into<ZonedDateTimeArithmetic>,
) -> laravel::Result<Lock> {
    Ok(laravel::cache::store(store)?.lock(&scoped(name), ttl))
}

/// The lock that `owner` (another lock's `owner()`) holds, to release or refresh it elsewhere, for
/// example in a queued job. It has to run for the same tenant that took the lock.
pub fn restore_cache_lock_on(store: &str, name: &str, owner: &str) -> laravel::Result<Lock> {
    Ok(laravel::cache::store(store)?.restore_lock(&scoped(name), owner))
}

/// `lock:t:<tenant>:<name>` or `lock:c:<name>`. Tenant ids never contain `:`, and no cache key of the
/// `tenant` store starts with `lock:`, so nothing can collide.
fn scoped(name: &str) -> String {
    match Tenancy::tenant_id() {
        Some(tenant) => format!("lock:t:{tenant}:{name}"),
        None => format!("lock:c:{name}"),
    }
}
