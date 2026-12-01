mod common;

use common::Backend;
use laravel::config::database::ConnectionConfig;
use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::db::{self, sqlx::AssertSqlSafe};
use laravel::event::Event;
use laravel::testing::prelude::*;
use std::sync::Mutex;
use tenancy::{
    DiskSettings, Error, StorageDisk, StorageDiskFailed, Tenancy, TenancyConfig, Tenants,
};

fn create() -> Application {
    common::with_notes().create()
}

fn is_typed(error: &laravel::Error, check: impl Fn(&Error) -> bool) -> bool {
    error.downcast_ref::<Error>().is_some_and(check)
}

// ---- tenant URLs

#[laravel::test(app = create)]
async fn a_url_is_built_on_the_tenants_first_domain(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["first.acme.test"]).await.unwrap();
    Tenants::add_domain("acme", "Second.Acme.Test")
        .await
        .unwrap();

    assert_eq!(
        Tenants::url("acme", "/dashboard?tab=1").await.unwrap(),
        "https://first.acme.test/dashboard?tab=1"
    );
    assert_eq!(
        Tenants::url("acme", "/").await.unwrap(),
        "https://first.acme.test/"
    );
}

fn local_http() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.tenant_url_scheme = "http".into();
            tenancy.tenant_url_port = Some(8000);
        })
        .create()
}

#[laravel::test(app = local_http)]
async fn the_scheme_and_port_are_configurable(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    assert_eq!(
        Tenants::url("acme", "/inbox").await.unwrap(),
        "http://acme.test:8000/inbox"
    );
}

#[laravel::test(app = create)]
async fn a_url_needs_a_tenant_a_domain_and_a_local_path(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("bare", &[]).await.unwrap();

    let missing = Tenants::url("ghost", "/").await.unwrap_err();
    assert!(is_typed(&missing, |e| matches!(e, Error::NoSuchTenant(_))));
    let no_domain = Tenants::url("bare", "/").await.unwrap_err();
    assert!(
        is_typed(&no_domain, |e| matches!(e, Error::TenantHasNoDomain(_))),
        "{no_domain}"
    );
    assert_eq!(no_domain.status().as_u16(), 404);
    for path in ["//evil.test", "https://evil.test", "no-slash", "/a\nb"] {
        let error = Tenants::url("acme", path).await.unwrap_err();
        assert!(
            is_typed(&error, |e| matches!(e, Error::InvalidRedirect(_))),
            "{path:?}"
        );
    }
}

// ---- channels

#[laravel::test(app = create)]
async fn channel_names_belong_to_the_current_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    assert_eq!(
        Tenancy::channel("orders"),
        "orders",
        "central channels are not prefixed"
    );
    assert_eq!(
        Tenancy::run(&acme, async { Tenancy::channel("orders") })
            .await
            .unwrap(),
        "tenant.acme.orders"
    );
    let nested = Tenancy::run(&acme, async {
        let inner = Tenancy::run(&beta, async { Tenancy::channel("orders") })
            .await
            .unwrap();
        (inner, Tenancy::channel("orders"))
    })
    .await
    .unwrap();
    assert_eq!(
        nested,
        (
            "tenant.beta.orders".to_owned(),
            "tenant.acme.orders".to_owned()
        )
    );
}

// ---- disk verification

static FAILED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

fn with_disks() -> Application {
    let base = common::unique_dir("base");
    let allowed = common::unique_dir("allowed");
    common::with_notes()
        .with_config(move |config, _| {
            config
                .section_mut::<Filesystems>()
                .add_disk("files", LocalDisk::new(base.clone()));
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.storage_disk = Some("files".into());
            tenancy.storage_local_roots = vec![allowed.clone()];
        })
        .with_events(|events, _| {
            events.listen_at_dispatch(|event: Event<StorageDiskFailed>| async move {
                FAILED
                    .lock()
                    .unwrap()
                    .push((event.tenant_id.clone(), event.label.clone()));
                Ok(())
            });
        })
        .create()
}

fn allowed() -> std::path::PathBuf {
    laravel::config::config()
        .section::<TenancyConfig>()
        .storage_local_roots[0]
        .clone()
}

fn failures_of(tenant: &str) -> Vec<String> {
    FAILED
        .lock()
        .unwrap()
        .iter()
        .filter(|(t, _)| t == tenant)
        .map(|(_, label)| label.clone())
        .collect()
}

fn lock(path: &std::path::Path, mode: u32) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

