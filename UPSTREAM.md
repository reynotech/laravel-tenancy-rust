# Requests for Laravel for Rust

What `laravel-tenancy-rust` needs from the framework (`laravel-rust` 0.1.4) and cannot build on its own. Most entries were written against 0.1.0; on
0.1.4 only migration rollback, `run_command` and the cache locks were checked again.
Each request names the missing API, what is blocked, what the package does meanwhile, and a
**proposed** shape. The shapes are suggestions to start a discussion, not existing APIs.

Ordered by how much functionality each one unlocks.

## 1. Global model scopes

**Missing:** `#[model]` only has explicit local scopes. There is no scope that applies to every
query of a model.

**Blocks:** single-database tenancy (`BelongsToTenant`, the PHP `TenantScope`). Without it a row
cannot be filtered by tenant automatically, so every query would have to remember the filter.

**Today:** database-per-tenant, schema-per-tenant, and single-database on PostgreSQL through
row-level security (`tenants:rls`), which needs no scope. MySQL and SQLite have no single-database
mode.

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

## 2. A per-connection hook (mostly worked around)

**Missing:** a way to run code every time the pool hands out a connection, as a function of the
current tenant. The pool uses `after_connect` internally but does not expose it, and
`ConnectionConfig::initialize(sql)` is a fixed string.

Two things this was thought to block turned out to be possible with what 0.1.0 has:

- `DisallowSqliteAttach` is done: `db::manager().before_executing` sees every query's SQL and can
  veto it, so an `ATTACH` on a tenant connection is refused. It does not cover queries that
  bypass the framework (native sqlx). An authorizer-level hook would.
- PostgreSQL row-level security is built: this package registers one connection per tenant, and
  `initialize(sql)` runs `set_config('tenancy.tenant_id', '<id>', false)` on each physical
  connection of that pool (see `tenants:rls`).

**What would still help:** a hook that gives access to the raw connection (an authorizer for
SQLite; a `set_config` per checkout, so one pool could serve every tenant and PgBouncer in
transaction mode would work).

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

### 3b. Restore a job's models inside its middleware

**Missing:** the worker restores a job's model fields before it builds the job's middleware, so
the rows are read on the default (central) connection, outside any middleware.

**Blocks:** a tenant job that carries a model. It fails with a missing table, or, when the central
database has a table of the same name, silently reads the wrong row. Tested in `tests/queue.rs`.

**Today:** carry the key and load the row in `handle`.

**Proposal:** run middleware around the restore too, or add `#[job(restore_models = false)]`.
(Reported by the authors of `laravel-rust-tenancy`, whose notes are the source of this item.)

## 4. A public way to run a command by name

**Missing:** `Application::run_command` is `pub(crate)`.

**Blocks:** `tenants:run`, the command that runs any other command once per tenant.

**Today:** write a command that loops with `Tenants::run_for_all`. Re-executing the binary per
tenant with an environment variable is possible but heavy.

**Proposal:** make it public, or expose `app.call_command("name", args).await`.

## 5. Atomic primitives on cache `Repository`

**Missing:** a way to take a lock on a `Repository` for an owner the caller chooses. `lock()` makes
its own owner, and `restore_lock()` has no duration, so it cannot acquire.

**Blocks:** cache locks and `rate_limit` on the per-tenant cache store, whose `Store::acquire_lock`
receives the owner. It refuses them instead of building a lock that is not safe. Meanwhile
`cache_lock_on` takes a tenant-named lock on the store behind it.

**Proposal:** a public `Repository::lock_for(name, ttl, owner)`.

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
| Broadcast credentials chosen per call | Per-tenant Reverb apps need `#[event(broadcast)]` and `Channels::via` to take credentials (or a connection added after boot) at the moment of the send. Today connections are config read at boot, so this package supports one Reverb app and tenant-prefixed, authorised channels instead. |
| Re-export `Migrator` from `laravel-rust` | We depend on the internal crate `laravel-rust-database 0.1.4` for it. |
| Migration rollback (`Migrator::rollback`) | Needed for `tenants:rollback` and the `RollingBackDatabase`/`DatabaseRolledBack` events. Already expected by the maintainers. |
| `refresh_database()` that survives DDL on MySQL | It keeps one transaction per connection and MySQL commits it on DDL, so tenant migrations fail with *unexpected connection status*. Tests on MySQL and PostgreSQL create their own central database instead. |
| Package providers able to register seeders | A provider cannot add seeders, so tenant seeders must be registered by the application with `with_seeders`. |
| A string form of `#[model(connection = ...)]` | It only accepts a literal, so the central connection name is fixed to `central`. |
| Docs `main` match the released version | Examples there use `laravel::exceptions::Status` and `request.query(name)`, which do not exist in 0.1.0 (`laravel::errors::Status`, typed `query::<T>()`). |

## What stays on our side

Not requests, just limits of the design: tenant-specific model columns (a Rust model cannot be
extended the way an Eloquent one is, so attributes live in the JSON `data` column), per-tenant
typed config (config is immutable after boot), and the PHP-only integrations (Fortify, Sanctum,
Telescope).
