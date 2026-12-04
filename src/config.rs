use laravel::config::Env;
use laravel::db::Migrations;

/// Name of the connection that holds the central `tenants` and `domains` tables.
///
/// `#[model(connection = "...")]` only accepts a literal, so the application must register a
/// connection with this name (usually pointing at the same database as its default connection).
pub const CENTRAL_CONNECTION: &str = "central";

/// How `Tenants::create_generated` makes an id (`UniqueIdentifierGenerator` in PHP). Every
/// variant only produces characters that are safe in a database name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IdGenerator {
    /// No generator: callers must pass an id.
    #[default]
    None,
    /// A random UUID (v4).
    Uuid,
    /// A time-ordered UUID (v7).
    Uuid7,
    /// A ULID.
    Ulid,
    /// This many random hexadecimal digits (1 to 64).
    Hex(usize),
    /// This many random letters and digits.
    Random(usize),
    /// A random integer, written in decimal.
    Int,
}

impl IdGenerator {
    pub fn generate(self) -> Option<String> {
        let hex = |digits: usize| {
            let mut out = String::new();
            while out.len() < digits {
                out.push_str(&laravel::str::uuid().simple().to_string());
            }
            out.truncate(digits);
            out
        };
        match self {
            Self::None => None,
            Self::Uuid => Some(laravel::str::uuid().to_string()),
            Self::Uuid7 => Some(laravel::str::uuid7().to_string()),
            Self::Ulid => Some(laravel::str::ulid().to_string()),
            Self::Hex(digits) => Some(hex(digits.clamp(1, 64))),
            Self::Random(length) => Some(laravel::str::random(length.clamp(1, 64))),
            Self::Int => {
                let number = u64::from_str_radix(&hex(15), 16).unwrap_or_default();
                Some(number.to_string())
            }
        }
    }
}

/// Called when a request cannot be tied to a tenant (`IdentificationMiddleware::$onFail` in PHP).
/// Return a response to answer in place of the error, or the error to keep the default (a 404).
/// Only identification failures reach it; misconfiguration and database errors do not.
pub type OnIdentificationFailure =
    fn(&laravel::http::Request, laravel::Error) -> laravel::Result<laravel::http::Response>;

/// Single-database tenancy with PostgreSQL row-level security (`PostgresRLSBootstrapper` in PHP).
///
/// Every tenant shares one database and one schema. Each tenant connection logs in as `role`, a
/// role with no privileges beyond the tenant tables, and starts by setting `setting` to the tenant
/// id; a policy on each tenant table only lets through the rows of that tenant. `tenants:rls`
/// creates the role and the policies. See `Rls`.
#[derive(Clone)]
pub struct RlsConfig {
    /// URL of the shared database, with `{user}` and `{password}` where the role goes, such as
    /// `postgres://{user}:{password}@127.0.0.1/app`.
    pub url: String,
    /// The role tenant connections log in as. It must not own the tables or be a superuser.
    pub role: String,
    /// Its password.
    pub password: String,
    /// The session setting that carries the tenant id. It needs a namespace: `tenancy.tenant_id`.
    pub setting: String,
    /// The column that names the tenant in the tables that have one.
    pub tenant_column: String,
    /// The schema that holds the tenant tables.
    pub schema: String,
    /// Connections each tenant's pool may open. There is one pool per tenant in use.
    pub pool_size: u32,
    /// Tables that the role never gets, besides the package's own and `migrations`.
    pub exclude: Vec<String>,
    /// Refuse a query on a tenant table that runs on the central connection inside a tenant's scope
    /// unless `Tenancy::central` asked for it. The central connection owns the tables, so row-level
    /// security does not filter it: work that lost its tenant connection (a queued job that forgot
    /// `tenant_scoped`) would otherwise read every tenant's rows. On by default.
    pub guard_central: bool,
}

impl Default for RlsConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            role: "tenancy_rls".into(),
            password: String::new(),
            setting: "tenancy.tenant_id".into(),
            tenant_column: "tenant_id".into(),
            schema: "public".into(),
            pool_size: 5,
            exclude: Vec::new(),
            guard_central: true,
        }
    }
}

impl std::fmt::Debug for RlsConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RlsConfig")
            .field("role", &self.role)
            .field("password", &"<redacted>")
            .field("setting", &self.setting)
            .field("tenant_column", &self.tenant_column)
            .field("schema", &self.schema)
            .field("pool_size", &self.pool_size)
            .field("exclude", &self.exclude)
            .field("guard_central", &self.guard_central)
            .finish_non_exhaustive()
    }
}

