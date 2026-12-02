//! The core. PHP keeps "the current tenant" in global state (`tenancy()->initialize()`).
//! Rust has none, so tenancy is a *scope*: everything inside the future given to
//! [`Tenancy::run`] talks to the tenant's database. The tenant id lives in two places: a task-local
//! value, which is the truth for the task that entered the scope, and the Laravel context, which
//! queued jobs, log lines and tasks started with `task::spawn` inherit. The context is shared by
//! every task spawned from it ("clones share one context"), so two tasks that enter different
//! tenants at once overwrite each other's context value; the task-local value keeps each task right.

use crate::config::{CENTRAL_CONNECTION, TenancyConfig};
use crate::events::{TenancyEnded, TenancyInitialized};
use crate::models::Tenant;
use laravel::config::database::ConnectionConfig;
use laravel::db::sqlx::AssertSqlSafe;
use laravel::{context, db};
use std::future::Future;

pub const CONTEXT_KEY: &str = "tenant_id";

tokio::task_local! {
    /// The tenant of the scope this task entered with `run_for`.
    static SCOPE: String;
}

pub struct Tenancy;

impl Tenancy {
    /// Context key that carries the tenant id (also copied into queued jobs).
    pub const CONTEXT_KEY: &str = CONTEXT_KEY;

    /// Id of the tenant the current code runs for. `None` in the central context.
    pub fn tenant_id() -> Option<String> {
        // The scope this task entered, else what the context carries (a job's tenant, a task that
        // `task::spawn` started inside a scope).
        SCOPE
            .try_with(Clone::clone)
            .ok()
            .or_else(|| context::get::<String>(CONTEXT_KEY))
    }

    /// A broadcast channel name that belongs to the current tenant (`BroadcastChannelPrefix`):
    /// `tenant.<id>.<name>` inside a tenant scope, `name` unchanged in the central context.
    /// Use it on both sides, where you broadcast and where you authorise the channel.
    pub fn channel(name: &str) -> String {
        match Self::tenant_id() {
            Some(tenant) => format!("tenant.{tenant}.{name}"),
            None => name.to_owned(),
        }
    }

