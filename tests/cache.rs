mod common;

use laravel::cache;
use laravel::config::cache::{Cache, StoreConfig};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::time::Duration;
use tenancy::{Tenancy, TenantCacheSettings, Tenants};

const TTL: Duration = Duration::from_secs(60);

fn builder() -> ApplicationBuilder {
    common::with_notes().with_config(|config, _| {
        // `memory` is the data store; `tenant` wraps it.
        config.section_mut::<Cache>().add_store(
            "tenant",
            StoreConfig::custom("tenant").settings(TenantCacheSettings::new("memory")),
        );
    })
}

fn create() -> Application {
    builder().create()
}

async fn get(key: &str) -> Option<String> {
    cache::store("tenant")
        .unwrap()
        .get::<String>(key)
        .await
        .unwrap()
}

async fn put(key: &str, value: &str) {
    cache::store("tenant")
        .unwrap()
        .put(key, value, TTL)
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn tenants_and_the_central_context_have_separate_keys(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, put("color", "red")).await.unwrap();

    assert_eq!(
        Tenancy::run(&acme, get("color")).await.unwrap().as_deref(),
        Some("red")
    );
    assert_eq!(Tenancy::run(&beta, get("color")).await.unwrap(), None);
    assert_eq!(get("color").await, None, "central does not see tenant keys");

    Tenancy::run(&beta, put("color", "blue")).await.unwrap();
    put("color", "green").await;

    assert_eq!(
        Tenancy::run(&acme, get("color")).await.unwrap().as_deref(),
        Some("red")
    );
    assert_eq!(
        Tenancy::run(&beta, get("color")).await.unwrap().as_deref(),
        Some("blue")
    );
    assert_eq!(get("color").await.as_deref(), Some("green"));
}

#[laravel::test(app = create)]
async fn keys_are_namespaced_in_the_underlying_store(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, put("k", "v")).await.unwrap();
    put("k", "central").await;

    // Three layers add a prefix: the tenant repository adds the configured one before the store
    // sees the key, the store adds its tenant namespace, and the inner repository adds the
    // configured prefix once more. Reading through the `memory` repository supplies that last one.
    let prefix = laravel::config::config().section::<Cache>().prefix.clone();
    let memory = cache::store("memory").unwrap();
    let tenant_key = format!("t:acme:0:{prefix}k");
    let central_key = format!("c:{prefix}k");
    assert!(
        memory
            .get::<String>(&tenant_key)
            .await
            .unwrap()
            .is_some_and(|v| v.contains('v'))
    );
    assert!(
        memory
            .get::<String>(&central_key)
            .await
            .unwrap()
            .is_some_and(|v| v.contains("central"))
    );
    assert_eq!(
        memory.get::<String>("k").await.unwrap(),
        None,
        "no un-namespaced key is written"
    );
    assert_eq!(
        memory.get::<String>(&format!("{prefix}k")).await.unwrap(),
        None
    );
}

#[laravel::test(app = create)]
async fn typed_values_round_trip(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let value = Tenancy::run(&acme, async {
        let store = cache::store("tenant").unwrap();
        store.put("n", 42_i64, TTL).await.unwrap();
        store.put("list", vec!["a", "b"], TTL).await.unwrap();
        (
            store.get::<i64>("n").await.unwrap(),
            store.get::<Vec<String>>("list").await.unwrap(),
        )
    })
    .await
    .unwrap();

    assert_eq!(value.0, Some(42));
    assert_eq!(value.1, Some(vec!["a".to_owned(), "b".to_owned()]));
}

#[laravel::test(app = create)]
async fn add_only_sets_a_missing_key_within_each_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    let add = |value: &'static str| async move {
        cache::store("tenant")
            .unwrap()
            .add("once", value, TTL)
            .await
            .unwrap()
    };

    assert!(Tenancy::run(&acme, add("first")).await.unwrap());
    assert!(
        !Tenancy::run(&acme, add("second")).await.unwrap(),
        "acme already has it"
    );
    assert!(
        Tenancy::run(&beta, add("first")).await.unwrap(),
        "beta does not"
    );
}

#[laravel::test(app = create)]
async fn counters_are_per_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    let hit = || async {
        cache::store("tenant")
            .unwrap()
            .increment_or_add("hits", 1, TTL)
            .await
            .unwrap()
    };

    assert_eq!(Tenancy::run(&acme, hit()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&acme, hit()).await.unwrap(), 2);
    assert_eq!(Tenancy::run(&beta, hit()).await.unwrap(), 1);
    assert_eq!(hit().await, 1, "central has its own counter");
}

