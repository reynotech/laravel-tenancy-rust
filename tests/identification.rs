mod common;

use laravel::http::Response;
use laravel::testing::prelude::*;
use std::time::Duration;
use tenancy::{
    Domain, Tenancy, TenancyConfig, Tenants, forget_cached_resolutions, initialize_by_domain,
    initialize_by_domain_or_subdomain, initialize_by_origin_header, initialize_by_path,
    initialize_by_request_data, initialize_by_subdomain, prevent_access_from_tenant_domains,
};

pub async fn whoami() -> String {
    Tenancy::tenant_id().unwrap_or_default()
}

pub async fn central_only() -> &'static str {
    "central"
}

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        route.middleware(initialize_by_path).group(|route| {
            route.get("/{tenant}/whoami", whoami);
            route.get("/no-parameter", whoami);
        });
        route.middleware(initialize_by_request_data).group(|route| {
            route.get("/api/whoami", whoami);
        });
        route
            .middleware(initialize_by_origin_header)
            .group(|route| {
                route.get("/cors/whoami", whoami);
            });
        route
            .middleware(initialize_by_domain_or_subdomain)
            .group(|route| {
                route.get("/any/whoami", whoami);
            });
        route.middleware(initialize_by_domain).group(|route| {
            route.get("/by-domain/whoami", whoami);
        });
        route.middleware(initialize_by_subdomain).group(|route| {
            route.get("/by-subdomain/whoami", whoami);
        });
        route
            .middleware(prevent_access_from_tenant_domains)
            .group(|route| {
                route.get("/central-only", central_only);
            });
    });
}

fn create() -> Application {
    common::with_notes().with_routing(routes).create()
}

async fn seed() {
    Tenants::create("acme", &["acme.test", "acme"])
        .await
        .unwrap();
    Tenants::create("beta", &["beta"]).await.unwrap();
}

// ---- by path

#[laravel::test(app = create)]
async fn the_path_parameter_picks_the_tenant(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/acme/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://central.test/beta/whoami")
        .await
        .assert_ok()
        .assert_see("beta");
    app.get("http://central.test/nobody/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn path_values_that_cannot_be_a_tenant_id_are_not_found(app: Application) {
    common::prepare(&app).await;
    seed().await;

    for value in ["..", "a%2Fb", "x'%20OR%201=1", "%00", "acme%0A"] {
        app.get(format!("http://central.test/{value}/whoami"))
            .await
            .assert_not_found();
    }
}

#[laravel::test(app = create)]
async fn a_route_without_the_parameter_is_a_server_error_not_a_404(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/no-parameter")
        .await
        .assert_status(500);
}

fn renamed_parameter() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().path_parameter = "workspace".into();
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.middleware(initialize_by_path).group(|route| {
                    route.get("/w/{workspace}/whoami", whoami);
                });
            });
        })
        .create()
}

#[laravel::test(app = renamed_parameter)]
async fn the_parameter_name_is_configurable(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/w/acme/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
}

// ---- by request data

#[laravel::test(app = create)]
async fn a_header_picks_the_tenant(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/api/whoami")
        .header("X-Tenant", "acme")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://central.test/api/whoami")
        .header("X-Tenant", "nobody")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn a_query_parameter_picks_the_tenant(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/api/whoami?tenant=beta")
        .await
        .assert_ok()
        .assert_see("beta");
    app.get("http://central.test/api/whoami?other=1&tenant=acme")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn the_header_wins_over_the_query_parameter(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/api/whoami?tenant=beta")
        .header("X-Tenant", "acme")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn a_request_without_an_identifier_is_a_bad_request(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/api/whoami")
        .await
        .assert_status(400);
    app.get("http://central.test/api/whoami?tenant=")
        .await
        .assert_status(400);
}

#[laravel::test(app = create)]
async fn identifiers_that_cannot_be_a_tenant_id_are_not_found(app: Application) {
    common::prepare(&app).await;
    seed().await;

    for value in ["../acme", "acme;DROP", "ac me", "acme/x", "%61cme"] {
        app.get("http://central.test/api/whoami")
            .header("X-Tenant", value)
            .await
            .assert_not_found();
    }
}

fn header_only() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.request_data_query = None;
            tenancy.request_data_header = Some("X-Workspace".into());
        })
        .with_routing(routes)
        .create()
}

#[laravel::test(app = header_only)]
async fn the_header_name_is_configurable_and_the_query_can_be_turned_off(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/api/whoami")
        .header("X-Workspace", "acme")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://central.test/api/whoami")
        .header("X-Tenant", "acme")
        .await
        .assert_status(400);
    app.get("http://central.test/api/whoami?tenant=acme")
        .await
        .assert_status(400);
}

// ---- by origin header

#[laravel::test(app = create)]
async fn the_origin_header_picks_the_tenant_by_domain_or_subdomain(app: Application) {
    common::prepare(&app).await;
    seed().await;

    for (origin, expected) in [
        ("https://acme.test", "acme"),
        ("https://ACME.test:8443", "acme"),
        ("https://beta.central.test", "beta"),
        ("http://beta.central.test:3000/path", "beta"),
    ] {
        app.get("http://central.test/cors/whoami")
            .header("Origin", origin)
            .await
            .assert_ok()
            .assert_see(expected);
    }
    app.get("http://central.test/cors/whoami")
        .header("Origin", "https://nobody.test")
        .await
        .assert_not_found();
    app.get("http://central.test/cors/whoami")
        .await
        .assert_status(400);
}

