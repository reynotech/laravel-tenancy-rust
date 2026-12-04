#![allow(dead_code)]
//! Shared application setup, for three backends picked with `TENANCY_TEST_DB`:
//!
//! - unset / `sqlite`: in-memory `central` database plus one SQLite file per tenant.
//! - `mysql`: Quay service `tenancy-mysql`.    `TENANCY_TEST_DB=mysql    cargo test --features sqlite,mysql`
//! - `postgres`: Quay service `tenancy-postgres`. `TENANCY_TEST_DB=postgres cargo test --features sqlite,postgres`
//!
//! Server backends share one server across parallel tests, so every application gets its own
//! central database and its own tenant database names.

use laravel::config::database::{ConnectionConfig, Database};
use laravel::db::Migrations;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};
use tenancy::{CENTRAL_CONNECTION, TenancyConfig};

static CLEANED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Admin connection to the server (no database of its own), used to create central databases.
const SERVER_CONNECTION: &str = "test_server";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Sqlite,
    Mysql,
    Postgres,
}

pub fn backend() -> Backend {
    match std::env::var("TENANCY_TEST_DB").as_deref() {
        Ok("mysql") => Backend::Mysql,
        Ok("postgres") => Backend::Postgres,
        _ => Backend::Sqlite,
    }
}

impl Backend {
    /// URL of the server, with a database that always exists.
    fn server_url(self) -> &'static str {
        match self {
            Backend::Mysql => "mysql://root:secret@127.0.0.1:33081",
            Backend::Postgres => "postgres://postgres:secret@127.0.0.1:33082/postgres",
            Backend::Sqlite => unreachable!("SQLite has no server"),
        }
    }

    /// URL of one database on the server.
    fn url_for(self, database: &str) -> String {
        match self {
            Backend::Mysql => format!("mysql://root:secret@127.0.0.1:33081/{database}"),
            Backend::Postgres => format!("postgres://postgres:secret@127.0.0.1:33082/{database}"),
            Backend::Sqlite => unreachable!("SQLite has no server"),
        }
    }

    fn quote(self, name: &str) -> String {
        match self {
            Backend::Mysql => format!("`{name}`"),
            _ => format!("\"{name}\""),
        }
    }

    /// Names of the databases that earlier runs of this suite left on the server.
    fn list_test_databases(self) -> &'static str {
        match self {
            Backend::Mysql => {
                "SELECT schema_name AS name FROM information_schema.schemata WHERE schema_name REGEXP '^(c?t|custom_)[0-9]+_[0-9]+'"
            }
            _ => {
                "SELECT datname AS name FROM pg_database WHERE datname ~ '^(c?t|custom_)[0-9]+_[0-9]+'"
            }
        }
    }
}

/// URL of the central database of the application whose generated prefix is `prefix`.
pub fn central_url(prefix: &str) -> String {
    backend().url_for(&central_database(prefix))
}

fn central_database(prefix: &str) -> String {
    format!("c{prefix}")
}

pub fn builder(tenant_migrations: Migrations) -> ApplicationBuilder {
    let backend = backend();
    let unique = format!(
        "{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let (central, template, prefix) = if backend == Backend::Sqlite {
        let dir = std::env::temp_dir().join(format!("laravel-tenancy-{unique}"));
        std::fs::create_dir_all(&dir).unwrap();
        (
            ConnectionConfig::new("sqlite::memory:").max_connections(1),
            format!("sqlite://{}/{{database}}.sqlite?mode=rwc", dir.display()),
            "tenant".to_owned(),
        )
    } else {
        // `prepare` creates the central database.
        let prefix = format!("t{unique}_");
        (
            ConnectionConfig::new(backend.url_for(&central_database(&prefix))),
            backend.url_for("{database}"),
            prefix,
        )
    };

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DB_CONNECTION", CENTRAL_CONNECTION)
        .with_providers(|providers| {
            providers.add(tenancy::service_provider());
        })
        .with_config(move |config, _| {
            let database = config.section_mut::<Database>();
            database.add_connection(CENTRAL_CONNECTION, central.clone());
            if backend != Backend::Sqlite {
                database.add_connection(
                    SERVER_CONNECTION,
                    ConnectionConfig::new(backend.server_url()),
                );
            }
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.database_prefix = prefix.clone();
            tenancy.central_domains = vec!["central.test".into()];
            tenancy.tenant_url_template = template.clone();
            tenancy.tenant_migrations = tenant_migrations.clone();
        })
}

/// Tenants with a `notes` table.
pub fn with_notes() -> ApplicationBuilder {
    finish(builder(tests_tenant_migrations()))
}