#[laravel::test(app = create)]
async fn forgetting_a_key_only_affects_the_current_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&acme, put("k", "a")).await.unwrap();
    Tenancy::run(&beta, put("k", "b")).await.unwrap();

    let forgotten = Tenancy::run(&acme, async {
        cache::store("tenant").unwrap().forget("k").await.unwrap()
    })
    .await
    .unwrap();

    assert!(forgotten);
    assert_eq!(Tenancy::run(&acme, get("k")).await.unwrap(), None);
    assert_eq!(
        Tenancy::run(&beta, get("k")).await.unwrap().as_deref(),
        Some("b")
    );
}

#[laravel::test(app = create)]
async fn a_tenant_flush_forgets_only_that_tenants_keys(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&acme, put("k", "a")).await.unwrap();
    Tenancy::run(&acme, put("other", "a2")).await.unwrap();
    Tenancy::run(&beta, put("k", "b")).await.unwrap();
    put("k", "central").await;

    Tenancy::run(&acme, async {
        cache::store("tenant").unwrap().flush().await.unwrap()
    })
    .await
    .unwrap();

    assert_eq!(Tenancy::run(&acme, get("k")).await.unwrap(), None);
    assert_eq!(Tenancy::run(&acme, get("other")).await.unwrap(), None);
    assert_eq!(
        Tenancy::run(&beta, get("k")).await.unwrap().as_deref(),
        Some("b"),
        "beta kept its data"
    );
    assert_eq!(
        get("k").await.as_deref(),
        Some("central"),
        "central kept its data"
    );
}

#[laravel::test(app = create)]
async fn a_tenant_can_use_its_cache_again_after_flushing_it(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let store = || async { cache::store("tenant").unwrap() };

    Tenancy::run(&acme, async {
        let store = store().await;
        assert!(store.add("once", "1", TTL).await.unwrap());
        assert_eq!(store.increment_or_add("hits", 5, TTL).await.unwrap(), 5);

        store.flush().await.unwrap();

        assert!(
            store.add("once", "2", TTL).await.unwrap(),
            "the key is free again"
        );
        assert_eq!(
            store.increment_or_add("hits", 1, TTL).await.unwrap(),
            1,
            "the counter starts over"
        );
        store.flush().await.unwrap();
        store.flush().await.unwrap();
        store.put("fresh", "x", TTL).await.unwrap();
        assert_eq!(
            store.get::<String>("fresh").await.unwrap().as_deref(),
            Some("x")
        );
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn the_central_context_can_flush(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, put("k", "a")).await.unwrap();
    put("c", "x").await;

    cache::store("tenant").unwrap().flush().await.unwrap();

    assert_eq!(get("c").await, None);
    assert_eq!(Tenancy::run(&acme, get("k")).await.unwrap(), None);
}

/// A worker or a spawned task inherits the context but not the connection scope: the cache must
/// still follow the tenant, because it reads the id from the context.
#[laravel::test(app = create)]
async fn the_cache_follows_the_tenant_in_spawned_tasks(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        put("k", "from-parent").await;
        let seen = laravel::task::spawn(async { get("k").await })
            .await
            .unwrap();
        assert_eq!(seen.as_deref(), Some("from-parent"));
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn an_integer_that_was_put_can_be_incremented(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let after = Tenancy::run(&acme, async {
        let store = cache::store("tenant").unwrap();
        store.put("n", 5_i64, TTL).await.unwrap();
        let incremented = store.increment("n", 2).await.unwrap();
        (incremented, store.get::<i64>("n").await.unwrap())
    })
    .await
    .unwrap();

    assert_eq!(after, (Some(7), Some(7)));
}

#[laravel::test(app = create)]
async fn a_digit_string_stays_a_string(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let value = Tenancy::run(&acme, async {
        let store = cache::store("tenant").unwrap();
        store.put("zip", "01234", TTL).await.unwrap();
        store.get::<String>("zip").await.unwrap()
    })
    .await
    .unwrap();

    assert_eq!(value.as_deref(), Some("01234"), "leading zero kept");
}

/// The cache reads the tenant on every call, so a task must read its own, not a sibling's.
#[laravel::test(app = create)]
async fn sibling_tasks_in_different_tenants_use_their_own_cache_keys(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let entered = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let written = std::sync::Arc::new(tokio::sync::Barrier::new(2));

    let mut tasks = Vec::new();
    for tenant in [acme, beta] {
        let (entered, written) = (entered.clone(), written.clone());
        tasks.push(laravel::task::spawn(async move {
            Tenancy::run(&tenant, async {
                entered.wait().await;
                put("shared-name", &format!("value of {}", tenant.id)).await;
                written.wait().await;
                get("shared-name").await
            })
            .await
            .unwrap()
        }));
    }
    let mut seen = Vec::new();
    for task in tasks {
        seen.push(task.await.unwrap());
    }

    assert_eq!(seen[0].as_deref(), Some("value of acme"));
    assert_eq!(seen[1].as_deref(), Some("value of beta"));
}