// ---- domain or subdomain

#[laravel::test(app = create)]
async fn domain_or_subdomain_resolves_each_host_the_right_way(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://acme.test/any/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://beta.central.test/any/whoami")
        .await
        .assert_ok()
        .assert_see("beta");
    app.get("http://unknown.central.test/any/whoami")
        .await
        .assert_not_found();
    app.get("http://nothing.test/any/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn the_subdomain_middleware_refuses_hosts_that_are_not_subdomains(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://beta.central.test/by-subdomain/whoami")
        .await
        .assert_ok()
        .assert_see("beta");
    app.get("http://acme.test/by-subdomain/whoami")
        .await
        .assert_not_found();
}

// ---- central routes

#[laravel::test(app = create)]
async fn central_only_routes_reject_tenant_hosts(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/central-only")
        .await
        .assert_ok()
        .assert_see("central");
    app.get("http://acme.test/central-only")
        .await
        .assert_not_found();
    app.get("http://acme.central.test/central-only")
        .await
        .assert_not_found();
}

// ---- failure hook

fn custom_failure(_: &laravel::http::Request, _: laravel::Error) -> laravel::Result<Response> {
    Ok(Response::new("pick a workspace"))
}

fn with_hook() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config
                .section_mut::<TenancyConfig>()
                .on_identification_failure = Some(custom_failure);
        })
        .with_routing(routes)
        .create()
}

#[laravel::test(app = with_hook)]
async fn the_failure_hook_answers_identification_failures(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://nothing.test/by-domain/whoami")
        .await
        .assert_ok()
        .assert_see("pick a workspace");
    app.get("http://central.test/api/whoami")
        .await
        .assert_ok()
        .assert_see("pick a workspace");
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = with_hook)]
async fn the_failure_hook_does_not_hide_misconfiguration(app: Application) {
    common::prepare(&app).await;
    seed().await;

    app.get("http://central.test/no-parameter")
        .await
        .assert_status(500);
}

// ---- resolver cache

fn cached() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().resolver_cache_store = Some("memory".into());
        })
        .with_routing(routes)
        .create()
}

fn cached_briefly() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.resolver_cache_store = Some("memory".into());
            tenancy.resolver_cache_ttl = Duration::from_secs(1);
        })
        .with_routing(routes)
        .create()
}

/// Delete without model events, as a bulk write would.
async fn delete_domain_rows(host: &str) {
    Tenancy::central(async {
        Domain::query()
            .filter(Domain::domain.eq(host.to_owned()))
            .delete()
            .await
            .unwrap();
    })
    .await;
}

#[laravel::test(app = create)]
async fn without_a_cache_store_every_request_reads_the_database(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();

    delete_domain_rows("acme.test").await;

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = cached)]
async fn a_cached_resolution_does_not_touch_the_database(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();

    delete_domain_rows("acme.test").await;

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = cached)]
async fn forgetting_the_cache_makes_the_next_request_read_the_database(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();
    delete_domain_rows("acme.test").await;

    forget_cached_resolutions().await.unwrap();

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = cached)]
async fn deleting_a_domain_through_the_model_invalidates_the_cache(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();

    Tenancy::central(async {
        let domain = Domain::query()
            .filter(Domain::domain.eq("acme.test".to_owned()))
            .first()
            .await
            .unwrap()
            .unwrap();
        domain.delete().await.unwrap();
    })
    .await;

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = cached)]
async fn renaming_a_domain_through_the_model_invalidates_both_names(app: Application) {
    use laravel::model::update;
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();

    Tenancy::central(async {
        let mut domain = Domain::query()
            .filter(Domain::domain.eq("acme.test".to_owned()))
            .first()
            .await
            .unwrap()
            .unwrap();
        update!(domain {
            domain: "acme-new.test".to_owned()
        })
        .await
        .unwrap();
    })
    .await;

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
    app.get("http://acme-new.test/by-domain/whoami")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = cached)]
async fn a_miss_is_not_cached(app: Application) {
    common::prepare(&app).await;
    app.get("http://late.test/by-domain/whoami")
        .await
        .assert_not_found();

    Tenants::create("late", &["late.test"]).await.unwrap();

    app.get("http://late.test/by-domain/whoami")
        .await
        .assert_ok()
        .assert_see("late");
}

#[laravel::test(app = cached)]
async fn deleting_a_tenant_clears_its_cached_resolutions(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();
    app.get("http://central.test/acme/whoami").await.assert_ok();

    Tenants::delete("acme").await.unwrap();

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
    app.get("http://central.test/acme/whoami")
        .await
        .assert_not_found();
}

#[laravel::test(app = cached_briefly)]
async fn a_cached_resolution_expires_after_its_ttl(app: Application) {
    common::prepare(&app).await;
    seed().await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();
    delete_domain_rows("acme.test").await;
    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_ok();

    tokio::time::sleep(Duration::from_millis(1300)).await;

    app.get("http://acme.test/by-domain/whoami")
        .await
        .assert_not_found();
}