/// Tenants and the central database both have a `members` table, for resource syncing.
/// `register` runs in a provider of the test application, where the sync is set up.
pub fn with_resources(register: fn(&mut laravel::container::Registrar)) -> ApplicationBuilder {
    finish(
        builder(tests_resource_tenant_migrations()).with_providers(move |providers| {
            providers.add(
                spatie_package_tools::Package::new("tenancy-tests")
                    .migrations(tests_resource_central_migrations())
                    .register(register),
            );
        }),
    )
}

/// A real database queue: the `jobs` table lives in the central database, and the queue is pinned
/// to it, as the boot check demands. Pass `pinned = false` to leave the queue unpinned.
pub fn with_database_queue(pinned: bool) -> ApplicationBuilder {
    database_queue(with_notes(), pinned, true)
}

/// [`with_resources`] with a real database queue, for resources that sync through jobs.
pub fn with_resources_and_queue(
    register: fn(&mut laravel::container::Registrar),
) -> ApplicationBuilder {
    database_queue(with_resources(register), true, true)
}

/// [`with_rls`] with a real database queue.
pub fn with_rls_and_queue() -> ApplicationBuilder {
    database_queue(with_rls(), true, true)
}

/// [`with_database_queue`] over tenants whose migration always fails.
pub fn with_database_queue_failing() -> ApplicationBuilder {
    database_queue(with_failing_migration(), true, true)
}

/// A pinned database queue whose `jobs` table was never made, so dispatching fails.
pub fn with_broken_database_queue() -> ApplicationBuilder {
    database_queue(with_notes(), true, false)
}

fn database_queue(
    builder: ApplicationBuilder,
    pinned: bool,
    jobs_table: bool,
) -> ApplicationBuilder {
    let builder = builder.with_env("QUEUE_CONNECTION", "database");
    let builder = if jobs_table {
        builder.with_providers(|providers| {
            providers.add(
                spatie_package_tools::Package::new("tenancy-queue-tests")
                    .migrations(tests_queue_central_migrations()),
            );
        })
    } else {
        builder
    };
    if pinned {
        builder
            .with_env("DB_QUEUE_CONNECTION", CENTRAL_CONNECTION)
            .with_config(|config, _| {
                config.queue.batches.connection = Some(CENTRAL_CONNECTION.to_owned());
            })
    } else {
        builder
    }
}

/// Single-database tenancy with PostgreSQL row-level security: `projects`, `tasks` and `comments`
/// are tenant tables (directly, one step and two steps from the tenant column), `plain_notes` is
/// not. Without a PostgreSQL backend this is a plain application, and the tests skip themselves.
pub fn with_rls() -> ApplicationBuilder {
    // Tenant migrations exist (`notes`), so that skipping them in RLS mode is something to see.
    let builder = with_notes().with_providers(|providers| {
        providers.add(
            spatie_package_tools::Package::new("tenancy-rls-tests")
                .migrations(tests_rls_central_migrations()),
        );
    });
    if backend() != Backend::Postgres {
        return builder;
    }
    builder.with_config(|config, _| {
        let tenancy = config.section_mut::<TenancyConfig>();
        let url =
            central_url(&tenancy.database_prefix).replace("postgres:secret", "{user}:{password}");
        tenancy.rls = Some(tenancy::RlsConfig {
            url,
            role: format!("rls_{}", tenancy.database_prefix),
            password: "rls-secret".into(),
            pool_size: 3,
            ..tenancy::RlsConfig::default()
        });
    })
}

/// Whether the tests of RLS can run here.
pub fn rls_available() -> bool {
    backend() == Backend::Postgres
}

/// Tenants whose migration always fails.
pub fn with_failing_migration() -> ApplicationBuilder {
    finish(builder(tests_failing_migrations()))
}

/// SQLite refreshes the in-memory central database for us. Server backends do not use
/// `refresh_database`: it keeps one transaction open per connection, and MySQL commits it
/// implicitly on every DDL statement, which tenant migrations are made of.
fn finish(builder: ApplicationBuilder) -> ApplicationBuilder {
    if backend() == Backend::Sqlite {
        builder.refresh_database()
    } else {
        builder
    }
}

/// First line of every test. On a server backend: create this application's central database and
/// run the package migrations on it. Nothing to do on SQLite.
pub async fn prepare(app: &Application) {
    let backend = backend();
    if backend == Backend::Sqlite {
        return;
    }
    CLEANED.get_or_init(drop_databases_of_previous_runs).await;
    let prefix = laravel::config::config()
        .section::<TenancyConfig>()
        .database_prefix
        .clone();
    let sql = format!(
        "CREATE DATABASE {}",
        backend.quote(&central_database(&prefix))
    );
    run_on_server(sql).await;
    app.command("migrate --force").await.assert_successful();
}

