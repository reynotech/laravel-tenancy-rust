//! Automatic multi-tenancy for Laravel Rust: a port of `archtechx/tenancy`, built with
//! `spatie-laravel-package-tools`.
//!
//! ```ignore
//! Application::configure()
//!     .with_providers(|p| { p.add(tenancy::service_provider()); })
//!     .with_config(|config, _| {
//!         let tenancy = config.section_mut::<tenancy::TenancyConfig>();
//!         tenancy.central_domains = vec!["example.com".into()];
//!         tenancy.tenant_url_template = "postgres://app@127.0.0.1/{database}".into();
//!         tenancy.tenant_migrations = laravel::db::migrations!("database/migrations/tenant");
//!     })
//! ```

mod cache;
mod commands;
mod config;
mod events;
mod filesystem;
mod install;
mod middleware;
mod models;
mod provider;
mod queue;
mod resolvers;
mod storage_disks;
mod tenancy;
mod tenants;

pub use cache::{TenantCacheSettings, TenantCacheStore};
pub use commands::{TenantsCreate, TenantsList, TenantsMigrate};
pub use config::{CENTRAL_CONNECTION, TenancyConfig};
pub use events::{TenancyEnded, TenancyInitialized, TenantCreated, TenantDeleted};
pub use filesystem::TenantDisk;
pub use laravel::Result;
pub use middleware::{
    initialize_by_domain, initialize_by_subdomain, prevent_access_from_central_domains,
};
pub use models::{Domain, Tenant};
pub use provider::service_provider;
pub use queue::tenant_scoped;
pub use resolvers::normalize_domain;
pub use storage_disks::{DiskSettings, Secret, StorageCache, StorageDisk, TenantStorage};
pub use tenancy::Tenancy;
pub use tenants::{Error, Tenants};
