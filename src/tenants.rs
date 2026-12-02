//! Tenant lifecycle. PHP runs `CreateDatabase` -> `MigrateDatabase` -> `SeedDatabase` as queued
//! jobs from a pipeline; here they are plain async steps, run in line or, for a
//! `NewTenant::queued` tenant, by one queued job (`ProvisionTenant`).

use crate::Error;
use crate::config::{CENTRAL_CONNECTION, TenancyConfig};
use crate::events::{
    CreatingDatabase, CreatingTenant, DatabaseCreated, DatabaseDeleted, DatabaseMigrated,
    DeletingDatabase, DeletingTenant, MigratingDatabase, PendingTenantCreated, PendingTenantPulled,
    TenantCreated, TenantDeleted, TenantMaintenanceModeDisabled, TenantMaintenanceModeEnabled,
    TenantProvisioningFailed,
};
use crate::models::{Domain, Tenant};
use crate::tenancy::Tenancy;
use laravel::db::Json;
use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::model::{create, update};
use laravel::time::Timestamp;
use laravel_database::db::migrations::Migrator;
use serde::Serialize;
use serde_json::{Map, Value};

/// Key of the `data` entry that names a tenant's own database.
pub const DATABASE_NAME_KEY: &str = "tenancy_db_name";
/// Key of the `data` entry that marks a tenant as down for maintenance.
pub const MAINTENANCE_KEY: &str = "maintenance_mode";
/// Present in a tenant's `data` while its database is being made by a queued job
/// (`NewTenant::queued`); removed when the job is done.
pub const PROVISIONING_KEY: &str = "tenancy_provisioning";
/// A tenant's SMTP settings, encrypted (`Tenants::set_mail`).
pub const MAIL_KEY: &str = "tenancy_mail";
/// Present in a tenant's `data` from `Tenants::delete_queued` until the job has removed it.
pub const DELETING_KEY: &str = "tenancy_deleting";

/// Entries of `data` named `tenancy_config_<name>` hold a tenant's configuration overrides,
/// encrypted (`Tenants::set_config`). The generic setters refuse them too.
pub(crate) const CONFIG_PREFIX: &str = "tenancy_config_";

/// Whether `key` is one the generic setters refuse.
pub(crate) fn is_reserved(key: &str) -> bool {
    RESERVED_KEYS.contains(&key) || key.starts_with(CONFIG_PREFIX)
}

/// Entries of `data` that the generic setters refuse: each has a method of its own.
const RESERVED_KEYS: [&str; 6] = [
    DATABASE_NAME_KEY,
    MAINTENANCE_KEY,
    DATABASE_CREDENTIALS_KEY,
    PROVISIONING_KEY,
    DELETING_KEY,
    MAIL_KEY,
];

/// Key of the `data` entry that holds a tenant's database role, encrypted.
pub const DATABASE_CREDENTIALS_KEY: &str = "tenancy_db_credentials";

/// The database role generated for a tenant (`database_users`). `Debug` hides the password.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseCredentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for DatabaseCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DatabaseCredentials {{ username: {:?}, password: *** }}",
            self.username
        )
    }
}

impl DatabaseCredentials {
    /// A new role name and password. Both are lowercase letters and digits, so they are safe to
    /// put in SQL and in a URL without escaping.
    pub(crate) fn generate() -> Self {
        Self {
            username: format!("t{}", laravel::str::random(16).to_ascii_lowercase()),
            password: laravel::str::random(40),
        }
    }

    pub(crate) fn encrypt(&self) -> laravel::Result<String> {
        let json = serde_json::json!({ "username": self.username, "password": self.password });
        laravel::crypt::encrypt_string(&json.to_string())
    }

    /// The role stored in a tenant's data, if it has one.
    pub(crate) fn of(tenant: &Tenant) -> laravel::Result<Option<Self>> {
        let Some(cipher) = tenant.get::<String>(DATABASE_CREDENTIALS_KEY) else {
            return Ok(None);
        };
        let json: Value = serde_json::from_str(&laravel::crypt::decrypt_string(&cipher)?)
            .map_err(|error| laravel::Error::msg(error.to_string()))?;
        let field = |name: &str| json.get(name).and_then(Value::as_str).map(str::to_owned);
        match (field("username"), field("password")) {
            (Some(username), Some(password)) => Ok(Some(Self { username, password })),
            _ => Err(laravel::Error::msg(
                "the stored database credentials are malformed",
            )),
        }
    }

    /// Refuse anything that is not a plain lowercase/digit token before it goes into SQL.
    fn assert_plain(&self) -> laravel::Result<()> {
        let plain =
            |value: &str| !value.is_empty() && value.chars().all(|c| c.is_ascii_alphanumeric());
        if plain(&self.username) && plain(&self.password) {
            Ok(())
        } else {
            Err(laravel::Error::msg(
                "database credentials must be letters and digits",
            ))
        }
    }
}

