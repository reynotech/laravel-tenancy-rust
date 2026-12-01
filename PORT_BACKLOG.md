# Port backlog: archtechx/tenancy -> tenancy-rust

Source: the `src/` tree of [archtechx/tenancy](https://github.com/archtechx/tenancy). This file is updated with every change to the port.

**Legend:** ✅ done and tested · 🟡 partial, or written but untested · ⬜ pending · ⛔ not ported (reason given)

**Summary (89 entries):** ✅ 24 · 🟡 17 · ⬜ 43 · ⛔ 5

Tests: 77 integration tests (isolation, nested scopes, rollback, delete with open sessions, unsafe ids, domains, cache, filesystem, per-tenant disks, S3, HTTP, queue, commands), run on SQLite, MySQL 8.4 and PostgreSQL 17.

## Next up (P1)

- 🟡 **QueueTenancyBootstrapper** (Bootstrappers): `Tenancy::resume` + `tenant_scoped` job middleware; the context travels with the dispatch (the framework does that). Tested with sync dispatch and with `resume`; **not** tested with a real worker. Each job has to declare the middleware.

## Core

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | Tenancy::initialize() / end() |  | `Tenancy::run(&tenant, fut)`: a scope per future that restores the previous tenant. No global state, on purpose. Tests: isolation, nesting. |
| ✅ | tenancy()->central(fn) |  | `Tenancy::central(fut)`. Test: escape hatch inside a tenant. |
| 🟡 | tenant() / tenant('id') / tenancy()->initialized | P3 | `Tenancy::tenant_id()`, `tenant()`, `initialized()`. Shortcuts such as `tenant('key')` are missing. |
| ✅ | TenancyServiceProvider |  | `service_provider()` built with spatie-laravel-package-tools (config, migrations, commands, install, boot check). |
| ⬜ | tenancy()->runForMultiple() | P2 | Iterate tenants with a scope; the base for `tenants:run`. |
| ⛔ | Contracts: TenancyBootstrapper / Feature |  | Replaced by design. PHP needs bootstrap()/revert() because tenancy is global state. Here `Tenancy::run` puts the tenant id in the context, so concerns are either wrappers that read `Tenancy::tenant_id()` on every call (cache, filesystem) or listeners for `TenancyInitialized`/`TenancyEnded`. No trait is needed. |
| ⬜ | Contracts: TenantResolver / UniqueIdentifierGenerator | P2 | Resolvers are plain functions today. |
| 🟡 | Contracts: Tenant / Domain / SingleDomainTenant | P2 | Concrete `Tenant` and `Domain` models; there is no way to extend them with custom columns. |

## Bootstrappers

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | DatabaseTenancyBootstrapper |  | `db::using_connection` + runtime `add_connection`. Tested on SQLite, MySQL and PostgreSQL. |
| 🟡 | QueueTenancyBootstrapper | P1 | `Tenancy::resume` + `tenant_scoped` job middleware; the context travels with the dispatch (the framework does that). Tested with sync dispatch and with `resume`; **not** tested with a real worker. Each job has to declare the middleware. |
| ⬜ | PersistentQueueTenancyBootstrapper | P3 | Keep the tenant across jobs of the same worker. |
| ✅ | CacheTenancyBootstrapper (key namespacing) |  | `TenantCacheStore`: a custom `tenant` cache driver that wraps any configured store (`TenantCacheSettings::new("redis")`) and namespaces keys as `t:<tenant>:<key>` / `c:<key>` from the context. Works in spawned tasks and queued jobs. Integers stay raw so `increment` works. A tenant cannot `flush` the shared store (it would wipe every tenant); central can. 11 tests, 3 backends. Locks are not wrapped yet. |
| ⬜ | CacheTagsBootstrapper / DatabaseCacheBootstrapper / per-tenant flush | P2 | Tags and prefix-deletion are not in the framework's `Store` trait, so a per-tenant `flush` is impossible on a generic store. Needs an inner store that supports deleting by prefix, or tracking keys per tenant. |
| ⬜ | Cache locks (`acquire_lock` etc.) per tenant | P2 | The wrapper leaves the `Store` lock methods at their default (unsupported); `rate_limit` and `Lock` on a tenant store will fail until they are namespaced. |
| 🟡 | FilesystemTenancyBootstrapper | P2 | `TenantDisk` wraps a disk and confines paths to the tenant (`..`, absolute, backslash and NUL are rejected, destinations of copy/move included). It has to be explicit: `laravel::storage::Disk` is a concrete type with no driver hook, so `storage::disk()` cannot be made tenant-aware. `TenantDisk::disk(name)` roots a shared disk at `tenants/<id>/`; `TenantDisk::for_purpose(p)` uses the disk the tenant configured (see below). Wrapped: put/get/json/exists/missing/size/delete/copy/move_to/make_directory/directory_exists/delete_directory. Missing: listing (`files`, `directories`), streams, `put_file`, `metadata`, URLs. |
| ✅ | Per-tenant disk configuration (ReynoHUB `OrganizationStorageDisk`) |  | Central table `tenant_storage_disks` (driver `managed` | `local` | `s3`, one default per purpose such as `media`/`exports`/`backups`, `path_prefix`, `verified_at`). Settings are encrypted at rest and redacted in `Debug`. No row means the shared disk under `tenants/<id>/`. A new default takes effect at once (model events clear the per-application cache; TTL `storage_cache_ttl` covers other processes) and the old row is kept. Safety: local roots must sit inside `storage_local_roots` (empty = none allowed; `..` and symlink escapes are refused); S3 endpoints and public URLs must be http(s) without credentials and cannot resolve to loopback/private/link-local/CGNAT addresses unless `storage_allow_private_endpoints`; every check runs again when a disk is built, so rows written around the model are still checked. `StorageDisk::verify` writes, reads and deletes a probe. Deleting a tenant removes its rows but never the files on its own disk. 25 tests (17 local, 8 against a real S3 server). |
| ⬜ | Per-tenant disks: rebinding and health | P3 | A hostname can be re-pointed at a private address after validation (DNS rebinding); the check repeats on every build, which bounds the window to the cache TTL, but the resolved address is not pinned. Also missing: a scheduled health check and a `StorageDiskDown` notification (ReynoHUB has both), and a `tenants:storage:verify` command. |
| ⬜ | DatabaseSessionBootstrapper | P3 | Sessions in the tenant database. |
| ⬜ | BroadcastChannelPrefix / BroadcastingConfig | P3 | Depends on the broadcasting module. |
| 🟡 | LogChannelBootstrapper | P3 | `context::add("tenant_id")` already tags every log line; a per-tenant channel or file is missing. |
| ⬜ | MailConfigBootstrapper | P3 | Per-tenant SMTP config. |
| ⬜ | RootUrlBootstrapper / UrlGeneratorBootstrapper (+ Overrides/TenancyUrlGenerator) | P2 | `laravel::url::*` reads from the context; check whether the host can be overridden per tenant. |
| ⬜ | TenantConfigBootstrapper (+ Features/TenantConfig) | P3 | Rust config is typed and immutable after boot; needs a redesign (per-tenant values in the context). |
| ⬜ | PostgresRLSBootstrapper (+ RLS/*) | P3 | Alternative to multi-database; after single-database. |
| ⛔ | Integrations/* |  | Specific to PHP packages (Fortify, Sanctum...). |

## Database

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | TenantDatabaseManagers: SQLite |  | Create/delete the file. Tested. |
| ✅ | TenantDatabaseManagers: MySQL (CREATE/DROP DATABASE) |  | Tested on MySQL 8.4 (Quay `tenancy-mysql`). Found a real bug: double quotes failed; backticks are used now. |
| ✅ | TenantDatabaseManagers: PostgreSQL (CREATE/DROP DATABASE) |  | Tested on PostgreSQL 17 (Quay `tenancy-postgres`). Finding: `DROP DATABASE` fails with *being accessed by other users* while the tenant's pool is open; `delete` closes the pool first and a test covers it. |
| ⬜ | Deleting while other workers hold sessions | P2 | `delete` only closes this process's pool. Sessions from other processes can block the `DROP` on PostgreSQL; consider `DROP DATABASE ... WITH (FORCE)` (PG 13+) behind an option. |
| ⬜ | Per-tenant database user / schema-per-tenant managers | P3 |  |
| 🟡 | DatabaseConfig (per-tenant db name/user/password) | P2 | Only a global prefix, suffix and URL template; per-tenant overrides are missing. |
| ⬜ | TenantScope / ParentModelScope / BelongsToTenant (single-database) | P2 | The tenancy mode that is missing. Depends on whether `#[model]` supports global scopes. |
| 🟡 | Concerns: CentralConnection / TenantConnection | P3 | `#[model(connection = "central")]` exists; an equivalent for tenant models is missing. |
| ⬜ | Concerns: HasDomains / HasDatabase / HasDataColumn / HasInternalKeys | P2 | `HasDataColumn` (a JSON `data` column with virtual attributes) is the most used. |
| ⬜ | Concerns: GeneratesIds + UniqueIdentifierGenerators (UUID, UUIDv7, ULID, hex, int, string) | P2 | The caller passes the id today. |
| ✅ | Concerns: ConvertsDomainsToLowercase |  | `creating`/`updating` model hooks on `Domain` + `normalize_domain` (lowercase, trim, no trailing dot); the request host and `central_domains` are normalized too. Bulk `insert`/updates skip hooks (documented). 9 tests. |
| 🟡 | Concerns: EnsuresDomainIsNotOccupied | P2 | A duplicate domain (also by case) fails and `create` rolls back, tested; the typed `DomainOccupiedByOtherTenant` error is missing (today it is the database error). |
| ✅ | Domain uniqueness |  | Unique index + normalization: `ACME.test` and `acme.test` are the same domain. Tested on the 3 backends. |
| ⬜ | Concerns: HasPending / pending tenants (+ Create/ClearPendingTenants commands) | P3 | Pool of pre-created tenants. |
| ⬜ | Concerns: MaintenanceMode (+ Up/Down, CheckTenantForMaintenanceMode) | P3 |  |

## Resolvers

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | DomainTenantResolver |  | `resolvers::by_domain`. Tested. |
| ✅ | Subdomain |  | `resolvers::by_subdomain`. Tested. |
| ⬜ | PathTenantResolver | P2 | `/{tenant}/...`; needs a route parameter extractor. |
| ⬜ | RequestDataTenantResolver (header / query) | P2 |  |
| ⬜ | CachedTenantResolver | P2 | Every request makes 2 central queries today. Depends on the cache bootstrapper. |

## Middleware

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | InitializeTenancyByDomain |  | Tested over HTTP. |
| ✅ | InitializeTenancyBySubdomain |  | Tested over HTTP. |
| ✅ | PreventAccessFromUnwantedDomains (central side only) |  | `prevent_access_from_central_domains`. Tested. The opposite mode (RouteMode) is missing. |
| ⬜ | InitializeTenancyByDomainOrSubdomain | P2 |  |
| ⬜ | InitializeTenancyByPath | P2 |  |
| ⬜ | InitializeTenancyByRequestData / ByOriginHeader | P2 |  |
| ⬜ | IdentificationMiddleware (customizable onFail) | P2 | It always fails with a 404 today. |
| ⬜ | ScopeSessions | P3 |  |
| ⬜ | Enums Context / RouteMode, DealsWithRouteContexts, CloneRoutesAsTenant | P3 |  |

## Jobs

| | PHP | Prio | Notes |
|---|---|---|---|
| 🟡 | CreateDatabase / MigrateDatabase / DeleteDatabase / DeleteDomains | P2 | They exist as inline steps in `Tenants::create/delete`, with rollback. PHP queues them in a pipeline; the queued version and per-event hooks are missing. |
| ⬜ | SeedDatabase | P2 | Use the framework's seeder API inside the scope. |
| ✅ | DeleteTenantStorage |  | `Tenants::delete` removes `tenants/<id>/` on `TenancyConfig::storage_disk` (env `TENANCY_STORAGE_DISK`); a no-op when it is unset. Tested: removes only that tenant. |
| ⬜ | Storage: CreateStorageSymlinks / RemoveStorageSymlinks | P3 | Needs mount-path support per tenant disk. |

## Commands

| | PHP | Prio | Notes |
|---|---|---|---|
| 🟡 | tenants:migrate | P2 | Written and tested with `--tenants`. `--pretend`, `--force`, `--step` and parallel chunks are missing. |
| ✅ | tenants:list |  | Tested. |
| 🟡 | tenancy:install | P3 | Only prints the steps; PHP publishes config, routes and providers. |
| ✅ | tenants:create (does not exist in PHP) |  | Extra in the port. Tested. |
| ⬜ | tenants:run (run any command per tenant) + TenantAwareCommand | P2 | Needs a way to invoke a console command from code. |
| ⬜ | tenants:seed | P2 |  |
| ⬜ | tenants:migrate-fresh | P3 | The framework has `migrate:fresh`. |
| ⬜ | tenants:rollback (+ DatabaseRolledBack event) | P3 | Waiting for framework support: Laravel Rust migrations are forward-only today, but this is expected soon. When it lands: a command that iterates tenants and reuses the `Migrator` rollback. |
| ⛔ | tenants:dump / tinker / MigrateFreshOverride |  | No direct equivalent, or not applicable. |
| ⬜ | tenants:link (storage symlinks) | P3 |  |
| ⬜ | PurgeImpersonationTokens / CreateUserWithRLSPolicies | P3 | Depend on impersonation and RLS. |

## Features

| | PHP | Prio | Notes |
|---|---|---|---|
| ⬜ | UserImpersonation | P3 |  |
| ⬜ | CrossDomainRedirect | P3 |  |
| ⬜ | ViteBundler / TenantAssetController | P3 | `laravel-vite-rust` exists. |
| ⬜ | DisallowSqliteAttach | P2 | **Blocked by the framework.** PHP uses SQLite's authorizer (denies `SQLITE_ATTACH`). Here: sqlx has no authorizer API, the framework pool uses `after_connect` internally but does not expose it, and `ConnectionConfig::initialize(sql)` is not enough (no PRAGMA blocks `ATTACH`). Ask upstream for a connection hook. Current mitigation, tested: ids restricted to `[A-Za-z0-9_-]` (no path traversal) and `query!` requires literal SQL; dynamic SQL needs `AssertSqlSafe`. |
| ⛔ | TelescopeTags |  | Laravel Rust has no Telescope. |

## Resource syncing

| | PHP | Prio | Notes |
|---|---|---|---|
| ⬜ | Syncable / SyncMaster / pivots / events | P3 | A whole module, not started. |

## Events

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | TenancyInitialized / TenancyEnded / TenantCreated / TenantDeleted |  | Dispatched by `Tenancy::run` and `Tenants::*`. |
| ⬜ | The rest (~40): Bootstrapping/Bootstrapped, Creating*/Saved*/Updating* for Tenant and Domain, Database*, Pending*, Maintenance*, Storage* | P2 | The Domain events and the `*ing` ones are the most used for hooks. |
| ✅ | Listeners (BootstrapTenancy, RevertToCentralContext, UseTenantConnection...) |  | Not needed: the scope does that work. |

## Errors

| | PHP | Prio | Notes |
|---|---|---|---|
| 🟡 | Typed exceptions (TenantCouldNotBeIdentified*, TenancyNotInitialized, TenantIsPending, DomainOccupied...) | P2 | Only `Error::InvalidId`, `TenantExists` and `EmptyDomain`; every other failure is a generic 404. |

## Project

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | Test suite on 3 backends (SQLite, MySQL 8.4, PostgreSQL 17) + S3 |  | `TENANCY_TEST_DB=mysql|postgres`; Quay `tenancy-mysql` (33081), `tenancy-postgres` (33082) and `tenancy-s3` (33083, an in-memory S3 server plus a sidecar that creates two buckets), all from `docker-compose.yml`. The S3 tests need `--features s3`. |
| ✅ | git init + LICENSE.md (MIT, crediting archtechx/tenancy) |  | Repository on `main` with the initial commit. The copyright holder is a placeholder (`tenancy-rust contributors`). |
| ⛔ | CI on GitHub Actions |  | Dropped by project decision: tests run locally against Quay (`tenancy-mysql`, `tenancy-postgres`). |
| ✅ | Language |  | Everything in the repository (code, comments, messages, docs) is in English. |
| ⬜ | Doctest in lib.rs (currently `ignore`) | P2 |  |
| 🟡 | Re-export `Migrator` in laravel-rust | P2 | We depend on the internal crate `laravel-rust-database =0.1.0` today. Ask upstream for the re-export. |
| 🟡 | Pin `laravel-rust =0.1.0` (required by spatie-laravel-package-tools 0.1.1) | P3 | The framework is already at 0.1.3. |
| 🟡 | Debug test stack (`RUST_MIN_STACK`) | P3 | With the PostgreSQL driver, laravel-rust's debug futures overflow the 2 MiB test thread. `.cargo/config.toml` sets 8 MiB; users of the package may hit the same in their own tests. |
| 🟡 | `refresh_database()` does not work with DDL on MySQL | P3 | It keeps one transaction per connection and MySQL commits it on DDL (tenant migrations failed with *unexpected connection status*). On MySQL/PostgreSQL the tests create their own central database and skip refresh. Worth reporting to the framework. |
| 🟡 | Mandatory `central` connection by name | P3 | Limitation of `#[model(connection = "...")]`: it only accepts literals. |
