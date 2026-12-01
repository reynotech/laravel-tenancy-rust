//! Tenant lifecycle. PHP runs `CreateDatabase` -> `MigrateDatabase` -> `SeedDatabase` as queued
//! jobs from a pipeline; here they are plain async steps you can also call from your own job.

use crate::config::{CENTRAL_CONNECTION, TenancyConfig};
use crate::events::{TenantCreated, TenantDeleted};
use crate::models::{Domain, Tenant};
use crate::tenancy::Tenancy;
use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::model::create;
use laravel_database::db::migrations::Migrator;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("tenant id `{0}` may only contain letters, numbers, `_` and `-`")]
    InvalidId(String),
    #[error("tenant `{0}` already exists")]
    TenantExists(String),
    #[error("a domain cannot be empty")]
    EmptyDomain,
    #[error("path `{0}` would leave the tenant's storage directory")]
    InvalidPath(String),
    #[error("invalid storage disk: {0}")]
    InvalidStorageDisk(String),
    #[error("no `storage_disk` is configured (set `TenancyConfig::storage_disk`)")]
    NoStorageDisk,
}

/// Ids end up inside `CREATE DATABASE`, which cannot be parameterised.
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

pub struct Tenants;

impl Tenants {
    /// Create the tenant row, its domains, its database, and run its migrations.
    ///
    /// All or nothing: if any step fails after the tenant row exists, the tenant is deleted
    /// again (row, domains, database) and the original error is returned.
    pub async fn create(id: &str, domains: &[&str]) -> laravel::Result<Tenant> {
        assert_safe(id)?;
        let config = laravel::config::config().section::<TenancyConfig>().clone();

        let existing = Tenancy::central(async {
            Tenant::query()
                .filter(Tenant::id.eq(id.to_owned()))
                .first()
                .await
        })
        .await?;
        if existing.is_some() {
            return Err(Error::TenantExists(id.to_owned()).into());
        }

        // Only a tenant we inserted ourselves is ours to clean up.
        let tenant =
            Tenancy::central(async { create!(Tenant { id: id.to_owned() }).await }).await?;

        let provisioned = async {
            Tenancy::central(async {
                for domain in domains {
                    create!(Domain {
                        domain: (*domain).to_owned(),
                        tenant_id: id.to_owned()
                    })
                    .await?;
                }
                Ok::<_, laravel::Error>(())
            })
            .await?;
            Self::create_database(&config, id).await?;
            Self::migrate(&config, id, |_| {}).await?;
            Ok::<_, laravel::Error>(())
        }
        .await;

        if let Err(error) = provisioned {
            if let Err(cleanup) = Self::delete(id).await {
                tracing::error!(tenant = id, %cleanup, "could not clean up a tenant that failed to provision");
            }
            return Err(error);
        }

        laravel::event::dispatch(TenantCreated(tenant.clone())).await?;
        Ok(tenant)
    }

    /// Delete the tenant: its connection, its database, its domains and its row
    /// (`DeleteDatabase` + the model's `deleting` event in PHP).
    pub async fn delete(id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        let config = laravel::config::config().section::<TenancyConfig>().clone();

        Tenancy::forget_connection(&config, id);
        Self::delete_storage(&config, id).await?;
        crate::storage_disks::TenantStorage::delete_rows(id).await?;
        Self::drop_database(&config, id).await?;
        Tenancy::central(async {
            Domain::query()
                .filter(Domain::tenant_id.eq(id.to_owned()))
                .delete()
                .await?;
            Tenant::query()
                .filter(Tenant::id.eq(id.to_owned()))
                .delete()
                .await?;
            Ok::<_, laravel::Error>(())
        })
        .await?;

        laravel::event::dispatch(TenantDeleted(id.to_owned())).await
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
        if config.is_sqlite() {
            return Ok(());
        }
        let sql = format!("CREATE DATABASE {}", config.quote_database(id));
        db::connection(CENTRAL_CONNECTION)?
            .query(AssertSqlSafe(sql))
            .unprepared()
            .await?;
        Ok(())
    }

    /// `DROP DATABASE IF EXISTS`, or delete the SQLite file.
    pub async fn drop_database(config: &TenancyConfig, id: &str) -> laravel::Result<()> {
        assert_safe(id)?;
        if config.is_sqlite() {
            if let Some(path) = config.sqlite_path(id) {
                match std::fs::remove_file(path) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(laravel::Error::msg(error.to_string()));
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        let sql = format!("DROP DATABASE IF EXISTS {}", config.quote_database(id));
        db::connection(CENTRAL_CONNECTION)?
            .query(AssertSqlSafe(sql))
            .unprepared()
            .await?;
        Ok(())
    }

    /// Run `config.tenant_migrations` on one tenant. Returns how many ran.
    pub async fn migrate(
        config: &TenancyConfig,
        id: &str,
        starting: impl FnMut(&str),
    ) -> laravel::Result<usize> {
        let name = Tenancy::register_connection(config, id);
        let migrator = Migrator {
            connection: db::connection(&name)?,
            migrations: &config.tenant_migrations,
        };
        migrator.migrate(starting).await
    }

    pub async fn all() -> laravel::Result<Vec<Tenant>> {
        Tenancy::central(async { Tenant::query().get().await }).await
    }
}
