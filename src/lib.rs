//! Automatic multi-tenancy for Laravel Rust: a port of `archtechx/tenancy`, built with
//! `spatie-laravel-package-tools`.
//!
//! ```no_run
//! use laravel::Application;
//!
//! laravel::db::migrations!(fn tenant_migrations = "tests/tenant_migrations");
//!
//! fn main() {
//!     let app = Application::configure()
//!         .with_providers(|providers| {
//!             providers.add(tenancy::service_provider());
//!         })
//!         .with_config(|config, _| {
//!             let tenancy = config.section_mut::<tenancy::TenancyConfig>();
//!             tenancy.central_domains = vec!["example.com".into()];
//!             tenancy.tenant_url_template = "postgres://app@127.0.0.1/{database}".into();
//!             tenancy.tenant_migrations = tenant_migrations();
//!         })
//!         .create();
//! }
//! ```

mod assets;
mod boot_check;
mod cache;
mod cache_lock;
mod cache_tags;
mod commands;
mod config;
mod error;
mod events;
mod filesystem;
mod impersonation;
mod install;
mod links;
mod logs;
mod mail;
mod middleware;
mod models;
mod provider;
mod provisioning;
mod queue;
mod redirect;
mod resolvers;
mod resolvers_cache;
mod resource_syncing;
mod rls;
mod rls_guard;
mod sqlite_guard;
mod storage_disks;
mod tenancy;
mod tenant_config;
mod tenants;

pub use assets::tenant_asset;
pub use cache::{TenantCacheSettings, TenantCacheStore};
pub use cache_lock::{cache_lock_on, restore_cache_lock_on};
pub use cache_tags::{TaggedCache, cache_tags, cache_tags_on};
pub use commands::{
    TenantsCreate, TenantsDelete, TenantsDown, TenantsImpersonationPurge, TenantsLink, TenantsList,
    TenantsMigrate, TenantsMigrateFresh, TenantsOption, TenantsPendingClear, TenantsPendingCreate,
    TenantsRls, TenantsSeed, TenantsUp,
};
pub use config::{
    CENTRAL_CONNECTION, IdGenerator, OnIdentificationFailure, RlsConfig, TenancyConfig,
};
pub use error::Error;
pub use events::{
    CreatingDatabase, CreatingTenant, DatabaseCreated, DatabaseDeleted, DatabaseMigrated,
    DatabaseSeeded, DeletingDatabase, DeletingTenant, MigratingDatabase, PendingTenantCreated,
    PendingTenantPulled, ResourceAttached, ResourceDetached, ResourceSynced, StorageDiskFailed,
    TenancyEnded, TenancyInitialized, TenantCreated, TenantDeleted, TenantDeletionFailed,
    TenantMaintenanceModeDisabled, TenantMaintenanceModeEnabled, TenantProvisioningFailed,
};
pub use filesystem::TenantDisk;
pub use impersonation::{Claim, Impersonation, ImpersonationToken};
pub use laravel::Result;
pub use links::StorageLinks;
pub use logs::TenantLogLayer;
pub use mail::{MailEncryption, MailSettings};
pub use middleware::{
    MAINTENANCE_BYPASS_COOKIE, MAINTENANCE_BYPASS_PARAMETER, SESSION_KEY, TenantResolver,
    check_tenant_for_maintenance_mode, identify_broadcast_auth, initialize_by_domain,
    initialize_by_domain_or_subdomain, initialize_by_origin_header, initialize_by_path,
    initialize_by_request_data, initialize_by_subdomain, initialize_universal, initialize_using,
    prevent_access_from_central_domains, prevent_access_from_tenant_domains, scope_sessions,
};
pub use models::{Domain, Tenant};
pub use provider::service_provider;
pub use provisioning::{DeprovisionTenant, ProvisionTenant};
pub use queue::tenant_scoped;
pub use redirect::{redirect_to_domain, url_on_domain};
pub use resolvers::{
    by_tenant_id as resolve_tenant_id, forget_cached as forget_cached_resolutions, normalize_domain,
};
pub use resource_syncing::{ResourceSync, SyncResource, generate_global_id};
pub(crate) use rls::check as rls_check;
pub use rls::{Rls, RlsReport, RlsTable};
pub use storage_disks::{
    DiskCheck, DiskSettings, Secret, StorageCache, StorageDisk, TenantStorage,
};
pub use tenancy::Tenancy;
pub use tenants::{
    DATABASE_CREDENTIALS_KEY, DATABASE_NAME_KEY, DELETING_KEY, DatabaseCredentials, MAIL_KEY,
    MAINTENANCE_KEY, NewTenant, PROVISIONING_KEY, Tenants,
};
