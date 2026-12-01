mod common;

use laravel::event::Event;
use laravel::http::Request;
use laravel::prelude::Session;
use laravel::routing::Params;
use laravel::testing::prelude::*;
use serde_json::json;
use std::sync::Mutex;
use std::time::Duration;
use tenancy::*;

pub async fn whoami() -> String {
    Tenancy::tenant_id().unwrap_or_default()
}

pub async fn stamped(session: Session) -> String {
    session.get::<String>(SESSION_KEY).unwrap_or_default()
}

pub async fn impersonate(Params(token): Params<String>) -> laravel::Result<String> {
    let claim = Impersonation::consume(&token).await?;
    Ok(format!("user {} -> {}", claim.user_id, claim.redirect_url))
}

pub async fn to_central(request: Request) -> laravel::Result<laravel::http::Redirect> {
    redirect_to_domain(&request, "central.test", "/home").await
}

pub async fn to_target(request: Request) -> laravel::Result<laravel::http::Redirect> {
    let domain = request.header("x-target").unwrap_or_default().to_owned();
    let path = request.header("x-path").unwrap_or("/").to_owned();
    redirect_to_domain(&request, &domain, &path).await
}

/// A resolver of your own: the tenant id is in `X-Org`.
fn by_org_header(
    request: &Request,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = laravel::Result<String>> + Send + '_>> {
    Box::pin(async move {
        match request.header("x-org") {
            Some(org) => resolve_tenant_id(org).await,
            None => Err(Error::MissingTenantIdentifier.into()),
        }
    })
}

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        route.middleware(initialize_by_domain).group(|route| {
            route.middleware(scope_sessions).group(|route| {
                route.get("/session", stamped);
            });
            route.get("/impersonate/{token}", impersonate);
            route.get("/to-central", to_central);
        });
        route
            .middleware(initialize_using(by_org_header))
            .group(|route| {
                route.get("/org/whoami", whoami);
            });
        route.get("/redirect", to_target);
        route.middleware(scope_sessions).group(|route| {
            route.get("/central-session", stamped);
        });
    });
    routing.api(|route| {
        route.middleware(initialize_by_domain).group(|route| {
            route.middleware(scope_sessions).group(|route| {
                route.get("/no-session", whoami);
            });
        });
    });
}

fn create() -> Application {
    common::with_notes().with_routing(routes).create()
}

fn is_typed(error: &laravel::Error, check: impl Fn(&Error) -> bool) -> bool {
    error.downcast_ref::<Error>().is_some_and(check)
}

// ---- ScopeSessions

#[laravel::test(app = create)]
async fn a_fresh_session_is_stamped_with_the_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    app.get("http://acme.test/session")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn a_session_of_another_tenant_is_refused(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();

    app.get("http://beta.test/session")
        .with_session(json!({ SESSION_KEY: "acme" }))
        .await
        .assert_status(403);
    app.get("http://acme.test/session")
        .with_session(json!({ SESSION_KEY: "acme" }))
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn the_central_context_and_routes_without_a_session_are_not_affected(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    // Central routes have no tenant, so there is nothing to compare.
    app.get("http://central.test/central-session")
        .with_session(json!({ SESSION_KEY: "acme" }))
        .await
        .assert_ok();
    // Routes outside the `web` group have no session at all.
    app.get("http://acme.test/api/no-session")
        .await
        .assert_ok()
        .assert_see("acme");
}

// ---- impersonation

#[laravel::test(app = create)]
async fn a_token_is_random_stored_only_as_a_hash_and_valid_once(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();

    let token = Impersonation::create_token("acme", 42, "/dashboard", Some("web"))
        .await
        .unwrap();
    let other = Impersonation::create_token("acme", 42, "/dashboard", None)
        .await
        .unwrap();

    assert_eq!(token.len(), 40);
    assert_ne!(token, other);
    let rows = Tenancy::central(async { ImpersonationToken::query().get().await.unwrap() }).await;
    assert!(
        rows.iter()
            .all(|row| row.token_hash.len() == 64 && row.token_hash != token),
        "only a SHA-256 is stored"
    );

    let claim = Tenancy::run(&acme, async {
        Impersonation::consume(&token).await.unwrap()
    })
    .await
    .unwrap();
    assert_eq!(
        claim,
        Claim {
            tenant_id: "acme".into(),
            user_id: "42".into(),
            auth_guard: Some("web".into()),
            redirect_url: "/dashboard".into()
        }
    );
    let again = Tenancy::run(&acme, async {
        Impersonation::consume(&token).await.unwrap_err()
    })
    .await
    .unwrap();
    assert!(is_typed(&again, |e| matches!(
        e,
        Error::InvalidImpersonationToken
    )));
    assert_eq!(again.status().as_u16(), 403);
}

#[laravel::test(app = create)]
async fn a_token_cannot_be_used_in_another_tenant_or_outside_one(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &["acme.test"]).await.unwrap();
    let beta = Tenants::create("beta", &["beta.test"]).await.unwrap();
    let token = Impersonation::create_token("acme", 1, "/", None)
        .await
        .unwrap();

    let wrong_tenant = Tenancy::run(&beta, async { Impersonation::consume(&token).await })
        .await
        .unwrap();
    assert!(wrong_tenant.is_err());
    assert!(
        Impersonation::consume(&token).await.is_err(),
        "central context cannot use it either"
    );

    // The refusals did not burn it: the tenant it was made for can still redeem it.
    assert!(
        Tenancy::run(&acme, async { Impersonation::consume(&token).await })
            .await
            .unwrap()
            .is_ok()
    );
}

