mod common;

use laravel::testing::prelude::*;
use tenancy::{Tenancy, Tenants};

fn create() -> Application {
    common::with_notes().create()
}

#[laravel::test(app = create)]
async fn tenants_create_provisions_a_tenant(app: Application) {
    common::prepare(&app).await;
    app.command("tenants:create acme --domain acme.test --domain www.acme.test")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` created.");

    let tenant = Tenants::all().await.unwrap().remove(0);
    assert_eq!(
        Tenancy::run(&tenant, common::note_count()).await.unwrap(),
        0,
        "notes table migrated"
    );
}

#[laravel::test(app = create)]
async fn tenants_list_prints_every_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("acme")
        .assert_output_contains("beta");
}

#[laravel::test(app = create)]
async fn tenants_migrate_only_touches_selected_tenants(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    app.command("tenants:migrate --tenants acme")
        .await
        .assert_successful()
        .assert_output_contains("Tenant: acme")
        .assert_error_output_contains("0 migration(s) ran.");
}

#[laravel::test(app = create)]
async fn the_install_command_lists_the_manual_steps(app: Application) {
    common::prepare(&app).await;
    app.command("tenancy:install")
        .await
        .assert_successful()
        .assert_output_contains("central")
        .assert_output_contains("tenancy has been installed!");
}