/// Ids end up inside `CREATE DATABASE`, which cannot be parameterised.
/// What is stored of a maintenance secret, and what the bypass cookie carries.
pub(crate) fn maintenance_secret_hash(secret: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

pub(crate) fn assert_safe(id: &str) -> laravel::Result<()> {
    let ok = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(Error::InvalidId(id.to_owned()).into())
    }
}

/// What to create: every part is optional except that an id must be given or generated.
#[derive(Clone, Debug, Default)]
pub struct NewTenant {
    id: Option<String>,
    domains: Vec<String>,
    data: Map<String, Value>,
    pending: bool,
    queued: bool,
}

impl NewTenant {
    pub fn new() -> Self {
        Self::default()
    }

    /// Use this id instead of generating one.
    #[must_use]
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    #[must_use]
    pub fn domain(mut self, domain: impl Into<String>) -> Self {
        self.domains.push(domain.into());
        self
    }

    #[must_use]
    pub fn domains<I, D>(mut self, domains: I) -> Self
    where
        I: IntoIterator<Item = D>,
        D: Into<String>,
    {
        self.domains.extend(domains.into_iter().map(Into::into));
        self
    }

    /// An entry of the tenant's `data`. `tenancy_db_name` and `maintenance_mode` have their own
    /// methods and are refused here.
    #[must_use]
    pub fn with(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        self.data.insert(
            key.into(),
            serde_json::to_value(value).unwrap_or(Value::Null),
        );
        self
    }

    /// Give the tenant a database of its own name instead of `prefix + id + suffix`
    /// (`tenancy_db_name` in PHP). The name cannot start with `database_prefix`, so it can never
    /// collide with a generated name, and no other tenant may use it.
    #[must_use]
    pub fn database_name(mut self, name: impl Into<String>) -> Self {
        self.data
            .insert(DATABASE_NAME_KEY.to_owned(), Value::String(name.into()));
        self
    }

    /// Create the tenant in the pending pool: provisioned and migrated, but invisible to
    /// identification until [`Tenants::pull_pending`] hands it out.
    #[must_use]
    pub fn pending(mut self) -> Self {
        self.pending = true;
        self
    }

    /// Make the tenant's database in a queued job instead of during the call: the row and the
    /// domains are written at once, and `create_with` returns without waiting for the database,
    /// the migrations or the seeder (the PHP `JobPipeline` with `shouldBeQueued`). Until the job
    /// is done the tenant answers 503 on its domains and `TenantCreated` is not dispatched. If
    /// the job fails the tenant is deleted again and `TenantProvisioningFailed` is dispatched.
    /// The application needs a queue worker (or the `sync` queue, which runs it on the spot).
    #[must_use]
    pub fn queued(mut self) -> Self {
        self.queued = true;
        self
    }
}

/// A database name must be a plain identifier, away from the names the package generates.
async fn check_database_name(config: &TenancyConfig, name: &str) -> laravel::Result<()> {
    let bad = |reason| Err(Error::InvalidDatabaseName(name.to_owned(), reason).into());
    if name.is_empty() || name.len() > 63 {
        return bad("it must be 1 to 63 characters");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return bad("it may only contain letters, numbers, `_` and `-`");
    }
    if name.starts_with(&config.database_prefix) {
        return bad(
            "it cannot start with the configured database prefix, which is for generated names",
        );
    }
    // Tenants that name their own database are few, so scanning them beats a JSON-path query
    // that every supported database spells differently.
    let named = Tenancy::central(async {
        Tenant::query()
            .filter(Tenant::data.is_not_null())
            .get()
            .await
    })
    .await?;
    let taken = named
        .iter()
        .find(|tenant| tenant.get::<String>(DATABASE_NAME_KEY).as_deref() == Some(name));
    if taken.is_some() {
        return bad("another tenant already uses it");
    }
    Ok(())
}

pub struct Tenants;

impl Tenants {
    /// Create the tenant row, its domains, its database, and run its migrations.
    ///
    /// All or nothing: if any step fails after the tenant row exists, the tenant is deleted
    /// again (row, domains, database) and the original error is returned.
    pub async fn create(id: &str, domains: &[&str]) -> laravel::Result<Tenant> {
        Self::create_with(NewTenant::new().id(id).domains(domains.iter().copied())).await
    }

    /// Create a tenant whose id comes from `TenancyConfig::id_generator`.
    pub async fn create_generated(domains: &[&str]) -> laravel::Result<Tenant> {
        Self::create_with(NewTenant::new().domains(domains.iter().copied())).await
    }

