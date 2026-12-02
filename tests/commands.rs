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

#[laravel::test(app = create)]
async fn pretend_lists_pending_migrations_and_changes_nothing(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    // Nothing pending after create.
    app.command("tenants:migrate --pretend")
        .await
        .assert_successful()
        .assert_error_output_contains("nothing to migrate.");

    // Make one migration pending on acme only: forget it ran, and drop what it made.
    Tenancy::run(&acme, async {
        laravel::db::query!("DELETE FROM migrations")
            .statement()
            .await
            .unwrap();
        laravel::db::query!("DROP TABLE notes")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    app.command("tenants:migrate --pretend")
        .await
        .assert_successful()
        .assert_output_contains("would run: 2026_12_01_000002_create_notes_table");
    // Pretending ran nothing: the table is still missing.
    assert!(
        Tenancy::run(&acme, async {
            laravel::db::query!("SELECT COUNT(*) FROM notes")
                .scalar::<i64>()
                .await
        })
        .await
        .unwrap()
        .is_err()
    );

    // The real run does it, and then there is nothing left to pretend about.
    app.command("tenants:migrate --tenants acme")
        .await
        .assert_successful()
        .assert_error_output_contains("1 migration(s) ran.");
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 0);
    app.command("tenants:migrate --pretend --tenants acme")
        .await
        .assert_successful()
        .assert_error_output_contains("nothing to migrate.");
}
