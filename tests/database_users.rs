//! One database role per tenant (MySQL and PostgreSQL).
//! `TENANCY_TEST_DB=mysql|postgres cargo test --features sqlite,mysql,postgres --test database_users`

mod common;

use common::Backend;
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::event::Event;
use laravel::model::create;
use laravel::testing::prelude::*;
use std::sync::Mutex;
use tenancy::{
    DATABASE_CREDENTIALS_KEY, DatabaseCredentials, Error, MigratingDatabase, NewTenant, Tenancy,
    TenancyConfig, Tenant, Tenants,
};

macro_rules! server_only {
    () => {
        if common::backend() == Backend::Sqlite {
            return;
        }
    };
}

fn role_template() -> String {
    match common::backend() {
        Backend::Mysql => "mysql://{user}:{password}@127.0.0.1:33081/{database}".into(),
        Backend::Postgres => "postgres://{user}:{password}@127.0.0.1:33082/{database}".into(),
        Backend::Sqlite => String::new(),
    }
}

fn with_roles() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.database_users = true;
            if common::backend() != Backend::Sqlite {
                tenancy.tenant_url_template = role_template();
            }
        })
        .create()
}

fn without_placeholders() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().database_users = true;
        })
        .create()
}

fn config() -> TenancyConfig {
    laravel::config::config().section::<TenancyConfig>().clone()
}

async fn role_of(id: &str) -> DatabaseCredentials {
    Tenancy::database_credentials(&config(), id)
        .await
        .unwrap()
        .expect("the tenant has a role")
}

/// Run `sql` as `role` against the database of tenant `target`, over a connection of its own.
async fn as_role(
    role: &DatabaseCredentials,
    target: &str,
    sql: &str,
) -> laravel::Result<Option<i64>> {
    let config = config();
    let database = Tenancy::database_name(&config, target).await?;
    let name = common::unique_name("probe");
    let url = config.url_for_database_as(&database, &role.username, &role.password);
    db::manager().add_connection(&name, ConnectionConfig::new(url));
    let result = db::connection(&name)?
        .query(AssertSqlSafe(sql.to_owned()))
        .scalar::<i64>()
        .await;
    db::manager().remove_connection(&name);
    result
}

async fn role_exists(user: &str) -> bool {
    let sql = match common::backend() {
        Backend::Mysql => format!("SELECT COUNT(*) FROM mysql.user WHERE User = '{user}'"),
        _ => format!("SELECT COUNT(*) FROM pg_roles WHERE rolname = '{user}'"),
    };
    db::connection(tenancy::CENTRAL_CONNECTION)
        .unwrap()
        .query(AssertSqlSafe(sql))
        .scalar::<i64>()
        .await
        .unwrap()
        .unwrap_or(0)
        > 0
}

#[laravel::test(app = with_roles)]
async fn sqlite_has_no_users_to_give(app: Application) {
    common::prepare(&app).await;
    if common::backend() != Backend::Sqlite {
        return;
    }

    let error = Tenants::create("acme", &[]).await.unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::DatabaseUsersUnsupported(_))
        ),
        "{error}"
    );
    assert!(
        Tenants::find("acme").await.unwrap().is_none(),
        "nothing was written"
    );
}

#[laravel::test(app = without_placeholders)]
async fn the_url_template_needs_room_for_the_role(app: Application) {
    server_only!();
    common::prepare(&app).await;

    let error = Tenants::create("acme", &[]).await.unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::DatabaseUsersNeedPlaceholders)
        ),
        "{error}"
    );
    assert!(Tenants::find("acme").await.unwrap().is_none());
}