    /// Create a tenant from a [`NewTenant`]. See [`create`](Self::create) for the guarantees.
    pub async fn create_with(mut new: NewTenant) -> laravel::Result<Tenant> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        // A configuration that cannot work is refused before anything is written, so there is
        // nothing to clean up (the cleanup itself would use the same unsupported SQL).
        if config.schema_per_tenant && !config.is_postgres() {
            return Err(Error::SchemaModeNeedsPostgres.into());
        }
        if config.rls.is_some() && new.data.contains_key(DATABASE_NAME_KEY) {
            return Err(Error::NotInRlsMode("a database name of its own").into());
        }
        for reserved in RESERVED_KEYS
            .iter()
            .filter(|key| **key != DATABASE_NAME_KEY)
        {
            if new.data.contains_key(*reserved) {
                return Err(Error::ReservedDataKey((*reserved).to_owned()).into());
            }
        }
        if let Some(key) = new.data.keys().find(|key| key.starts_with(CONFIG_PREFIX)) {
            return Err(Error::ReservedDataKey(key.clone()).into());
        }
        if new.queued && new.pending {
            return Err(Error::CannotCombine("`queued`", "`pending`").into());
        }
        if new.queued {
            new.data.insert(
                PROVISIONING_KEY.to_owned(),
                serde_json::json!({ "since": Timestamp::now().to_string() }),
            );
        }
        if config.database_users {
            Self::check_database_users(&config)?;
        }
        if let Some(Value::String(name)) = new.data.get(DATABASE_NAME_KEY) {
            check_database_name(&config, name).await?;
        } else if new.data.contains_key(DATABASE_NAME_KEY) {
            return Err(Error::InvalidDatabaseName(String::new(), "it must be a string").into());
        }

        if config.database_users {
            let role = DatabaseCredentials::generate();
            new.data.insert(
                DATABASE_CREDENTIALS_KEY.to_owned(),
                Value::String(role.encrypt()?),
            );
        }

