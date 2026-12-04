# laravel-tenancy-rust

> Unofficial. A community port of [archtechx/tenancy](https://github.com/archtechx/tenancy) by ReynoTECH. It is not affiliated with Laravel or with Samuel Štancl, the author of the PHP package.

A port of [archtechx/tenancy](https://github.com/archtechx/tenancy) to
[Laravel for Rust](https://github.com/laravel/rust), built with
[`spatie-laravel-package-tools`](https://crates.io/crates/spatie-laravel-package-tools).

It gives a Laravel for Rust application multi-tenancy: tenants identified from the request, a
database (or schema) per tenant, and cache, files, queued jobs, sessions and more that follow the
tenant. What is ported, what is not and why is in [PORT_BACKLOG.md](PORT_BACKLOG.md).

> Install it, and pick the database driver on your own `laravel` dependency (the package leaves
> that to the application). Version 0.2 and later need `laravel-rust` 0.2 (0.1.1 and 0.1.2 need 0.1.4 or a newer 0.1):
>
> ```shell
> cargo add laravel-tenancy-rust
> ```
>
> The crate is `laravel-tenancy-rust`; in code it is `tenancy` (`use tenancy::Tenancy;`). Not to be
> confused with the unrelated `laravel-tenancy` crate.

## The one idea that differs from PHP

PHP keeps "the current tenant" in global state: `tenancy()->initialize($tenant)`. Rust has no such
global, so tenancy is a **scope**:

```rust
Tenancy::run(&tenant, async {
    // Every query here goes to the tenant's database, the cache and `TenantDisk` use the tenant's
    // namespace, and spawned tasks and queued jobs inherit it. When the future ends, so does it.
}).await?;
```

Scopes nest and always restore the previous tenant, even on errors or cancellation. The tenant id
travels in Laravel's context, so there is nothing to bootstrap and nothing to revert.

## Setup

```rust
use laravel::Application;

let app = Application::configure()
    .with_providers(|providers| {
        providers.add(tenancy::service_provider());
    })
    .with_config(|config, _| {
        let tenancy = config.section_mut::<tenancy::TenancyConfig>();
        tenancy.central_domains = vec!["example.com".into()];
        tenancy.tenant_url_template = "postgres://app:secret@127.0.0.1/{database}".into();
        // Migrations that run once per tenant (the PHP `database/migrations/tenant`).
        tenancy.tenant_migrations = tenant_migrations(); // laravel::db::migrations!(fn tenant_migrations = "database/migrations/tenant"); at module level
    })
    .create();
```

Two things the application must provide:

1. A database connection named **`central`**, for the `tenants`, `domains` and related tables
   (`#[model(connection = "...")]` only accepts a literal, so the name is fixed). The provider
   fails at boot with a clear message if it is missing.
2. The package migrations: run `laravel migrate` once. They are registered by the provider.

3. Database-backed drivers pinned to a central connection. Inside a tenant scope the default
   connection is the tenant's, so a `database` session driver, queue (and its batches) or cache
   store with no connection of its own would write into the tenant's database. The provider
   **refuses to boot** until you pin them, and tells you what to set:

   ```dotenv
   SESSION_CONNECTION=central
   DB_QUEUE_CONNECTION=central
   DB_CACHE_CONNECTION=central
   ```

   plus `config.queue.batches.connection = Some("central".into())` when you queue. Turn the
   check off with `check_driver_connections = false` only if those tables exist in every tenant
   database on purpose.
4. In production, tenants on their own domains need `middleware.trust_hosts([...])`: the
   framework trusts only the `APP_URL` host and its subdomains and answers 400 otherwise.

Then create tenants and route to them:

```rust
Tenants::create("acme", &["acme.example.com"]).await?;       // row + domains + database + migrations

route.middleware(initialize_by_domain).group(|route| {       // or by subdomain, path, header...
    route.get("/dashboard", dashboard);
});
```

`Tenants::create` is all or nothing: if any step fails, the tenant, its domains and its database
are removed again.

## Features

| Area | What you get | Where |
|---|---|---|
| Identification | By domain, subdomain, path, header or query, origin, or your own resolver; optional cache | [What is in it](#what-is-in-it) |
| Isolation | A database or PostgreSQL schema per tenant, optional database role per tenant, or one database with row-level security (PostgreSQL) | [What is in it](#what-is-in-it) |
| Migrations and seeding | Run for every tenant or a chosen list, preview, rebuild | [Tenant migrations](#tenant-migrations) |
| Files | A confined folder per tenant, or the tenant's own `local` or `s3` disk | [Per-tenant disks](#per-tenant-disks) |
| Lifecycle | Queued creation and deletion, pending pool, maintenance mode, events | [What is in it](#what-is-in-it) |
| Tenant-scoped services | Cache, cache tags, cache locks, queued jobs, sessions, mail, logs, broadcasting, config | [What is in it](#what-is-in-it) |
| Across tenants | Resource syncing, impersonation, safe redirects between domains | [What is in it](#what-is-in-it) |
| Console | `tenants:*` commands | [Commands](#commands) |

Not available: see [Limits worth knowing](#limits-worth-knowing).

## What is in it

**Identification.** `initialize_by_domain`, `initialize_by_subdomain`,
`initialize_by_domain_or_subdomain`, `initialize_by_path` (route parameter `tenant`),
`initialize_by_request_data` (header `X-Tenant`, then query `tenant`), `initialize_by_origin_header`
and `initialize_using(your_resolver)`. Failures are typed errors that carry their own HTTP status
(404, or 400 when the request names no tenant); `on_identification_failure` lets you answer them
yourself. `prevent_access_from_central_domains` and `prevent_access_from_tenant_domains` keep each
side of the app on its own hosts. `resolver_cache_store` caches resolutions, with no database query
on a hit, and invalidates them when a domain or tenant changes.

**Databases.** One database per tenant (SQLite, MySQL, PostgreSQL), a PostgreSQL **schema** per
tenant (`schema_per_tenant`), an optional database **role** per tenant with rights on its database
alone (`database_users`, MySQL and PostgreSQL), and a database name of your own
(`NewTenant::database_name`). Ids can be generated (`IdGenerator`: UUID, UUIDv7, ULID, hex, random,
integer).

**Tenant data and lifecycle.** A JSON `data` column (`Tenants::set/get`), a pool of **pending**
tenants created ahead of time and handed out atomically (`create_pending`, `pull_pending`),
**maintenance mode** (`Tenants::down/up`, `check_tenant_for_maintenance_mode`), seeding
(`Tenants::seed`, `seed_on_create`), `run_for_each/run_for_all`, domain management
(`add_domain`, `remove_domain`) and `Tenants::url(id, path)` for jobs and mail that have no request.

**Queued creation.** `Tenants::create_with(NewTenant::new().id("acme").domain("acme.test").queued())`
returns as soon as the row and the domains are written, and one queued job makes the database,
runs the migrations and the seeder. Until it is done the tenant answers 503 (on its domain and by
id), bulk helpers skip it, and `tenants:list` marks it `(provisioning)`; then `TenantCreated` is
dispatched. If a step fails the tenant is deleted again and `TenantProvisioningFailed` is
dispatched. It needs a queue worker, pinned to a central connection like any database queue
(`tenants:create --queue` does the same from the console).

**Queued deletion.** `Tenants::delete_queued(id)` hides the tenant at once (404) and a queued job
deletes it as `Tenants::delete` does, with the same events; if it fails for good,
`TenantDeletionFailed` is dispatched and the tenant stays hidden until you call it again.
`tenants:delete <id> --force [--queue]` does the same from the console.

**Cache.** A `tenant` cache driver that wraps any store you configure and namespaces its keys per
tenant. Flushing inside a tenant forgets only that tenant's keys.

```rust
cache.add_store("tenant", StoreConfig::custom("tenant").settings(TenantCacheSettings::new("redis")));
```

**Files.** `TenantDisk` roots every path at `tenants/<id>/` and rejects anything that could leave
it. Each tenant can also have its own `local` or `s3` disk per purpose (`media`, `exports`...),
configured in the database, encrypted at rest and validated against path and network escapes
(`TenantDisk::for_purpose("media")`, `StorageDisk::create_for`, `tenants:storage:verify`).

With `tenant_link_dir` set (and a local `storage_disk`), each tenant also gets a symbolic link
`<dir>/<id> -> <disk>/tenants/<id>/public`, so a web server can send its public files directly;
only that folder is exposed (`tenants:link` remakes them).

`tenant_asset` serves a tenant's files over HTTP from its own disk, with the same confinement and no hidden files.

**SQLite hardening.** `ATTACH DATABASE` is refused on tenant connections
(`disallow_sqlite_attach`), so a statement built from user input cannot open another tenant's file.
Queries that bypass the framework (native sqlx) are not covered.

**Logs and broadcasting.** Set `tenant_log_dir` and every line logged inside a tenant scope also
goes to `<dir>/<id>/<day>.log`, as JSON, next to your normal channels. Broadcast channels are
prefixed with `Tenancy::channel(name)` and checked with `Tenancy::is(id)` in the channel handler.
The provider scopes the framework's `POST /broadcasting/auth` to the tenant of the request host
(`identify_broadcast_auth`, on by default), so `routing.channels(..)` works as it is; a host that is
no tenant's gets no tenant channel. Per-tenant broadcast credentials are not supported (connections
are fixed at boot).

**Queues, sessions, impersonation.** `Tenancy::resume` and the `tenant_scoped` job middleware
rebuild the scope in a worker. `scope_sessions` refuses a session that belongs to another tenant.
`Impersonation` makes one-time, short-lived, hashed login tokens bound to a tenant; the login itself
stays in your handler. `redirect_to_domain` moves a visitor between your domains without becoming
an open redirect.

**Resource syncing.** A row that lives in the central database and in some tenants' databases
(a user who belongs to several tenants), kept equal everywhere. You describe it once, with the
central model, the tenant model and the columns to keep in sync:

```rust
// In a provider's `register`. The central model has `connection = "central"`; the tenant model
// has none, so it follows the tenant scope. Both have a `global_id` column.
ResourceSync::<CentralMember, Member>::new()
    .columns(["name", "email"])           // kept equal, both ways
    .creation_columns(["password"])       // copied only when a copy is created
    .tenant_default("role", "member")     // for columns the other side does not have
    .register(app);

sync.attach(&central_member, "acme").await?;   // copy it into a tenant, and remember it
sync.detach(&central_member, "acme").await?;
```

A change in the central row reaches every tenant that holds a copy. A change in a tenant reaches
the central row and the other tenants. Deleting the central row deletes the copies; deleting a
copy only removes that tenant from the mapping (`tenant_resources`). Syncing writes with the query
builder, so it never raises model events and cannot loop; your own bulk writes are not synced
because the framework raises no events for them (see below). Set the global id yourself when you
create a row (`tenancy::generate_global_id()`).

Soft deletes are an ordinary synced column (`deleted_at` in `.columns([..])`): deleting and
restoring reach every copy, and a real `delete` is the force delete. After a bulk write, which the
framework raises no events for, call `resync_from_central(&row)` or `resync_from_tenant(&row)`.

Add `.queued()` to the description and the spreading to the tenants becomes one queued job per
tenant: the write returns at once, a broken tenant only fails its own job, and the copies catch up
when a worker runs (it needs a text global id and a queue pinned to a central connection).

**Single database with row-level security (PostgreSQL).** Instead of a database per tenant, all
tenants share one database and PostgreSQL filters the rows, so no model needs a scope:

```rust
tenancy.rls = Some(RlsConfig {
    url: "postgres://{user}:{password}@127.0.0.1/app".into(),   // the shared database
    role: "tenancy_rls".into(),                                   // an unprivileged role, made for you
    password: "...".into(),
    ..RlsConfig::default()
});
```

Give each tenant table a `tenant_id` column (or a foreign key that leads to one: `comments.task_id
-> tasks.project_id -> projects.tenant_id`), run `migrate`, then `tenants:rls`. It creates the role
(no superuser, no `BYPASSRLS`, no right to create anything) and a policy per table. From then on a
tenant scope logs in as that role with the tenant id set on the session, so queries only reach that
tenant's rows, writes for another tenant are refused, and a connection that never named a tenant
fails instead of returning rows. The role gets no access to `tenants`, `domains` or any table
without a path to a tenant. Run `tenants:rls` again when you add a table.

The central connection owns the tables, so policies do not filter it. To keep work that lost its
tenant connection (a queued job that forgot `tenant_scoped`) from reading every tenant's rows, the
package refuses a query on a tenant table that runs on the central connection inside a tenant's
scope, unless you asked for it with `Tenancy::central(..)` (`rls.guard_central`, on by default). It does not work behind
PgBouncer in transaction mode (the tenant is a session setting), and each tenant in use holds a
small pool (`rls.pool_size`).

**Per-tenant configuration.** `Tenants::set_config("acme", "paypal", json!({"api_key": "..."}))`
stores overrides for a section, encrypted, and `Tenancy::config::<Paypal>("paypal")` returns your
section with the current tenant's values laid over it (nested fields included). The section is one of
your own, `Serialize` and `Deserialize`; an override of a field it does not have is an error.

**Mail, cache tags, asset paths.** Register the `tenant` mailer (`MailerConfig::custom("tenant")`, put
it first in a failover) and `Tenants::set_mail(id, &MailSettings { .. })` makes that tenant's mail,
queued mail included, leave through its own SMTP server; the host is checked like any address a
tenant supplies. `cache_tags_on("tenant", ["reports"])?` gives `get`/`put`/`remember`/`flush` by tag,
per tenant. `Tenancy::asset_path("css/app.css")` is the address that serves a tenant's file
through `tenant_asset`. `initialize_universal` serves a route on both the central domain and the
tenants' domains.

**Cache locks.** The `tenant` store cannot take locks. Take them on the store behind it (never on `tenant` itself);
the tenant goes into the lock's name:

```rust
let lock = tenancy::cache_lock_on("redis", "invoice-run", 30.seconds())?;
if lock.acquire().await? {
    // One holder per tenant. Central code gets a lock of its own.
    lock.release().await?;
}
```

To release it elsewhere (a queued job of the same tenant), pass `lock.owner()` along and use
`tenancy::restore_cache_lock_on("redis", "invoice-run", &owner)?`. `rate_limit` on the `tenant`
store is still unsupported.

**Events.** `CreatingTenant`, `TenantCreated`, `CreatingDatabase`, `DatabaseCreated`,
`MigratingDatabase`, `DatabaseMigrated`, `DatabaseSeeded`, `DeletingTenant`, `DeletingDatabase`,
`DatabaseDeleted`, `TenantDeleted`, `PendingTenantCreated`, `PendingTenantPulled`,
`TenantMaintenanceModeEnabled/Disabled`, `TenancyInitialized`, `TenancyEnded`,
`StorageDiskFailed`, `TenantProvisioningFailed`, `TenantDeletionFailed`, `ResourceAttached`, `ResourceDetached`, `ResourceSynced`. A listener that
fails stops the step and the creation rolls back.

## Tenant migrations

Tenant migrations run in every tenant database. Keep them apart from the central ones, in
`database/migrations/tenant`.

```rust
// database/migrations/tenant/2026_12_01_000001_create_notes_table.rs
use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("notes", |table| {
            table.id();
            table.string("body");
        })
        .await
}
```

```rust
// At module level.
laravel::db::migrations!(fn tenant_migrations = "database/migrations/tenant");

// Inside `with_config`.
tenancy.tenant_migrations = tenant_migrations();
```

Migrations are compiled into the binary and run in name order. Cargo does not notice a file that
was added or removed, so tell it to watch the folder in your application's `build.rs`:

```rust
fn main() {
    println!("cargo::rerun-if-changed=database/migrations/tenant");
}
```

In production, deploy the new binary first and then run `tenants:migrate`.

```shell
laravel tenants:migrate --pretend             # list what would run, change nothing
laravel tenants:migrate                       # every tenant
laravel tenants:migrate --tenants acme,globex # only these
laravel tenants:migrate --seed                # seed each tenant after migrating it
laravel tenants:migrate-fresh --force         # rebuild from scratch: DESTROYS tenant data
```

From code: `Tenants::migrate(&config, "acme", |name| println!("{name}")).await?` returns how many ran.

How it behaves:

- **New tenants** are migrated by `Tenants::create`. If a migration fails, the tenant is removed.
- **Existing tenants** are migrated one at a time. Without `--tenants`, those still being
  provisioned or deleted are skipped.
- **It stops at the first failure.** Tenants already done stay migrated and the rest are not
  touched. Fix the migration and run the command again: what already ran is not repeated.
- **A failed migration** that takes `&mut AnyTransaction` is rolled back. On MySQL a DDL statement
  commits, so changes made before the failure can stay. One that takes `&AnyConnection` runs
  without a transaction.
- **There is no rollback.** Migrations only run forward: to undo one, add another.
- **Row-level security mode** has one shared database: use `migrate`, and then `tenants:rls` when
  you added a table.

## Per-tenant disks

`TenantDisk` is what tenant code uses instead of `storage::disk()`. **The plain `storage::disk()`
is not tenant-aware: inside a tenant it silently reaches the shared disk.**

First name the shared disk, in `with_config` or with `TENANCY_STORAGE_DISK`:

```rust
tenancy.storage_disk = Some("local".into());
```

A tenant with no disk of its own uses it, under `tenants/<id>/`. To give a tenant its own disk for
a purpose (`media`, `exports`, `backups`...), save one:

```rust
use tenancy::{DiskSettings, Secret, StorageDisk};

// An S3-compatible bucket (needs the `s3` feature).
StorageDisk::create_for(
    "acme",                 // tenant id
    "Acme bucket",          // label
    DiskSettings::S3 {
        bucket: "acme-media".into(),
        region: "us-east-1".into(),
        endpoint: None,     // set it for MinIO, R2 and the like
        key: access_key,
        secret: Secret::new(secret_key),
        path_style: false,
        public_url: None,
    },
    "media",                // purpose: letters, numbers, `_` and `-`
    true,                   // the default disk for this purpose
    "",                     // folder inside the disk, empty for its root
)
.await?;

// A directory on the server. It must be inside one of `storage_local_roots`.
StorageDisk::create_for(
    "acme",
    "Acme exports",
    DiskSettings::Local { root: "/srv/tenants/acme".into() },
    "exports",
    true,
    "",
)
.await?;
```

Then use it inside the tenant's scope:

```rust
Tenancy::run(&tenant, async {
    TenantDisk::for_purpose("media").put("logo.png", bytes).await
})
.await??; // the first `?` is the scope's, the second is the disk's
```

`TenantDisk::disk("name")` uses one shared disk, always under `tenants/<id>/`.

| Setting | Environment variable | Default |
|---|---|---|
| `storage_disk` | `TENANCY_STORAGE_DISK` | none |
| `storage_local_roots` | `TENANCY_STORAGE_LOCAL_ROOTS` (comma separated) | empty: no `local` disks allowed |
| `storage_allow_private_endpoints` | `TENANCY_STORAGE_ALLOW_PRIVATE_ENDPOINTS` | `false` |
| `storage_cache_ttl` | none | 30 seconds |

Worth knowing:

- Settings, credentials included, are stored encrypted in `tenant_storage_disks`.
- `local` roots must be absolute, without `..`, and cannot leave the allowed roots through a
  symlink. S3 endpoints that resolve to loopback or private addresses are refused unless
  `storage_allow_private_endpoints` (for development, a local MinIO for example). The resolved
  address is not pinned, so DNS rebinding is not fully covered.
- A new default replaces the previous one, whose row is kept. **Files are not moved.**
- Other processes can keep using the previous disk for up to `storage_cache_ttl`.
- Deleting a tenant deletes `tenants/<id>/` on the shared disk and its disk rows, but **never the
  files on the tenant's own disks**.
- `laravel tenants:storage:verify [--tenants a,b]` writes, reads and deletes a probe file on every
  configured disk and exits 1 if one fails. Schedule it yourself.

## Commands

| Command | Does |
|---|---|
| `tenants:list` | Ids, domains and `(pending)` |
| `tenants:create [id] --domain d` | Create a tenant (the id falls back to the id generator) |
| `tenants:migrate [--tenants a,b] [--seed] [--pretend]` | Run the tenant migrations (`--pretend` only lists what would run) |
| `tenants:migrate-fresh --force [--tenants a,b] [--seed]` | Rebuild tenant databases (destroys their data) |
| `tenants:seed [--tenants a,b] [--seeder name]` | Run a seeder per tenant |
| `tenants:down id [--retry s] [--secret s]` / `tenants:up id` | Maintenance mode (`?tenancy_bypass=<secret>` lets one visitor through) |
| `tenants:link [--tenants a,b] [--remove]` | Link each tenant's public files into a public directory |
| `tenants:pending:create [n]` / `tenants:pending:clear [--older-than-days n]` | The pending pool |
| `tenants:storage:verify [--tenants a,b]` | Check tenant disks, exit 1 if one fails |
| `tenants:rls [--pretend]` | Create the row-level security role and policies (single-database mode) |
| `tenants:impersonation:purge` | Delete expired impersonation tokens |
| `tenancy:install` | Print the setup steps |

Your own commands can take the same `--tenants` option by flattening `TenantsOption`, and run
their work inside each selected tenant with `self.tenants.run_each(|tenant| async move { .. })`.

## Configuration

Everything lives in `TenancyConfig` (see `src/config.rs`; each field is documented). Defaults are
read from the environment, and the application overrides any field in `with_config`. The ones you
will meet first: `central_domains`, `tenant_url_template` (`{database}`, and `{user}` /
`{password}` with `database_users`), `tenant_migrations`, `database_prefix` / `database_suffix`,
`storage_disk`, `storage_local_roots`, `resolver_cache_store`, `id_generator`, `seed_on_create`.

## Limits worth knowing

These come from what Laravel for Rust 0.1 offers. The backlog has the details, and
[UPSTREAM.md](UPSTREAM.md) lists what the framework would need to add to lift them:

- **Single-database mode is PostgreSQL only** (row-level security). There is no `BelongsToTenant`
  for MySQL or SQLite: models only have explicit local scopes, no global ones.
- **Queued jobs opt in** with `fn middleware(&self) -> impl IntoMiddleware { tenant_scoped }`; the
  framework has no global job middleware. The tenant id itself does travel with the job. Do not
  put a *model* in a job's fields: the worker reads it before any middleware runs, on the central
  connection, so the job fails (or reads the wrong row). Carry the key and load it in `handle`.
- **`storage::disk()` is not tenant-aware** (`Disk` has no extension point): use `TenantDisk`.
- **No `tenants:rollback`:** Laravel for Rust migrations only run forward.
- **`tenants:run` and cache locks** need framework APIs that are private today.

## Developing

```sh
cargo test --features sqlite                       # SQLite, no services needed

quay start tenancy-mysql                           # MySQL 8.4    on 127.0.0.1:33081
quay start tenancy-postgres                        # PostgreSQL 17 on 127.0.0.1:33082
quay start tenancy-s3                              # S3 server    on 127.0.0.1:33083
TENANCY_TEST_DB=mysql    cargo test --features sqlite,mysql,postgres,s3
TENANCY_TEST_DB=postgres cargo test --features sqlite,mysql,postgres,s3
```

The services come from `docker-compose.yml` and run through Quay. Each test builds its own
application, with its own central database and tenant databases, so tests run in parallel.
`.cargo/config.toml` raises the test thread stack, which the PostgreSQL driver needs in debug.

## License

MIT, see [LICENSE.md](LICENSE.md). It credits Samuel Štancl, author of the PHP package this follows.
