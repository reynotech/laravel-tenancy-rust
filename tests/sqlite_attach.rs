mod common;

use laravel::db;
use laravel::testing::prelude::*;
use tenancy::{Error, Tenancy, Tenants};

fn create() -> Application {
    common::with_notes().create()
}

fn create_allowing_attach() -> Application {
    common::with_notes()
        .with_env("TENANCY_DISALLOW_SQLITE_ATTACH", "false")
        .create()
}

fn sqlite_only() -> bool {
    common::backend() == common::Backend::Sqlite
}

#[laravel::test(app = create)]
async fn a_tenant_connection_refuses_attach(app: Application) {
    if !sqlite_only() {
        return;
    }
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let error = Tenancy::run(&acme, async {
        db::query!("ATTACH DATABASE ':memory:' AS other")
            .statement()
            .await
    })
    .await
    .unwrap()
    .unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::SqliteAttachRefused)
        ),
        "{error}"
    );
    // Ordinary work on the tenant is untouched.
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn the_central_connection_may_attach(app: Application) {
    if !sqlite_only() {
        return;
    }
    common::prepare(&app).await;
    db::query!("ATTACH DATABASE ':memory:' AS other")
        .statement()
        .await
        .expect("the guard is for tenant connections only");
}

#[laravel::test(app = create_allowing_attach)]
async fn the_guard_can_be_turned_off(app: Application) {
    if !sqlite_only() {
        return;
    }
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("ATTACH DATABASE ':memory:' AS other")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();
}

/// The guard is for SQLite: on a server database the statement reaches the server, which has its
/// own opinion about it.
#[laravel::test(app = create)]
async fn other_drivers_are_not_second_guessed(app: Application) {
    if sqlite_only() {
        return;
    }
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let error = Tenancy::run(&acme, async {
        db::query!("ATTACH DATABASE ':memory:' AS other")
            .statement()
            .await
    })
    .await
    .unwrap()
    .unwrap_err();

    assert!(
        !matches!(
            error.downcast_ref::<Error>(),
            Some(Error::SqliteAttachRefused)
        ),
        "the server answered, not the guard: {error}"
    );
}