#[laravel::test(app = create)]
async fn unknown_and_malformed_tokens_all_look_the_same(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    for token in ["", "nope", &"a".repeat(40), "' OR 1=1 --", "\u{0}"] {
        let error = Tenancy::run(&acme, async {
            Impersonation::consume(token).await.unwrap_err()
        })
        .await
        .unwrap();
        assert!(
            is_typed(&error, |e| matches!(e, Error::InvalidImpersonationToken)),
            "{token:?}: {error}"
        );
    }
}

fn short_lived() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().impersonation_ttl = Duration::from_secs(1);
        })
        .create()
}

#[laravel::test(app = short_lived)]
async fn a_token_expires(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let token = Impersonation::create_token("acme", 1, "/", None)
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(1300)).await;

    assert!(
        Tenancy::run(&acme, async { Impersonation::consume(&token).await })
            .await
            .unwrap()
            .is_err()
    );
    let left =
        Tenancy::central(async { ImpersonationToken::query().get().await.unwrap().len() }).await;
    assert_eq!(left, 0, "an expired token is removed when it is tried");
}

#[laravel::test(app = create)]
async fn concurrent_attempts_redeem_a_token_exactly_once(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let token = Impersonation::create_token("acme", 7, "/", None)
        .await
        .unwrap();

    let attempts: Vec<_> = (0..8)
        .map(|_| {
            let token = token.clone();
            laravel::task::spawn(async move {
                Tenancy::run_for("acme", async move {
                    Impersonation::consume(&token).await.is_ok()
                })
                .await
                .unwrap()
            })
        })
        .collect();
    let mut wins = 0;
    for attempt in attempts {
        if attempt.await.unwrap() {
            wins += 1;
        }
    }

    assert_eq!(
        wins, 1,
        "one request got the login, the others were refused"
    );
}

#[laravel::test(app = create)]
async fn redirect_targets_must_be_local_paths(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    for target in [
        "https://evil.test",
        "//evil.test",
        "/\\evil.test",
        "dashboard",
        "",
        "/ok\nSet-Cookie: x=1",
        "javascript:alert(1)",
    ] {
        let error = Impersonation::create_token("acme", 1, target, None)
            .await
            .unwrap_err();
        assert!(
            is_typed(&error, |e| matches!(e, Error::InvalidRedirect(_))),
            "{target:?}: {error}"
        );
    }
    assert!(
        Impersonation::create_token("acme", 1, "/a/b?c=d#e", None)
            .await
            .is_ok()
    );
    assert_eq!(
        Tenancy::central(async { ImpersonationToken::query().get().await.unwrap().len() }).await,
        1
    );
}

#[laravel::test(app = create)]
async fn tokens_need_a_real_tenant_and_a_user(app: Application) {
    common::prepare(&app).await;
    let error = Impersonation::create_token("ghost", 1, "/", None)
        .await
        .unwrap_err();
    assert!(is_typed(&error, |e| matches!(e, Error::NoSuchTenant(_))));
    Tenants::create("acme", &[]).await.unwrap();
    assert!(
        Impersonation::create_token("acme", "", "/", None)
            .await
            .is_err()
    );
    assert!(
        Impersonation::create_token("acme", "x".repeat(256), "/", None)
            .await
            .is_err()
    );
}

