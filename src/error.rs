//! The package's typed errors. Each one carries the HTTP status it should answer with, so a
//! handler or middleware that returns it with `?` responds correctly.
//! Match one with `error.downcast_ref::<tenancy::Error>()`.

use laravel::errors::Status;

#[derive(Debug, thiserror::Error, Status)]
pub enum Error {
    #[error("tenant id `{0}` may only contain letters, numbers, `_` and `-`")]
    #[status(422)]
    InvalidId(String),
    #[error("tenant `{0}` already exists")]
    #[status(409)]
    TenantExists(String),
    #[error("a domain cannot be empty")]
    #[status(422)]
    EmptyDomain,
    #[error("domain `{0}` is already used by a tenant")]
    #[status(409)]
    DomainOccupied(String),
    #[error("path `{0}` would leave the tenant's storage directory")]
    #[status(400)]
    InvalidPath(String),
    #[error("invalid storage disk: {0}")]
    #[status(422)]
    InvalidStorageDisk(String),
    #[error("no `storage_disk` is configured (set `TenancyConfig::storage_disk`)")]
    NoStorageDisk,
    #[error("no tenant id was given and no `id_generator` is configured")]
    #[status(422)]
    NoIdGenerator,
    #[error("invalid database name `{0}`: {1}")]
    #[status(422)]
    InvalidDatabaseName(String, &'static str),
    #[error("`{0}` is reserved: it cannot be changed with the generic data setters")]
    #[status(422)]
    ReservedDataKey(String),
    #[error("the impersonation token is invalid, expired or already used")]
    #[status(403)]
    InvalidImpersonationToken,
    #[error("invalid redirect `{0}`: it must be a path on this site")]
    #[status(422)]
    InvalidRedirect(String),
    #[error("this session belongs to another tenant")]
    #[status(403)]
    SessionBelongsToAnotherTenant,
    #[error("invalid RLS configuration: {0}")]
    InvalidRlsConfig(String),
    #[error("{0} is not available with row-level security: tenants share one database")]
    NotInRlsMode(&'static str),
    #[error("`schema_per_tenant` needs a PostgreSQL `tenant_url_template`")]
    SchemaModeNeedsPostgres,
    #[error("`database_users` needs `{{user}}` and `{{password}}` in `tenant_url_template`")]
    DatabaseUsersNeedPlaceholders,
    #[error("`database_users` is not supported {0}")]
    DatabaseUsersUnsupported(&'static str),
    #[error(
        "tenant `{0}` has no database credentials; it was created before `database_users` was on"
    )]
    MissingDatabaseCredentials(String),
    #[error("tenant `{0}` has no domain to build a URL on")]
    #[status(404)]
    TenantHasNoDomain(String),
    #[error("no asset at `{0}`")]
    #[status(404)]
    AssetNotFound(String),
    #[error("tenant `{0}` does not exist")]
    #[status(404)]
    NoSuchTenant(String),
    #[error("a maintenance secret is 1 to 128 letters, digits, `-`, `_`, `.` or `~`")]
    #[status(422)]
    InvalidMaintenanceSecret,
    #[error("cannot link tenant files: {0}")]
    #[status(500)]
    StorageLink(String),
    #[error("a configuration name is 1 to 64 letters, digits or `_`, not `{0}`")]
    #[status(422)]
    InvalidConfigName(String),
    #[error("invalid configuration overrides for {0}")]
    #[status(422)]
    InvalidConfigOverrides(String),
    #[error(
        "a cache tag is 1 to 128 letters, digits, `_`, `-` or `.`, and a set needs at least one: `{0}`"
    )]
    #[status(422)]
    InvalidCacheTag(String),
    #[error("`{0}` cannot be the path of a tenant asset")]
    #[status(422)]
    InvalidAssetPath(String),
    #[error("invalid mail settings: {0}")]
    #[status(422)]
    InvalidMailSettings(String),
    #[error("the tenant has no mail settings")]
    #[status(500)]
    MailNotConfigured,
    #[error(
        "a query on tenant table `{table}` ran on the central connection inside the scope of tenant `{tenant}`: the work lost its tenant connection (a queued job without `tenant_scoped`?). Use `Tenancy::central(..)` if the central connection is meant"
    )]
    #[status(500)]
    TenantScopeLostItsConnection { table: String, tenant: String },
    #[error("`ATTACH` is not allowed on a tenant connection")]
    #[status(403)]
    SqliteAttachRefused,
    #[error("tenant `{0}` is under maintenance")]
    #[status(503)]
    TenantInMaintenance(String),

    // Identification: the request could not be tied to a tenant.
    #[error("no tenant is registered on domain `{0}`")]
    #[status(404)]
    TenantNotFoundOnDomain(String),
    #[error("`{0}` is not a subdomain of a central domain")]
    #[status(404)]
    NotASubdomain(String),
    #[error("no tenant has the id `{0}`")]
    #[status(404)]
    TenantNotFound(String),
    #[error("the request carries no tenant identifier (header or query parameter)")]
    #[status(400)]
    MissingTenantIdentifier,
    #[error("the route has no `{0}` parameter to identify the tenant")]
    #[status(500)]
    RouteIsMissingTenantParameter(String),
    #[error("tenant `{0}` is still in the pending pool")]
    #[status(404)]
    TenantIsPending(String),
    #[error("tenant `{0}` is still being set up")]
    #[status(503)]
    TenantIsProvisioning(String),
    #[error("tenant `{0}` is being deleted")]
    #[status(404)]
    TenantIsDeleting(String),
    #[error("{0} cannot be combined with {1}")]
    #[status(422)]
    CannotCombine(&'static str, &'static str),
    #[error("`{0}` is a central domain, tenants are not served from it")]
    #[status(404)]
    CentralDomain(String),
    #[error("`{0}` is not a central domain, this route is for the central application")]
    #[status(404)]
    NotACentralDomain(String),
}

impl Error {
    /// Whether this error means "the request could not be tied to a tenant", as opposed to a
    /// misconfiguration or a failure of the system underneath.
    pub fn is_identification_failure(&self) -> bool {
        matches!(
            self,
            Self::TenantNotFoundOnDomain(_)
                | Self::NotASubdomain(_)
                | Self::TenantNotFound(_)
                | Self::TenantIsPending(_)
                | Self::TenantIsProvisioning(_)
                | Self::TenantIsDeleting(_)
                | Self::MissingTenantIdentifier
                | Self::CentralDomain(_)
                | Self::NotACentralDomain(_)
        )
    }
}
