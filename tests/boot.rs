mod common;

use laravel::testing::prelude::*;
use tenancy::Tenants;

fn database_sessions() -> Application {
    common::with_notes()
        .with_env("SESSION_DRIVER", "database")
        .create()
}

#[laravel::test(app = database_sessions)]
#[should_panic(expected = "set SESSION_CONNECTION")]
async fn database_sessions_without_a_connection_stop_the_application_from_booting(
    _app: Application,
) {
}

fn pinned_sessions() -> Application {
    common::with_notes()
        .with_env("SESSION_DRIVER", "database")
        .with_env("SESSION_CONNECTION", tenancy::CENTRAL_CONNECTION)
        .create()
}

#[laravel::test(app = pinned_sessions)]
async fn database_sessions_pinned_to_the_central_connection_boot(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
}

fn unpinned_queue_with_the_check_off() -> Application {
    common::with_database_queue(false)
        .with_env("TENANCY_CHECK_DRIVER_CONNECTIONS", "false")
        .create()
}

#[laravel::test(app = unpinned_queue_with_the_check_off)]
async fn the_check_can_be_turned_off(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
}
