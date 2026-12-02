# Requests for Laravel for Rust

What `laravel-tenancy-rust` needs from the framework (`laravel-rust` 0.1.0) and cannot build on its own.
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
| Broadcast credentials chosen per call | Per-tenant Reverb apps need `#[event(broadcast)]` and `Channels::via` to take credentials (or a connection added after boot) at the moment of the send. Today connections are config read at boot, so this package supports one Reverb app and tenant-prefixed, authorised channels instead. |
| Re-export `Migrator` from `laravel-rust` | We depend on the internal crate `laravel-rust-database =0.1.0` for it. |
| Migration rollback (`Migrator::rollback`) | Needed for `tenants:rollback` and the `RollingBackDatabase`/`DatabaseRolledBack` events. Already expected by the maintainers. |
| `refresh_database()` that survives DDL on MySQL | It keeps one transaction per connection and MySQL commits it on DDL, so tenant migrations fail with *unexpected connection status*. Tests on MySQL and PostgreSQL create their own central database instead. |
| Package providers able to register seeders | A provider cannot add seeders, so tenant seeders must be registered by the application with `with_seeders`. |
| A string form of `#[model(connection = ...)]` | It only accepts a literal, so the central connection name is fixed to `central`. |
| Docs `main` match the released version | Examples there use `laravel::exceptions::Status` and `request.query(name)`, which do not exist in 0.1.0 (`laravel::errors::Status`, typed `query::<T>()`). |
| `spatie-laravel-package-tools` on a newer `laravel-rust` | See below: it pins `laravel-rust =0.1.0`, so this package is stuck on it too. |

## What stays on our side

Not requests, just limits of the design: tenant-specific model columns (a Rust model cannot be
extended the way an Eloquent one is, so attributes live in the JSON `data` column), per-tenant
typed config (config is immutable after boot), and the PHP-only integrations (Fortify, Sanctum,
Telescope).

## Request to `spatie/laravel-package-tools-rust` (drafted, not posted)

**Title:** Allow `laravel-rust` releases newer than 0.1.0

Every release (0.1.0, 0.1.1, 0.1.2) depends on `laravel-rust = "=0.1.0"`, both as a dependency and
as a dev-dependency. A package built on it cannot use any later framework release: `laravel-rust`
is at 0.1.4, and a package that needs something from it (a fix, `before_executing`, new config)
cannot also use package-tools.

I built a multi-tenancy package on it and ran its whole suite (243 tests on SQLite, MySQL 8.4 and
PostgreSQL 17) against `laravel-rust =0.1.4` with only the pin changed in package-tools'
`Cargo.toml`. Everything builds and passes, so nothing in package-tools needed to change.

Would you accept either of these?

1. A range, `laravel-rust = ">=0.1.0, <0.2"`, so Cargo picks the one the application already uses
   (the framework is in beta, so this trades the exact pin for compatibility testing on your side).
2. A release per framework release, with the pin bumped each time.

`scripts/try-framework.sh <version>` in the tenancy repository repeats the check.
