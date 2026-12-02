//! A log file per tenant, end to end, with the real logger (tests do not install it).
//!
//! ```sh
//! cargo run --example tenant_logs --features sqlite -- migrate --force
//! cargo run --example tenant_logs --features sqlite -- tenants:create acme
//! cargo run --example tenant_logs --features sqlite -- probe:log acme
//! # then look in $TMPDIR/tenancy-example/logs/acme/
//! ```

use laravel::Application;
use laravel::config::database::{ConnectionConfig, Database};
use laravel::console::{Command, Console, clap};
use tenancy::{CENTRAL_CONNECTION, Tenancy, TenancyConfig, Tenants};

#[derive(Debug, clap::Parser)]
#[command(name = "probe:log", about = "Log a line inside a tenant")]
struct ProbeLog {
    tenant: String,
}

impl Command for ProbeLog {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let tenant = Tenants::find(&self.tenant)
            .await?
            .ok_or_else(|| laravel::Error::msg("no such tenant"))?;
        Tenancy::run(&tenant, async {
            tracing::info!(answer = 42, "hello from inside the tenant");
        })
        .await?;
        tracing::info!("and this line is central");
        console.info("logged");
        Ok(0)
    }
}

fn main() -> std::process::ExitCode {
    let base = std::env::temp_dir().join("tenancy-example");
    std::fs::create_dir_all(&base).unwrap();
    let central = format!("sqlite://{}/central.sqlite?mode=rwc", base.display());
    let template = format!("sqlite://{}/{{database}}.sqlite?mode=rwc", base.display());
    let logs = base.join("logs");

    Application::configure()
        .with_env("DB_CONNECTION", CENTRAL_CONNECTION)
        // The package refuses to boot with a database queue that is not pinned to the central
        // connection (see the README). This example has no queue at all.
        .with_env("QUEUE_CONNECTION", "sync")
        .with_providers(|providers| {
            providers.add(tenancy::service_provider());
            providers.add(spatie_package_tools::Package::new("example").command::<ProbeLog>());
        })
        .with_config(move |config, _| {
            config
                .section_mut::<Database>()
                .add_connection(CENTRAL_CONNECTION, ConnectionConfig::new(central.clone()));
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.tenant_url_template = template.clone();
            tenancy.tenant_log_dir = Some(logs.clone());
        })
        .create()
        .run()
}