async fn run_on_server(sql: String) {
    laravel::db::connection(SERVER_CONNECTION)
        .unwrap()
        .query(laravel::db::sqlx::AssertSqlSafe(sql))
        .unprepared()
        .await
        .unwrap();
}

/// The servers are throwaway, but leftovers from earlier runs only add noise. Drops every
/// `t<pid>_<n>_*` and `ct<pid>_<n>_` database whose pid is not this process's. Runs once per
/// test binary; overlapping `cargo test` runs on the same server are not supported.
async fn drop_databases_of_previous_runs() {
    let backend = backend();
    let server = laravel::db::connection(SERVER_CONNECTION).unwrap();
    let rows = server
        .query(laravel::db::sqlx::AssertSqlSafe(
            backend.list_test_databases().to_owned(),
        ))
        .select()
        .await
        .unwrap();
    let mine = std::process::id().to_string();
    for row in rows {
        let name: String = row.try_get("name").unwrap();
        let pid: String = name
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(char::is_ascii_digit)
            .collect();
        if pid != mine {
            run_on_server(format!("DROP DATABASE IF EXISTS {}", backend.quote(&name))).await;
        }
    }
    if backend == Backend::Postgres {
        let roles = server
            .query(laravel::db::sqlx::AssertSqlSafe(
                "SELECT rolname AS name FROM pg_roles WHERE rolname ~ '^rls_t[0-9]+_[0-9]+_'"
                    .to_owned(),
            ))
            .select()
            .await
            .unwrap();
        for row in roles {
            let name: String = row.try_get("name").unwrap();
            let pid: String = name
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(char::is_ascii_digit)
                .collect();
            if pid != mine {
                run_on_server(format!("DROP ROLE IF EXISTS {}", backend.quote(&name))).await;
            }
        }
    }
}

pub async fn note_count() -> i64 {
    laravel::db::query!("SELECT COUNT(*) FROM notes")
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0)
}

/// Whether the tenant's database exists, whatever the driver.
pub async fn database_exists(id: &str) -> bool {
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    if let Some(path) = config.sqlite_path(id) {
        return path.exists();
    }
    let name = config.database_name(id);
    let sql = match backend() {
        Backend::Mysql => {
            format!("SELECT COUNT(*) FROM information_schema.schemata WHERE schema_name = '{name}'")
        }
        _ => format!("SELECT COUNT(*) FROM pg_database WHERE datname = '{name}'"),
    };
    let count = laravel::db::connection(CENTRAL_CONNECTION)
        .unwrap()
        .query(laravel::db::sqlx::AssertSqlSafe(sql))
        .scalar::<i64>()
        .await
        .unwrap();
    count.unwrap_or(0) > 0
}

/// A new empty directory, unique to the caller, for local disks and SQLite files.
pub fn unique_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "laravel-tenancy-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A database name that is unique to the caller and does not start with the generated prefix.
pub fn unique_name(label: &str) -> String {
    format!(
        "{label}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Whether a database called `name` exists, whatever the driver.
pub async fn database_named_exists(name: &str) -> bool {
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    if let Some(path) = config.sqlite_path_of(name) {
        return path.exists();
    }
    let sql = match backend() {
        Backend::Mysql => {
            format!("SELECT COUNT(*) FROM information_schema.schemata WHERE schema_name = '{name}'")
        }
        _ => format!("SELECT COUNT(*) FROM pg_database WHERE datname = '{name}'"),
    };
    let count = laravel::db::connection(CENTRAL_CONNECTION)
        .unwrap()
        .query(laravel::db::sqlx::AssertSqlSafe(sql))
        .scalar::<i64>()
        .await
        .unwrap();
    count.unwrap_or(0) > 0
}

/// Whether a schema called `name` exists in the central database (PostgreSQL).
pub async fn schema_exists(name: &str) -> bool {
    let sql =
        format!("SELECT COUNT(*) FROM information_schema.schemata WHERE schema_name = '{name}'");
    let count = laravel::db::connection(CENTRAL_CONNECTION)
        .unwrap()
        .query(laravel::db::sqlx::AssertSqlSafe(sql))
        .scalar::<i64>()
        .await
        .unwrap();
    count.unwrap_or(0) > 0
}

laravel::db::migrations!(fn tests_tenant_migrations = "tests/tenant_migrations");
laravel::db::migrations!(fn tests_resource_tenant_migrations = "tests/resource_tenant_migrations");
laravel::db::migrations!(fn tests_resource_central_migrations = "tests/resource_central_migrations");
laravel::db::migrations!(fn tests_queue_central_migrations = "tests/queue_central_migrations");
laravel::db::migrations!(fn tests_rls_central_migrations = "tests/rls_central_migrations");
laravel::db::migrations!(fn tests_failing_migrations = "tests/failing_migrations");
