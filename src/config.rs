use laravel::config::Env;
use laravel::db::Migrations;

/// Name of the connection that holds the central `tenants` and `domains` tables.
///
/// `#[model(connection = "...")]` only accepts a literal, so the application must register a
/// connection with this name (usually pointing at the same database as its default connection).
pub const CENTRAL_CONNECTION: &str = "central";

/// Called when a request cannot be tied to a tenant (`IdentificationMiddleware::$onFail` in PHP).
/// Return a response to answer in place of the error, or the error to keep the default (a 404).
/// Only identification failures reach it; misconfiguration and database errors do not.
pub type OnIdentificationFailure =
    fn(&laravel::http::Request, laravel::Error) -> laravel::Result<laravel::http::Response>;

/// Package configuration. Defaults come from the environment; the application overrides any
/// field in `Application::configure().with_config(...)`.
#[derive(Clone, Debug)]
pub struct TenancyConfig {
    /// Hosts that belong to the central app. Requests to them skip tenant initialization.
    pub central_domains: Vec<String>,
    /// Prepended to the tenant id to build its database name.
    pub database_prefix: String,
    /// Appended to the tenant id to build its database name.
    pub database_suffix: String,
    /// Connection URL for a tenant. `{database}` is replaced with the database name.
    /// Example: `postgres://app:secret@127.0.0.1/{database}`.
    pub tenant_url_template: String,
    /// Disk that holds tenant files (see `TenantDisk`). When set, deleting a tenant also deletes
    /// `tenants/<id>/` on that disk. `None` leaves files alone.
    pub storage_disk: Option<String>,
    /// Directories where a tenant's own `local` disk may have its root (the root itself or any
    /// directory below it). Empty means no tenant may configure a local disk: without a list,
    /// whoever configures the disk could point it at any directory the process can read.
    pub storage_local_roots: Vec<std::path::PathBuf>,
    /// Allow a tenant's S3 endpoint to be a loopback, private or link-local address. Off by
    /// default so a tenant cannot aim the server at its own network or at a cloud metadata service.
    pub storage_allow_private_endpoints: bool,
    /// How long a resolved tenant disk is reused before the configuration is read again.
    pub storage_cache_ttl: std::time::Duration,
    /// Cache store for resolved domains and tenants (`CachedTenantResolver` in PHP). `None` turns
    /// it off. It must be a store that is not scoped per tenant, because resolution happens
    /// before a tenant is known.
    pub resolver_cache_store: Option<String>,
    /// How long a resolution is kept. Changes made through the models invalidate it at once.
    pub resolver_cache_ttl: std::time::Duration,
    /// Name of the route parameter that carries the tenant for `initialize_by_path`.
    pub path_parameter: String,
    /// Header that carries the tenant id for `initialize_by_request_data`. `None` ignores headers.
    pub request_data_header: Option<String>,
    /// Query parameter that carries the tenant id for `initialize_by_request_data`.
    pub request_data_query: Option<String>,
    /// What to do with a request that no tenant claims. `None` answers with the error (404).
    pub on_identification_failure: Option<OnIdentificationFailure>,
    /// Prefix of the runtime connection registered for each tenant.
    pub connection_prefix: String,
    /// Migrations that run once per tenant database (the PHP `database/migrations/tenant`).
    /// Set them with `laravel::db::migrations!("database/migrations/tenant")`.
    pub tenant_migrations: Migrations,
}

impl Default for TenancyConfig {
    fn default() -> Self {
        Self {
            central_domains: vec!["localhost".into()],
            database_prefix: "tenant".into(),
            database_suffix: String::new(),
            tenant_url_template: String::new(),
            storage_disk: None,
            resolver_cache_store: None,
            resolver_cache_ttl: std::time::Duration::from_secs(300),
            path_parameter: "tenant".into(),
            request_data_header: Some("X-Tenant".into()),
            request_data_query: Some("tenant".into()),
            on_identification_failure: None,
            storage_local_roots: Vec::new(),
            storage_allow_private_endpoints: false,
            storage_cache_ttl: std::time::Duration::from_secs(30),
            connection_prefix: "tenant_".into(),
            tenant_migrations: Migrations::default(),
        }
    }
}

