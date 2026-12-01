use crate::models::Tenant;

/// Dispatched after `Tenancy::run` switched the connection to the tenant's database.
#[derive(Clone, Debug)]
pub struct TenancyInitialized(pub Tenant);

/// Dispatched when the scope given to `Tenancy::run` finishes.
#[derive(Clone, Debug)]
pub struct TenancyEnded(pub Tenant);

#[derive(Clone, Debug)]
pub struct TenantCreated(pub Tenant);

#[derive(Clone, Debug)]
pub struct TenantDeleted(pub String);
