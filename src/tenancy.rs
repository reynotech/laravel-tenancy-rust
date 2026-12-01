//! The core. PHP keeps "the current tenant" in global state (`tenancy()->initialize()`).
//! Rust has none, so tenancy is a *scope*: everything inside the future given to
//! [`Tenancy::run`] talks to the tenant's database, and the tenant id travels in the Laravel
//! context, which `task::spawn`, queued jobs and log lines inherit.

use crate::config::{CENTRAL_CONNECTION, TenancyConfig};
use crate::events::{TenancyEnded, TenancyInitialized};
use crate::models::Tenant;
use laravel::config::database::ConnectionConfig;
use laravel::{context, db};
use std::future::Future;

pub const CONTEXT_KEY: &str = "tenant_id";

pub struct Tenancy;

impl Tenancy {
    /// Context key that carries the tenant id (also copied into queued jobs).
    pub const CONTEXT_KEY: &str = CONTEXT_KEY;

    /// Id of the tenant the current code runs for. `None` in the central context.
    pub fn tenant_id() -> Option<String> {
        context::get::<String>(CONTEXT_KEY)
    }

    pub fn initialized() -> bool {
        Self::tenant_id().is_some()
    }

    /// Load the tenant the current code runs for. Always reads the central database.
    pub async fn tenant() -> laravel::Result<Option<Tenant>> {
        let Some(id) = Self::tenant_id() else {
            return Ok(None);
        };
        Self::central(async { Tenant::query().filter(Tenant::id.eq(id)).first().await }).await
    }

    /// Re-enter the tenant recorded in the context, for code that inherited the context but
    /// not the connection scope: queue workers, listeners, `task::spawn`. In the central
    /// context (no tenant id) or for an id that no longer exists, `work` runs as it is.
    pub async fn resume<F: Future>(work: F) -> laravel::Result<F::Output> {
        match Self::tenant().await? {
            Some(tenant) => Self::run(&tenant, work).await,
            None => Ok(work.await),
        }
    }

    /// Run `work` against the tenant's database. Equivalent to `tenancy()->initialize()` +
    /// `end()` in PHP, with the "end" guaranteed by scope instead of by discipline.
    ///
    /// Scopes nest: when `work` returns (or fails, or is dropped) the previous tenant, or the
    /// central context, is restored.
    pub async fn run<F: Future>(tenant: &Tenant, work: F) -> laravel::Result<F::Output> {
        Self::run_for(&tenant.id, work).await
    }

    /// Like [`run`](Self::run), from a tenant id. It does not check that the tenant exists:
    /// use it with an id you got from a trusted lookup, such as the resolver cache.
    pub async fn run_for<F: Future>(tenant_id: &str, work: F) -> laravel::Result<F::Output> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let connection = Self::register_connection(&config, tenant_id);

        let _restore = Restore(Self::tenant_id());
        context::add(CONTEXT_KEY, tenant_id.to_owned());
        laravel::event::dispatch(TenancyInitialized(tenant_id.to_owned())).await?;

        let output = db::using_connection(connection, work).await;

        laravel::event::dispatch(TenancyEnded(tenant_id.to_owned())).await?;
        Ok(output)
    }

    /// Run `work` against the central database, even from inside a tenant scope
    /// (the PHP `tenancy()->central(fn)`).
    pub async fn central<F: Future>(work: F) -> F::Output {
        db::using_connection(CENTRAL_CONNECTION, work).await
    }

    /// Register the tenant's connection lazily. Pools open on the first query.
    pub fn register_connection(config: &TenancyConfig, tenant_id: &str) -> String {
        let name = config.connection_name(tenant_id);
        let manager = db::manager();
        if !manager.connection_names().contains(&name) {
            manager.add_connection(&name, ConnectionConfig::new(config.tenant_url(tenant_id)));
        }
        name
    }

    /// Drop the tenant's pool (after deleting it, or to free memory on long-lived workers).
    pub fn forget_connection(config: &TenancyConfig, tenant_id: &str) {
        db::manager().remove_connection(&config.connection_name(tenant_id));
    }
}

/// Puts the previous tenant id back in the context when a scope ends, however it ends.
struct Restore(Option<String>);

impl Drop for Restore {
    fn drop(&mut self) {
        match self.0.take() {
            Some(previous) => context::add(CONTEXT_KEY, previous),
            None => context::forget(CONTEXT_KEY),
        }
    }
}
