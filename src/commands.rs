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
    id: String,
    /// Domains to attach to the tenant.
    #[arg(long = "domain")]
    domains: Vec<String>,
}

impl Command for TenantsCreate {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let domains: Vec<&str> = self.domains.iter().map(String::as_str).collect();
        let tenant = Tenants::create(&self.id, &domains).await?;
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