#[laravel::test(app = with_disks)]
async fn verify_all_reports_each_disk_and_alerts_on_the_broken_ones(app: Application) {
    common::prepare(&app).await;
    let tenant = common::unique_name("vfy");
    Tenants::create(&tenant, &[]).await.unwrap();
    let good = StorageDisk::create_for(
        &tenant,
        "good",
        DiskSettings::Local {
            root: allowed().join("good"),
        },
        "media",
        true,
        "",
    )
    .await
    .unwrap();
    StorageDisk::create_for(
        &tenant,
        "broken",
        DiskSettings::Local {
            root: allowed().join("broken"),
        },
        "exports",
        true,
        "",
    )
    .await
    .unwrap();
    lock(&allowed().join("broken"), 0o555);

    let checks = StorageDisk::verify_all(Some(&tenant)).await.unwrap();
    lock(&allowed().join("broken"), 0o755);

    assert_eq!(checks.len(), 2);
    let ok = checks.iter().find(|c| c.disk.id == good.id).unwrap();
    assert!(ok.error.is_none());
    assert!(ok.disk.verified_at.is_some());
    let bad = checks.iter().find(|c| c.disk.label == "broken").unwrap();
    assert!(bad.error.is_some());
    assert!(
        bad.disk.verified_at.is_none(),
        "a failed check records nothing"
    );
    assert_eq!(
        failures_of(&tenant),
        ["broken"],
        "only the broken disk raised the alert"
    );
}

#[laravel::test(app = with_disks)]
async fn the_verify_command_exits_non_zero_when_a_disk_fails(app: Application) {
    common::prepare(&app).await;
    let tenant = common::unique_name("cmd");
    Tenants::create(&tenant, &[]).await.unwrap();
    StorageDisk::create_for(
        &tenant,
        "good",
        DiskSettings::Local {
            root: allowed().join("g"),
        },
        "media",
        true,
        "",
    )
    .await
    .unwrap();

    app.command("tenants:storage:verify")
        .await
        .assert_successful()
        .assert_output_contains(&format!("ok      {tenant}  good (local)"));

    StorageDisk::create_for(
        &tenant,
        "bad",
        DiskSettings::Local {
            root: allowed().join("b"),
        },
        "exports",
        true,
        "",
    )
    .await
    .unwrap();
    lock(&allowed().join("b"), 0o555);
    let result = app.command("tenants:storage:verify").await;
    lock(&allowed().join("b"), 0o755);

    result
        .assert_exit_code(1)
        .assert_error_output_contains(&format!("FAILED  {tenant}  bad (local)"));
}

#[laravel::test(app = with_disks)]
async fn the_verify_command_can_be_limited_to_some_tenants(app: Application) {
    common::prepare(&app).await;
    let (a, b) = (common::unique_name("lim"), common::unique_name("lim"));
    Tenants::create(&a, &[]).await.unwrap();
    Tenants::create(&b, &[]).await.unwrap();
    StorageDisk::create_for(
        &a,
        "a-disk",
        DiskSettings::Local {
            root: allowed().join("a"),
        },
        "media",
        true,
        "",
    )
    .await
    .unwrap();
    StorageDisk::create_for(
        &b,
        "b-disk",
        DiskSettings::Local {
            root: allowed().join("b"),
        },
        "media",
        true,
        "",
    )
    .await
    .unwrap();

    let result = app
        .command(&format!("tenants:storage:verify --tenants {a}"))
        .await;

    result
        .assert_successful()
        .assert_output_contains("a-disk")
        .assert_output_missing("b-disk");
    assert!(
        app.command("tenants:storage:verify --tenants nobody")
            .await
            .assert_failed()
            .exit_code()
            != 0
    );
}

// ---- dropping a database that still has a session

fn forcing() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().force_drop_database = true;
        })
        .create()
}

/// Open a session on the tenant's database that outlives the call, as another worker would.
async fn hold_session(tenant: &str) -> String {
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    let database = Tenancy::database_name(&config, tenant).await.unwrap();
    let name = common::unique_name("held");
    db::manager().add_connection(
        &name,
        ConnectionConfig::new(config.url_for_database(&database)),
    );
    db::connection(&name)
        .unwrap()
        .query(AssertSqlSafe("SELECT 1".to_owned()))
        .scalar::<i64>()
        .await
        .unwrap();
    name
}

#[laravel::test(app = create)]
async fn without_force_an_open_session_blocks_the_drop_and_the_delete_can_be_retried(
    app: Application,
) {
    common::prepare(&app).await;
    if common::backend() != Backend::Postgres {
        return;
    }
    Tenants::create("acme", &[]).await.unwrap();
    let held = hold_session("acme").await;

    assert!(
        Tenants::delete("acme").await.is_err(),
        "PostgreSQL refuses to drop a database in use"
    );
    assert!(common::database_exists("acme").await);

    db::manager().remove_connection(&held);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    Tenants::delete("acme").await.unwrap();
    assert!(
        !common::database_exists("acme").await,
        "the retry succeeds once the session is gone"
    );
}

#[laravel::test(app = forcing)]
async fn with_force_the_drop_disconnects_the_other_sessions(app: Application) {
    common::prepare(&app).await;
    if common::backend() != Backend::Postgres {
        return;
    }
    Tenants::create("acme", &[]).await.unwrap();
    let held = hold_session("acme").await;

    Tenants::delete("acme").await.unwrap();

    assert!(!common::database_exists("acme").await);
    assert!(Tenants::find("acme").await.unwrap().is_none());
    db::manager().remove_connection(&held);
}