impl RlsConfig {
    /// Reads `TENANCY_RLS_URL`, `TENANCY_RLS_ROLE` and `TENANCY_RLS_PASSWORD`. RLS is on only
    /// when the role is set.
    fn from_env(env: &Env) -> Option<Self> {
        let role: String = env.get("TENANCY_RLS_ROLE")?;
        let defaults = Self::default();
        Some(Self {
            url: env.get("TENANCY_RLS_URL").unwrap_or(defaults.url),
            role,
            password: env.get("TENANCY_RLS_PASSWORD").unwrap_or(defaults.password),
            setting: env.get("TENANCY_RLS_SETTING").unwrap_or(defaults.setting),
            ..defaults
        })
    }

    /// The URL of the shared database, logging in as the role.
    pub fn connection_url(&self) -> String {
        self.url
            .replace("{user}", &self.role)
            .replace("{password}", &self.password)
    }

    /// What is wrong with this configuration, if anything.
    pub fn problem(&self) -> Option<String> {
        let plain = |name: &str| {
            !name.is_empty()
                && name.len() <= 63
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        if !self.url.starts_with("postgres") {
            return Some("`rls.url` must be a PostgreSQL URL".to_owned());
        }
        if !self.url.contains("{user}") || !self.url.contains("{password}") {
            return Some("`rls.url` needs `{user}` and `{password}`".to_owned());
        }
        if self.password.is_empty() {
            return Some("`rls.password` is empty".to_owned());
        }
        for (what, value) in [
            ("role", &self.role),
            ("tenant_column", &self.tenant_column),
            ("schema", &self.schema),
        ] {
            if !plain(value) {
                return Some(format!(
                    "`rls.{what}` must be letters, digits and `_`, not `{value}`"
                ));
            }
        }
        let valid_setting = self
            .setting
            .split_once('.')
            .is_some_and(|(namespace, name)| plain(namespace) && plain(name));
        if !valid_setting {
            return Some(format!(
                "`rls.setting` must look like `tenancy.tenant_id`, not `{}`",
                self.setting
            ));
        }
        if self.pool_size == 0 {
            return Some("`rls.pool_size` must be at least 1".to_owned());
        }
        if let Some(table) = self.exclude.iter().find(|table| !plain(table)) {
            return Some(format!(
                "`rls.exclude` has `{table}`, which is not a plain table name"
            ));
        }
        None
    }
}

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
    /// The storage purpose `tenant_asset` serves files from (see `TenantDisk::for_purpose`).
    pub asset_purpose: String,
    /// The seeder `tenants:seed` and `seed_on_create` run when none is named (`SeedDatabase`).
    /// `None` runs the application's default seeder (`#[seeder(default)]`).
    pub tenant_seeder: Option<String>,
    /// Seed a tenant's database right after it is created and migrated.
    pub seed_on_create: bool,
    /// How long an impersonation token can be used after it was made.
    pub impersonation_ttl: std::time::Duration,
    /// How ids are generated for tenants created without one.
    pub id_generator: IdGenerator,
    /// PostgreSQL 13+: drop a tenant's database with `WITH (FORCE)`, which disconnects any session
    /// still using it (another worker, a console). Without it the drop fails while a session is
    /// open. Off by default, because it cuts off whatever those sessions were doing.
    pub force_drop_database: bool,
    /// Refuse to boot when a database-backed session, queue or cache driver would follow the
    /// tenant's connection (see `boot_check`). Turn it off only if you know those tables exist in
    /// every tenant database and want them there.
    pub check_driver_connections: bool,
    /// Refuse `ATTACH DATABASE` on tenant SQLite connections (`DisallowSqliteAttach` in PHP): a
    /// statement that reaches the connection from user input could otherwise open another
    /// tenant's file. On by default.
    pub disallow_sqlite_attach: bool,
    /// Let a tenant's SMTP settings (`Tenants::set_mail`) point at private or local addresses, use
    /// unusual ports or skip encryption. Off by default, because the host is chosen by the tenant:
    /// allowed, it would be a way to reach the machine's own network. Turn it on for development.
    pub mail_allow_private_hosts: bool,
    /// Where the application mounted `tenant_asset`, as a path: `Tenancy::asset_path("css/app.css")`
    /// is `<prefix>/css/app.css`. It is only used to build URLs.
    pub asset_url_prefix: String,
    /// Identify the tenant of the framework's `POST /broadcasting/auth` endpoint from the request
    /// host (a domain, or a subdomain of a central domain), so channel handlers can tell which tenant
    /// is asking (`Tenancy::is`). The endpoint is mounted by `routing.channels(..)` outside any
    /// identification middleware. A host that is no tenant's leaves the request without a tenant, and
    /// channels of tenants are then refused. On by default.
    pub identify_broadcast_auth: bool,
    /// A directory where each tenant gets its own log files, `<dir>/<id>/<YYYY-MM-DD>.log`, with the
    /// lines written while its scope was active (`LogChannelBootstrapper`). The application's own
    /// log channels are unchanged. `None` writes nothing.
    pub tenant_log_dir: Option<std::path::PathBuf>,
    /// A directory (usually under `public/`) where each tenant gets a symbolic link to the files it
    /// serves, `<dir>/<id> -> <disk>/tenants/<id>/<subdir>` (`tenants:link`). The disk named by
    /// `storage_disk` must be a local one. `None` makes no links.
    pub tenant_link_dir: Option<std::path::PathBuf>,
    /// The folder of a tenant's files that its link points at: only that folder is exposed.
    pub tenant_link_subdir: String,
    /// Single-database tenancy with PostgreSQL row-level security. `None` is the default, a
    /// database per tenant.
    pub rls: Option<RlsConfig>,
    /// Scheme of the URLs `Tenants::url` builds.
    pub tenant_url_scheme: String,
    /// Port of the URLs `Tenants::url` builds. `None` leaves it out.
    pub tenant_url_port: Option<u16>,
    /// Give every tenant its own database role (MySQL and PostgreSQL), with rights on its database
    /// alone (`PermissionControlledMySQLDatabaseManager` in PHP). The package generates the user
    /// and password, stores them encrypted in the tenant's data, and fills `{user}` and
    /// `{password}` in `tenant_url_template`. A tenant that is breached then cannot read another
    /// tenant's database, create databases or create roles. Not available with SQLite or
    /// `schema_per_tenant`.
    pub database_users: bool,
    /// PostgreSQL only: keep every tenant in a schema of one database instead of a database each
    /// (`PostgreSQLSchemaManager` in PHP). `tenant_url_template` is then the URL of that shared
    /// database. The connection's `search_path` is the tenant's schema alone, so a table that only
    /// exists in `public` (the central tables) is not reachable from a tenant by accident.
    pub schema_per_tenant: bool,
    /// Schemas added to a tenant's `search_path` after its own, such as the one that holds
    /// extensions. Anything listed here is readable from every tenant.
    pub schema_extra_search_path: Vec<String>,
    /// Prefix of the runtime connection registered for each tenant.
    pub connection_prefix: String,
    /// Migrations that run once per tenant database (the PHP `database/migrations/tenant`).
    /// Declare them with `laravel::db::migrations!(fn tenant_migrations = "database/migrations/tenant");` and set
    /// `tenant_migrations()`.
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
            id_generator: IdGenerator::None,
            force_drop_database: false,
            check_driver_connections: true,
            disallow_sqlite_attach: true,
            rls: None,
            mail_allow_private_hosts: false,
            asset_url_prefix: "/tenancy/assets".into(),
            identify_broadcast_auth: true,
            tenant_log_dir: None,
            tenant_link_dir: None,
            tenant_link_subdir: "public".into(),
            tenant_url_scheme: "https".into(),
            tenant_url_port: None,
            database_users: false,
            schema_per_tenant: false,
            schema_extra_search_path: Vec::new(),
            impersonation_ttl: std::time::Duration::from_secs(60),
            asset_purpose: "public".into(),
            tenant_seeder: None,
            seed_on_create: false,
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
            id_generator: defaults.id_generator,
            force_drop_database: env.get("TENANCY_FORCE_DROP_DATABASE").unwrap_or(false),
            check_driver_connections: env.get("TENANCY_CHECK_DRIVER_CONNECTIONS").unwrap_or(true),
            disallow_sqlite_attach: env.get("TENANCY_DISALLOW_SQLITE_ATTACH").unwrap_or(true),
            rls: RlsConfig::from_env(env),
            mail_allow_private_hosts: env.get("TENANCY_MAIL_ALLOW_PRIVATE_HOSTS").unwrap_or(false),
            asset_url_prefix: env
                .get("TENANCY_ASSET_URL_PREFIX")
                .unwrap_or(defaults.asset_url_prefix),
            identify_broadcast_auth: env.get("TENANCY_IDENTIFY_BROADCAST_AUTH").unwrap_or(true),
            tenant_log_dir: env.get::<String>("TENANCY_LOG_DIR").map(Into::into),
            tenant_link_dir: env.get::<String>("TENANCY_LINK_DIR").map(Into::into),
            tenant_link_subdir: env
                .get("TENANCY_LINK_SUBDIR")
                .unwrap_or(defaults.tenant_link_subdir),
            tenant_url_scheme: env
                .get("TENANCY_URL_SCHEME")
                .unwrap_or(defaults.tenant_url_scheme),
            tenant_url_port: env.get("TENANCY_URL_PORT"),
            database_users: env.get("TENANCY_DATABASE_USERS").unwrap_or(false),
            schema_per_tenant: env.get("TENANCY_SCHEMA_PER_TENANT").unwrap_or(false),
            schema_extra_search_path: defaults.schema_extra_search_path,
            impersonation_ttl: defaults.impersonation_ttl,
            asset_purpose: env
                .get("TENANCY_ASSET_PURPOSE")
                .unwrap_or(defaults.asset_purpose),
            tenant_seeder: env.get("TENANCY_SEEDER"),
            seed_on_create: env.get("TENANCY_SEED_ON_CREATE").unwrap_or(false),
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

