# Port backlog: archtechx/tenancy -> tenancy-rust

Source: the `src/` tree of [archtechx/tenancy](https://github.com/archtechx/tenancy). This file is updated with every change to the port.

**Legend:** ✅ done and tested · 🟡 partial, or written but untested · ⬜ pending · ⛔ not ported (reason given)

**Summary (102 entries):** ✅ 64 · 🟡 18 · ⬜ 12 · ⛔ 8

Tests: 310 tests (broadcast auth, per-tenant logs, queued provisioning, maintenance bypass, storage links, tenant-aware commands, RLS on PostgreSQL, resource syncing, boot checks, SQLite `ATTACH`, a real queue worker, isolation, nested scopes, rollback, delete with open sessions, unsafe ids, domains, identification, resolver cache, tenant data, generated ids, own database names, pending pool, maintenance, seeding, sessions, impersonation, redirects, lifecycle events, schema-per-tenant, per-tenant database roles, disk health, tenant URLs, force drop, tenant assets, cache, filesystem, per-tenant disks, S3, HTTP, queue, commands), run on SQLite, MySQL 8.4 and PostgreSQL 17.

## Next up (P1)

- 🟡 **QueueTenancyBootstrapper** (Bootstrappers): `Tenancy::resume` + `tenant_scoped` job middleware; the context travels with the dispatch (the framework does that). Tested with sync dispatch, with `resume`, and with a **real worker** (`QUEUE_CONNECTION=database`, `queue:work --stop-when-empty`: the job runs in the tenant that dispatched it). Each job has to declare the middleware: the framework has no global job middleware (`fn middleware` is per job). A job that carries a *model* field is restored by the worker on the central connection before any middleware runs, so it fails (or, if the central database has a table of that name, reads the wrong row): carry the key and load the row in `handle` (tested; see UPSTREAM.md).

## Core

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | Tenancy::initialize() / end() |  | `Tenancy::run(&tenant, fut)`: a scope per future that restores the previous tenant. No global state, on purpose. Tests: isolation, nesting. |
| ✅ | tenancy()->central(fn) |  | `Tenancy::central(fut)`. Test: escape hatch inside a tenant. |
| ✅ | tenant() / tenant('id') / tenancy()->initialized |  | `Tenancy::tenant_id()`, `tenant()`, `initialized()`, and `Tenancy::get::<T>(key)` for `tenant('key')` (tenant data; tested). |
| ✅ | TenancyServiceProvider |  | `service_provider()` built with spatie-laravel-package-tools (config, migrations, commands, install, boot check). |
| ✅ | tenancy()->runForMultiple() |  | `Tenants::run_for_each / run_for_ids / run_for_all`: one scope per tenant, sequential, stops at the first error; an unknown id is a typed error raised before anything runs; `run_for_all` skips pending tenants. |
| ⛔ | Contracts: TenancyBootstrapper / Feature |  | Replaced by design. PHP needs bootstrap()/revert() because tenancy is global state. Here `Tenancy::run` puts the tenant id in the context, so concerns are either wrappers that read `Tenancy::tenant_id()` on every call (cache, filesystem) or listeners for `TenancyInitialized`/`TenancyEnded`. No trait is needed. |
| ✅ | Contracts: TenantResolver |  | `initialize_using(resolver)`: a `fn(&Request) -> Future<Result<tenant id>>` of your own, with the same typed failures and `on_identification_failure` hook as the built-in middleware. Tested. The `UniqueIdentifierGenerator` contract is covered by `IdGenerator` (a custom generator is still missing). |
| ⛔ | Contracts: Tenant / Domain / SingleDomainTenant |  | By design: a Rust model cannot be extended with columns the way an Eloquent model can. Tenant attributes live in the JSON `data` column; anything relational goes in your own table keyed by the tenant id. |

## Bootstrappers

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | DatabaseTenancyBootstrapper |  | `db::using_connection` + runtime `add_connection`. Tested on SQLite, MySQL and PostgreSQL. |
| 🟡 | QueueTenancyBootstrapper | P1 | `Tenancy::resume` + `tenant_scoped` job middleware; the context travels with the dispatch (the framework does that). Tested with sync dispatch, with `resume`, and with a **real worker** (`QUEUE_CONNECTION=database`, `queue:work --stop-when-empty`: the job runs in the tenant that dispatched it). Each job has to declare the middleware: the framework has no global job middleware (`fn middleware` is per job). A job that carries a *model* field is restored by the worker on the central connection before any middleware runs, so it fails (or, if the central database has a table of that name, reads the wrong row): carry the key and load the row in `handle` (tested; see UPSTREAM.md). |
| ⬜ | PersistentQueueTenancyBootstrapper | P3 | Keep the tenant across jobs of the same worker. |
| ✅ | CacheTenancyBootstrapper (key namespacing + per-tenant flush) |  | `TenantCacheStore`: a custom `tenant` cache driver that wraps any configured store (`TenantCacheSettings::new("redis")`) and namespaces keys as `t:<tenant>:<generation>:<key>` / `c:<key>` from the context. Works in spawned tasks and queued jobs. Integers stay raw so `increment` works. Each tenant has a generation counter: flushing inside a tenant adds one to it, which drops everything that tenant cached at once without scanning the store (the PHP package uses cache tags for this); orphaned values expire with their TTL. Flushing in the central context wipes the whole underlying store. Cost: one extra read per operation inside a tenant. 12 tests, 3 backends. |
| ⬜ | CacheTagsBootstrapper / DatabaseCacheBootstrapper | P3 | Tags are not in the framework's `Store` trait. A `database` cache store that uses the default connection is already per tenant (the task-local connection override applies); that is not covered by a test yet. |
| ⬜ | Cache locks (`acquire_lock` etc.) per tenant | P3 | The wrapper leaves the `Store` lock methods unsupported. A lock needs an atomic compare-and-release, and `Repository` does not expose it (its `Lock::new` is private); building one from `add` + `get` + `forget` would race. `rate_limit` and `Lock` on a tenant store fail until the framework exposes the primitive. |
| ✅ | Per-tenant disk configuration (ReynoHUB `OrganizationStorageDisk`) |  | Central table `tenant_storage_disks` (driver `managed` | `local` | `s3`, one default per purpose such as `media`/`exports`/`backups`, `path_prefix`, `verified_at`). Settings are encrypted at rest and redacted in `Debug`. No row means the shared disk under `tenants/<id>/`. A new default takes effect at once (model events clear the per-application cache; TTL `storage_cache_ttl` covers other processes) and the old row is kept. Safety: local roots must sit inside `storage_local_roots` (empty = none allowed; `..` and symlink escapes are refused); S3 endpoints and public URLs must be http(s) without credentials and cannot resolve to loopback/private/link-local/CGNAT addresses unless `storage_allow_private_endpoints`; every check runs again when a disk is built, so rows written around the model are still checked. `StorageDisk::verify` writes, reads and deletes a probe. Deleting a tenant removes its rows but never the files on its own disk. 25 tests (17 local, 8 against a real S3 server). |
| ✅ | Per-tenant disks: health |  | `StorageDisk::verify_all` and `tenants:storage:verify [--tenants a,b]` check every disk, exit 1 if one fails, and dispatch `StorageDiskFailed` for each failure (the hook for ReynoHUB's `StorageDiskDown` notification). Tested with a broken disk. Schedule the command yourself. |
| ⬜ | Per-tenant disks: DNS rebinding | P3 | A hostname can be re-pointed at a private address after validation; the check repeats on every build, which bounds the window to the cache TTL, but the resolved address is not pinned. |
| 🟡 | BroadcastChannelPrefix / BroadcastingConfig | P3 | `Tenancy::channel(name)` prefixes channels (`tenant.<id>.<name>`) and `Tenancy::is(id)` lets a channel handler check that the tenant in the name is the current one. The provider appends `identify_broadcast_auth` to the `web` group (on by default, `TENANCY_IDENTIFY_BROADCAST_AUTH`): it scopes `POST /broadcasting/auth`, which `routing.channels(..)` mounts outside any identification, to the tenant of the request host; a host that is no tenant's passes with no tenant, so tenant channels are refused. Tested through the real endpoint with sessions and CSRF. Per-tenant broadcast credentials are not built: the framework reads connections from config at boot, so they would need a parallel publisher and signer (see UPSTREAM.md). |
| ✅ | LogChannelBootstrapper |  | `TenancyConfig::tenant_log_dir` (`TENANCY_LOG_DIR`): the provider adds a `tracing` layer (`TenantLogLayer`, through `Registrar::logging`, which the framework documents as open to packages) that writes each line logged inside a tenant scope to `<dir>/<id>/<YYYY-MM-DD>.log` as a JSON object (`time`, `level`, `target`, `message`, `fields`, `tenant`). The application's own channels still get every line, and the framework already tags them with `tenant_id`. The layer ignores events with no application context (the database driver's threads emit them: reading the context there panicked and took the SQLite worker down, found by running it for real), refuses an id that is not a plain folder name, and never fails the work it logs for. Checked end to end with `examples/tenant_logs.rs`, since the test environment does not install the logger. No retention: the daily files are easy to rotate. |
| ⬜ | MailConfigBootstrapper | P3 | Not viable on laravel-rust 0.1.0: there is no SMTP transport (only Resend, SES, log and failover) and mailers are fixed at boot. Per-tenant credentials would need a custom `Transport`, registered once, that builds the provider client from the tenant's data at send time; and a queued email has to carry the tenant through the context. Not built. |
| 🟡 | RootUrlBootstrapper / UrlGeneratorBootstrapper | P3 | `Tenants::url(id, path)` builds a URL on the tenant's first domain for jobs, mail and commands (scheme and port from `tenant_url_scheme` / `tenant_url_port`; local paths only). Inside a request `laravel::url::*` already uses the request host. Not automatic: `laravel::url::to` in a queued job still uses `APP_URL`. |
| ⬜ | TenantConfigBootstrapper (+ Features/TenantConfig) | P3 | Rust config is typed and immutable after boot; needs a redesign (per-tenant values in the context). |
| ✅ | PostgresRLSBootstrapper (+ RLS/*) |  | Single-database tenancy on PostgreSQL: `TenancyConfig::rls = Some(RlsConfig{..})`. Each tenant connection logs in as an unprivileged role (no superuser, no BYPASSRLS, no CREATE) and opens with `set_config('tenancy.tenant_id', <id>, false)` through `ConnectionConfig::initialize`; policies on the tenant tables let through only that tenant's rows, and `current_setting` without a default makes a connection that never named a tenant fail instead of returning rows. No global model scopes needed: the database filters. `Tenants::create` makes no database and runs no migrations; `Tenants::delete` removes the tenant's rows children first (as the table owner, with the tenant spelled out). Tested against PostgreSQL 17 (16 tests: isolation, foreign-key tables, forged tenant ids, cross-tenant update/delete, no access to central tables, concurrent tenants on a shared pool, tables added later, boot validation) and mutated (19 of 20 caught; the 20th is equivalent). Limits: PostgreSQL only; one small pool per tenant in use (`rls.pool_size`), none is ever evicted; the setting is per session, so PgBouncer in transaction mode breaks it (per-transaction `set_config` is not built); `tenants:rls` must be re-run when a table is added. |
| ⛔ | Integrations/* |  | Specific to PHP packages (Fortify, Sanctum...). |

## Database

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | TenantDatabaseManagers: SQLite |  | Create/delete the file. Tested. |
| ✅ | TenantDatabaseManagers: MySQL (CREATE/DROP DATABASE) |  | Tested on MySQL 8.4 (Quay `tenancy-mysql`). Found a real bug: double quotes failed; backticks are used now. |
| ✅ | TenantDatabaseManagers: PostgreSQL (CREATE/DROP DATABASE) |  | Tested on PostgreSQL 17 (Quay `tenancy-postgres`). Finding: `DROP DATABASE` fails with *being accessed by other users* while the tenant's pool is open; `delete` closes the pool first and a test covers it. |
| ✅ | Deleting while other workers hold sessions |  | `TenancyConfig::force_drop_database` (PostgreSQL 13+) drops with `WITH (FORCE)`, which disconnects the other sessions. Off by default because it cuts off whatever they were doing. Without it the drop fails while a session is open, `delete` can be retried, and the retry succeeds once the session is gone. Tested against a real held session. |
| ✅ | Per-tenant database user (PermissionControlled managers) |  | `TenancyConfig::database_users` (MySQL and PostgreSQL): each tenant gets a role with rights on its database alone, generated by the package (`t` + 16 lowercase letters/digits, 40-character password), stored encrypted in the tenant data and put in `{user}`/`{password}` of `tenant_url_template`. Migrations and every query run as that role. Tested against both servers: a tenant's role cannot read another tenant's tables, cannot even connect to its database (PostgreSQL: CONNECT revoked from PUBLIC), cannot create databases or roles; the password is encrypted and hidden from `Debug`; the role is dropped with the tenant and after a failed creation; `Tenants::rotate_database_password` invalidates the old password. Not available with SQLite or schema mode. |
| ✅ | PostgreSQL schema-per-tenant (PostgreSQLSchemaManager) |  | `TenancyConfig::schema_per_tenant`: one database, one schema per tenant. Every pooled connection runs `SET search_path TO <schema>` on open, so a table that only exists in `public` (the central tables) is not reachable from a tenant by accident; `schema_extra_search_path` opts schemas in. Create, migrate, delete (`DROP SCHEMA ... CASCADE`), custom schema names and rollback after a failed migration are tested, including 24 concurrent queries across the pool. Refused up front on other databases. |
| 🟡 | DatabaseConfig (per-tenant db name/user/password) | P3 | Name: `NewTenant::database_name` (validated, unique). User and password: generated per tenant with `database_users`. A tenant-supplied URL, host or arbitrary credentials are deliberately not supported: an arbitrary URL in tenant data would let whoever edits it aim the server at any host or file. |
| ✅ | Concerns: HasDataColumn |  | `tenants.data` is a nullable JSON object. `Tenant::get::<T>(key)`, `Tenants::get/set/forget`, and `NewTenant::with(key, value)` at creation. `set` is a read-modify-write (last writer wins). `tenancy_db_name` and `maintenance_mode` are reserved: they have dedicated methods because changing them would repoint or stop a tenant. Struct fields are not auto-mapped to data keys the way PHP virtual attributes are. |
| ✅ | Concerns: HasDomains |  | `Tenants::domains(id)`, `add_domain(id, domain)` (normalised, typed `DomainOccupied`) and `remove_domain(domain)` (clears cached resolutions). Tested. |
| ✅ | Concerns: HasDatabase / HasInternalKeys |  | `Tenant::database_name()` (its own name or the prefix + id + suffix default), `Tenancy::database_credentials`, and reserved data keys (`tenancy_db_name`, `maintenance_mode`, the encrypted role) that the generic setters refuse, which is what the PHP internal keys are for. |
| ✅ | Concerns: EnsuresDomainIsNotOccupied |  | The `Domain` `creating`/`updating` hooks raise the typed `Error::DomainOccupied` (409), also for a rename onto another tenant's domain, and `create` rolls back. Tested. |
| ✅ | Domain uniqueness |  | Unique index + normalization: `ACME.test` and `acme.test` are the same domain. Tested on the 3 backends. |
| ✅ | Concerns: HasPending / pending tenants (+ Create/ClearPendingTenants commands) |  | `NewTenant::pending`, `Tenants::create_pending/pull_pending/pending_count/clear_pending`, commands `tenants:pending:create` and `tenants:pending:clear`. Pulling is one conditional `UPDATE`, so concurrent callers never share a tenant (6 callers, 3 tenants, tested); a pull that cannot attach its domains returns the tenant to the pool. Pending tenants are not served by identification (`TenantIsPending`, 404). |
| 🟡 | Concerns: MaintenanceMode (+ Up/Down, CheckTenantForMaintenanceMode) | P3 | `Tenants::down/up`, commands `tenants:down --retry` / `tenants:up`, and `check_tenant_for_maintenance_mode` (503, plain-text body, with a `Retry-After` header when `down` got seconds). `Tenants::down_with_secret` / `tenants:down --secret`: visiting any of the tenant's pages with `?tenancy_bypass=<secret>` sets a 12-hour cookie and redirects to the same path; only a SHA-256 of the secret is stored, a new `down` invalidates old cookies, and the cookie is per tenant. All tested. The secret is a query parameter, not `/<secret>` as in Laravel, because the middleware only runs on routes that exist. |

## Resolvers

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | DomainTenantResolver |  | `resolvers::by_domain`. Tested. |
| ✅ | Subdomain |  | `resolvers::by_subdomain`. Tested. |
| ✅ | PathTenantResolver |  | `resolvers::by_tenant_id` behind `initialize_by_path`; the route parameter name is `TenancyConfig::path_parameter` (default `tenant`). Handlers should read params by name, not as a positional tuple. Values that cannot be a tenant id are a 404. |
| ✅ | RequestDataTenantResolver (header / query) |  | `initialize_by_request_data`: header `X-Tenant` first, then query `tenant` (both configurable, either can be off). No identifier is a 400, an unknown one a 404. |
| ✅ | CachedTenantResolver |  | `TenancyConfig::resolver_cache_store` (any non-tenant store) caches domain->tenant and tenant-id lookups; hits cost no database query. Entries live under a generation counter, so any model change to a domain or tenant (and `Tenants::delete`) invalidates everything with one increment; `forget_cached_resolutions()` does it by hand after bulk writes. Misses are never cached. 8 tests. |

## Middleware

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | InitializeTenancyByDomain |  | Tested over HTTP. |
| ✅ | InitializeTenancyBySubdomain |  | Tested over HTTP. |
| ✅ | PreventAccessFromUnwantedDomains |  | `prevent_access_from_central_domains` (tenant routes) and `prevent_access_from_tenant_domains` (central routes). Tested. The per-route `RouteMode` enum and `CloneRoutesAsTenant` are still missing. |
| ✅ | InitializeTenancyByDomainOrSubdomain |  | `initialize_by_domain_or_subdomain`. Tested. |
| ✅ | InitializeTenancyByPath |  | `initialize_by_path`. Tested, including a renamed parameter and a route without it (500, not 404). |
| ✅ | InitializeTenancyByRequestData / ByOriginHeader |  | `initialize_by_request_data` and `initialize_by_origin_header` (the `Origin` host is resolved as a domain or subdomain). Tested. |
| ✅ | IdentificationMiddleware (customizable onFail) |  | `TenancyConfig::on_identification_failure`: a `fn(&Request, Error) -> Result<Response>`. Only identification failures reach it; misconfiguration and database errors still fail normally. Tested. |
| ✅ | ScopeSessions |  | `scope_sessions` stamps a session with the first tenant that uses it and answers 403 on any other (`SessionBelongsToAnotherTenant`). Central context and routes without a session pass through. Attach it inside an identification middleware on `web` routes. Tested. |
| ⬜ | Enums Context / RouteMode, DealsWithRouteContexts, CloneRoutesAsTenant | P3 |  |

## Jobs

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | CreateDatabase / MigrateDatabase / SeedDatabase pipeline (queued) |  | `NewTenant::queued()`: `Tenants::create_with` writes the row and the domains and returns; one queued job (`ProvisionTenant`, `tries = 1`) makes the database, runs the migrations and the seeder, links storage, and then lets the tenant be served and dispatches `TenantCreated`. Meanwhile the tenant answers 503 on its domains and by id (`Error::TenantIsProvisioning`), and bulk helpers and `tenants:migrate` skip it. A failing step deletes the tenant again and dispatches `TenantProvisioningFailed`. Running the job twice, or for a deleted tenant, does nothing. A domain that is taken, or a queue that cannot take the job, is refused at the call with nothing left behind. With the `sync` queue it is simply immediate. `tenants:create --queue`. Tested with a real worker. `queued` cannot be combined with `pending`. |
| 🟡 | DeleteDatabase / DeleteDomains as queued jobs | P3 | Deletion is still done in line by `Tenants::delete`, with its `Deleting*`/`*Deleted` events. A queued delete is not built. |
| ✅ | SeedDatabase |  | `Tenants::seed(id, name)` runs an application seeder inside the tenant scope (a seeder that finds itself outside one can tell); `TenancyConfig::tenant_seeder` and `seed_on_create`; emits `DatabaseSeeded`. Package providers cannot add seeders (framework limit), so the tenant seeders are the application's own, registered with `with_seeders`. |
| ✅ | DeleteTenantStorage |  | `Tenants::delete` removes `tenants/<id>/` on `TenancyConfig::storage_disk` (env `TENANCY_STORAGE_DISK`); a no-op when it is unset. Tested: removes only that tenant. |
| ✅ | Storage: CreateStorageSymlinks / RemoveStorageSymlinks |  | `StorageLinks::link / unlink`, run by `Tenants::create` and `delete` when `tenant_link_dir` is set: `<dir>/<id>` points at `<local disk>/tenants/<id>/<tenant_link_subdir>` (default `public`), so only that folder is exposed. The disk must be local. A real file or folder where the link goes is never replaced or removed, and does not stop a delete. |

## Commands

| | PHP | Prio | Notes |
|---|---|---|---|
| 🟡 | tenants:migrate | P3 | `--tenants a,b`, `--seed` and `--pretend` (lists the migrations that would run on each tenant and changes nothing; tested). Not ported, with no equivalent: `--step` (the framework's migrator has no batch option), `--force` (nothing asks for confirmation), `--path` (migrations are compiled in) and parallel chunks. |
| ✅ | tenants:list |  | Id, domains and a `(pending)` marker. Tested. |
| 🟡 | tenancy:install | P3 | Only prints the steps; PHP publishes config, routes and providers. |
| ✅ | tenants:create (does not exist in PHP) |  | Extra in the port; the id is optional and falls back to the id generator. Also `tenants:pending:create`, `tenants:pending:clear`, `tenants:down`, `tenants:up`. Tested. |
| ⬜ | tenants:run (run any command per tenant) | P3 | Blocked by the framework: `Application::run_command` is `pub(crate)`, so a command cannot be invoked by name from code. Possible route: re-exec the current binary per tenant with an environment variable that makes the child a single-tenant process (default connection set at boot). Until then, write a command that loops with `Tenants::run_for_all`. |
| ✅ | TenantAwareCommand / HasTenantOptions |  | `TenantsOption` (`--tenants a,b`, flattened with `#[command(flatten)]`) and `TenantsOption::run_each(|tenant| ..)`, which runs the work inside each selected tenant and stops at the first error; an unknown id is an error. It is a helper, not a wrapper: PHP can make an existing command tenant-aware, a Rust command has to call it. |
| ✅ | tenants:seed |  | `tenants:seed --tenants a,b --seeder name`. Tested. |
| ✅ | tenants:migrate-fresh |  | Drops and recreates each tenant's database, then migrates (`--seed` optional). Destructive, so it refuses to run without `--force`. Row, domains, data and files are kept. Server backends only for the "data really goes away" check: SQLite test connections roll back on close anyway. |
| ⬜ | tenants:rollback (+ DatabaseRolledBack event) | P3 | Waiting for framework support: Laravel Rust migrations are forward-only today, but this is expected soon. When it lands: a command that iterates tenants and reuses the `Migrator` rollback. |
| ⛔ | tenants:dump / tinker / MigrateFreshOverride |  | No direct equivalent, or not applicable. |
| ✅ | tenants:link (storage symlinks) |  | `tenants:link [--tenants a,b] [--remove]`. Idempotent; repoints a link that points elsewhere. |
| ✅ | PurgeImpersonationTokens |  | `tenants:impersonation:purge`. |
| ✅ | tenants:rls (CreateUserWithRLSPolicies) |  | Creates or updates the role and the policies in one transaction, idempotent, `--pretend` lists the plan. Tables with the tenant column get a `DEFAULT current_setting(..)`; the others follow the shortest foreign-key path (single-column keys, cycles left out). The package's own tables and `migrations` are never exposed; `rls.exclude` adds more. Not ported: the `no-rls`/`rls` column comments of PHP's `TableRLSManager`, and composite foreign keys. |

## Features

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | UserImpersonation |  | `Impersonation::create_token / consume / purge_expired` and `tenants:impersonation:purge`. Tokens are random (40 chars), stored only as a SHA-256 hash, bound to one tenant, valid for `impersonation_ttl` (60 s) and redeemable exactly once even under concurrent requests (one conditional delete). A wrong tenant or an unknown token is the same 403. Redirect targets must be local paths. The login itself stays in your handler (`auth.login(&user)`), because only the app knows its user model; the module docs show the handler. Tested, including over HTTP. |
| ✅ | CrossDomainRedirect |  | `redirect_to_domain(&request, domain, path)` / `url_on_domain`: keeps scheme and port, and only targets a central domain or a registered tenant domain with a local path, so it is not an open redirect. Tested. |
| ✅ | TenantAssetController |  | `tenant_asset` serves a tenant's files over HTTP from the disk it configured for `TenancyConfig::asset_purpose` (default `public`), streamed with their content type. Mount it behind an identification middleware: `route.get("/tenancy/assets/{*path}", tenant_asset)`. Paths are confined like every `TenantDisk` call, hidden files and directories are never served, and without a tenant it answers 404 rather than exposing the central disk (a mutation test proved that case). `TenantDisk::response` / `download` are available for your own handlers. 8 tests. |
| ⬜ | ViteBundler | P3 | Per-tenant asset URLs for Vite builds; `laravel-vite-rust` exists. |
| ✅ | DisallowSqliteAttach |  | PHP uses SQLite's authorizer. sqlx has none, but the framework's `db::manager().before_executing` sees the SQL of every query and can veto it: an `ATTACH` on a tenant connection is refused with `Error::SqliteAttachRefused` (403). A small lexer finds an `ATTACH` at the start of any statement, through comments, quotes and `;` tricks (unit-tested, no false positives on strings or names such as `attachments`). Central connection untouched; `disallow_sqlite_attach` / `TENANCY_DISALLOW_SQLITE_ATTACH` turns it off. Limit: native sqlx queries bypass the hook. Found in the notes of `laravel-rust-tenancy`. |
| ✅ | Boot check for database-backed drivers |  | Inside `Tenancy::run` the default connection is the tenant's, so a `database` session driver, a `database` queue (and its batches) or a `database` cache store with no connection of its own would write to the tenant database. Seen for real: a job dispatched in a tenant went to `jobs` of `tenant_acme`. The provider refuses to boot until each is pinned (`SESSION_CONNECTION`, `DB_QUEUE_CONNECTION`, `queue.batches.connection`, `DB_CACHE_CONNECTION`), following failover stores; the message lists every problem. `check_driver_connections` / `TENANCY_CHECK_DRIVER_CONNECTIONS` turns it off. Feature flags and workflows (database stores) are not checked. |
| 🟡 | TrustHosts in production | P3 | In production the framework trusts only the `APP_URL` host and its subdomains, so a tenant on its own domain gets a 400 unless the application calls `middleware.trust_hosts([...])`. Documented in the README; the package cannot do it because the list of domains lives in the database. |
| ⛔ | TelescopeTags |  | Laravel Rust has no Telescope. |

## Resource syncing

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | ResourceSyncing / Syncable / SyncMaster / listeners |  | `ResourceSync::<Central, Tenant>::new().columns([..]).creation_columns([..]).tenant_default(..).central_default(..).register(app)`. Central change → every attached tenant; tenant change → central, the tenant is mapped, and the other tenants follow; central delete → every copy and mapping; tenant delete → only its mapping. Writes go through the query builder, so a sync never raises a model event and cannot loop (tested). One broken tenant does not stop the rest (all are tried, the first error is returned). The description is checked against both models at boot. Mapping table `tenant_resources` (migration 000006). The columns are copied by name from `Model::META`, so no per-model code is needed. |
| ✅ | attach / detach (CentralResourceAttachedToTenant, DetachedFromTenant) |  | `ResourceSync::attach(&central, tenant_id)` makes or refreshes the copy and the mapping (rolled back if the copy fails); `detach` deletes both; `tenants_of`. Events `ResourceAttached`, `ResourceDetached`, and `ResourceSynced` (SyncedResourceSavedInForeignDatabase). |
| ✅ | DeleteAllTenantMappings |  | `Tenants::delete` removes the tenant's rows from `tenant_resources` (tested). |
| 🟡 | Global id generation (generateGlobalIdentifierKey) | P3 | `generate_global_id()` uses `id_generator` (UUIDv7 when none is set). It is not automatic: call it where you create the model. A row saved with an empty global id is refused with a clear message. |
| 🟡 | Writes that bypass model events | P3 | Bulk writes (`query().update(..)`, `insert`, `upsert`) dispatch no model events in the framework, so they are not synced. Same limit in PHP for `DB::table()` writes. |
| ⬜ | Soft deletes (SyncMasterRestored, forceDelete, RestoreResourcesInTenants) | P3 | `#[model]` has no soft deletes in 0.1.0. When it does: a restore event for the central model and the `force` flag on delete. |
| ⬜ | Queued sync listeners | P3 | PHP can queue the listeners. Here the sync runs inline, inside the write that caused it, so a failure reaches the writer. |
| ⛔ | TenantPivot / TenantMorphPivot / PivotWithCentralResource |  | Replaced by design: attaching is the explicit `attach`/`detach`, since there is no Eloquent pivot with hooks to listen to. |
| ⛔ | shouldSync() / $scopeGetModelQuery |  | The column list decides what syncs (an update touching none of them is skipped). A per-row `shouldSync` and a scoped lookup need global scopes, which the framework lacks. |

## Events

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | TenancyInitialized / TenancyEnded / TenantCreated / TenantDeleted |  | Dispatched by `Tenancy::run`/`run_for` and `Tenants::*`. The tenancy events carry the tenant id (the scope can start from an id alone). |
| ✅ | Lifecycle events |  | `CreatingTenant`, `TenantCreated`, `CreatingDatabase`, `DatabaseCreated`, `MigratingDatabase`, `DatabaseMigrated(id, ran)`, `DatabaseSeeded`, `DeletingTenant`, `DeletingDatabase`, `DatabaseDeleted`, `TenantDeleted`, `PendingTenantCreated`, `PendingTenantPulled`, `TenantMaintenanceModeEnabled/Disabled`, `TenancyInitialized/Ended`. Dispatched in order; a listener that fails stops the step and `create` rolls back (tested). `Domain*`, `Saved*` and `Updated*` events are the framework's own `Created<M>`, `Updated<M>` and `Deleted<M>` on `Tenant` and `Domain`; `RollingBackDatabase`/`DatabaseRolledBack` wait for `tenants:rollback`. |
| ✅ | Listeners (BootstrapTenancy, RevertToCentralContext, UseTenantConnection...) |  | Not needed: the scope does that work. |

## Errors

| | PHP | Prio | Notes |
|---|---|---|---|
| 🟡 | Typed exceptions | P3 | `Error` derives `Status`, so every variant answers with its own HTTP status. Identification: `TenantNotFoundOnDomain`, `NotASubdomain`, `TenantNotFound`, `MissingTenantIdentifier`(400), `CentralDomain`, `NotACentralDomain`, `RouteIsMissingTenantParameter`(500). Missing: `TenancyNotInitialized` and `TenantIsPending`. |

## Project

| | PHP | Prio | Notes |
|---|---|---|---|
| ✅ | Test suite on 3 backends (SQLite, MySQL 8.4, PostgreSQL 17) + S3 |  | `TENANCY_TEST_DB=mysql|postgres`; Quay `tenancy-mysql` (33081), `tenancy-postgres` (33082) and `tenancy-s3` (33083, an in-memory S3 server plus a sidecar that creates two buckets), all from `docker-compose.yml`. The S3 tests need `--features s3`. |
| ✅ | git init + LICENSE.md (MIT, crediting archtechx/tenancy) |  | Repository on `main` with the initial commit. The copyright holder is a placeholder (`tenancy-rust contributors`). |
| ⛔ | CI on GitHub Actions |  | Dropped by project decision: tests run locally against Quay (`tenancy-mysql`, `tenancy-postgres`). |
| 🟡 | Framework docs `main` are ahead of laravel-rust 0.1.0 | P3 | Examples that do not compile on 0.1.0: `laravel::exceptions::Status` is `laravel::errors::Status`, `request.query(name)` does not exist (only the typed `query::<T>()`). Always check the registry source of the pinned version, not just the docs. |
| ✅ | Language |  | Everything in the repository (code, comments, messages, docs) is in English. |
| ✅ | Doctest in lib.rs |  | Compiles (`no_run`). The examples in `cache` and `impersonation` stay illustrative because they need an application's user model. |
| 🟡 | Re-export `Migrator` in laravel-rust | P2 | We depend on the internal crate `laravel-rust-database =0.1.0` today. Ask upstream for the re-export. |
| 🟡 | Pin `laravel-rust =0.1.0` (required by spatie-laravel-package-tools) | P2 | The framework is at 0.1.4 and every release of spatie-laravel-package-tools (0.1.0 to 0.1.2) pins `=0.1.0`. **Checked: the whole suite (243 tests, SQLite, MySQL and PostgreSQL) passes unchanged on 0.1.4** once the pin in spatie's `Cargo.toml` is loosened; `scripts/try-framework.sh 0.1.4` repeats the check in a temporary copy. So the only blocker is that pin: the package cannot be published against 0.1.4 until spatie-laravel-package-tools releases a version that allows it (request drafted in UPSTREAM.md, not posted). |
| 🟡 | Debug test stack (`RUST_MIN_STACK`) | P3 | With the PostgreSQL driver, laravel-rust's debug futures overflow the 2 MiB test thread. `.cargo/config.toml` sets 8 MiB; users of the package may hit the same in their own tests. |
| 🟡 | `refresh_database()` does not work with DDL on MySQL | P3 | It keeps one transaction per connection and MySQL commits it on DDL (tenant migrations failed with *unexpected connection status*). On MySQL/PostgreSQL the tests create their own central database and skip refresh. Worth reporting to the framework. |
| 🟡 | Mandatory `central` connection by name | P3 | Limitation of `#[model(connection = "...")]`: it only accepts literals. |
