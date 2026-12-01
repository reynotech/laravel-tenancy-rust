use crate::config::TenancyConfig;
use crate::tenants::Tenants;
use laravel::console::{Command, Console, clap};

#[derive(Debug, clap::Parser)]
#[command(name = "tenants:list", about = "List all tenants")]
pub struct TenantsList;

impl Command for TenantsList {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        for tenant in Tenants::all().await? {
            console.line(tenant.id);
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
}

impl Command for TenantsCreate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let mut new = crate::NewTenant::new().domains(self.domains.iter().cloned());
        if let Some(id) = self.id {
            new = new.id(id);
        }
        let tenant = Tenants::create_with(new).await?;
        console.info(format!("Tenant `{}` created.", tenant.id));
        Ok(0)
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "tenants:migrate",
    about = "Run the tenant migrations for every tenant"
)]
pub struct TenantsMigrate {
    /// Only these tenants (default: all).
    #[arg(long = "tenants")]
    tenants: Vec<String>,
}

impl Command for TenantsMigrate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let config = laravel::config::config().section::<TenancyConfig>().clone();
        for tenant in Tenants::all().await? {
            if !self.tenants.is_empty() && !self.tenants.contains(&tenant.id) {
                continue;
            }
            console.line(format!("Tenant: {}", tenant.id));
            let ran = Tenants::migrate(&config, &tenant.id, |name| {
                console.line(format!("  {name}"))
            })
            .await?;
            console.info(format!("  {ran} migration(s) ran."));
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
}

impl Command for TenantsDown {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        Tenants::down(&self.tenant, self.retry).await?;
        console.info(format!("Tenant `{}` is down.", self.tenant));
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