#[laravel::test(app = with_roles)]
async fn each_tenant_works_through_its_own_role(app: Application) {
    server_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    assert_ne!(
        role_of("acme").await.username,
        role_of("beta").await.username
    );
    assert!(role_exists(&role_of("acme").await.username).await);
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

#[laravel::test(app = with_roles)]
async fn a_tenants_role_cannot_read_another_tenants_database(app: Application) {
    server_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('secret')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    let (acme_role, beta_role) = (role_of("acme").await, role_of("beta").await);

    // Each role reads its own database...
    assert_eq!(
        as_role(&acme_role, "acme", "SELECT COUNT(*) FROM notes")
            .await
            .unwrap(),
        Some(1)
    );
    assert_eq!(
        as_role(&beta_role, "beta", "SELECT COUNT(*) FROM notes")
            .await
            .unwrap(),
        Some(0)
    );
    // ...and is refused the other's, in both directions.
    assert!(
        as_role(&beta_role, "acme", "SELECT COUNT(*) FROM notes")
            .await
            .is_err(),
        "beta cannot read acme"
    );
    assert!(
        as_role(&acme_role, "beta", "SELECT COUNT(*) FROM notes")
            .await
            .is_err(),
        "acme cannot read beta"
    );
    // It cannot even open the other tenant's database: CONNECT is revoked from everyone else.
    assert!(
        as_role(&acme_role, "beta", "SELECT 1").await.is_err(),
        "acme cannot connect to beta's database"
    );
    assert_eq!(
        as_role(&acme_role, "acme", "SELECT 1").await.unwrap(),
        Some(1),
        "control: it can open its own"
    );
}

#[laravel::test(app = with_roles)]
async fn a_tenants_role_cannot_create_databases_or_roles(app: Application) {
    server_only!();
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let role = role_of("acme").await;
    let name = common::unique_name("stolen");

    let (create_database, create_role) = match common::backend() {
        Backend::Mysql => (
            format!("CREATE DATABASE {name}"),
            format!("CREATE USER '{name}'@'%'"),
        ),
        _ => (
            format!("CREATE DATABASE {name}"),
            format!("CREATE ROLE {name}"),
        ),
    };
    // `scalar` on a statement that returns no rows may fail for that reason too, so the checks
    // below also confirm that nothing was created.
    let _ = as_role(&role, "acme", &create_database).await;
    let _ = as_role(&role, "acme", &create_role).await;

    assert!(
        !common::database_named_exists(&name).await,
        "the role created no database"
    );
    assert!(!role_exists(&name).await, "the role created no role");
}

#[laravel::test(app = with_roles)]
async fn the_password_is_stored_encrypted_and_never_printed(app: Application) {
    server_only!();
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let role = role_of("acme").await;

    let tenant = Tenants::find("acme").await.unwrap().unwrap();
    let stored = format!("{:?}", tenant.data);
    assert!(
        !stored.contains(&role.password),
        "the password is not readable in the data column"
    );
    assert!(!stored.contains(&role.username));
    assert!(
        !format!("{role:?}").contains(&role.password),
        "Debug hides the password"
    );
    assert_eq!(role.password.len(), 40);
    assert!(
        role.username.starts_with('t')
            && role
                .username
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    );
}

#[laravel::test(app = with_roles)]
async fn the_credentials_cannot_be_set_from_outside(app: Application) {
    server_only!();
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    let set = Tenants::set("acme", DATABASE_CREDENTIALS_KEY, "x")
        .await
        .unwrap_err();
    assert!(matches!(
        set.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    assert!(
        Tenants::forget("acme", DATABASE_CREDENTIALS_KEY)
            .await
            .is_err()
    );
    let create = Tenants::create_with(
        NewTenant::new()
            .id("beta")
            .with(DATABASE_CREDENTIALS_KEY, "x"),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        create.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    assert!(Tenants::find("beta").await.unwrap().is_none());
}

#[laravel::test(app = with_roles)]
async fn deleting_a_tenant_drops_its_role(app: Application) {
    server_only!();
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();
    let (gone, kept) = (role_of("acme").await, role_of("beta").await);

    Tenants::delete("acme").await.unwrap();

    assert!(
        !role_exists(&gone.username).await,
        "the role is dropped with the tenant"
    );
    assert!(
        role_exists(&kept.username).await,
        "other roles are untouched"
    );
}

static CREATED_ROLE: Mutex<Option<String>> = Mutex::new(None);

fn failing() -> Application {
    common::with_failing_migration()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.database_users = true;
            if common::backend() != Backend::Sqlite {
                tenancy.tenant_url_template = role_template();
            }
        })
        .with_events(|events, _| {
            // The role exists by the time migrations start: note its name before the failure.
            events.listen_at_dispatch(|event: Event<MigratingDatabase>| async move {
                if let Some(role) = Tenancy::database_credentials(&config(), &event.0).await? {
                    *CREATED_ROLE.lock().unwrap() = Some(role.username);
                }
                Ok(())
            });
        })
        .create()
}

#[laravel::test(app = failing)]
async fn a_failed_provisioning_leaves_no_role_behind(app: Application) {
    server_only!();
    common::prepare(&app).await;

    assert!(Tenants::create("acme", &[]).await.is_err());

    let role = CREATED_ROLE
        .lock()
        .unwrap()
        .take()
        .expect("the role was created before the migration failed");
    assert!(
        !role_exists(&role).await,
        "the role was dropped by the rollback"
    );
    assert!(Tenants::find("acme").await.unwrap().is_none());
    assert!(!common::database_exists("acme").await);
}

#[laravel::test(app = with_roles)]
async fn rotating_the_password_invalidates_the_old_one(app: Application) {
    server_only!();
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('kept')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    let old = role_of("acme").await;

    Tenants::rotate_database_password("acme").await.unwrap();

    let new = role_of("acme").await;
    assert_eq!(new.username, old.username, "the role keeps its name");
    assert_ne!(new.password, old.password);
    assert!(
        as_role(&old, "acme", "SELECT COUNT(*) FROM notes")
            .await
            .is_err(),
        "the old password is refused"
    );
    assert_eq!(
        as_role(&new, "acme", "SELECT COUNT(*) FROM notes")
            .await
            .unwrap(),
        Some(1)
    );
    // The application keeps working: the pool reconnected with the new password.
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
}

#[laravel::test(app = with_roles)]
async fn a_tenant_that_predates_the_option_reports_it_clearly(app: Application) {
    server_only!();
    common::prepare(&app).await;
    Tenancy::central(async {
        create!(Tenant {
            id: "legacy".to_owned(),
            data: None,
            pending_since: None
        })
        .await
        .unwrap()
    })
    .await;

    let error = Tenancy::run_for("legacy", async {}).await.unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::MissingDatabaseCredentials(_))
        ),
        "{error}"
    );
}
