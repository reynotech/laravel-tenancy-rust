use crate::config::TenancyConfig;
use crate::models::Tenant;
use crate::tenancy::Tenancy;
use crate::tenants::Tenants;
use laravel::console::{Command, Console, clap};

/// The `--tenants` option shared by the commands that act on tenants (`HasTenantOptions`).
/// Flatten it into a command: `#[command(flatten)] tenants: TenantsOption`.
#[derive(Debug, Default, clap::Args)]
pub struct TenantsOption {
    /// Only these tenants. Leave it out for all of them.
    #[arg(long = "tenants", value_delimiter = ',')]
    pub tenants: Vec<String>,
}

impl TenantsOption {
    /// The tenants the option names, or every tenant when it names none. An id that does not
    /// exist is an error, so a typo never silently does nothing.
    pub async fn selected(&self) -> laravel::Result<Vec<Tenant>> {
        if self.tenants.is_empty() {
            // A tenant whose database is still being made has nothing to act on yet.
            return Ok(Tenants::all()
                .await?
                .into_iter()
                .filter(|tenant| !tenant.is_provisioning() && !tenant.is_deleting())
                .collect());
        }
        let mut selected = Vec::with_capacity(self.tenants.len());
        for id in &self.tenants {
            selected.push(
                Tenants::find(id)
                    .await?
                    .ok_or_else(|| crate::Error::NoSuchTenant(id.clone()))?,
            );
        }
        Ok(selected)
    }

    /// Run `work` once for each selected tenant, inside that tenant's scope (the PHP
    /// `TenantAwareCommand`). It stops at the first error.
    ///
    /// ```ignore
    /// #[derive(clap::Parser)]
    /// #[command(name = "reports:build")]
    /// struct BuildReports {
    ///     #[command(flatten)]
    ///     tenants: TenantsOption,
    /// }
    ///
    /// impl Command for BuildReports {
    ///     async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
    ///         self.tenants.run_each(|tenant| async move { build_report(&tenant).await }).await?;
    ///         Ok(0)
    ///     }
    /// }
    /// ```
    pub async fn run_each<F, Fut, T>(&self, work: F) -> laravel::Result<Vec<T>>
    where
        F: Fn(Tenant) -> Fut,
        Fut: std::future::Future<Output = laravel::Result<T>>,
    {
        Tenants::run_for_each(self.selected().await?, work).await
    }
}

#[derive(Debug, clap::Parser)]
#[command(name = "tenants:list", about = "List all tenants")]
pub struct TenantsList;

impl Command for TenantsList {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let domains =
            Tenancy::central(async { crate::models::Domain::query().get().await }).await?;
        for tenant in Tenants::all().await? {
            let mut names: Vec<&str> = domains
                .iter()
                .filter(|domain| domain.tenant_id == tenant.id)
                .map(|domain| domain.domain.as_str())
                .collect();
            names.sort_unstable();
            let mut parts = vec![tenant.id.clone()];
            if !names.is_empty() {
                parts.push(names.join(","));
            }
            if tenant.is_pending() {
                parts.push("(pending)".to_owned());
            }
            if tenant.is_provisioning() {
                parts.push("(provisioning)".to_owned());
            }
            if tenant.is_deleting() {
                parts.push("(deleting)".to_owned());
            }
            console.line(parts.join("  "));
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:create",
    about = "Create a tenant, its database and its migrations"
)]
pub struct TenantsCreate {
    /// The tenant id. Leave it out to use the configured id generator.
    id: Option<String>,
    /// Domains to attach to the tenant.
    #[arg(long = "domain")]
    domains: Vec<String>,
    /// Make the database in a queued job and return at once.
    #[arg(long)]
    queue: bool,
}

impl Command for TenantsCreate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let mut new = crate::NewTenant::new().domains(self.domains.iter().cloned());
        if let Some(id) = self.id {
            new = new.id(id);
        }
        if self.queue {
            new = new.queued();
        }
        let tenant = Tenants::create_with(new).await?;
        if self.queue {
            console.info(format!("Tenant `{}` queued.", tenant.id));
        } else {
            console.info(format!("Tenant `{}` created.", tenant.id));
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:migrate",
    about = "Run the tenant migrations for every tenant"
)]
pub struct TenantsMigrate {
    #[command(flatten)]
    tenants: TenantsOption,
    /// Run the seeder after migrating.
    #[arg(long)]
    seed: bool,
    /// Only list the migrations that would run on each tenant; change nothing.
    #[arg(long)]
    pretend: bool,
}

