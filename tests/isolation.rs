mod common;

use laravel::db;
use laravel::testing::prelude::*;
use tenancy::{CENTRAL_CONNECTION, Tenancy, Tenant, Tenants};

fn create() -> Application {
    common::with_notes().create()
}

fn failing() -> Application {
    common::with_failing_migration().create()
}

async fn tenant_count() -> usize {
    Tenants::all().await.unwrap().len()
}

#[laravel::test(app = create)]
async fn tenants_cannot_see_each_others_rows(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();
    let beta = Tenants::create("beta", &["beta.test"]).await.unwrap();

    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('secret of acme')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 0);
    assert!(
        Tenancy::tenant_id().is_none(),
        "scope must end with the future"
    );
}

#[laravel::test(app = create)]
async fn central_context_does_not_see_tenant_tables(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    // `notes` only exists in tenant databases.
    assert!(
        db::query!("SELECT COUNT(*) FROM notes")
            .scalar::<i64>()
            .await
            .is_err()
    );
}

#[laravel::test(app = create)]
async fn scopes_nest_and_restore_the_previous_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('acme')")
            .statement()
            .await
            .unwrap();

        Tenancy::run(&beta, async {
            assert_eq!(Tenancy::tenant_id().as_deref(), Some("beta"));
            assert_eq!(common::note_count().await, 0);
        })
        .await
        .unwrap();

        // Back in acme: id AND connection.
        assert_eq!(Tenancy::tenant_id().as_deref(), Some("acme"));
        assert_eq!(common::note_count().await, 1);
    })
    .await
    .unwrap();

    assert!(Tenancy::tenant_id().is_none());
}

#[laravel::test(app = create)]
async fn central_escape_hatch_works_inside_a_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();

    let tenants_seen_from_central = Tenancy::run(&acme, async {
        Tenancy::central(async { Tenant::query().get().await.unwrap().len() }).await
    })
    .await
    .unwrap();

    assert_eq!(tenants_seen_from_central, 1);
}

#[laravel::test(app = create)]
async fn creating_an_existing_tenant_fails_without_touching_it(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('keep me')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();

    let error = Tenants::create("acme", &["other.test"]).await.unwrap_err();
    assert!(matches!(
        error.downcast_ref::<tenancy::Error>(),
        Some(tenancy::Error::TenantExists(_))
    ));

    assert_eq!(tenant_count().await, 1);
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
}

#[laravel::test(app = create)]
async fn unsafe_ids_are_rejected_before_any_sql(app: Application) {
    common::prepare(&app).await;
    let error = Tenants::create("x\"; DROP DATABASE central; --", &[])
        .await
        .unwrap_err();
    assert!(matches!(
        error.downcast_ref::<tenancy::Error>(),
        Some(tenancy::Error::InvalidId(_))
    ));
    assert_eq!(tenant_count().await, 0);
}

#[laravel::test(app = failing)]
async fn a_failed_provisioning_leaves_nothing_behind(app: Application) {
    common::prepare(&app).await;
    let error = Tenants::create("acme", &["acme.test"]).await.unwrap_err();
    assert!(
        error.to_string().contains("on purpose"),
        "original error is returned: {error}"
    );

    assert_eq!(tenant_count().await, 0, "tenant row rolled back");
    let domains =
        Tenancy::central(async { tenancy::Domain::query().get().await.unwrap().len() }).await;
    assert_eq!(domains, 0, "domain rows rolled back");
    assert!(!common::database_exists("acme").await, "database dropped");

    // A retry is possible: the id is free again.
    assert!(Tenants::create("acme", &[]).await.is_err());
    assert_eq!(tenant_count().await, 0);
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_removes_rows_and_database(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();
    let config = laravel::config::config()
        .section::<tenancy::TenancyConfig>()
        .clone();
    assert!(common::database_exists("acme").await);

    Tenants::delete(&acme.id).await.unwrap();

    assert_eq!(tenant_count().await, 0);
    assert!(!common::database_exists("acme").await, "database removed");
    assert!(
        db::manager()
            .connection_names()
            .iter()
            .all(|n| n != &config.connection_name("acme"))
    );
    let _ = CENTRAL_CONNECTION;
}

/// The tenant's pool has live connections when it is deleted. PostgreSQL refuses to drop a
/// database that still has sessions, so the pool must be closed first.
#[laravel::test(app = create)]
async fn deleting_a_tenant_that_was_just_used_closes_its_sessions(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap();
        assert_eq!(common::note_count().await, 1);
    })
    .await
    .unwrap();

    Tenants::delete("acme").await.unwrap();

    assert!(!common::database_exists("acme").await);
    assert_eq!(tenant_count().await, 0);
}

/// With SQLite the id becomes part of a file path, so a path that escapes the tenant directory
/// would let one tenant name another tenant's (or any) database file.
#[laravel::test(app = create)]
async fn ids_that_could_escape_the_database_directory_are_rejected(app: Application) {
    common::prepare(&app).await;

    for id in [
        "../other",
        "..",
        "a/b",
        "a\\b",
        "a\0b",
        "acme.sqlite",
        "",
        " acme",
        "acme\n",
        "ünï",
    ] {
        let error = Tenants::create(id, &[]).await.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<tenancy::Error>(),
                Some(tenancy::Error::InvalidId(_))
            ),
            "id {id:?} should be rejected, got: {error}"
        );
    }
    assert_eq!(tenant_count().await, 0);
}
