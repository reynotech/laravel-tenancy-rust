mod common;

use laravel::testing::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tenancy::{Error, NewTenant, Tenancy, Tenants};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Paypal {
    api_key: String,
    sandbox: bool,
    retries: u32,
    limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Limits {
    per_minute: u32,
    per_day: u32,
}

fn central_values() -> Paypal {
    Paypal {
        api_key: "central-key".into(),
        sandbox: true,
        retries: 3,
        limits: Limits {
            per_minute: 10,
            per_day: 1000,
        },
    }
}

fn create() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.set(central_values());
        })
        .create()
}

async fn paypal() -> Paypal {
    Tenancy::config::<Paypal>("paypal").await.unwrap()
}

#[laravel::test(app = create)]
async fn outside_a_tenant_and_without_overrides_it_is_the_central_section(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    assert_eq!(paypal().await, central_values());
    assert_eq!(
        Tenancy::run(&acme, paypal()).await.unwrap(),
        central_values()
    );
}

#[laravel::test(app = create)]
async fn a_tenants_overrides_are_laid_over_the_section_and_only_for_that_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenants::set_config(
        "acme",
        "paypal",
        json!({"api_key": "acme-key", "sandbox": false, "limits": {"per_day": 5}}),
    )
    .await
    .unwrap();

    let acme_values = Tenancy::run(&acme, paypal()).await.unwrap();
    assert_eq!(acme_values.api_key, "acme-key");
    assert!(!acme_values.sandbox);
    assert_eq!(acme_values.retries, 3, "what is not overridden stays");
    assert_eq!(acme_values.limits.per_day, 5);
    assert_eq!(
        acme_values.limits.per_minute, 10,
        "nested fields merge, they do not replace"
    );
    assert_eq!(
        Tenancy::run(&beta, paypal()).await.unwrap(),
        central_values()
    );
    assert_eq!(
        paypal().await,
        central_values(),
        "the central context is untouched"
    );
}

#[laravel::test(app = create)]
async fn the_current_tenant_is_the_one_whose_overrides_apply(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenants::set_config("acme", "paypal", json!({"api_key": "acme-key"}))
        .await
        .unwrap();
    Tenants::set_config("beta", "paypal", json!({"api_key": "beta-key"}))
        .await
        .unwrap();

    Tenancy::run(&acme, async {
        assert_eq!(paypal().await.api_key, "acme-key");
        Tenancy::run(&beta, async {
            assert_eq!(paypal().await.api_key, "beta-key")
        })
        .await
        .unwrap();
        assert_eq!(paypal().await.api_key, "acme-key");
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn setting_again_replaces_the_overrides_and_forgetting_returns_the_central_section(
    app: Application,
) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenants::set_config("acme", "paypal", json!({"api_key": "one", "retries": 9}))
        .await
        .unwrap();
    Tenants::set_config("acme", "paypal", json!({"api_key": "two"}))
        .await
        .unwrap();
    let after = Tenancy::run(&acme, paypal()).await.unwrap();
    assert_eq!(after.api_key, "two");
    assert_eq!(after.retries, 3, "the first set is gone, not merged");

    Tenants::forget_config("acme", "paypal").await.unwrap();
    assert_eq!(
        Tenancy::run(&acme, paypal()).await.unwrap(),
        central_values()
    );
}

#[laravel::test(app = create)]
async fn overrides_are_stored_encrypted(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    Tenants::set_config("acme", "paypal", json!({"api_key": "super-secret-key"}))
        .await
        .unwrap();

    let tenant = Tenants::find("acme").await.unwrap().unwrap();
    let stored = tenant.data.unwrap().0.to_string();
    assert!(stored.contains("tenancy_config_paypal"));
    assert!(!stored.contains("super-secret-key"), "{stored}");
}

#[laravel::test(app = create)]
async fn an_override_of_a_field_that_does_not_exist_or_has_the_wrong_type_is_an_error(
    app: Application,
) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenants::set_config("acme", "paypal", json!({"api_kye": "typo"}))
        .await
        .unwrap();
    let typo = Tenancy::run(&acme, Tenancy::config::<Paypal>("paypal"))
        .await
        .unwrap();
    let message = typo.unwrap_err().to_string();
    assert!(message.contains("no field `api_kye`"), "{message}");

    Tenants::set_config("acme", "paypal", json!({"limits": {"per_hour": 1}}))
        .await
        .unwrap();
    let nested = Tenancy::run(&acme, Tenancy::config::<Paypal>("paypal"))
        .await
        .unwrap();
    assert!(nested.unwrap_err().to_string().contains("limits.per_hour"));

    Tenants::set_config("acme", "paypal", json!({"retries": "many"}))
        .await
        .unwrap();
    let wrong = Tenancy::run(&acme, Tenancy::config::<Paypal>("paypal"))
        .await
        .unwrap();
    assert!(wrong.is_err(), "a string is not a number");
}

#[laravel::test(app = create)]
async fn the_names_and_the_generic_setters_are_guarded(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    for name in ["", "has space", "a/b", "dot.ted", &"x".repeat(65)] {
        let error = Tenants::set_config("acme", name, json!({}))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::InvalidConfigName(_))
            ),
            "{name:?}: {error}"
        );
    }
    let not_an_object = Tenants::set_config("acme", "paypal", json!(["list"]))
        .await
        .unwrap_err();
    assert!(matches!(
        not_an_object.downcast_ref::<Error>(),
        Some(Error::InvalidConfigOverrides(_))
    ));

    // The generic data setters cannot write or read around the encryption.
    let set = Tenants::set("acme", "tenancy_config_paypal", "plain")
        .await
        .unwrap_err();
    assert!(matches!(
        set.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    let forget = Tenants::forget("acme", "tenancy_config_paypal")
        .await
        .unwrap_err();
    assert!(matches!(
        forget.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    let created = Tenants::create_with(NewTenant::new().id("beta").with("tenancy_config_x", "y"))
        .await
        .unwrap_err();
    assert!(matches!(
        created.downcast_ref::<Error>(),
        Some(Error::ReservedDataKey(_))
    ));
    assert!(Tenants::find("beta").await.unwrap().is_none());
}

#[laravel::test(app = create)]
async fn setting_overrides_for_a_tenant_that_does_not_exist_or_has_an_unsafe_id_fails(
    app: Application,
) {
    common::prepare(&app).await;
    let missing = Tenants::set_config("nobody", "paypal", json!({}))
        .await
        .unwrap_err();
    assert!(
        matches!(
            missing.downcast_ref::<Error>(),
            Some(Error::NoSuchTenant(_))
        ),
        "{missing}"
    );
    let unsafe_id = Tenants::set_config("../x", "paypal", json!({}))
        .await
        .unwrap_err();
    assert!(
        matches!(unsafe_id.downcast_ref::<Error>(), Some(Error::InvalidId(_))),
        "{unsafe_id}"
    );
}