impl Command for TenantsMigrate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        if config.rls.is_some() {
            console.info("Tenants share one database (RLS): run `migrate` once instead.");
            return Ok(0);
        }
        for tenant in self.tenants.selected().await? {
            console.line(format!("Tenant: {}", tenant.id));
            if self.pretend {
                let pending = Tenants::pending_migrations(&config, &tenant.id).await?;
                if pending.is_empty() {
                    console.info("  nothing to migrate.");
                }
                for name in pending {
                    console.line(format!("  would run: {name}"));
                }
                continue;
            }
            let ran = Tenants::migrate(&config, &tenant.id, |name| {
                console.line(format!("  {name}"))
            })
            .await?;
            console.info(format!("  {ran} migration(s) ran."));
            if self.seed {
                Tenants::seed(&tenant.id, None).await?;
                console.info("  seeded.");
            }
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:migrate-fresh",
    about = "Rebuild each tenant's database from the migrations (destroys its data)"
)]
pub struct TenantsMigrateFresh {
    #[command(flatten)]
    tenants: TenantsOption,
    /// Required: every table and row of the selected tenants is deleted.
    #[arg(long)]
    force: bool,
    /// Run the seeder afterwards.
    #[arg(long)]
    seed: bool,
}

impl Command for TenantsMigrateFresh {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        if laravel::config::config()
            .section::<TenancyConfig>()
            .rls
            .is_some()
        {
            console.error("Tenants share one database (RLS): there is no database to rebuild.");
            return Ok(1);
        }
        if !self.force {
            console
                .error("This deletes all data of the selected tenants. Run it again with --force.");
            return Ok(1);
        }
        for tenant in self.tenants.selected().await? {
            let ran = Tenants::recreate(&tenant.id).await?;
            console.info(format!(
                "Tenant {}: rebuilt, {ran} migration(s) ran.",
                tenant.id
            ));
            if self.seed {
                Tenants::seed(&tenant.id, None).await?;
            }
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(name = "tenants:seed", about = "Run a seeder for every tenant")]
pub struct TenantsSeed {
    #[command(flatten)]
    tenants: TenantsOption,
    /// The seeder to run. Defaults to the configured tenant seeder, then the default seeder.
    #[arg(long)]
    seeder: Option<String>,
}

impl Command for TenantsSeed {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        for tenant in self.tenants.selected().await? {
            Tenants::seed(&tenant.id, self.seeder.as_deref()).await?;
            console.info(format!("Tenant {}: seeded.", tenant.id));
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:pending:create",
    about = "Create tenants ahead of time, for the pending pool"
)]
pub struct TenantsPendingCreate {
    /// How many tenants to create.
    #[arg(default_value_t = 1)]
    count: usize,
}

impl Command for TenantsPendingCreate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let created = Tenants::create_pending(self.count).await?;
        console.info(format!("{} pending tenant(s) created.", created.len()));
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:pending:clear",
    about = "Delete tenants from the pending pool"
)]
pub struct TenantsPendingClear {
    /// Only delete tenants that have waited longer than this many days.
    #[arg(long)]
    older_than_days: Option<u64>,
}

impl Command for TenantsPendingClear {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let age = self
            .older_than_days
            .map(|days| std::time::Duration::from_secs(days * 24 * 3600));
        let deleted = Tenants::clear_pending(age).await?;
        console.info(format!("{deleted} pending tenant(s) deleted."));
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(name = "tenants:down", about = "Put a tenant in maintenance mode")]
pub struct TenantsDown {
    tenant: String,
    /// Seconds a client should wait before retrying.
    #[arg(long)]
    retry: Option<u32>,
    /// Let whoever visits a page with `?tenancy_bypass=<secret>` through, for 12 hours.
    #[arg(long)]
    secret: Option<String>,
}

impl Command for TenantsDown {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        Tenants::down_with_secret(&self.tenant, self.retry, self.secret.as_deref()).await?;
        console.info(format!("Tenant `{}` is down.", self.tenant));
        if let Some(secret) = &self.secret {
            console.info(format!("Bypass with `?tenancy_bypass={secret}`."));
        }
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(name = "tenants:up", about = "Take a tenant out of maintenance mode")]
pub struct TenantsUp {
    tenant: String,
}