        // An id that was asked for is used as is; a generated one is retried on a collision.
        let (id, tenant) = match &new.id {
            Some(id) => (id.clone(), Self::insert(&new, id).await?),
            None => {
                let mut attempt = 0;
                loop {
                    let id = config.id_generator.generate().ok_or(Error::NoIdGenerator)?;
                    match Self::insert(&new, &id).await {
                        Ok(tenant) => break (id, tenant),
                        Err(error)
                            if attempt < 4
                                && error
                                    .downcast_ref::<Error>()
                                    .is_some_and(|e| matches!(e, Error::TenantExists(_))) =>
                        {
                            attempt += 1;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
        };
        let id = id.as_str();

        let provisioned = async {
            Tenancy::central(async {
                for domain in &new.domains {
                    create!(Domain {
                        domain: domain.clone(),
                        tenant_id: id.to_owned()
                    })
                    .await?;
                }
                Ok::<_, laravel::Error>(())
            })
            .await?;
            if new.queued {
                crate::provisioning::ProvisionTenant {
                    tenant_id: id.to_owned(),
                }
                .dispatch()
                .await?;
            } else {
                Self::provision(id).await?;
            }
            Ok::<_, laravel::Error>(())
        }
        .await;

        if let Err(error) = provisioned {
            if let Err(cleanup) = Self::delete(id).await {
                tracing::error!(tenant = id, %cleanup, "could not clean up a tenant that failed to provision");
            }
            return Err(error);
        }

        if new.queued {
            // The job announces the tenant when its database is ready.
            return Ok(tenant);
        }
        if new.pending {
            laravel::event::dispatch(PendingTenantCreated(tenant.clone())).await?;
        }
        laravel::event::dispatch(TenantCreated(tenant.clone())).await?;
        Ok(tenant)
    }

    /// The steps that turn a tenant row into a working tenant: its database, its migrations, the
    /// seeder (with `seed_on_create`) and its storage link. `create_with` runs them in line, or in
    /// a queued job for a [`NewTenant::queued`] tenant.
    pub(crate) async fn provision(id: &str) -> laravel::Result<()> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        Self::create_database(&config, id).await?;
        Self::migrate(&config, id, |_| {}).await?;
        if config.seed_on_create {
            Self::seed(id, config.tenant_seeder.as_deref()).await?;
        }
        if crate::links::StorageLinks::enabled() {
            crate::links::StorageLinks::link(id)?;
        }
        Ok(())
    }

    /// What the queued job does: provision the tenant, then let it be served and announce it. When
    /// a step fails the tenant is deleted again, `TenantProvisioningFailed` is dispatched and the
    /// error is returned. Running it for a tenant that is gone, or that is not provisioning, does
    /// nothing, so a job that is delivered twice is harmless.
    pub async fn finish_provisioning(id: &str) -> laravel::Result<()> {
        let Some(tenant) = Self::find(id).await? else {
            return Ok(());
        };
        if !tenant.is_provisioning() {
            return Ok(());
        }
        let outcome = async {
            Self::provision(id).await?;
            Self::edit_data(id, |data| {
                data.remove(PROVISIONING_KEY);
            })
            .await
        }
        .await;
        if let Err(error) = outcome {
            if let Err(cleanup) = Self::delete(id).await {
                tracing::error!(tenant = id, %cleanup, "could not clean up a tenant that failed to provision");
            }
            laravel::event::dispatch(TenantProvisioningFailed {
                tenant_id: id.to_owned(),
                message: error.to_string(),
            })
            .await?;
            return Err(error);
        }
        let tenant = Self::find(id)
            .await?
            .ok_or_else(|| Error::NoSuchTenant(id.to_owned()))?;
        laravel::event::dispatch(TenantCreated(tenant)).await
    }

    /// `database_users` needs a server database and a URL with room for the role.
    fn check_database_users(config: &TenancyConfig) -> laravel::Result<()> {
        if config.is_sqlite() {
            return Err(Error::DatabaseUsersUnsupported("with SQLite, which has no users").into());
        }
        if config.schema_per_tenant {
            return Err(
                Error::DatabaseUsersUnsupported("together with `schema_per_tenant`").into(),
            );
        }
        if !config.is_mysql() && !config.is_postgres() {
            return Err(Error::DatabaseUsersUnsupported("with this database").into());
        }
        let template = &config.tenant_url_template;
        if !template.contains("{user}") || !template.contains("{password}") {
            return Err(Error::DatabaseUsersNeedPlaceholders.into());
        }
        Ok(())
    }

    /// Create the tenant's role and give it rights on its database alone.
    async fn create_database_role(
        config: &TenancyConfig,
        id: &str,
        database: &str,
    ) -> laravel::Result<()> {
        let role = Tenancy::database_credentials(config, id)
            .await?
            .ok_or_else(|| Error::MissingDatabaseCredentials(id.to_owned()))?;
        role.assert_plain()?;
        let (user, password) = (&role.username, &role.password);
        let db = config.quote_name(database);
        let statements: Vec<String> = if config.is_mysql() {
            vec![
                format!("CREATE USER '{user}'@'%' IDENTIFIED BY '{password}'"),
                format!("GRANT ALL PRIVILEGES ON {db}.* TO '{user}'@'%'"),
            ]
        } else {
            vec![
                format!("CREATE ROLE \"{user}\" LOGIN PASSWORD '{password}'"),
                format!("ALTER DATABASE {db} OWNER TO \"{user}\""),
                format!("REVOKE CONNECT ON DATABASE {db} FROM PUBLIC"),
            ]
        };
        for sql in statements {
            db::connection(CENTRAL_CONNECTION)?
                .query(AssertSqlSafe(sql))
                .unprepared()
                .await?;
        }
        Ok(())
    }

    /// Drop the tenant's role, if it has one. Run after its database is gone.
    async fn drop_database_role(config: &TenancyConfig, id: &str) -> laravel::Result<()> {
        let Some(role) = Tenancy::database_credentials(config, id).await? else {
            return Ok(());
        };
        role.assert_plain()?;
        let user = &role.username;
        let sql = if config.is_mysql() {
            format!("DROP USER IF EXISTS '{user}'@'%'")
        } else {
            format!("DROP ROLE IF EXISTS \"{user}\"")
        };
        db::connection(CENTRAL_CONNECTION)?
            .query(AssertSqlSafe(sql))
            .unprepared()
            .await?;
        Ok(())
    }

    /// Give a tenant's role a new password (`database_users`) and make the next connection use
    /// it. The old password stops working at once.
    pub async fn rotate_database_password(id: &str) -> laravel::Result<()> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let current = Tenancy::database_credentials(&config, id)
            .await?
            .ok_or_else(|| Error::MissingDatabaseCredentials(id.to_owned()))?;
        let next = DatabaseCredentials {
            username: current.username.clone(),
            password: laravel::str::random(40),
        };
        next.assert_plain()?;
        let sql = if config.is_mysql() {
            format!(
                "ALTER USER '{}'@'%' IDENTIFIED BY '{}'",
                next.username, next.password
            )
        } else {
            format!(
                "ALTER ROLE \"{}\" PASSWORD '{}'",
                next.username, next.password
            )
        };
        db::connection(CENTRAL_CONNECTION)?
            .query(AssertSqlSafe(sql))
            .unprepared()
            .await?;
        let cipher = next.encrypt()?;
        Self::edit_data(id, |data| {
            data.insert(DATABASE_CREDENTIALS_KEY.to_owned(), Value::String(cipher));
        })
        .await?;
        Tenancy::forget_connection(&config, id);
        Ok(())
    }

    /// Insert the tenant row, refusing an id that exists. Only a tenant inserted here is ours to
    /// clean up later.
    async fn insert(new: &NewTenant, id: &str) -> laravel::Result<Tenant> {
        assert_safe(id)?;
        let exists = Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::id.eq(id.to_owned()))
                .first()
                .await
        })
        .await?
        .is_some();
        if exists {
            return Err(Error::TenantExists(id.to_owned()).into());
        }
        laravel::event::dispatch(CreatingTenant(id.to_owned())).await?;
        let data = (!new.data.is_empty()).then(|| Json(Value::Object(new.data.clone())));
        let pending_since = new.pending.then(Timestamp::now);
        Tenancy::central(async {
            create!(Tenant {
                id: id.to_owned(),
                data,
                pending_since
            })
            .await
        })
        .await
    }

    // ---- domains

    /// The domains of a tenant, ordered by name.
    pub async fn domains(id: &str) -> laravel::Result<Vec<Domain>> {
        let mut domains = Tenancy::central(async {
            Domain::query()
                .filter(Domain::tenant_id.eq(id.to_owned()))
                .get()
                .await
        })
        .await?;
        domains.sort_by(|a, b| a.domain.cmp(&b.domain));
        Ok(domains)
    }

    /// Attach a domain to an existing tenant (`createDomain`). The name is normalised, and a name
    /// another tenant (or this one) already has is a `DomainOccupied` conflict.
    pub async fn add_domain(id: &str, domain: &str) -> laravel::Result<Domain> {
        if Self::find(id).await?.is_none() {
            return Err(Error::NoSuchTenant(id.to_owned()).into());
        }
        Tenancy::central(async {
            create!(Domain {
                domain: domain.to_owned(),
                tenant_id: id.to_owned()
            })
            .await
        })
        .await
    }

    /// Remove a domain. Returns whether it existed. Cached resolutions are dropped at once.
    pub async fn remove_domain(domain: &str) -> laravel::Result<bool> {
        let name = crate::resolvers::normalize_domain(domain)?;
        let found = Tenancy::central(async {
            Domain::query()
                .filter(Domain::domain.eq(name))
                .first()
                .await
        })
        .await?;
        match found {
            Some(row) => {
                Tenancy::central(async { row.delete().await }).await?;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// A URL on the tenant's first domain, for jobs, mail and commands that have no request to
    /// take the host from (`RootUrlBootstrapper`). The scheme and port come from
    /// `tenant_url_scheme` and `tenant_url_port`; `path` must be a local path.
    pub async fn url(id: &str, path: &str) -> laravel::Result<String> {
        crate::impersonation::assert_local_path(path)?;
        if Self::find(id).await?.is_none() {
            return Err(Error::NoSuchTenant(id.to_owned()).into());
        }
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let domain = Tenancy::central(async {
            Domain::query()
                .filter(Domain::tenant_id.eq(id.to_owned()))
                .order_by("id")
                .first()
                .await
        })
        .await?
        .ok_or_else(|| Error::TenantHasNoDomain(id.to_owned()))?;
        let port = config
            .tenant_url_port
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        Ok(format!(
            "{}://{}{port}{path}",
            config.tenant_url_scheme, domain.domain
        ))
    }

    // ---- seeding and iteration

    /// Run a seeder against a tenant's database (`SeedDatabase`). `None` runs the configured
    /// `tenant_seeder`, then the application's default seeder. The seeder runs inside the
    /// tenant's scope, so `create!`, the query builder and tenant-aware services all target it.
    pub async fn seed(id: &str, seeder: Option<&str>) -> laravel::Result<()> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        let name = seeder.or(config.tenant_seeder.as_deref());
        let seeders = laravel::resolve::<laravel::db::Seeders>().await?;
        let seeder = seeders.find(name)?;
        Tenancy::run_for(id, (seeder.run)()).await??;
        laravel::event::dispatch(crate::events::DatabaseSeeded(id.to_owned())).await
    }

    /// Run `work` once for each tenant, one after the other, each inside its own scope
    /// (`tenancy()->runForMultiple()`). It stops at the first error and returns it.
    pub async fn run_for_each<F, Fut, T>(tenants: Vec<Tenant>, work: F) -> laravel::Result<Vec<T>>
    where
        F: Fn(Tenant) -> Fut,
        Fut: std::future::Future<Output = laravel::Result<T>>,
    {
        let mut results = Vec::with_capacity(tenants.len());
        for tenant in tenants {
            let output = Tenancy::run(&tenant, work(tenant.clone())).await??;
            results.push(output);
        }
        Ok(results)
    }

    /// [`run_for_each`](Self::run_for_each) over the tenants with these ids. An id that does not
    /// exist is an error, so a typo is never silently skipped.
    pub async fn run_for_ids<F, Fut, T>(ids: &[&str], work: F) -> laravel::Result<Vec<T>>
    where
        F: Fn(Tenant) -> Fut,
        Fut: std::future::Future<Output = laravel::Result<T>>,
    {
        let mut tenants = Vec::with_capacity(ids.len());
        for id in ids {
            tenants.push(
                Self::find(id)
                    .await?
                    .ok_or_else(|| Error::NoSuchTenant((*id).to_owned()))?,
            );
        }
        Self::run_for_each(tenants, work).await
    }

    /// [`run_for_each`](Self::run_for_each) over every tenant that is not pending.
    pub async fn run_for_all<F, Fut, T>(work: F) -> laravel::Result<Vec<T>>
    where
        F: Fn(Tenant) -> Fut,
        Fut: std::future::Future<Output = laravel::Result<T>>,
    {
        let tenants = Self::all()
            .await?
            .into_iter()
            .filter(|tenant| {
                !tenant.is_pending() && !tenant.is_provisioning() && !tenant.is_deleting()
            })
            .collect();
        Self::run_for_each(tenants, work).await
    }

    /// Drop a tenant's database and build it again from the migrations (`migrate:fresh`).
    /// **Everything in the database is lost.** The row, domains, data and files are kept.
    pub async fn recreate(id: &str) -> laravel::Result<usize> {
        assert_safe(id)?;
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        if config.rls.is_some() {
            return Err(Error::NotInRlsMode("rebuilding a tenant's database").into());
        }
        if Self::find(id).await?.is_none() {
            return Err(Error::NoSuchTenant(id.to_owned()).into());
        }
        Tenancy::forget_connection(&config, id);
        Self::drop_database(&config, id).await?;
        Self::create_database(&config, id).await?;
        Self::migrate(&config, id, |_| {}).await
    }

    // ---- data

    /// The tenant, if it exists.
    pub async fn find(id: &str) -> laravel::Result<Option<Tenant>> {
        Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::id.eq(id.to_owned()))
                .first()
                .await
        })
        .await
    }

    /// A value from a tenant's `data`.
    pub async fn get<T: serde::de::DeserializeOwned>(
        id: &str,
        key: &str,
    ) -> laravel::Result<Option<T>> {
        Ok(Self::find(id).await?.and_then(|tenant| tenant.get(key)))
    }

    /// Set an entry of a tenant's `data`. It is a read-modify-write: two writers racing on the
    /// same tenant can overwrite each other's change. `tenancy_db_name` and `maintenance_mode`
    /// have dedicated methods and are refused here: changing them would repoint or stop a tenant.
    pub async fn set(id: &str, key: &str, value: impl Serialize) -> laravel::Result<()> {
        if is_reserved(key) {
            return Err(Error::ReservedDataKey(key.to_owned()).into());
        }
        let value =
            serde_json::to_value(value).map_err(|error| laravel::Error::msg(error.to_string()))?;
        Self::edit_data(id, |data| {
            data.insert(key.to_owned(), value);
        })
        .await
    }

    /// Remove an entry of a tenant's `data`.
    pub async fn forget(id: &str, key: &str) -> laravel::Result<()> {
        if is_reserved(key) {
            return Err(Error::ReservedDataKey(key.to_owned()).into());
        }
        Self::edit_data(id, |data| {
            data.remove(key);
        })
        .await
    }

    pub(crate) async fn edit_data(
        id: &str,
        change: impl FnOnce(&mut Map<String, Value>),
    ) -> laravel::Result<()> {
        let mut tenant = Self::find(id)
            .await?
            .ok_or_else(|| Error::NoSuchTenant(id.to_owned()))?;
        let mut data = match tenant.data.take() {
            Some(Json(Value::Object(map))) => map,
            _ => Map::new(),
        };
        change(&mut data);
        let data = Some(Json(Value::Object(data)));
        Tenancy::central(async { update!(tenant { data }).await }).await
    }

    // ---- maintenance

    /// Put a tenant in maintenance mode (`tenants:down`). Requests through
    /// `check_tenant_for_maintenance_mode` get a 503 until [`up`](Self::up).
    pub async fn down(id: &str, retry_after: Option<u32>) -> laravel::Result<()> {
        Self::down_with_secret(id, retry_after, None).await
    }

    /// [`down`](Self::down), with a secret that lets someone through: visiting a page of the tenant
    /// with `?tenancy_bypass=<secret>` sets a cookie that bypasses the 503 for the next 12 hours
    /// (`artisan down --secret`). Only a SHA-256 of the secret is stored. Use a long random
    /// value: it travels in a URL.
    pub async fn down_with_secret(
        id: &str,
        retry_after: Option<u32>,
        secret: Option<&str>,
    ) -> laravel::Result<()> {
        let secret_hash = match secret {
            None => None,
            Some(secret) => {
                let valid = !secret.is_empty()
                    && secret.len() <= 128
                    && secret
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.~".contains(c));
                if !valid {
                    return Err(Error::InvalidMaintenanceSecret.into());
                }
                Some(maintenance_secret_hash(secret))
            }
        };
        let mode = serde_json::json!({
            "since": Timestamp::now().to_string(),
            "retry_after": retry_after,
            "secret_hash": secret_hash,
        });
        Self::edit_data(id, |data| {
            data.insert(MAINTENANCE_KEY.to_owned(), mode);
        })
        .await?;
        laravel::event::dispatch(TenantMaintenanceModeEnabled(id.to_owned())).await
    }

    /// Take a tenant out of maintenance mode (`tenants:up`).
    pub async fn up(id: &str) -> laravel::Result<()> {
        Self::edit_data(id, |data| {
            data.remove(MAINTENANCE_KEY);
        })
        .await?;
        laravel::event::dispatch(TenantMaintenanceModeDisabled(id.to_owned())).await
    }

    // ---- pending pool

    /// Create `count` tenants ahead of time, with generated ids, migrated and ready.
    pub async fn create_pending(count: usize) -> laravel::Result<Vec<Tenant>> {
        let mut created = Vec::with_capacity(count);
        for _ in 0..count {
            created.push(Self::create_with(NewTenant::new().pending()).await?);
        }
        Ok(created)
    }

    pub async fn pending_count() -> laravel::Result<usize> {
        Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::pending_since.is_not_null())
                .count()
                .await
        })
        .await
        .map(|count| count as usize)
    }

    /// Hand out a pending tenant, attaching `domains` to it, or `None` when the pool is empty.
    /// Claiming is a single `UPDATE ... WHERE pending_since IS NOT NULL`, so two callers never
    /// get the same tenant.
    pub async fn pull_pending(domains: &[&str]) -> laravel::Result<Option<Tenant>> {
        let candidates = Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::pending_since.is_not_null())
                .order_by("pending_since")
                .limit(10)
                .get()
                .await
        })
        .await?;
        for candidate in candidates {
            let id = candidate.id.clone();
            let claimed = Tenancy::central(async {
                update!(Tenant::query().filter(
                    Tenant::id.eq(id.clone()) & Tenant::pending_since.is_not_null()
                ) {
                    pending_since: None::<Timestamp>,
                })
                .await
            })
            .await?;
            if claimed == 0 {
                continue; // someone else got it
            }
            crate::resolvers::forget_cached().await?;
            let attached = Tenancy::central(async {
                for domain in domains {
                    create!(Domain {
                        domain: (*domain).to_owned(),
                        tenant_id: id.clone()
                    })
                    .await?;
                }
                Ok::<_, laravel::Error>(())
            })
            .await;
            if let Err(error) = attached {
                // Put it back rather than hand out a tenant without the domains it was asked for.
                let _ = Tenancy::central(async {
                    update!(Tenant::query().filter(Tenant::id.eq(id.clone())) {
                        pending_since: Some(Timestamp::now()),
                    })
                    .await
                })
                .await;
                return Err(error);
            }
            let tenant = Self::find(&id).await?;
            if let Some(tenant) = &tenant {
                laravel::event::dispatch(PendingTenantPulled(tenant.clone())).await?;
            }
            return Ok(tenant);
        }
        Ok(None)
    }

    /// Delete pending tenants, all of them or only those waiting longer than `older_than`.
    /// Returns how many were deleted.
    pub async fn clear_pending(older_than: Option<std::time::Duration>) -> laravel::Result<usize> {
        let pending = Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::pending_since.is_not_null())
                .get()
                .await
        })
        .await?;
        let cutoff = older_than.map(|age| Timestamp::now() - age);
        let mut deleted = 0;
        for tenant in pending {
            let old_enough = match (cutoff, tenant.pending_since) {
                (Some(cutoff), Some(since)) => since <= cutoff,
                _ => true,
            };
            if old_enough {
                Self::delete(&tenant.id).await?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// Delete the tenant: its connection, its database, its domains and its row
    /// (`DeleteDatabase` + the model's `deleting` event in PHP).
    pub async fn delete(id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        let config = laravel::config::config().section::<TenancyConfig>().clone();

        laravel::event::dispatch(DeletingTenant(id.to_owned())).await?;
        if config.rls.is_some() {
            // The tenant's rows live in the shared tables: remove them while its pool still exists.
            crate::rls::Rls::delete_rows(id).await?;
        }
        Tenancy::forget_connection(&config, id);
        if crate::links::StorageLinks::enabled()
            && let Err(error) = crate::links::StorageLinks::unlink(id)
        {
            // Something that is not our link sits there. It stays, and it does not stop the delete.
            tracing::warn!(tenant = id, %error, "left a storage link in place");
        }
        Self::delete_storage(&config, id).await?;
        crate::storage_disks::TenantStorage::delete_rows(id).await?;
        Self::drop_database(&config, id).await?;
        Tenancy::central(async {
            Domain::query()
                .filter(Domain::tenant_id.eq(id.to_owned()))
                .delete()
                .await?;
            // The tenant's databases are gone, so the copies it held are too
            // (`DeleteAllTenantMappings` in PHP).
            db::table("tenant_resources")
                .connection(CENTRAL_CONNECTION)
                .filter(db::col("tenant_id").eq(id.to_owned()))
                .delete()
                .await?;
            Tenant::query()
                .filter(Tenant::id.eq(id.to_owned()))
                .delete()
                .await?;
            Ok::<_, laravel::Error>(())
        })
        .await?;

        // Bulk deletes skip model events, so drop the cached resolutions by hand.
        crate::resolvers::forget_cached().await?;
        laravel::event::dispatch(TenantDeleted(id.to_owned())).await
    }

    /// Delete a tenant in a queued job instead of during the call: the tenant stops being served
    /// at once (404 on its domains and by id), and the job then removes its files, database and
    /// rows exactly as [`delete`](Self::delete) does, with its events. The job tries three times.
    /// If it still fails, `TenantDeletionFailed` is dispatched and the tenant stays hidden; call
    /// this again (or `delete`) to retry. Calling it for a tenant already marked is allowed.
    pub async fn delete_queued(id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        let tenant = Self::find(id)
            .await?
            .ok_or_else(|| Error::NoSuchTenant(id.to_owned()))?;
        let was_marked = tenant.is_deleting();
        if !was_marked {
            Self::edit_data(id, |data| {
                data.insert(
                    DELETING_KEY.to_owned(),
                    serde_json::json!({ "since": Timestamp::now().to_string() }),
                );
            })
            .await?;
        }
        let queued = crate::provisioning::DeprovisionTenant {
            tenant_id: id.to_owned(),
        }
        .dispatch()
        .await;
        if let Err(error) = queued {
            // Nothing will delete it, so do not leave it hidden.
            if !was_marked {
                Self::edit_data(id, |data| {
                    data.remove(DELETING_KEY);
                })
                .await?;
            }
            return Err(error);
        }
        Ok(())
    }

    /// Delete `tenants/<id>/` on the configured storage disk, if there is one (`DeleteTenantStorage`).
    pub async fn delete_storage(config: &TenancyConfig, id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        let Some(name) = &config.storage_disk else {
            return Ok(());
        };
        let disk = laravel::storage::disk(name)?;
        let root = crate::TenantDisk::root_of(id);
        if disk.directory_exists(&root).await? {
            disk.delete_directory(&root).await?;
        }
        Ok(())
    }

    /// `CREATE DATABASE`. SQLite creates its file on first connect, so there is nothing to do.
    pub async fn create_database(config: &TenancyConfig, id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        if config.rls.is_some() {
            // Tenants share the database, so there is none to create.
            return Ok(());
        }
        laravel::event::dispatch(CreatingDatabase(id.to_owned())).await?;
        if config.schema_per_tenant && !config.is_postgres() {
            return Err(Error::SchemaModeNeedsPostgres.into());
        }
        if !config.is_sqlite() {
            let database = Tenancy::database_name(config, id).await?;
            let kind = if config.schema_per_tenant {
                "SCHEMA"
            } else {
                "DATABASE"
            };
            let sql = format!("CREATE {kind} {}", config.quote_name(&database));
            db::connection(CENTRAL_CONNECTION)?
                .query(AssertSqlSafe(sql))
                .unprepared()
                .await?;
            if config.database_users {
                Self::create_database_role(config, id, &database).await?;
            }
        }
        laravel::event::dispatch(DatabaseCreated(id.to_owned())).await
    }

    /// `DROP DATABASE IF EXISTS`, or delete the SQLite file.
    pub async fn drop_database(config: &TenancyConfig, id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        if config.rls.is_some() {
            return Ok(());
        }
        laravel::event::dispatch(DeletingDatabase(id.to_owned())).await?;
        let database = Tenancy::database_name(config, id).await?;
        if config.is_sqlite() {
            if let Some(path) = config.sqlite_path_of(&database) {
                match std::fs::remove_file(path) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(laravel::Error::msg(error.to_string()));
                    }
                    _ => {}
                }
            }
        } else {
            let sql = if config.schema_per_tenant {
                format!(
                    "DROP SCHEMA IF EXISTS {} CASCADE",
                    config.quote_name(&database)
                )
            } else if config.force_drop_database && config.is_postgres() {
                format!(
                    "DROP DATABASE IF EXISTS {} WITH (FORCE)",
                    config.quote_name(&database)
                )
            } else {
                format!("DROP DATABASE IF EXISTS {}", config.quote_name(&database))
            };
            db::connection(CENTRAL_CONNECTION)?
                .query(AssertSqlSafe(sql))
                .unprepared()
                .await?;
            if config.database_users {
                Self::drop_database_role(config, id).await?;
            }
        }
        laravel::event::dispatch(DatabaseDeleted(id.to_owned())).await
    }

    /// Run `config.tenant_migrations` on one tenant. Returns how many ran.
    pub async fn migrate(
        config: &TenancyConfig,
        id: &str,
        starting: impl FnMut(&str),
    ) -> laravel::Result<usize> {
        if config.rls.is_some() {
            // One shared schema, migrated once with `migrate`.
            return Ok(0);
        }
        laravel::event::dispatch(MigratingDatabase(id.to_owned())).await?;
        let name = Tenancy::ensure_connection(config, id).await?;
        let migrator = Migrator {
            connection: db::connection(&name)?,
            migrations: &config.tenant_migrations,
        };
        let ran = migrator.migrate(starting).await?;
        laravel::event::dispatch(DatabaseMigrated(id.to_owned(), ran)).await?;
        Ok(ran)
    }

    /// The names of the tenant migrations that have not run on this tenant, in the order they
    /// would run (`tenants:migrate --pretend`). Changes nothing.
    pub async fn pending_migrations(
        config: &TenancyConfig,
        id: &str,
    ) -> laravel::Result<Vec<String>> {
        let name = Tenancy::ensure_connection(config, id).await?;
        let migrator = Migrator {
            connection: db::connection(&name)?,
            migrations: &config.tenant_migrations,
        };
        let ran: std::collections::HashSet<String> = migrator
            .ran()
            .await?
            .into_iter()
            .map(|ran| ran.name)
            .collect();
        // `by_name` is sorted by name, which is the order the migrator runs them in.
        Ok(migrator
            .migrations
            .by_name()
            .into_keys()
            .filter(|name| !ran.contains(*name))
            .map(str::to_owned)
            .collect())
    }

    pub async fn all() -> laravel::Result<Vec<Tenant>> {
        Tenancy::central(async { Tenant::query().get().await }).await
    }
}
