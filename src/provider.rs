use crate::{TenancyConfig, commands, install::Install};
use laravel::foundation::ServiceProvider;
use spatie_package_tools::Package;

/// Everything the package adds, defined once with package-tools. Routes and middleware stay
/// application decisions, as in the PHP package.
pub fn service_provider() -> impl ServiceProvider {
    Package::new("tenancy")
        .config(|config, env| {
            config.set(TenancyConfig::from_env(env));
        })
        .migrations(migrations())
        .register(|app| {
            crate::cache::register(app.cache());
            crate::storage_disks::register(app);
            crate::resolvers_cache::register(app);
            app.singleton(|_| async move { Ok(crate::rls_guard::RlsTables::default()) });
            app.mail()
                .extend("tenant", |_, _| async { Ok(crate::mail::TenantSmtp) });
            if app
                .config()
                .section::<TenancyConfig>()
                .identify_broadcast_auth
            {
                app.middleware().web(|web| {
                    web.append(crate::identify_broadcast_auth);
                });
            }
            if let Some(dir) = app
                .config()
                .section::<TenancyConfig>()
                .tenant_log_dir
                .clone()
            {
                app.logging().layer(crate::TenantLogLayer::new(dir));
            }
        })
        .command::<commands::TenantsList>()
        .command::<commands::TenantsCreate>()
        .command::<commands::TenantsMigrate>()
        .command::<commands::TenantsMigrateFresh>()
        .command::<commands::TenantsSeed>()
        .command::<commands::TenantsStorageVerify>()
        .command::<commands::TenantsPendingCreate>()
        .command::<commands::TenantsPendingClear>()
        .command::<commands::TenantsDown>()
        .command::<commands::TenantsRls>()
        .command::<commands::TenantsLink>()
        .command::<commands::TenantsDelete>()
        .command::<commands::TenantsImpersonationPurge>()
        .command::<commands::TenantsUp>()
        .install_command::<Install>()
        .boot(|_app| async move {
            let names = laravel::db::manager().connection_names();
            if !names.iter().any(|n| n == crate::CENTRAL_CONNECTION) {
                return Err(laravel::Error::msg(format!(
                    "tenancy: register a `{}` connection in src/config/database.rs",
                    crate::CENTRAL_CONNECTION
                )));
            }
            crate::rls_check()?;
            crate::sqlite_guard::register();
            crate::rls_guard::boot().await?;
            let config = laravel::config::config();
            if config.section::<TenancyConfig>().check_driver_connections
                && let Some(error) = crate::boot_check::error(&crate::boot_check::problems(
                    &config.session,
                    &config.queue,
                    &config.cache,
                ))
            {
                return Err(error);
            }
            Ok(())
        })
}

laravel::db::migrations!(fn migrations = "migrations");
