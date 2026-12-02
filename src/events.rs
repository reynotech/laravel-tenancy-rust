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

// The database lifecycle, in the order `Tenants::create` runs it. Each `*ing` event is dispatched
// before the work and its `*ed` partner after, so a listener of the first can still stop it.

/// Before `CREATE DATABASE`.
#[derive(Clone, Debug)]
pub struct CreatingDatabase(pub String);
/// After the tenant's database exists.
#[derive(Clone, Debug)]
pub struct DatabaseCreated(pub String);
/// Before the tenant migrations run.
#[derive(Clone, Debug)]
pub struct MigratingDatabase(pub String);
/// After the tenant migrations ran. Carries how many ran.
#[derive(Clone, Debug)]
pub struct DatabaseMigrated(pub String, pub usize);
/// Before the tenant's database is dropped.
#[derive(Clone, Debug)]
pub struct DeletingDatabase(pub String);
/// After the tenant's database was dropped.
#[derive(Clone, Debug)]
pub struct DatabaseDeleted(pub String);
/// Before the tenant row is inserted, once its id and data are validated.
#[derive(Clone, Debug)]
pub struct CreatingTenant(pub String);
/// Before a tenant is deleted.
#[derive(Clone, Debug)]
pub struct DeletingTenant(pub String);
/// A tenant was created in the pending pool.
#[derive(Clone, Debug)]
pub struct PendingTenantCreated(pub Tenant);
/// A pending tenant was handed out by `Tenants::pull_pending`.
#[derive(Clone, Debug)]
pub struct PendingTenantPulled(pub Tenant);
#[derive(Clone, Debug)]
pub struct TenantMaintenanceModeEnabled(pub String);
#[derive(Clone, Debug)]
pub struct TenantMaintenanceModeDisabled(pub String);

/// A tenant's storage disk failed its check (`StorageDisk::verify_all`, `tenants:storage:verify`).
/// Listen to it to alert someone: ReynoHUB's `StorageDiskDown` notification is this event.
#[derive(Clone, Debug)]
pub struct StorageDiskFailed {
    pub tenant_id: String,
    pub disk_id: i64,
    pub label: String,
    pub message: String,
}

// Resource syncing (`ResourceSync`).

/// A central resource got a copy in a tenant (`ResourceSync::attach`).
#[derive(Clone, Debug)]
pub struct ResourceAttached {
    pub resource: String,
    pub global_id: String,
    pub tenant_id: String,
}

/// A tenant's copy of a central resource was removed (`ResourceSync::detach`).
#[derive(Clone, Debug)]
pub struct ResourceDetached {
    pub resource: String,
    pub global_id: String,
    pub tenant_id: String,
}

/// A synced row was written in the *other* database than the one that changed. `tenant_id` is
/// where it was written: `None` for the central database. These writes never trigger syncing
/// again, so this is the only signal that they happened.
#[derive(Clone, Debug)]
pub struct ResourceSynced {
    pub resource: String,
    pub global_id: String,
    pub tenant_id: Option<String>,
}

/// A queued tenant (`NewTenant::queued`) could not be provisioned and was deleted again.
#[derive(Clone, Debug)]
pub struct TenantProvisioningFailed {
    pub tenant_id: String,
    pub message: String,
}

/// A queued deletion (`Tenants::delete_queued`) failed for good. The tenant is still there, hidden.
#[derive(Clone, Debug)]
pub struct TenantDeletionFailed {
    pub tenant_id: String,
    pub message: String,
}
