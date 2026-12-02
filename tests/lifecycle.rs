mod common;

use laravel::testing::prelude::*;
use serde_json::json;
use std::collections::HashSet;
use std::time::Duration;
use tenancy::{
    DATABASE_NAME_KEY, Error, IdGenerator, MAINTENANCE_KEY, NewTenant, Tenancy, TenancyConfig,
    Tenant, Tenants, check_tenant_for_maintenance_mode, initialize_by_domain,
    initialize_by_request_data,
};

pub async fn whoami() -> String {
    Tenancy::tenant_id().unwrap_or_default()
}

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        route.middleware(initialize_by_domain).group(|route| {
            route
                .middleware(check_tenant_for_maintenance_mode)
                .group(|route| {
                    route.get("/whoami", whoami);
                });
        });
        route.middleware(initialize_by_request_data).group(|route| {
            route.get("/api/whoami", whoami);
        });
    });
}

fn create() -> Application {
    common::with_notes().with_routing(routes).create()
}

fn generated(generator: IdGenerator) -> Application {
    common::with_notes()
        .with_config(move |config, _| {
            config.section_mut::<TenancyConfig>().id_generator = generator;
        })
        .with_routing(routes)
        .create()
}

fn is_typed(error: &laravel::Error, check: impl Fn(&Error) -> bool) -> bool {
    error.downcast_ref::<Error>().is_some_and(check)
}

// ---- data

#[laravel::test(app = create)]
async fn data_is_stored_read_changed_and_removed(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create_with(
        NewTenant::new()
            .id("acme")
            .with("plan", "free")
            .with("seats", 5),
    )
    .await
    .unwrap();
    assert_eq!(acme.get::<String>("plan").as_deref(), Some("free"));
    assert_eq!(acme.get::<i64>("seats"), Some(5));
    assert_eq!(acme.get::<String>("missing"), None);
    assert_eq!(
        acme.get::<i64>("plan"),
        None,
        "a value of another type is not coerced"
    );

    Tenants::set("acme", "plan", "pro").await.unwrap();
    Tenants::set(
        "acme",
        "limits",
        json!({ "projects": 10, "tags": ["a", "b"] }),
    )
    .await
    .unwrap();

    assert_eq!(
        Tenants::get::<String>("acme", "plan")
            .await
            .unwrap()
            .as_deref(),
        Some("pro")
    );
    assert_eq!(
        Tenants::get::<i64>("acme", "seats").await.unwrap(),
        Some(5),
        "other keys are kept"
    );
    let limits: serde_json::Value = Tenants::get("acme", "limits").await.unwrap().unwrap();
    assert_eq!(limits["projects"], 10);
    assert_eq!(limits["tags"][1], "b");

    Tenants::forget("acme", "plan").await.unwrap();
    assert_eq!(Tenants::get::<String>("acme", "plan").await.unwrap(), None);
}

#[laravel::test(app = create)]
async fn a_tenant_without_data_reads_nothing_and_can_gain_some(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    assert!(acme.data.is_none());
    assert_eq!(acme.get::<String>("anything"), None);

    Tenants::set("acme", "first", true).await.unwrap();

    assert_eq!(
        Tenants::get::<bool>("acme", "first").await.unwrap(),
        Some(true)
    );
}

#[laravel::test(app = create)]
async fn data_of_a_missing_tenant_is_a_typed_not_found(app: Application) {
    common::prepare(&app).await;

    let error = Tenants::set("ghost", "k", 1).await.unwrap_err();

    assert!(
        is_typed(&error, |e| matches!(e, Error::NoSuchTenant(_))),
        "{error}"
    );
    assert_eq!(error.status().as_u16(), 404);
    assert_eq!(Tenants::get::<i64>("ghost", "k").await.unwrap(), None);
}

