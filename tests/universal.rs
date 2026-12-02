mod common;

use laravel::testing::prelude::*;
use tenancy::{
    Tenancy, Tenants, initialize_by_domain_or_subdomain, initialize_universal,
    prevent_access_from_central_domains, prevent_access_from_tenant_domains,
};

async fn who() -> String {
    Tenancy::tenant_id().unwrap_or_else(|| "central".to_owned())
}

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        // Both worlds.
        route.middleware(initialize_universal).group(|route| {
            route.get("/universal", who);
        });
        // The same two modes written by hand: central only, and tenant only.
        route
            .middleware(prevent_access_from_tenant_domains)
            .group(|route| {
                route.get("/central-only", who);
            });
        route
            .middleware(initialize_by_domain_or_subdomain)
            .middleware(prevent_access_from_central_domains)
            .group(|route| {
                route.get("/tenant-only", who);
            });
    });
}

fn create() -> Application {
    common::with_notes().with_routing(routes).create()
}

async fn tenants(app: &Application) {
    common::prepare(app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    // `sub.central.test`: a subdomain of the central domain (`central.test`).
    Tenants::create("subby", &["sub"]).await.unwrap();
}

#[laravel::test(app = create)]
async fn a_universal_route_serves_the_central_domain_without_a_tenant(app: Application) {
    tenants(&app).await;

    app.get("http://central.test/universal")
        .await
        .assert_ok()
        .assert_see("central");
}

#[laravel::test(app = create)]
async fn a_universal_route_runs_inside_the_tenant_of_a_tenant_domain(app: Application) {
    tenants(&app).await;

    app.get("http://acme.test/universal")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://sub.central.test/universal")
        .await
        .assert_ok()
        .assert_see("subby");
}

#[laravel::test(app = create)]
async fn a_universal_route_is_not_reachable_on_a_host_that_belongs_to_nobody(app: Application) {
    tenants(&app).await;

    app.get("http://nobody.test/universal")
        .await
        .assert_not_found();
    app.get("http://ghost.central.test/universal")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn the_other_two_modes_stay_on_their_own_side(app: Application) {
    tenants(&app).await;

    app.get("http://central.test/central-only")
        .await
        .assert_ok();
    app.get("http://acme.test/central-only")
        .await
        .assert_not_found();
    app.get("http://acme.test/tenant-only")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://central.test/tenant-only")
        .await
        .assert_not_found();
}
