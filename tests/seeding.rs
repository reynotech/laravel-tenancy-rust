mod common;

use laravel::db::seeder;
use laravel::testing::prelude::*;
use tenancy::{Error, NewTenant, Tenancy, TenancyConfig, Tenants};

/// Seeders run inside a tenant's scope; one that finds itself outside one fails loudly.
#[seeder(default)]
pub async fn plant() -> laravel::Result<()> {
    if Tenancy::tenant_id().is_none() {
        return Err(laravel::Error::msg("the seeder ran outside a tenant scope"));
    }
    laravel::db::query!("INSERT INTO notes (body) VALUES ('planted')")
        .statement()
        .await?;
    Ok(())
}

#[seeder]
pub async fn extra() -> laravel::Result<()> {
    laravel::db::query!("INSERT INTO notes (body) VALUES ('extra one')")
        .statement()
        .await?;
    laravel::db::query!("INSERT INTO notes (body) VALUES ('extra two')")
        .statement()
        .await?;
    Ok(())
}

fn create() -> Application {
    common::with_notes()
        .with_seeders(|seeders, _| {
            seeders.discover(env!("CARGO_CRATE_NAME"));
        })
        .create()
}

fn seeding_on_create() -> Application {
    common::with_notes()
        .with_seeders(|seeders, _| {
            seeders.discover(env!("CARGO_CRATE_NAME"));
        })
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.seed_on_create = true;
            tenancy.tenant_seeder = Some("extra".into());
        })
        .create()
}

async fn notes_of(id: &str) -> i64 {
    Tenancy::run_for(id, common::note_count()).await.unwrap()
}

#[laravel::test(app = create)]
async fn a_seeder_fills_only_the_tenant_it_runs_for(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    Tenants::seed("acme", None).await.unwrap();

    assert_eq!(notes_of("acme").await, 1, "the default seeder ran");
    assert_eq!(notes_of("beta").await, 0);
}

#[laravel::test(app = create)]
async fn a_named_seeder_runs_instead_of_the_default(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    Tenants::seed("acme", Some("extra")).await.unwrap();

    assert_eq!(notes_of("acme").await, 2);
}

#[laravel::test(app = create)]
async fn an_unknown_seeder_fails_without_touching_the_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    assert!(Tenants::seed("acme", Some("nope")).await.is_err());

    assert_eq!(notes_of("acme").await, 0);
}

#[laravel::test(app = seeding_on_create)]
async fn a_tenant_can_be_seeded_as_it_is_created(app: Application) {
    common::prepare(&app).await;

    Tenants::create("acme", &[]).await.unwrap();

    assert_eq!(
        notes_of("acme").await,
        2,
        "the configured seeder ran, not the default one"
    );
}

#[laravel::test(app = create)]
async fn seeding_on_create_is_off_by_default(app: Application) {
    common::prepare(&app).await;

    Tenants::create("acme", &[]).await.unwrap();

    assert_eq!(notes_of("acme").await, 0);
}

// ---- iteration

#[laravel::test(app = create)]
async fn run_for_all_visits_every_active_tenant_in_its_own_scope(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();
    Tenants::create_with(NewTenant::new().id("waiting").pending())
        .await
        .unwrap();

    let seen = Tenants::run_for_all(|tenant| async move {
        assert_eq!(Tenancy::tenant_id().as_deref(), Some(tenant.id.as_str()));
        laravel::db::query!("INSERT INTO notes (body) VALUES ('visited')")
            .statement()
            .await?;
        Ok(tenant.id)
    })
    .await
    .unwrap();

    let mut seen = seen;
    seen.sort();
    assert_eq!(seen, ["acme", "beta"], "the pending tenant is skipped");
    assert_eq!(notes_of("acme").await, 1);
    assert_eq!(notes_of("beta").await, 1);
    assert_eq!(notes_of("waiting").await, 0);
    assert!(Tenancy::tenant_id().is_none(), "the scope ended");
}

#[laravel::test(app = create)]
async fn run_for_ids_runs_only_those_and_refuses_an_unknown_id_before_starting(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    let ran = Tenants::run_for_ids(&["beta"], |tenant| async move { Ok(tenant.id) })
        .await
        .unwrap();
    assert_eq!(ran, ["beta"]);

    let error = Tenants::run_for_ids(&["acme", "ghost"], |_| async {
        laravel::db::query!("INSERT INTO notes (body) VALUES ('should not run')")
            .statement()
            .await?;
        Ok(())
    })
    .await
    .unwrap_err();
    assert!(
        matches!(error.downcast_ref::<Error>(), Some(Error::NoSuchTenant(id)) if id == "ghost")
    );
    assert_eq!(
        notes_of("acme").await,
        0,
        "nothing ran, not even for the valid id"
    );
}