#[laravel::test(app = create)]
async fn the_token_works_over_http_exactly_once(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();
    let token = Impersonation::create_token("acme", 99, "/admin", None)
        .await
        .unwrap();

    app.get(format!("http://beta.test/impersonate/{token}"))
        .await
        .assert_status(403);
    app.get(format!("http://acme.test/impersonate/{token}"))
        .await
        .assert_ok()
        .assert_see("user 99 -> /admin");
    app.get(format!("http://acme.test/impersonate/{token}"))
        .await
        .assert_status(403);
}

#[laravel::test(app = create)]
async fn purging_removes_only_expired_tokens(app: Application) {
    use laravel::model::update;
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Impersonation::create_token("acme", 1, "/", None)
        .await
        .unwrap();
    Impersonation::create_token("acme", 2, "/", None)
        .await
        .unwrap();
    Tenancy::central(async {
        update!(ImpersonationToken::query().filter(ImpersonationToken::user_id.eq("1".to_owned())) {
            created_at: laravel::time::Timestamp::now() - Duration::from_secs(3600),
        })
        .await
        .unwrap();
    })
    .await;

    app.command("tenants:impersonation:purge")
        .await
        .assert_successful()
        .assert_error_output_contains("1 expired token(s) deleted.");

    let left = Tenancy::central(async { ImpersonationToken::query().get().await.unwrap() }).await;
    assert_eq!(
        left.iter().map(|t| t.user_id.as_str()).collect::<Vec<_>>(),
        ["2"]
    );
}

// ---- cross-domain redirects

#[laravel::test(app = create)]
async fn a_redirect_goes_to_another_domain_keeping_scheme_and_port(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    let response = app.get("http://acme.test:8000/to-central").await;
    response.assert_redirect();
    assert_eq!(
        response.header("location"),
        Some("http://central.test:8000/home")
    );

    let to_tenant = app
        .get("http://central.test/redirect")
        .header("x-target", "ACME.test")
        .header("x-path", "/inbox")
        .await;
    to_tenant.assert_redirect();
    assert_eq!(to_tenant.header("location"), Some("http://acme.test/inbox"));
}

#[laravel::test(app = create)]
async fn a_redirect_refuses_unknown_domains_and_non_local_paths(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    app.get("http://central.test/redirect")
        .header("x-target", "evil.test")
        .await
        .assert_not_found();
    app.get("http://central.test/redirect")
        .header("x-target", "acme.test")
        .header("x-path", "//evil.test")
        .await
        .assert_status(422);
    app.get("http://central.test/redirect")
        .header("x-target", "acme.test")
        .header("x-path", "https://evil.test")
        .await
        .assert_status(422);
    app.get("http://central.test/redirect")
        .header("x-target", "")
        .await
        .assert_status(422);
}

// ---- your own resolver

#[laravel::test(app = create)]
async fn a_custom_resolver_identifies_the_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    app.get("http://central.test/org/whoami")
        .header("X-Org", "acme")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://central.test/org/whoami")
        .header("X-Org", "nobody")
        .await
        .assert_not_found();
    app.get("http://central.test/org/whoami")
        .await
        .assert_status(400);
}

// ---- domain management

#[laravel::test(app = create)]
async fn domains_can_be_added_listed_and_removed(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["www.acme.test"]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    Tenants::add_domain("acme", "Acme.TEST").await.unwrap();

    let names: Vec<String> = Tenants::domains("acme")
        .await
        .unwrap()
        .into_iter()
        .map(|d| d.domain)
        .collect();
    assert_eq!(names, ["acme.test", "www.acme.test"]);
    assert!(Tenants::domains("beta").await.unwrap().is_empty());
    app.get("http://acme.test/session")
        .await
        .assert_ok()
        .assert_see("acme");

    assert!(Tenants::remove_domain("ACME.test").await.unwrap());
    assert!(
        !Tenants::remove_domain("acme.test").await.unwrap(),
        "already gone"
    );
    assert!(!Tenants::remove_domain("never.test").await.unwrap());
    app.get("http://acme.test/session").await.assert_not_found();
}

#[laravel::test(app = create)]
async fn adding_a_domain_checks_the_tenant_and_the_name(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    let missing = Tenants::add_domain("ghost", "x.test").await.unwrap_err();
    assert!(is_typed(&missing, |e| matches!(e, Error::NoSuchTenant(_))));
    let occupied = Tenants::add_domain("beta", "ACME.test").await.unwrap_err();
    assert!(is_typed(&occupied, |e| matches!(
        e,
        Error::DomainOccupied(_)
    )));
    assert!(Tenants::add_domain("beta", "  ").await.is_err());
    assert!(Tenants::domains("beta").await.unwrap().is_empty());
}

// ---- lifecycle events, in order

static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn record(entry: String) {
    LOG.lock().unwrap().push(entry);
}