impl TenancyConfig {
    pub fn from_env(env: &Env) -> Self {
        let defaults = Self::default();
        Self {
            central_domains: env
                .get::<String>("TENANCY_CENTRAL_DOMAINS")
                .map(|list| list.split(',').map(|d| d.trim().to_owned()).collect())
                .unwrap_or(defaults.central_domains),
            database_prefix: env
                .get("TENANCY_DATABASE_PREFIX")
                .unwrap_or(defaults.database_prefix),
            database_suffix: env
                .get("TENANCY_DATABASE_SUFFIX")
                .unwrap_or(defaults.database_suffix),
            tenant_url_template: env
                .get("TENANCY_DATABASE_URL")
                .unwrap_or(defaults.tenant_url_template),
            storage_disk: env.get("TENANCY_STORAGE_DISK"),
            resolver_cache_store: env.get("TENANCY_RESOLVER_CACHE_STORE"),
            resolver_cache_ttl: defaults.resolver_cache_ttl,
            path_parameter: env
                .get("TENANCY_PATH_PARAMETER")
                .unwrap_or(defaults.path_parameter),
            request_data_header: env
                .get::<String>("TENANCY_REQUEST_DATA_HEADER")
                .map(|v| Some(v).filter(|v| !v.is_empty()))
                .unwrap_or(defaults.request_data_header),
            request_data_query: env
                .get::<String>("TENANCY_REQUEST_DATA_QUERY")
                .map(|v| Some(v).filter(|v| !v.is_empty()))
                .unwrap_or(defaults.request_data_query),
            on_identification_failure: None,
            storage_local_roots: env
                .get::<String>("TENANCY_STORAGE_LOCAL_ROOTS")
                .map(|list| list.split(',').map(|p| p.trim().into()).collect())
                .unwrap_or(defaults.storage_local_roots),
            storage_allow_private_endpoints: env
                .get("TENANCY_STORAGE_ALLOW_PRIVATE_ENDPOINTS")
                .unwrap_or(defaults.storage_allow_private_endpoints),
            storage_cache_ttl: defaults.storage_cache_ttl,
            connection_prefix: defaults.connection_prefix,
            tenant_migrations: defaults.tenant_migrations,
        }
    }

    /// `tenant` + `acme` + `` => `tenantacme`. Mirrors `DatabaseConfig::getName()` in PHP.
    pub fn database_name(&self, tenant_id: &str) -> String {
        format!(
            "{}{}{}",
            self.database_prefix, tenant_id, self.database_suffix
        )
    }

    pub fn connection_name(&self, tenant_id: &str) -> String {
        format!("{}{}", self.connection_prefix, tenant_id)
    }

    pub fn tenant_url(&self, tenant_id: &str) -> String {
        self.tenant_url_template
            .replace("{database}", &self.database_name(tenant_id))
    }

    /// File behind a SQLite tenant URL, if the template is a SQLite one.
    pub fn sqlite_path(&self, tenant_id: &str) -> Option<std::path::PathBuf> {
        let url = self.tenant_url(tenant_id);
        let rest = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("sqlite:"))?;
        let path = rest.split('?').next()?;
        (!path.is_empty() && !path.contains(":memory:")).then(|| path.into())
    }

    pub fn is_sqlite(&self) -> bool {
        self.tenant_url_template.starts_with("sqlite")
    }

    /// Quote a database name for `CREATE/DROP DATABASE`: backticks on MySQL and MariaDB (which
    /// reject double quotes unless `ANSI_QUOTES` is on), double quotes everywhere else.
    /// The name only ever holds characters that `assert_safe` allowed, so nothing needs escaping.
    pub fn quote_database(&self, tenant_id: &str) -> String {
        let name = self.database_name(tenant_id);
        if self.tenant_url_template.starts_with("mysql")
            || self.tenant_url_template.starts_with("mariadb")
        {
            format!("`{name}`")
        } else {
            format!("\"{name}\"")
        }
    }
}