    /// Whether `name` is a runtime connection this package registered for a tenant.
    pub fn is_tenant_connection(&self, name: &str) -> bool {
        !self.connection_prefix.is_empty()
            && name != CENTRAL_CONNECTION
            && name.starts_with(&self.connection_prefix)
    }

    pub fn tenant_url(&self, tenant_id: &str) -> String {
        self.url_for_database(&self.database_name(tenant_id))
    }

    /// The connection URL of a database for a given role (`database_users`).
    pub fn url_for_database_as(&self, database: &str, user: &str, password: &str) -> String {
        self.url_for_database(database)
            .replace("{user}", user)
            .replace("{password}", password)
    }

    /// The connection URL of a database on the tenants' server.
    pub fn url_for_database(&self, database: &str) -> String {
        self.tenant_url_template.replace("{database}", database)
    }

    /// File behind a SQLite tenant URL, if the template is a SQLite one.
    pub fn sqlite_path(&self, tenant_id: &str) -> Option<std::path::PathBuf> {
        self.sqlite_path_of(&self.database_name(tenant_id))
    }

    /// File behind a SQLite tenant database called `database`.
    pub fn sqlite_path_of(&self, database: &str) -> Option<std::path::PathBuf> {
        let url = self.url_for_database(database);
        let rest = url
            .strip_prefix("sqlite://")
            .or_else(|| url.strip_prefix("sqlite:"))?;
        let path = rest.split('?').next()?;
        (!path.is_empty() && !path.contains(":memory:")).then(|| path.into())
    }