    /// Whether the code runs for the tenant `id`. Use it to authorise a channel whose name carries
    /// a tenant (`tenant.{tenant}.orders.{order}`): a visitor of one tenant must not be let into
    /// another tenant's channel just because they can guess its name.
    ///
    /// The provider scopes the framework's `POST /broadcasting/auth` to the tenant of the request
    /// host (`identify_broadcast_auth`), so inside the handler this works as written:
    ///
    /// ```ignore
    /// channels.private("tenant.{tenant}.orders.{order}", |Params((tenant, order)): Params<(String, u64)>| async move {
    ///     Ok(Tenancy::is(&tenant) && user_may_see(order).await?)
    /// });
    /// ```
    pub fn is(id: &str) -> bool {
        Self::tenant_id().as_deref() == Some(id)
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

    /// A value from the current tenant's `data` (`tenant('key')` in PHP). `None` in the central
    /// context, when the tenant has no such key, or when the value has another shape. Reads
    /// the central database on every call; keep the value if you need it often.
    pub async fn get<V: serde::de::DeserializeOwned>(key: &str) -> laravel::Result<Option<V>> {
        Ok(Self::tenant()
            .await?
            .and_then(|tenant| tenant.get::<V>(key)))
    }

    /// Re-enter the tenant recorded in the context, for code that inherited the context but
    /// not the connection scope: queue workers, listeners, `task::spawn`. In the central
    /// context (no tenant id) or for an id that no longer exists, `work` runs as it is.
    pub async fn resume<F: Future>(work: F) -> laravel::Result<F::Output> {
        match Self::tenant().await? {
            Some(tenant) => {
                let id = tenant.id.clone();
                let output = Self::run(&tenant, work).await;
                // The scope ended and took the id out of the context; it is this context's own id.
                context::add(CONTEXT_KEY, id);
                output
            }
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
        let connection = Self::ensure_connection(&config, tenant_id).await?;

        let _restore = Restore {
            // The enclosing scope of this task, not what the shared context says: a sibling task
            // may have changed that a moment ago.
            previous: SCOPE.try_with(Clone::clone).ok(),
            ours: tenant_id.to_owned(),
        };
        context::add(CONTEXT_KEY, tenant_id.to_owned());
        laravel::event::dispatch(TenancyInitialized(tenant_id.to_owned())).await?;

        let output = SCOPE
            .scope(tenant_id.to_owned(), db::using_connection(connection, work))
            .await;

        laravel::event::dispatch(TenancyEnded(tenant_id.to_owned())).await?;
        Ok(output)
    }

    /// Run `work` against the central database, even from inside a tenant scope
    /// (the PHP `tenancy()->central(fn)`).
    pub async fn central<F: Future>(work: F) -> F::Output {
        let _mark = CentralMark::enter();
        db::using_connection(CENTRAL_CONNECTION, work).await
    }

    /// Whether the code runs inside [`central`](Self::central): the central connection was asked for
    /// on purpose. In row-level-security mode, work that merely lost its tenant connection is told
    /// apart from this.
    pub fn in_central() -> bool {
        laravel::context::Context::current().is_some()
            && context::get_hidden::<bool>(CENTRAL_MARK).unwrap_or(false)
    }

    /// What it takes to reach a tenant's database: its name (`tenancy_db_name`, else
    /// `prefix + id + suffix`) and, with `database_users`, its role. One read of the tenant row.
    async fn connection_info(
        config: &TenancyConfig,
        tenant_id: &str,
    ) -> laravel::Result<(String, Option<crate::tenants::DatabaseCredentials>)> {
        let tenant = Self::central(async {
            Tenant::query()
                .filter(Tenant::id.eq(tenant_id.to_owned()))
                .first()
                .await
        })
        .await?;
        let name = tenant
            .as_ref()
            .and_then(|tenant| tenant.get::<String>(crate::tenants::DATABASE_NAME_KEY))
            .unwrap_or_else(|| config.database_name(tenant_id));
        let credentials = match (&tenant, config.database_users) {
            (Some(tenant), true) => crate::tenants::DatabaseCredentials::of(tenant)?,
            _ => None,
        };
        Ok((name, credentials))
    }

    /// Name of the database a tenant lives in: its `tenancy_db_name` when it has one, otherwise
    /// `prefix + id + suffix`. A tenant that is not in the table gets the default name.
    pub async fn database_name(config: &TenancyConfig, tenant_id: &str) -> laravel::Result<String> {
        Ok(Self::connection_info(config, tenant_id).await?.0)
    }

    /// The database role generated for a tenant (`database_users`), if it has one.
    pub async fn database_credentials(
        config: &TenancyConfig,
        tenant_id: &str,
    ) -> laravel::Result<Option<crate::tenants::DatabaseCredentials>> {
        Ok(Self::connection_info(config, tenant_id).await?.1)
    }

    /// Register the tenant's connection if it is not registered yet. Pools open on the first
    /// query. The tenant row is read once per process, to find a database name of its own and
    /// its role.
    pub async fn ensure_connection(
        config: &TenancyConfig,
        tenant_id: &str,
    ) -> laravel::Result<String> {
        let name = config.connection_name(tenant_id);
        let manager = db::manager();
        if !manager.connection_names().contains(&name) {
            let connection = if let Some(rls) = &config.rls {
                // One shared database: the tenant is a session setting on a small pool, and the
                // role's policies do the rest.
                ConnectionConfig::new(rls.connection_url())
                    .max_connections(rls.pool_size)
                    .initialize(AssertSqlSafe(crate::rls::Rls::initialize_sql(
                        rls, tenant_id,
                    )))
            } else {
                let (database, credentials) = Self::connection_info(config, tenant_id).await?;
                let url = match (config.database_users, credentials) {
                    (true, Some(role)) => {
                        config.url_for_database_as(&database, &role.username, &role.password)
                    }
                    (true, None) => {
                        return Err(
                            crate::Error::MissingDatabaseCredentials(tenant_id.to_owned()).into(),
                        );
                    }
                    (false, _) => config.url_for_database(&database),
                };
                let mut connection = ConnectionConfig::new(url);
                if config.schema_per_tenant {
                    // Every connection of the pool starts inside the tenant's schema.
                    connection =
                        connection.initialize(AssertSqlSafe(config.search_path_sql(&database)));
                }
                connection
            };
            manager.add_connection(&name, connection);
        }
        Ok(name)
    }

    /// Drop the tenant's pool (after deleting it, or to free memory on long-lived workers).
    pub fn forget_connection(config: &TenancyConfig, tenant_id: &str) {
        db::manager().remove_connection(&config.connection_name(tenant_id));
    }
}

/// The hidden context value that says the code is inside `Tenancy::central`.
const CENTRAL_MARK: &str = "tenancy_central";

/// Sets the central mark for the length of a `Tenancy::central`, and puts it back as it was after,
/// so the mark nests and survives the future being dropped.
struct CentralMark {
    previous: bool,
    active: bool,
}

impl CentralMark {
    fn enter() -> Self {
        // Without an application context there is nothing to mark (and reading one would panic).
        if laravel::context::Context::current().is_none() {
            return Self {
                previous: false,
                active: false,
            };
        }
        let previous = context::get_hidden::<bool>(CENTRAL_MARK).unwrap_or(false);
        context::add_hidden(CENTRAL_MARK, true);
        Self {
            previous,
            active: true,
        }
    }
}

impl Drop for CentralMark {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if self.previous {
            context::add_hidden(CENTRAL_MARK, true);
        } else {
            context::forget_hidden(CENTRAL_MARK);
        }
    }
}

/// Puts the context back as it was when a scope ends, however it ends.
struct Restore {
    previous: Option<String>,
    ours: String,
}

impl Drop for Restore {
    fn drop(&mut self) {
        // A future can be dropped where there is no application context to write to.
        if laravel::context::Context::current().is_none() {
            return;
        }
        // Undo only what this scope did. If the context names another tenant now, a task that
        // shares it entered a scope of its own, and that value is its to undo.
        if context::get::<String>(CONTEXT_KEY).as_deref() != Some(self.ours.as_str()) {
            return;
        }
        match self.previous.take() {
            Some(previous) => context::add(CONTEXT_KEY, previous),
            None => context::forget(CONTEXT_KEY),
        }
    }
}