#[laravel::test(app = create)]
async fn the_keys_that_steer_a_tenant_cannot_be_set_generically(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    for key in [DATABASE_NAME_KEY, MAINTENANCE_KEY] {
        let error = Tenants::set("acme", key, "x").await.unwrap_err();
        assert!(
            is_typed(&error, |e| matches!(e, Error::ReservedDataKey(_))),
            "{key}: {error}"
        );
        assert!(Tenants::forget("acme", key).await.is_err());
    }
    let error = Tenants::create_with(NewTenant::new().id("beta").with(MAINTENANCE_KEY, json!({})))
        .await
        .unwrap_err();
    assert!(is_typed(&error, |e| matches!(e, Error::ReservedDataKey(_))));
    assert!(
        Tenants::find("beta").await.unwrap().is_none(),
        "nothing was created"
    );
}

// ---- generated ids

#[test]
fn every_generator_makes_ids_that_are_safe_in_a_database_name() {
    let cases: [(IdGenerator, usize); 6] = [
        (IdGenerator::Uuid, 36),
        (IdGenerator::Uuid7, 36),
        (IdGenerator::Ulid, 26),
        (IdGenerator::Hex(12), 12),
        (IdGenerator::Random(20), 20),
        (IdGenerator::Int, 0),
    ];
    for (generator, length) in cases {
        for _ in 0..200 {
            let id = generator.generate().unwrap();
            assert!(!id.is_empty());
            assert!(
                id.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                "{generator:?}: {id}"
            );
            if length > 0 {
                assert_eq!(id.len(), length, "{generator:?}: {id}");
            }
        }
    }
    assert!(IdGenerator::None.generate().is_none());
}

#[test]
fn generated_ids_do_not_repeat_and_have_their_shape() {
    for generator in [
        IdGenerator::Uuid,
        IdGenerator::Uuid7,
        IdGenerator::Ulid,
        IdGenerator::Hex(16),
        IdGenerator::Random(16),
        IdGenerator::Int,
    ] {
        let ids: HashSet<String> = (0..2000).map(|_| generator.generate().unwrap()).collect();
        assert_eq!(ids.len(), 2000, "{generator:?} repeated an id");
    }
    let v7 = IdGenerator::Uuid7.generate().unwrap();
    assert_eq!(v7.as_bytes()[14], b'7', "version nibble of a v7 uuid: {v7}");
    let v4 = IdGenerator::Uuid.generate().unwrap();
    assert_eq!(v4.as_bytes()[14], b'4');
    let hex = IdGenerator::Hex(40).generate().unwrap();
    assert!(hex.chars().all(|c| c.is_ascii_hexdigit()) && hex.len() == 40);
    assert!(IdGenerator::Int.generate().unwrap().parse::<u64>().is_ok());
    // Out-of-range sizes are clamped, never empty or enormous.
    assert_eq!(IdGenerator::Hex(0).generate().unwrap().len(), 1);
    assert_eq!(IdGenerator::Random(500).generate().unwrap().len(), 64);
}

fn uuid_ids() -> Application {
    generated(IdGenerator::Uuid7)
}

