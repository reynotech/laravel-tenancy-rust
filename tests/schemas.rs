//! PostgreSQL schema-per-tenant: one database, one schema per tenant.
//! `TENANCY_TEST_DB=postgres cargo test --features sqlite,postgres --test schemas`

mod common;

use common::Backend;
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tenancy::{Error, NewTenant, Tenancy, TenancyConfig, Tenants};

macro_rules! postgres_only {
    () => {
        if common::backend() != Backend::Postgres {
            return;
        }
    };
}

/// Schema mode, with the shared database as the tenants' URL.
fn in_schemas(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_config(|config, _| {
        let tenancy = config.section_mut::<TenancyConfig>();
        tenancy.schema_per_tenant = true;
        if common::backend() == Backend::Postgres {
            tenancy.tenant_url_template = common::central_url(&tenancy.database_prefix);
        }
    })
}

fn create() -> Application {
    in_schemas(common::with_notes()).create()
}

fn failing() -> Application {
    in_schemas(common::with_failing_migration()).create()
}

fn with_public_visible() -> Application {
    in_schemas(common::with_notes())
        .with_config(|config, _| {
            config
                .section_mut::<TenancyConfig>()
                .schema_extra_search_path = vec!["public".into()];
        })
        .create()
}

fn schema_of(id: &str) -> String {
    laravel::config::config()
        .section::<TenancyConfig>()
        .database_name(id)
}

#[laravel::test(app = create)]
async fn schema_mode_is_refused_on_databases_that_are_not_postgres(app: Application) {
    common::prepare(&app).await;
    if common::backend() == Backend::Postgres {
        return;
    }

    let error = Tenants::create("acme", &[]).await.unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::SchemaModeNeedsPostgres)
        ),
        "{error}"
    );
    assert!(
        Tenants::find("acme").await.unwrap().is_none(),
        "the failed creation was rolled back"
    );
}

#[laravel::test(app = create)]
async fn every_tenant_gets_its_own_schema_in_one_database(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    assert!(common::schema_exists(&schema_of("acme")).await);
    assert!(common::schema_exists(&schema_of("beta")).await);
    for (tenant, id) in [(&acme, "acme"), (&beta, "beta")] {
        let current = Tenancy::run(tenant, async {
            db::query!("SELECT current_schema()")
                .scalar::<String>()
                .await
                .unwrap()
        })
        .await
        .unwrap();
        assert_eq!(
            current.as_deref(),
            Some(schema_of(id).as_str()),
            "the search_path is the tenant's schema"
        );
    }

    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn a_tenant_cannot_reach_the_central_tables_by_accident(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    // `tenants` lives in `public`; the tenant's search_path does not include it.
    let from_tenant = Tenancy::run(&acme, async {
        db::query!("SELECT COUNT(*) FROM tenants")
            .scalar::<i64>()
            .await
    })
    .await
    .unwrap();
    assert!(
        from_tenant.is_err(),
        "the central table is not visible from a tenant"
    );

    let from_central = Tenancy::central(async {
        db::query!("SELECT COUNT(*) FROM tenants")
            .scalar::<i64>()
            .await
            .unwrap()
    })
    .await;
    assert_eq!(from_central, Some(1));
}

#[laravel::test(app = with_public_visible)]
async fn extra_search_path_schemas_are_visible_when_asked_for(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let seen = Tenancy::run(&acme, async {
        db::query!("SELECT COUNT(*) FROM tenants")
            .scalar::<i64>()
            .await
            .unwrap()
    })
    .await
    .unwrap();

    assert_eq!(
        seen,
        Some(1),
        "an explicit opt-in lets a tenant read `public`"
    );
    assert_eq!(
        Tenancy::run(&acme, common::note_count()).await.unwrap(),
        0,
        "its own tables still come first"
    );
}

#[laravel::test(app = create)]
async fn every_connection_of_the_pool_uses_the_tenants_schema(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    // More concurrent queries than one physical connection can serve, so the pool opens several.
    let work: Vec<_> = (0..24)
        .map(|n| {
            let tenant = if n % 2 == 0 {
                acme.clone()
            } else {
                beta.clone()
            };
            laravel::task::spawn(async move {
                Tenancy::run(&tenant, async {
                    db::query!("INSERT INTO notes (body) VALUES ('x')")
                        .statement()
                        .await
                        .unwrap();
                    db::query!("SELECT current_schema()")
                        .scalar::<String>()
                        .await
                        .unwrap()
                })
                .await
                .unwrap()
            })
        })
        .collect();
    for (n, handle) in work.into_iter().enumerate() {
        let expected = schema_of(if n % 2 == 0 { "acme" } else { "beta" });
        assert_eq!(
            handle.await.unwrap().as_deref(),
            Some(expected.as_str()),
            "task {n}"
        );
    }

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 12);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 12);
}

#[laravel::test(app = create)]
async fn the_schema_survives_a_reconnect(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();

    let config = laravel::config::config().section::<TenancyConfig>().clone();
    Tenancy::forget_connection(&config, "acme");

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_drops_its_schema_and_leaves_the_rest(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    Tenants::delete("acme").await.unwrap();

    assert!(
        !common::schema_exists(&schema_of("acme")).await,
        "schema and its tables are gone (CASCADE)"
    );
    assert!(common::schema_exists(&schema_of("beta")).await);
    assert_eq!(
        Tenants::all().await.unwrap().len(),
        1,
        "the central tables are untouched"
    );
}

#[laravel::test(app = failing)]
async fn a_failed_migration_leaves_no_schema_behind(app: Application) {
    postgres_only!();
    common::prepare(&app).await;

    assert!(Tenants::create("acme", &[]).await.is_err());

    assert!(!common::schema_exists(&schema_of("acme")).await);
    assert!(Tenants::find("acme").await.unwrap().is_none());
}

#[laravel::test(app = create)]
async fn a_schema_can_have_a_name_of_its_own(app: Application) {
    postgres_only!();
    common::prepare(&app).await;
    let name = common::unique_name("custom");

    let acme = Tenants::create_with(NewTenant::new().id("acme").database_name(name.clone()))
        .await
        .unwrap();

    assert!(common::schema_exists(&name).await);
    let current = Tenancy::run(&acme, async {
        db::query!("SELECT current_schema()")
            .scalar::<String>()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(current.as_deref(), Some(name.as_str()));
    Tenants::delete("acme").await.unwrap();
    assert!(!common::schema_exists(&name).await);
}