#[laravel::test(app = create)]
async fn iteration_stops_at_the_first_error(app: Application) {
    common::prepare(&app).await;
    for id in ["a1", "a2", "a3"] {
        Tenants::create(id, &[]).await.unwrap();
    }

    let result = Tenants::run_for_all(|tenant| async move {
        laravel::db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await?;
        if tenant.id == "a2" {
            return Err(laravel::Error::msg("boom"));
        }
        Ok(())
    })
    .await;

    assert!(result.is_err());
    assert_eq!(notes_of("a1").await, 1);
    assert_eq!(notes_of("a2").await, 1);
    assert_eq!(notes_of("a3").await, 0, "a3 never ran");
}

// ---- commands

#[laravel::test(app = create)]
async fn tenants_seed_runs_for_the_selected_tenants(app: Application) {
    common::prepare(&app).await;
    for id in ["acme", "beta", "gamma"] {
        Tenants::create(id, &[]).await.unwrap();
    }

    app.command("tenants:seed --tenants acme,gamma --seeder extra")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant acme: seeded.")
        .assert_error_output_contains("Tenant gamma: seeded.");

    assert_eq!(notes_of("acme").await, 2);
    assert_eq!(notes_of("gamma").await, 2);
    assert_eq!(notes_of("beta").await, 0);
}

#[laravel::test(app = create)]
async fn a_misspelled_tenant_fails_the_command_instead_of_doing_nothing(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    app.command("tenants:seed --tenants acmee")
        .await
        .assert_failed();
    app.command("tenants:migrate --tenants acmee")
        .await
        .assert_failed();
    assert_eq!(notes_of("acme").await, 0);
}

#[laravel::test(app = create)]
async fn tenants_migrate_can_seed_afterwards(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    app.command("tenants:migrate --seed")
        .await
        .assert_successful();

    assert_eq!(notes_of("acme").await, 1);
}

#[laravel::test(app = create)]
async fn migrate_fresh_refuses_to_run_without_force(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::seed("acme", None).await.unwrap();

    app.command("tenants:migrate-fresh")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("--force");

    assert_eq!(notes_of("acme").await, 1, "the data is still there");
}

#[laravel::test(app = create)]
async fn migrate_fresh_rebuilds_only_the_selected_tenants_database(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create_with(NewTenant::new().id("beta").with("plan", "pro"))
        .await
        .unwrap();
    Tenants::seed("acme", None).await.unwrap();
    Tenants::seed("beta", None).await.unwrap();
    Tenants::set("acme", "plan", "free").await.unwrap();

    app.command("tenants:migrate-fresh --tenants acme --force --seed")
        .await
        .assert_successful()
        .assert_error_output_contains("rebuilt");

    assert_eq!(notes_of("acme").await, 1, "wiped, then seeded once");
    assert_eq!(notes_of("beta").await, 1, "untouched");
    // Only the tenant's database was rebuilt: its row, domain and data survive.
    assert!(Tenants::find("acme").await.unwrap().is_some());
    assert_eq!(
        Tenants::get::<String>("acme", "plan")
            .await
            .unwrap()
            .as_deref(),
        Some("free")
    );
    Tenancy::run(&acme, async { assert_eq!(common::note_count().await, 1) })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn recreating_a_tenant_that_does_not_exist_is_a_typed_error(app: Application) {
    common::prepare(&app).await;

    let error = Tenants::recreate("ghost").await.unwrap_err();

    assert!(matches!(
        error.downcast_ref::<Error>(),
        Some(Error::NoSuchTenant(_))
    ));
}

#[laravel::test(app = create)]
async fn tenants_list_shows_domains_and_marks_pending_tenants(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["www.acme.test", "acme.test"])
        .await
        .unwrap();
    Tenants::create("bare", &[]).await.unwrap();
    Tenants::create_with(NewTenant::new().id("later").pending())
        .await
        .unwrap();

    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("acme  acme.test,www.acme.test")
        .assert_output_contains("later  (pending)");
}