/// What happened to `tenant`, in order.
fn log_of(tenant: &str) -> Vec<String> {
    let suffix = format!(":{tenant}");
    LOG.lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.ends_with(&suffix))
        .map(|entry| entry.trim_end_matches(&suffix).to_owned())
        .collect()
}

macro_rules! log_events {
    ($events:expr, $( $event:ident ),+ $(,)?) => {
        $( $events.listen_at_dispatch(|event: Event<$event>| async move {
            record(format!("{}:{}", stringify!($event), event.0));
            Ok(())
        }); )+
    };
}

fn logging() -> Application {
    common::with_notes()
        .with_events(|events, _| {
            log_events!(
                events,
                CreatingTenant,
                CreatingDatabase,
                DatabaseCreated,
                MigratingDatabase,
                DeletingTenant,
                DeletingDatabase,
                DatabaseDeleted,
                TenantMaintenanceModeEnabled,
                TenantMaintenanceModeDisabled,
                TenancyInitialized,
                TenancyEnded
            );
            events.listen_at_dispatch(|event: Event<DatabaseMigrated>| async move {
                record(format!("DatabaseMigrated({}):{}", event.1, event.0));
                Ok(())
            });
            events.listen_at_dispatch(|event: Event<TenantCreated>| async move {
                record(format!("TenantCreated:{}", event.0.id));
                Ok(())
            });
            events.listen_at_dispatch(|event: Event<TenantDeleted>| async move {
                record(format!("TenantDeleted:{}", event.0));
                Ok(())
            });
            events.listen_at_dispatch(|event: Event<PendingTenantCreated>| async move {
                record(format!("PendingTenantCreated:{}", event.0.id));
                Ok(())
            });
            events.listen_at_dispatch(|event: Event<PendingTenantPulled>| async move {
                record(format!("PendingTenantPulled:{}", event.0.id));
                Ok(())
            });
        })
        .create()
}

#[laravel::test(app = logging)]
async fn creating_and_deleting_a_tenant_dispatch_the_lifecycle_in_order(app: Application) {
    common::prepare(&app).await;
    let id = common::unique_name("life");

    Tenants::create(&id, &[]).await.unwrap();
    assert_eq!(
        log_of(&id),
        [
            "CreatingTenant",
            "CreatingDatabase",
            "DatabaseCreated",
            "MigratingDatabase",
            "DatabaseMigrated(1)",
            "TenantCreated"
        ]
    );

    Tenants::delete(&id).await.unwrap();
    assert_eq!(
        &log_of(&id)[6..],
        [
            "DeletingTenant",
            "DeletingDatabase",
            "DatabaseDeleted",
            "TenantDeleted"
        ]
    );
}

#[laravel::test(app = logging)]
async fn scopes_and_maintenance_and_the_pool_emit_their_events(app: Application) {
    common::prepare(&app).await;
    let id = common::unique_name("scope");
    Tenants::create(&id, &[]).await.unwrap();
    let start = log_of(&id).len();

    Tenancy::run_for(&id, async {}).await.unwrap();
    Tenants::down(&id, None).await.unwrap();
    Tenants::up(&id).await.unwrap();

    assert_eq!(
        &log_of(&id)[start..],
        [
            "TenancyInitialized",
            "TenancyEnded",
            "TenantMaintenanceModeEnabled",
            "TenantMaintenanceModeDisabled"
        ]
    );

    let pending = common::unique_name("pool");
    Tenants::create_with(NewTenant::new().id(&pending).pending())
        .await
        .unwrap();
    assert!(log_of(&pending).contains(&"PendingTenantCreated".to_owned()));
}

fn blocking() -> Application {
    common::with_notes()
        .with_events(|events, _| {
            events.listen_at_dispatch(|event: Event<CreatingDatabase>| async move {
                if event.0.starts_with("blocked") {
                    return Err(laravel::Error::msg("a listener vetoed this tenant"));
                }
                Ok(())
            });
        })
        .create()
}

#[laravel::test(app = blocking)]
async fn a_listener_can_veto_creation_and_nothing_is_left(app: Application) {
    common::prepare(&app).await;

    let error = Tenants::create("blocked_one", &["blocked.test"])
        .await
        .unwrap_err();

    assert!(error.to_string().contains("vetoed"), "{error}");
    assert!(Tenants::find("blocked_one").await.unwrap().is_none());
    assert!(Tenants::domains("blocked_one").await.unwrap().is_empty());
    assert!(!common::database_exists("blocked_one").await);
    Tenants::create("allowed_one", &[]).await.unwrap();
}