    pub fn is_mysql(&self) -> bool {
        self.tenant_url_template.starts_with("mysql")
            || self.tenant_url_template.starts_with("mariadb")
    }

    pub fn is_postgres(&self) -> bool {
        self.tenant_url_template.starts_with("postgres")
            || self
                .rls
                .as_ref()
                .is_some_and(|rls| rls.url.starts_with("postgres"))
    }

    /// The `SET search_path` a tenant's connection runs when it opens, in schema mode.
    pub fn search_path_sql(&self, schema: &str) -> String {
        let mut path = vec![self.quote_name(schema)];
        path.extend(
            self.schema_extra_search_path
                .iter()
                .map(|s| self.quote_name(s)),
        );
        format!("SET search_path TO {}", path.join(", "))
    }

    pub fn is_sqlite(&self) -> bool {
        self.tenant_url_template.starts_with("sqlite")
    }

    /// Quote a database name for `CREATE/DROP DATABASE`: backticks on MySQL and MariaDB (which
    /// reject double quotes unless `ANSI_QUOTES` is on), double quotes everywhere else.
    /// The name only ever holds characters that `assert_safe` allowed, so nothing needs escaping.
    pub fn quote_database(&self, tenant_id: &str) -> String {
        self.quote_name(&self.database_name(tenant_id))
    }

    /// Quote a database name that `assert_database_name` already accepted.
    pub fn quote_name(&self, name: &str) -> String {
        if self.tenant_url_template.starts_with("mysql")
            || self.tenant_url_template.starts_with("mariadb")
        {
            format!("`{name}`")
        } else {
            format!("\"{name}\"")
        }
    }
}
