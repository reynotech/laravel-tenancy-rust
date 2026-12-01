mod common;

use laravel::testing::prelude::*;
use tenancy::{
    Tenancy, Tenants, initialize_by_domain, initialize_by_subdomain,
    prevent_access_from_central_domains,
};

pub async fn notes() -> String {
    format!(
        "{}:{}",
        Tenancy::tenant_id().unwrap_or_default(),
        common::note_count().await
    )
}

pub async fn landing() -> &'static str {
    "central landing"
}

fn create() -> Application {
    common::with_notes()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/", landing);
                route.middleware(initialize_by_domain).group(|route| {
                    route.get("/by-domain", notes);
                });
                route.middleware(initialize_by_subdomain).group(|route| {
                    route.get("/by-subdomain", notes);
                });
                route
                    .middleware(prevent_access_from_central_domains)
                    .group(|route| {
                        route.get("/tenants-only", landing);
                    });
            });
        })
        .create()
}

#[laravel::test(app = create)]
async fn domain_picks_the_tenant(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();

    app.get("http://acme.test/by-domain")
        .await
        .assert_ok()
        .assert_see("acme:0");
    app.get("http://beta.test/by-domain")
        .await
        .assert_ok()
        .assert_see("beta:0");
    app.get("http://unknown.test/by-domain")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn a_request_does_not_leak_its_tenant_into_the_next_one(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    app.get("http://acme.test/by-domain").await.assert_ok();
    app.get("http://central.test/")
        .await
        .assert_ok()
        .assert_see("central landing");
    assert!(Tenancy::tenant_id().is_none());
}

#[laravel::test(app = create)]
async fn subdomain_picks_the_tenant(app: Application) {
    common::prepare(&app).await;
    // The domain row holds only the subdomain part, like the PHP package.
    Tenants::create("acme", &["acme"]).await.unwrap();

    app.get("http://acme.central.test/by-subdomain")
        .await
        .assert_ok()
        .assert_see("acme:0");
    app.get("http://nobody.central.test/by-subdomain")
        .await
        .assert_not_found();
    app.get("http://acme.other.test/by-subdomain")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn tenant_only_routes_reject_central_domains(app: Application) {
    common::prepare(&app).await;
    app.get("http://central.test/tenants-only")
        .await
        .assert_not_found();
    app.get("http://acme.test/tenants-only").await.assert_ok();
}
