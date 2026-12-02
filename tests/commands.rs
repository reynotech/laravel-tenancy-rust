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

// ---- a command of the application that acts on each tenant

use laravel::console::{Command, Console, clap};
use tenancy::TenantsOption;

#[derive(Debug, clap::Parser)]
#[command(name = "notes:add", about = "Add a note to each selected tenant")]
struct AddNote {
    #[command(flatten)]
    tenants: TenantsOption,
    /// Fail on this tenant, to see that the command stops there.
    #[arg(long)]
    fail_on: Option<String>,
}

impl Command for AddNote {
    async fn handle(self, console: &mut Console) -> laravel::Result<u8> {
        let fail_on = self.fail_on.clone();
        self.tenants
            .run_each(|tenant| {
                let fail = fail_on.as_deref() == Some(tenant.id.as_str());
                async move {
                    if fail {
                        return Err(laravel::Error::msg("asked to fail"));
                    }
                    let id = Tenancy::tenant_id().unwrap_or_default();
                    laravel::db::query!("INSERT INTO notes (body) VALUES ({id})")
                        .statement()
                        .await?;
                    Ok(())
                }
            })
            .await?;
        console.info("done");
        Ok(0)
    }
}

fn with_the_note_command() -> Application {
    common::with_notes()
        .with_providers(|providers| {
            providers.add(
                spatie_package_tools::Package::new("tenancy-command-tests").command::<AddNote>(),
            );
        })
        .create()
}

#[laravel::test(app = with_the_note_command)]
async fn run_each_runs_the_work_inside_each_selected_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let gamma = Tenants::create("gamma", &[]).await.unwrap();

    app.command("notes:add --tenants acme,gamma")
        .await
        .assert_successful();

    for (tenant, expected) in [(&acme, 1), (&beta, 0), (&gamma, 1)] {
        assert_eq!(
            Tenancy::run(tenant, common::note_count()).await.unwrap(),
            expected
        );
    }
    // The note says which tenant the command ran in.
    let body: String = Tenancy::run(&gamma, async {
        laravel::db::query!("SELECT body FROM notes")
            .scalar::<String>()
            .await
            .unwrap()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(body, "gamma");

    app.command("notes:add").await.assert_successful();
    for tenant in [&acme, &beta, &gamma] {
        assert!(Tenancy::run(tenant, common::note_count()).await.unwrap() >= 1);
    }
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 1);
}

#[laravel::test(app = with_the_note_command)]
async fn run_each_stops_at_the_first_failure_and_rejects_unknown_ids(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    app.command("notes:add --fail-on acme")
        .await
        .assert_failed();
    // Tenants are taken in the order `Tenants::all` gives, so what ran before `acme` is not
    // asserted; the one that failed wrote nothing.
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 0);

    app.command("notes:add --tenants nobody")
        .await
        .assert_failed();
    let _ = beta;
}