impl Command for TenantsUp {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        Tenants::up(&self.tenant).await?;
        console.info(format!("Tenant `{}` is up.", self.tenant));
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:impersonation:purge",
    about = "Delete expired impersonation tokens"
)]
pub struct TenantsImpersonationPurge;

impl Command for TenantsImpersonationPurge {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let deleted = crate::Impersonation::purge_expired().await?;
        console.info(format!("{deleted} expired token(s) deleted."));
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:storage:verify",
    about = "Check every tenant's storage disks (exits 1 if any fails)"
)]
pub struct TenantsStorageVerify {
    #[command(flatten)]
    tenants: TenantsOption,
}

impl Command for TenantsStorageVerify {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let ids: Vec<Option<String>> = if self.tenants.tenants.is_empty() {
            vec![None]
        } else {
            self.tenants
                .selected()
                .await?
                .into_iter()
                .map(|t| Some(t.id))
                .collect()
        };
        let mut failed = 0;
        for id in ids {
            for check in crate::StorageDisk::verify_all(id.as_deref()).await? {
                match &check.error {
                    None => console.line(format!(
                        "ok      {}  {} ({})",
                        check.disk.tenant_id, check.disk.label, check.disk.driver
                    )),
                    Some(message) => {
                        failed += 1;
                        console.error(format!(
                            "FAILED  {}  {} ({}): {message}",
                            check.disk.tenant_id, check.disk.label, check.disk.driver
                        ));
                    }
                }
            }
        }
        Ok(u8::from(failed > 0))
    }
}

/// `tenants:rls`: create the RLS role and the policies (see `Rls::sync`).
#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:rls",
    about = "Create the row-level security role and policies for the tenant tables"
)]
pub struct TenantsRls {
    /// Only show what would be covered; change nothing.
    #[arg(long)]
    pretend: bool,
}

impl Command for TenantsRls {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        if laravel::config::config()
            .section::<TenancyConfig>()
            .rls
            .is_none()
        {
            console.error("RLS is not configured (set `rls` in the tenancy configuration).");
            return Ok(1);
        }
        let tables = if self.pretend {
            crate::rls::Rls::plan().await?
        } else {
            let report = crate::rls::Rls::sync().await?;
            console.info(format!("Role `{}` and policies are in place.", report.role));
            report.tables
        };
        for table in tables {
            match &table.via {
                None => console.line(format!("  {} (has the tenant column)", table.name)),
                Some((column, parent, _)) => console.line(format!(
                    "  {} (through {column} -> {parent}, {} step(s))",
                    table.name, table.depth
                )),
            }
        }
        Ok(0)
    }
}

/// `tenants:link`: make (or with `--remove`, delete) each tenant's storage link.
#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:link",
    about = "Link each tenant's public files into the public directory"
)]
pub struct TenantsLink {
    #[command(flatten)]
    tenants: TenantsOption,
    /// Remove the links instead of making them.
    #[arg(long)]
    remove: bool,
}

impl Command for TenantsLink {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        for tenant in self.tenants.selected().await? {
            if self.remove {
                let removed = crate::links::StorageLinks::unlink(&tenant.id)?;
                console.line(format!(
                    "  {}: {}",
                    tenant.id,
                    if removed { "link removed" } else { "no link" }
                ));
            } else {
                let link = crate::links::StorageLinks::link(&tenant.id)?;
                console.line(format!("  {}: {}", tenant.id, link.display()));
            }
        }
        Ok(0)
    }
}

/// `tenants:delete`: delete one tenant, in line or in a queued job.
#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:delete",
    about = "Delete a tenant: its rows, domains, files and database (destroys its data)"
)]
pub struct TenantsDelete {
    tenant: String,
    /// Required: the tenant's data is destroyed.
    #[arg(long)]
    force: bool,
    /// Hide the tenant now and delete it in a queued job.
    #[arg(long)]
    queue: bool,
}

impl Command for TenantsDelete {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        if !self.force {
            console.error("This destroys the tenant's data. Run it again with --force.");
            return Ok(1);
        }
        if self.queue {
            Tenants::delete_queued(&self.tenant).await?;
            console.info(format!(
                "Tenant `{}` is hidden and queued for deletion.",
                self.tenant
            ));
        } else {
            if Tenants::find(&self.tenant).await?.is_none() {
                return Err(crate::Error::NoSuchTenant(self.tenant).into());
            }
            Tenants::delete(&self.tenant).await?;
            console.info(format!("Tenant `{}` deleted.", self.tenant));
        }
        Ok(0)
    }
}
