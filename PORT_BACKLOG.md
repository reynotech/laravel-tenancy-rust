# Port backlog: archtechx/tenancy → tenancy-rust

Fuente: árbol `src/` de [archtechx/tenancy](https://github.com/archtechx/tenancy). Este archivo se actualiza con cada cambio del port.

**Leyenda:** ✅ hecho y probado · 🟡 parcial o escrito sin probar · ⬜ pendiente · ⛔ no se porta (con razón)

**Resumen (84 entradas):** ✅ 20 · 🟡 16 · ⬜ 44 · ⛔ 4

Tests: 21 de integración, 32 de integración (aislamiento, scopes anidados, rollback, borrado con sesiones abiertas, ids peligrosos, dominios, HTTP, queue, comandos), corridos en SQLite, MySQL 8.4 y PostgreSQL 17.

## Prioridad siguiente (P1)

- ⬜ **Contracts: TenancyBootstrapper / Feature** (Núcleo): Hoy el bootstrapper de DB está fijo en `run`. Hace falta un trait de extensión para cache, filesystem, etc.
- 🟡 **QueueTenancyBootstrapper** (Bootstrappers): `Tenancy::resume` + job middleware `tenant_scoped`; el context viaja en el dispatch (lo hace el framework). Probado con dispatch sync y con `resume`; **no** probado con un worker real. Cada job debe declarar el middleware.
- ⬜ **CacheTenancyBootstrapper / CacheTagsBootstrapper / DatabaseCacheBootstrapper** (Bootstrappers): Bloqueado por investigación: el prefijo de cache se fija en config al arrancar. Posible camino: stores nombrados por tenant o wrapper de keys.
- ⬜ **FilesystemTenancyBootstrapper** (Bootstrappers): Los discos se registran en config; investigar `add_disk` en runtime o wrapper con prefijo de ruta.

## Núcleo

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | Tenancy::initialize() / end() |  | `Tenancy::run(&tenant, fut)`: scope por future, restaura el tenant anterior. Sin estado global a propósito. Tests: aislamiento, anidado. |
| ✅ | tenancy()->central(fn) |  | `Tenancy::central(fut)`. Test: escape dentro de un tenant. |
| 🟡 | tenant() / tenant('id') / tenancy()->initialized | P3 | `Tenancy::tenant_id()`, `tenant()`, `initialized()`. Faltan atajos tipo `tenant('key')`. |
| ✅ | TenancyServiceProvider |  | `service_provider()` con spatie-laravel-package-tools (config, migraciones, comandos, install, boot-check). |
| ⬜ | tenancy()->runForMultiple() | P2 | Iterar tenants con scope; base para `tenants:run`. |
| ⬜ | Contracts: TenancyBootstrapper / Feature | P1 | Hoy el bootstrapper de DB está fijo en `run`. Hace falta un trait de extensión para cache, filesystem, etc. |
| ⬜ | Contracts: TenantResolver / UniqueIdentifierGenerator | P2 | Los resolvers son funciones sueltas. |
| 🟡 | Contracts: Tenant / Domain / SingleDomainTenant | P2 | Modelos concretos `Tenant` y `Domain`; no hay forma de extenderlos con columnas propias. |

## Bootstrappers

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | DatabaseTenancyBootstrapper |  | `db::using_connection` + `add_connection` en runtime. Probado en SQLite. |
| 🟡 | QueueTenancyBootstrapper | P1 | `Tenancy::resume` + job middleware `tenant_scoped`; el context viaja en el dispatch (lo hace el framework). Probado con dispatch sync y con `resume`; **no** probado con un worker real. Cada job debe declarar el middleware. |
| ⬜ | PersistentQueueTenancyBootstrapper | P3 | Mantener el tenant entre jobs de un mismo worker. |
| ⬜ | CacheTenancyBootstrapper / CacheTagsBootstrapper / DatabaseCacheBootstrapper | P1 | Bloqueado por investigación: el prefijo de cache se fija en config al arrancar. Posible camino: stores nombrados por tenant o wrapper de keys. |
| ⬜ | FilesystemTenancyBootstrapper | P1 | Los discos se registran en config; investigar `add_disk` en runtime o wrapper con prefijo de ruta. |
| ⬜ | RedisTenancyBootstrapper | P3 | Prefijo de keys por tenant. |
| ⬜ | DatabaseSessionBootstrapper | P3 | Sesiones en la base del tenant. |
| ⬜ | BroadcastChannelPrefix / BroadcastingConfig | P3 | Depende del módulo broadcasting. |
| 🟡 | LogChannelBootstrapper | P3 | `context::add("tenant_id")` ya etiqueta cada línea de log; falta canal/archivo por tenant. |
| ⬜ | MailConfigBootstrapper | P3 | Config SMTP por tenant. |
| ⬜ | RootUrlBootstrapper / UrlGeneratorBootstrapper (+ Overrides/TenancyUrlGenerator) | P2 | `laravel::url::*` lee del context; ver si se puede sobreescribir el host por tenant. |
| ⬜ | TenantConfigBootstrapper (+ Features/TenantConfig) | P3 | La config de Rust es tipada e inmutable tras el arranque; hay que rediseñar (valores por tenant en el context). |
| ⬜ | PostgresRLSBootstrapper (+ RLS/*) | P3 | Alternativa a multi-database; después de single-database. |
| ⛔ | Integrations/* |  | Específicos de paquetes PHP (Fortify, Sanctum...). |

## Base de datos

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | TenantDatabaseManagers: SQLite |  | Crear/borrar archivo. Probado. |
| ✅ | TenantDatabaseManagers: MySQL (CREATE/DROP DATABASE) |  | Probado en MySQL 8.4 (Quay `tenancy-mysql`). Encontró un bug real: las comillas dobles fallaban; ahora se usan backticks. |
| ✅ | TenantDatabaseManagers: PostgreSQL (CREATE/DROP DATABASE) |  | Probado en PostgreSQL 17 (Quay `tenancy-postgres`). Hallazgo: `DROP DATABASE` falla con *being accessed by other users* si el pool del tenant sigue abierto; `delete` cierra el pool antes y hay un test que lo cubre. |
| ⬜ | Borrado con sesiones de otros workers | P2 | `delete` solo cierra el pool de este proceso. Sesiones de otros procesos pueden bloquear el `DROP` en Postgres; evaluar `DROP DATABASE ... WITH (FORCE)` (PG 13+) detrás de una opción. |
| ⬜ | Managers con usuario por tenant (PermissionControlled) / schema por tenant | P3 |  |
| 🟡 | DatabaseConfig (db name/usuario/password por tenant) | P2 | Solo prefix, suffix y plantilla de URL global; faltan overrides por tenant. |
| ⬜ | TenantScope / ParentModelScope / BelongsToTenant (single-database) | P2 | Es el modo de tenancy que falta. Depende de si `#[model]` soporta scopes globales. |
| 🟡 | Concerns: CentralConnection / TenantConnection | P3 | `#[model(connection = "central")]` ya existe; falta un equivalente para modelos de tenant. |
| ⬜ | Concerns: HasDomains / HasDatabase / HasDataColumn / HasInternalKeys | P2 | `HasDataColumn` (columna `data` JSON, atributos virtuales) es lo más usado. |
| ⬜ | Concerns: GeneratesIds + UniqueIdentifierGenerators (UUID, UUIDv7, ULID, hex, int, string) | P2 | Hoy el id lo pasa quien llama. |
| ✅ | Concerns: ConvertsDomainsToLowercase |  | Hooks de modelo `creating`/`updating` en `Domain` + `normalize_domain` (minúsculas, trim, sin punto final); el host de la request y `central_domains` también se normalizan. `insert`/updates masivos se saltan los hooks (documentado). 9 tests. |
| 🟡 | Concerns: EnsuresDomainIsNotOccupied | P2 | Un dominio duplicado (también por mayúsculas) falla y `create` hace rollback, probado; falta la excepción tipada `DomainOccupiedByOtherTenant` (hoy es el error de la base). |
| ⬜ | Concerns: HasPending / pending tenants (+ comandos Create/ClearPendingTenants) | P3 | Pool de tenants pre-creados. |
| ⬜ | Concerns: MaintenanceMode (+ Up/Down, CheckTenantForMaintenanceMode) | P3 |  |
| ✅ | Domain: unicidad |  | Índice único + normalización: `ACME.test` y `acme.test` son el mismo dominio. Probado en los 3 backends. |

## Resolvers

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | DomainTenantResolver |  | `resolvers::by_domain`. Probado. |
| ✅ | Subdominio |  | `resolvers::by_subdomain`. Probado. |
| ⬜ | PathTenantResolver | P2 | `/{tenant}/...`; hace falta un extractor de parámetro de ruta. |
| ⬜ | RequestDataTenantResolver (header / query) | P2 |  |
| ⬜ | CachedTenantResolver | P2 | Hoy cada request hace 2 queries centrales. Depende del cache. |

## Middleware

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | InitializeTenancyByDomain |  | Probado por HTTP. |
| ✅ | InitializeTenancyBySubdomain |  | Probado por HTTP. |
| ✅ | PreventAccessFromUnwantedDomains (solo lado central) |  | `prevent_access_from_central_domains`. Probado. Falta el modo contrario (RouteMode). |
| ⬜ | InitializeTenancyByDomainOrSubdomain | P2 |  |
| ⬜ | InitializeTenancyByPath | P2 |  |
| ⬜ | InitializeTenancyByRequestData / ByOriginHeader | P2 |  |
| ⬜ | IdentificationMiddleware (onFail personalizable) | P2 | Hoy falla siempre con 404. |
| ⬜ | ScopeSessions | P3 |  |
| ⬜ | Enums Context / RouteMode, DealsWithRouteContexts, CloneRoutesAsTenant | P3 |  |

## Jobs

| | PHP | Prio | Notas |
|---|---|---|---|
| 🟡 | CreateDatabase / MigrateDatabase / DeleteDatabase / DeleteDomains | P2 | Existen como pasos inline en `Tenants::create/delete`, con rollback. PHP los encola en un pipeline; falta la versión en cola y los hooks por evento. |
| ⬜ | SeedDatabase | P2 | Usar la API de seeders del framework dentro del scope. |
| ⬜ | Storage: CreateStorageSymlinks / RemoveStorageSymlinks / DeleteTenantStorage | P3 | Depende de filesystem. |

## Comandos

| | PHP | Prio | Notas |
|---|---|---|---|
| 🟡 | tenants:migrate | P2 | Escrito y probado con `--tenants`. Faltan `--pretend`, `--force`, `--step` y los chunks en paralelo. |
| ✅ | tenants:list |  | Probado. |
| 🟡 | tenancy:install | P3 | Solo imprime los pasos; el PHP publica config, rutas y providers. |
| ✅ | tenants:create (no existe en PHP) |  | Extra del port. Probado. |
| ⬜ | tenants:run (ejecutar cualquier comando por tenant) + TenantAwareCommand | P2 | Hace falta poder invocar un comando de consola desde código. |
| ⬜ | tenants:seed | P2 |  |
| ⬜ | tenants:migrate-fresh | P3 | El framework tiene `migrate:fresh`. |
| ⬜ | tenants:rollback (+ evento DatabaseRolledBack) | P3 | Pendiente de que el framework lo soporte: hoy las migraciones de Laravel Rust son forward-only, pero se espera pronto. Cuando llegue: comando que itere tenants y reutilice el rollback del `Migrator`. |
| ⛔ | tenants:dump / tinker / MigrateFreshOverride |  | No hay equivalente directo o no aplica. |
| ⬜ | tenants:link (symlinks de storage) | P3 |  |
| ⬜ | PurgeImpersonationTokens / CreateUserWithRLSPolicies | P3 | Dependen de impersonation y RLS. |

## Features

| | PHP | Prio | Notas |
|---|---|---|---|
| ⬜ | UserImpersonation | P3 |  |
| ⬜ | CrossDomainRedirect | P3 |  |
| ⬜ | ViteBundler / TenantAssetController | P3 | Existe `laravel-vite-rust`. |
| ⬜ | DisallowSqliteAttach | P2 | **Bloqueado por el framework.** PHP usa el authorizer de SQLite (deniega `SQLITE_ATTACH`). Aquí: sqlx no tiene API de authorizer, el pool del framework usa `after_connect` internamente pero no lo expone, y `ConnectionConfig::initialize(sql)` no alcanza (no hay PRAGMA que bloquee `ATTACH`). Pedir upstream un hook de conexión. Mitigación actual, probada: ids restringidos a `[A-Za-z0-9_-]` (sin path traversal) y `query!` exige SQL literal; el SQL dinámico requiere `AssertSqlSafe`. |
| ⛔ | TelescopeTags |  | No existe Telescope en Laravel Rust. |

## Resource syncing

| | PHP | Prio | Notas |
|---|---|---|---|
| ⬜ | Syncable / SyncMaster / pivots / eventos | P3 | Módulo completo, sin empezar. |

## Eventos

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | TenancyInitialized / TenancyEnded / TenantCreated / TenantDeleted |  | Disparados por `Tenancy::run` y `Tenants::*`. |
| ⬜ | Resto (~40): Bootstrapping/Bootstrapped, Creating*/Saved*/Updating* de Tenant y Domain, Database*, Pending*, Maintenance*, Storage* | P2 | Los de Domain y los `*ing` son los que más se usan para hooks. |
| ✅ | Listeners (BootstrapTenancy, RevertToCentralContext, UseTenantConnection...) |  | Innecesarios: el scope hace ese trabajo. |

## Errores

| | PHP | Prio | Notas |
|---|---|---|---|
| 🟡 | Excepciones tipadas (TenantCouldNotBeIdentified*, TenancyNotInitialized, TenantIsPending, DomainOccupied...) | P2 | Solo `Error::InvalidId` y `TenantExists`; las demás fallas son un 404 genérico. |

## Proyecto

| | PHP | Prio | Notas |
|---|---|---|---|
| ✅ | Suite en 3 backends (SQLite, MySQL 8.4, PostgreSQL 17) |  | `TENANCY_TEST_DB=mysql|postgres`; Quay `tenancy-mysql` (33081) y `tenancy-postgres` (33082), `docker-compose.yml`. |
| 🟡 | Stack de tests en debug (`RUST_MIN_STACK`) | P3 | Con el driver de Postgres, los futures de laravel-rust en debug desbordan los 2 MiB del hilo de test. `.cargo/config.toml` fija 8 MiB; los usuarios del paquete podrían toparse con lo mismo en sus tests. |
| 🟡 | `refresh_database()` no sirve con DDL en MySQL | P3 | Mantiene una transacción por conexión y MySQL la confirma al hacer DDL (migraciones de tenant fallaban con *unexpected connection status*). En MySQL los tests crean su base central y no usan refresh. Vale reportarlo al framework. |
| ✅ | git init + LICENSE.md (MIT, con el crédito a archtechx/tenancy) |  | Repo inicializado en `main`, sin commits todavía. El titular del copyright es un placeholder (`tenancy-rust contributors`). |
| ⛔ | CI en GitHub Actions |  | Descartado por decisión del proyecto: las pruebas se corren en local contra Quay (`tenancy-mysql`, `tenancy-postgres`). |
| ⬜ | Doctest de lib.rs (hoy `ignore`) | P2 |  |
| 🟡 | Re-export de `Migrator` en laravel-rust | P2 | Hoy dependemos del crate interno `laravel-rust-database =0.1.0`. Pedir el re-export upstream. |
| 🟡 | Pin `laravel-rust =0.1.0` (exigido por spatie-laravel-package-tools 0.1.1) | P3 | El framework ya va en 0.1.3. |
| 🟡 | Conexión `central` obligatoria por nombre | P3 | Limitación de `#[model(connection = "...")]`: solo acepta literales. |
