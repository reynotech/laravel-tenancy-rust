# Requests for Laravel for Rust

What `tenancy-rust` needs from the framework (`laravel-rust` 0.1.0) and cannot build on its own.
Each request names the missing API, what is blocked, what the package does meanwhile, and a
**proposed** shape. The shapes are suggestions to start a discussion, not existing APIs.

Ordered by how much functionality each one unlocks.

## 1. Global model scopes

**Missing:** `#[model]` only has explicit local scopes. There is no scope that applies to every
query of a model.

**Blocks:** single-database tenancy (`BelongsToTenant`, the PHP `TenantScope`). Without it a row
cannot be filtered by tenant automatically, so every query would have to remember the filter.

**Today:** only database-per-tenant and schema-per-tenant are offered.

**Proposal:**

```rust
#[model(table = "posts", global_scope = TenantScope)]
struct Post { id: i64, tenant_id: String, title: String }

impl GlobalScope for TenantScope {
    fn apply(query: &mut Query) {
        if let Some(id) = Tenancy::tenant_id() {
            query.where_eq("tenant_id", id);
        }
    }
}
```

It also needs a creating hook that can set `tenant_id` (the existing `Hooks::creating` may already
cover that part).

## 2. A per-connection hook

**Missing:** a way to run code every time the pool opens or hands out a connection. The pool uses
`after_connect` internally but does not expose it, and `ConnectionConfig::initialize(sql)` is a
fixed string, not a function of the current tenant.

**Blocks:**

- `DisallowSqliteAttach`: PHP uses SQLite's authorizer to deny `ATTACH`. sqlx has no authorizer
  API and no PRAGMA blocks `ATTACH`, so this needs access to the raw connection.
- PostgreSQL row-level security (`PostgresRLSBootstrapper`): the tenant must be set on the session
  (`SET app.tenant = ...`) each time a connection is checked out, not once per pool.

**Today:** ids are restricted to `[A-Za-z0-9_-]` (no path traversal) and `query!` needs literal
SQL. Schema-per-tenant already issues `SET search_path` per scope.

**Proposal:**

```rust
connections.on_checkout(|conn: &mut RawConnection| async move {
    if let Some(tenant) = Tenancy::tenant_id() {
        conn.execute("SELECT set_config('app.tenant', $1, false)", &[&tenant]).await?;
    }
    Ok(())
});
```

## 3. Global queue middleware

**Missing:** job middleware is declared per job (`fn middleware(&self)`). There is no registry of
middleware that wraps every job.

**Blocks:** automatic tenant scope in queue workers. PHP's `QueueTenancyBootstrapper` does it for
all jobs. The tenant id already travels with the dispatched job (the framework carries the
context); only the scope has to be rebuilt in the worker.

**Today:** every tenant-aware job adds `fn middleware(&self) -> impl IntoMiddleware { tenant_scoped }`.
A job that forgets runs in the central context.

**Proposal:**

```rust
.with_queue(|queue| queue.global_middleware(tenancy::tenant_scoped))
```

## 4. A public way to run a command by name

**Missing:** `Application::run_command` is `pub(crate)`.

**Blocks:** `tenants:run`, the command that runs any other command once per tenant.

**Today:** write a command that loops with `Tenants::run_for_all`. Re-executing the binary per
tenant with an environment variable is possible but heavy.

**Proposal:** make it public, or expose `app.call_command("name", args).await`.

## 5. Atomic primitives on cache `Repository`

**Missing:** `Lock::new` is private and `Repository` exposes no atomic compare-and-release.

**Blocks:** cache locks and `rate_limit` on the per-tenant cache store. Building a lock from
`add` + `get` + `forget` would race, so the tenant store refuses it instead of offering a lock
that is not safe.

**Proposal:** a public `Store::lock(key, ttl) -> Lock` with an owner token, or a public
`compare_and_delete(key, token)`.

## 6. `storage::disk()` extension point

**Missing:** `Disk` is a concrete type, so `storage::disk("name")` cannot return a wrapper.

**Blocks:** making the framework's own `storage::disk()` tenant-aware, as PHP's
`FilesystemTenancyBootstrapper` does by changing the disk roots.

**Today:** `TenantDisk` is a separate type, so code must call it instead of `storage::disk()`.
Calling the plain one inside a tenant still reaches the shared disk.

**Proposal:** a `DiskResolver` the application can register (`storage.resolve_with(|name| ...)`),
or make `Disk` a trait object.

## 7. Smaller items

| Request | Why |
|---|---|
| Re-export `Migrator` from `laravel-rust` | We depend on the internal crate `laravel-rust-database =0.1.0` for it. |
| Migration rollback (`Migrator::rollback`) | Needed for `tenants:rollback` and the `RollingBackDatabase`/`DatabaseRolledBack` events. Already expected by the maintainers. |
| `refresh_database()` that survives DDL on MySQL | It keeps one transaction per connection and MySQL commits it on DDL, so tenant migrations fail with *unexpected connection status*. Tests on MySQL and PostgreSQL create their own central database instead. |
| Package providers able to register seeders | A provider cannot add seeders, so tenant seeders must be registered by the application with `with_seeders`. |
| A string form of `#[model(connection = ...)]` | It only accepts a literal, so the central connection name is fixed to `central`. |
| Docs `main` match the released version | Examples there use `laravel::exceptions::Status` and `request.query(name)`, which do not exist in 0.1.0 (`laravel::errors::Status`, typed `query::<T>()`). |
| `spatie-laravel-package-tools` on a newer `laravel-rust` | It pins `laravel-rust =0.1.0`, so this package is stuck on it too. |

## What stays on our side

Not requests, just limits of the design: tenant-specific model columns (a Rust model cannot be
extended the way an Eloquent one is, so attributes live in the JSON `data` column), per-tenant
typed config (config is immutable after boot), and the PHP-only integrations (Fortify, Sanctum,
Telescope).
