use laravel::console::{Console, clap};
use spatie_package_tools::InstallCommand;

#[derive(clap::Parser)]
#[command(
    name = "tenancy:install",
    about = "Print the steps to finish installing tenancy"
)]
pub struct Install;

#[laravel::console::command]
impl Install {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        InstallCommand::new("tenancy")
            .step("Central connection", |console| {
                Box::pin(async move {
                    console
                        .line("Register a connection named `central` in src/config/database.rs.");
                    Ok(())
                })
            })
            .step("Migrations", |console| {
                Box::pin(async move {
                    console.line("Run `laravel migrate` for the tenants and domains tables.");
                    console.line("Put tenant-only migrations in database/migrations/tenant.");
                    Ok(())
                })
            })
            .run(console)
            .await
    }
}