#[laravel::test(app = uuid_ids)]
async fn a_tenant_created_without_an_id_gets_a_working_generated_one(app: Application) {
    common::prepare(&app).await;

    let first = Tenants::create_generated(&["first.test"]).await.unwrap();
    let second = Tenants::create_generated(&[]).await.unwrap();

    assert_ne!(first.id, second.id);
    assert_eq!(first.id.len(), 36);
    // The database exists, is migrated and isolates the two tenants.
    Tenancy::run(&first, async {
        laravel::db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(Tenancy::run(&first, common::note_count()).await.unwrap(), 1);
    assert_eq!(
        Tenancy::run(&second, common::note_count()).await.unwrap(),
        0
    );
}

fn ulid_ids() -> Application {
    generated(IdGenerator::Ulid)
}

#[laravel::test(app = ulid_ids)]
async fn ulids_and_the_other_generators_work_end_to_end(app: Application) {
    common::prepare(&app).await;
    let tenant = Tenants::create_generated(&[]).await.unwrap();
    assert_eq!(tenant.id.len(), 26);
    Tenancy::run(&tenant, async { assert_eq!(common::note_count().await, 0) })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn without_a_generator_an_id_is_required(app: Application) {
    common::prepare(&app).await;

    let error = Tenants::create_generated(&[]).await.unwrap_err();

    assert!(
        is_typed(&error, |e| matches!(e, Error::NoIdGenerator)),
        "{error}"
    );
    assert_eq!(error.status().as_u16(), 422);
    assert!(Tenants::all().await.unwrap().is_empty());
}

// ---- own database name

#[laravel::test(app = create)]
async fn a_tenant_can_live_in_a_database_with_its_own_name(app: Application) {
    common::prepare(&app).await;
    let name = common::unique_name("custom");
    let acme = Tenants::create_with(NewTenant::new().id("acme").database_name(name.clone()))
        .await
        .unwrap();

    assert!(
        common::database_named_exists(&name).await,
        "the database has the requested name"
    );
    assert!(
        !common::database_exists("acme").await,
        "the generated name was not used"
    );

    Tenancy::run(&acme, async {
        laravel::db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap()
    })
    .await
    .unwrap();

    // A new process would register the connection again: it must find the same database.
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    Tenancy::forget_connection(&config, "acme");
    // SQLite tests keep every connection inside a transaction that is rolled back when its pool
    // closes, so re-registering only proves anything on a server database.
    if common::backend() != common::Backend::Sqlite {
        assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    }

    Tenants::delete("acme").await.unwrap();
    assert!(
        !common::database_named_exists(&name).await,
        "the custom database is dropped with the tenant"
    );
}

#[laravel::test(app = create)]
async fn database_names_that_could_collide_or_inject_are_refused(app: Application) {
    common::prepare(&app).await;
    let config = laravel::config::config().section::<TenancyConfig>().clone();
    Tenants::create_with(
        NewTenant::new()
            .id("owner")
            .database_name(common::unique_name("custom_taken")),
    )
    .await
    .unwrap();
    let taken_name = Tenants::find("owner")
        .await
        .unwrap()
        .unwrap()
        .get::<String>(DATABASE_NAME_KEY)
        .unwrap();

    let refused = [
        String::new(),
        "x".repeat(64),
        "bad name".into(),
        "bad;DROP".into(),
        "a`b".into(),
        "a\"b".into(),
        "../etc".into(),
        format!("{}ghost", config.database_prefix),
        taken_name,
    ];
    for name in refused {
        let error = Tenants::create_with(NewTenant::new().id("other").database_name(name.clone()))
            .await
            .unwrap_err();
        assert!(
            is_typed(&error, |e| matches!(e, Error::InvalidDatabaseName(..))),
            "{name:?}: {error}"
        );
        assert!(
            Tenants::find("other").await.unwrap().is_none(),
            "{name:?} left a tenant behind"
        );
    }
    let error = Tenants::create_with(NewTenant::new().id("other").with(DATABASE_NAME_KEY, 42))
        .await
        .unwrap_err();
    assert!(is_typed(&error, |e| matches!(
        e,
        Error::InvalidDatabaseName(..)
    )));
}

// ---- pending pool

#[laravel::test(app = uuid_ids)]
async fn pending_tenants_are_provisioned_but_not_served(app: Application) {
    common::prepare(&app).await;

    let pending = Tenants::create_pending(3).await.unwrap();

    assert_eq!(pending.len(), 3);
    assert_eq!(Tenants::pending_count().await.unwrap(), 3);
    for tenant in &pending {
        assert!(tenant.is_pending());
        assert!(
            common::database_exists(&tenant.id).await,
            "the database is ready ahead of time"
        );
        Tenancy::run(tenant, async {
            assert_eq!(common::note_count().await, 0, "and migrated")
        })
        .await
        .unwrap();
    }
    let id = &pending[0].id;
    app.get("http://central.test/api/whoami")
        .header("X-Tenant", id)
        .await
        .assert_not_found();
}

#[laravel::test(app = uuid_ids)]
async fn pulling_a_pending_tenant_attaches_domains_and_makes_it_servable(app: Application) {
    common::prepare(&app).await;
    Tenants::create_pending(2).await.unwrap();

    let tenant = Tenants::pull_pending(&["Fresh.Test"])
        .await
        .unwrap()
        .unwrap();

    assert!(!tenant.is_pending());
    assert_eq!(Tenants::pending_count().await.unwrap(), 1);
    app.get("http://fresh.test/whoami")
        .await
        .assert_ok()
        .assert_see(&tenant.id);
    app.get("http://central.test/api/whoami")
        .header("X-Tenant", tenant.id.clone())
        .await
        .assert_ok();
}

#[laravel::test(app = uuid_ids)]
async fn an_empty_pool_gives_nothing(app: Application) {
    common::prepare(&app).await;

    assert!(Tenants::pull_pending(&[]).await.unwrap().is_none());
    Tenants::create_pending(1).await.unwrap();
    assert!(Tenants::pull_pending(&[]).await.unwrap().is_some());
    assert!(Tenants::pull_pending(&[]).await.unwrap().is_none());
}

#[laravel::test(app = uuid_ids)]
async fn two_callers_never_get_the_same_pending_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create_pending(3).await.unwrap();

    let pulls: Vec<_> = (0..6)
        .map(|_| laravel::task::spawn(async { Tenants::pull_pending(&[]).await.unwrap() }))
        .collect();
    let mut got = Vec::new();
    for pull in pulls {
        if let Some(tenant) = pull.await.unwrap() {
            got.push(tenant.id);
        }
    }

    assert_eq!(
        got.len(),
        3,
        "exactly the pool size was handed out: {got:?}"
    );
    assert_eq!(
        got.iter().collect::<HashSet<_>>().len(),
        3,
        "no tenant twice"
    );
    assert_eq!(Tenants::pending_count().await.unwrap(), 0);
}

#[laravel::test(app = uuid_ids)]
async fn a_pull_that_cannot_attach_its_domains_returns_the_tenant_to_the_pool(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create_pending(1).await.unwrap();

    let error = Tenants::pull_pending(&["acme.test"]).await.unwrap_err();

    assert!(
        is_typed(&error, |e| matches!(e, Error::DomainOccupied(_))),
        "{error}"
    );
    assert_eq!(
        Tenants::pending_count().await.unwrap(),
        1,
        "the tenant is back in the pool"
    );
    assert!(
        Tenants::pull_pending(&["fine.test"])
            .await
            .unwrap()
            .is_some()
    );
}

#[laravel::test(app = uuid_ids)]
async fn clearing_the_pool_deletes_pending_tenants_and_their_databases_only(app: Application) {
    common::prepare(&app).await;
    let active = Tenants::create("active", &[]).await.unwrap();
    let pending = Tenants::create_pending(2).await.unwrap();

    assert_eq!(
        Tenants::clear_pending(Some(Duration::from_secs(3600)))
            .await
            .unwrap(),
        0,
        "too fresh to clear"
    );
    assert_eq!(Tenants::clear_pending(None).await.unwrap(), 2);

    assert_eq!(Tenants::pending_count().await.unwrap(), 0);
    for tenant in &pending {
        assert!(!common::database_exists(&tenant.id).await);
    }
    assert!(Tenants::find(&active.id).await.unwrap().is_some());
    assert!(common::database_exists("active").await);
}

// ---- maintenance

#[laravel::test(app = create)]
async fn a_tenant_in_maintenance_answers_503_and_the_others_do_not(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();

    Tenants::down("acme", Some(30)).await.unwrap();

    app.get("http://acme.test/whoami")
        .await
        .assert_status(503)
        .assert_header("retry-after", "30")
        .assert_see("acme");
    app.get("http://beta.test/whoami")
        .await
        .assert_ok()
        .assert_see("beta");

    Tenants::up("acme").await.unwrap();

    app.get("http://acme.test/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn maintenance_without_a_retry_time_sends_no_retry_after(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    Tenants::down("acme", None).await.unwrap();

    app.get("http://acme.test/whoami")
        .await
        .assert_status(503)
        .assert_header_missing("retry-after");
}

#[laravel::test(app = create)]
async fn maintenance_mode_keeps_the_rest_of_the_tenants_data(app: Application) {
    common::prepare(&app).await;
    Tenants::create_with(NewTenant::new().id("acme").with("plan", "pro"))
        .await
        .unwrap();

    Tenants::down("acme", None).await.unwrap();
    Tenants::up("acme").await.unwrap();

    assert_eq!(
        Tenants::get::<String>("acme", "plan")
            .await
            .unwrap()
            .as_deref(),
        Some("pro")
    );
    assert!(
        Tenants::get::<serde_json::Value>("acme", MAINTENANCE_KEY)
            .await
            .unwrap()
            .is_none()
    );
    assert!(Tenants::down("ghost", None).await.is_err());
}

// ---- commands

#[laravel::test(app = uuid_ids)]
async fn the_commands_drive_the_pool_and_maintenance(app: Application) {
    common::prepare(&app).await;

    app.command("tenants:pending:create 2")
        .await
        .assert_successful()
        .assert_error_output_contains("2 pending tenant(s) created.");
    assert_eq!(Tenants::pending_count().await.unwrap(), 2);
    app.command("tenants:create --domain cli.test")
        .await
        .assert_successful();
    let all = Tenants::all().await.unwrap();
    let active: Vec<&Tenant> = all.iter().filter(|t| !t.is_pending()).collect();
    assert_eq!(active.len(), 1, "tenants:create used the id generator");
    let id = active[0].id.clone();

    app.command(&format!("tenants:down {id} --retry 60"))
        .await
        .assert_successful();
    assert!(Tenants::find(&id).await.unwrap().unwrap().data.is_some());
    app.command(&format!("tenants:up {id}"))
        .await
        .assert_successful();

    app.command("tenants:pending:clear")
        .await
        .assert_successful()
        .assert_error_output_contains("2 pending tenant(s) deleted.");
    assert_eq!(Tenants::pending_count().await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn tenancy_get_reads_the_current_tenants_data(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenants::set("acme", "plan", "pro").await.unwrap();
    Tenants::set("beta", "plan", "free").await.unwrap();

    let plan = |tenant: &Tenant| {
        let tenant = tenant.clone();
        async move {
            Tenancy::run(&tenant, async { Tenancy::get::<String>("plan").await })
                .await
                .unwrap()
                .unwrap()
        }
    };
    assert_eq!(plan(&acme).await.as_deref(), Some("pro"));
    assert_eq!(plan(&beta).await.as_deref(), Some("free"));

    // Nothing in the central context, for a missing key, or for another shape.
    assert_eq!(Tenancy::get::<String>("plan").await.unwrap(), None);
    Tenancy::run(&acme, async {
        assert_eq!(Tenancy::get::<String>("missing").await.unwrap(), None);
        assert_eq!(Tenancy::get::<i64>("plan").await.unwrap(), None);
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn a_tenant_knows_the_name_of_its_database(app: Application) {
    common::prepare(&app).await;
    let plain = Tenants::create("acme", &[]).await.unwrap();
    let name = common::unique_name("named");
    let named = Tenants::create_with(NewTenant::new().id("beta").database_name(name.clone()))
        .await
        .unwrap();

    let config = laravel::config::config().section::<TenancyConfig>().clone();
    assert_eq!(plain.database_name(), config.database_name("acme"));
    assert_eq!(named.database_name(), name);
    assert_ne!(named.database_name(), config.database_name("beta"));
}

// ---- maintenance bypass

#[laravel::test(app = create)]
async fn a_secret_lets_one_visitor_through_a_tenant_in_maintenance(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();
    Tenants::down_with_secret("acme", Some(60), Some("open-sesame"))
        .await
        .unwrap();

    // Without the secret: 503. A wrong secret: the same.
    app.get("http://acme.test/whoami").await.assert_status(503);
    app.get("http://acme.test/whoami?tenancy_bypass=wrong")
        .await
        .assert_status(503)
        .assert_cookie_missing(tenancy::MAINTENANCE_BYPASS_COOKIE);

    // The secret sets a cookie and goes back to the page without it.
    let visit = app
        .get("http://acme.test/whoami?tenancy_bypass=open-sesame")
        .await;
    visit
        .assert_redirect_to("/whoami")
        .assert_cookie_present(tenancy::MAINTENANCE_BYPASS_COOKIE);

    // With that cookie the page opens; without it, still not.
    app.get("http://acme.test/whoami")
        .with_cookies_from(&visit)
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://acme.test/whoami").await.assert_status(503);
    // The cookie is not a pass for another tenant.
    Tenants::down_with_secret("beta", None, Some("another-secret"))
        .await
        .unwrap();
    app.get("http://beta.test/whoami")
        .with_cookies_from(&visit)
        .await
        .assert_status(503);
}

#[laravel::test(app = create)]
async fn the_bypass_ends_with_a_new_secret_and_with_maintenance(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::down_with_secret("acme", None, Some("first-secret"))
        .await
        .unwrap();
    let visit = app
        .get("http://acme.test/whoami?tenancy_bypass=first-secret")
        .await;

    // A new `down` with another secret makes the old cookie worthless.
    Tenants::down_with_secret("acme", None, Some("second-secret"))
        .await
        .unwrap();
    app.get("http://acme.test/whoami")
        .with_cookies_from(&visit)
        .await
        .assert_status(503);

    // Without a secret there is nothing to bypass with.
    Tenants::down("acme", None).await.unwrap();
    app.get("http://acme.test/whoami?tenancy_bypass=second-secret")
        .await
        .assert_status(503);
}

#[laravel::test(app = create)]
async fn a_secret_that_is_not_url_safe_is_refused_and_the_secret_is_not_stored(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    for bad in ["", "has space", "a/b", "q?x", &"x".repeat(129)] {
        let error = Tenants::down_with_secret("acme", None, Some(bad))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::InvalidMaintenanceSecret)
            ),
            "{bad:?}: {error}"
        );
    }
    app.get("http://acme.test/whoami").await.assert_ok();

    Tenants::down_with_secret("acme", None, Some("kept-secret"))
        .await
        .unwrap();
    let tenant = Tenants::find("acme").await.unwrap().unwrap();
    let stored = tenant.data.unwrap().0.to_string();
    assert!(
        !stored.contains("kept-secret"),
        "only a hash is stored: {stored}"
    );
}

#[laravel::test(app = create)]
async fn the_down_command_takes_a_secret(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    app.command("tenants:down acme --secret cli-secret")
        .await
        .assert_successful()
        .assert_error_output_contains("tenancy_bypass=cli-secret");

    app.get("http://acme.test/whoami?tenancy_bypass=cli-secret")
        .await
        .assert_redirect_to("/whoami");
}

#[laravel::test(app = create)]
async fn a_channel_of_another_tenant_is_not_ours(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    assert!(!Tenancy::is("acme"), "no tenant in the central context");
    Tenancy::run(&acme, async {
        assert!(Tenancy::is("acme"));
        assert!(!Tenancy::is("beta"));
        assert!(!Tenancy::is(""));
        // The prefix and the check agree: the channel we name is the one we may enter.
        assert_eq!(Tenancy::channel("orders.1"), "tenant.acme.orders.1");
        Tenancy::run(&beta, async {
            assert!(Tenancy::is("beta"));
            assert!(!Tenancy::is("acme"));
        })
        .await
        .unwrap();
        assert!(Tenancy::is("acme"), "back in acme");
    })
    .await
    .unwrap();
}
