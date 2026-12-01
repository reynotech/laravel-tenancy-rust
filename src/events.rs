use crate::models::Tenant;

/// Dispatched after `Tenancy::run` switched the connection to the tenant's database. Carries the
/// tenant id: the scope can start from an id alone, without loading the tenant row.
#[derive(Clone, Debug)]
pub struct TenancyInitialized(pub String);

/// Dispatched when the scope given to `Tenancy::run` finishes.
#[derive(Clone, Debug)]
pub struct TenancyEnded(pub String);

#[derive(Clone, Debug)]
pub struct TenantCreated(pub Tenant);

#[derive(Clone, Debug)]
pub struct TenantDeleted(pub String);

/// Dispatched after a seeder ran against a tenant's database.
#[derive(Clone, Debug)]
pub struct DatabaseSeeded(pub String);
