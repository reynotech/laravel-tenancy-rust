mod common;

use laravel::model::{create, update};
use laravel::testing::prelude::*;
use tenancy::{
    Domain, Tenancy, Tenants, initialize_by_domain, normalize_domain,
    prevent_access_from_central_domains,
};

pub async fn whoami() -> String {
    Tenancy::tenant_id().unwrap_or_default()
}

fn create() -> Application {
    common::with_notes()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.middleware(initialize_by_domain).group(|route| {
                    route.get("/by-domain", whoami);
                });
                route
                    .middleware(prevent_access_from_central_domains)
                    .group(|route| {
                        route.get("/tenants-only", whoami);
                    });
            });
        })
        .create()
}

async fn stored_domains() -> Vec<String> {
    Tenancy::central(async { Domain::query().get().await.unwrap() })
        .await
        .into_iter()
        .map(|d| d.domain)
        .collect()
}

#[test]
fn normalize_lowercases_trims_and_drops_the_trailing_dot() {
    assert_eq!(normalize_domain("Acme.Test").unwrap(), "acme.test");
    assert_eq!(normalize_domain("  ACME.test.  ").unwrap(), "acme.test");
    assert_eq!(normalize_domain("acme.test").unwrap(), "acme.test");
}

#[test]
fn normalize_rejects_an_empty_domain() {
    for empty in ["", "   ", "."] {
        let error = normalize_domain(empty).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<tenancy::Error>(),
            Some(tenancy::Error::EmptyDomain)
        ));
    }
}

#[laravel::test(app = create)]
async fn domains_are_stored_in_lowercase(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["ACME.Test.", "WWW.Acme.TEST"])
        .await
        .unwrap();

    let mut stored = stored_domains().await;
    stored.sort();
    assert_eq!(stored, ["acme.test", "www.acme.test"]);
}

#[laravel::test(app = create)]
async fn the_hook_also_covers_a_direct_create(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    Tenancy::central(async {
        create!(Domain {
            domain: "Direct.TEST".to_owned(),
            tenant_id: "acme".to_owned()
        })
        .await
        .unwrap();
    })
    .await;

    assert_eq!(stored_domains().await, ["direct.test"]);
}

#[laravel::test(app = create)]
async fn updating_a_domain_keeps_it_lowercase(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    Tenancy::central(async {
        let mut domain = Domain::query().first().await.unwrap().unwrap();
        update!(domain {
            domain: "RENAMED.Test".to_owned()
        })
        .await
        .unwrap();
    })
    .await;

    assert_eq!(stored_domains().await, ["renamed.test"]);
}

#[laravel::test(app = create)]
async fn the_host_is_matched_whatever_its_case(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["Acme.Test"]).await.unwrap();

    app.get("http://acme.test/by-domain")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://ACME.TEST/by-domain")
        .await
        .assert_ok()
        .assert_see("acme");
    app.get("http://Acme.Test/by-domain")
        .await
        .assert_ok()
        .assert_see("acme");
}

#[laravel::test(app = create)]
async fn central_domains_are_matched_whatever_their_case(app: Application) {
    common::prepare(&app).await;

    // `central.test` is configured in lowercase.
    app.get("http://CENTRAL.test/tenants-only")
        .await
        .assert_not_found();
    app.get("http://Central.Test/tenants-only")
        .await
        .assert_not_found();
    app.get("http://acme.test/tenants-only").await.assert_ok();
}

#[laravel::test(app = create)]
async fn a_domain_that_differs_only_by_case_is_a_duplicate(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    assert!(Tenants::create("beta", &["ACME.TEST"]).await.is_err());

    assert_eq!(
        Tenants::all().await.unwrap().len(),
        1,
        "beta was rolled back"
    );
    assert_eq!(stored_domains().await, ["acme.test"]);
    assert!(!common::database_exists("beta").await);
}

#[laravel::test(app = create)]
async fn an_empty_domain_is_rejected_and_nothing_is_left(app: Application) {
    common::prepare(&app).await;

    let error = Tenants::create("acme", &["  "]).await.unwrap_err();

    assert!(matches!(
        error.downcast_ref::<tenancy::Error>(),
        Some(tenancy::Error::EmptyDomain)
    ));
    assert!(Tenants::all().await.unwrap().is_empty());
    assert!(!common::database_exists("acme").await);
}

#[laravel::test(app = create)]
async fn an_occupied_domain_is_a_typed_conflict(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    let error = Tenants::create("beta", &["ACME.test"]).await.unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<tenancy::Error>(),
            Some(tenancy::Error::DomainOccupied(d)) if d == "acme.test"
        ),
        "{error}"
    );
    assert_eq!(error.status().as_u16(), 409);
}

#[laravel::test(app = create)]
async fn renaming_a_domain_onto_another_tenants_domain_is_refused(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();

    let error = Tenancy::central(async {
        let mut domain = Domain::query()
            .filter(Domain::domain.eq("beta.test".to_owned()))
            .first()
            .await
            .unwrap()
            .unwrap();
        update!(domain {
            domain: "ACME.Test".to_owned()
        })
        .await
        .unwrap_err()
    })
    .await;

    assert!(
        matches!(
            error.downcast_ref::<tenancy::Error>(),
            Some(tenancy::Error::DomainOccupied(_))
        ),
        "{error}"
    );
    assert_eq!(stored_domains().await.len(), 2);
}

#[laravel::test(app = create)]
async fn saving_a_domain_without_renaming_it_is_not_a_conflict(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();

    Tenancy::central(async {
        let mut domain = Domain::query().first().await.unwrap().unwrap();
        update!(domain {
            tenant_id: "acme".to_owned()
        })
        .await
        .unwrap();
    })
    .await;
}
