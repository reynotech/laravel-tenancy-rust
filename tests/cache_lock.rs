mod common;

use laravel::config::cache::{Cache, StoreConfig};
use laravel::testing::prelude::*;
use std::time::Duration;
use tenancy::{Tenancy, TenantCacheSettings, Tenants, cache_lock_on, restore_cache_lock_on};

const TTL: Duration = Duration::from_secs(60);

fn create() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<Cache>().add_store(
                "tenant",
                StoreConfig::custom("tenant").settings(TenantCacheSettings::new("memory")),
            );
        })
        .create()
}

async fn acquire(name: &str) -> bool {
    cache_lock_on("memory", name, TTL)
        .unwrap()
        .acquire()
        .await
        .unwrap()
}

#[laravel::test(app = create)]
async fn each_tenant_and_the_central_context_have_their_own_lock(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let globex = Tenants::create("globex", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        assert!(acquire("report").await);
        assert!(!acquire("report").await, "exclusive inside the tenant");
        assert!(acquire("other").await, "another name, another lock");
    })
    .await
    .unwrap();
    Tenancy::run(&globex, async { assert!(acquire("report").await) })
        .await
        .unwrap();
    assert!(acquire("report").await, "central has its own");
    assert!(!acquire("report").await);

    // The names used on the underlying store.
    let store = laravel::cache::store("memory").unwrap();
    for key in [
        "lock:t:acme:report",
        "lock:t:globex:report",
        "lock:c:report",
    ] {
        assert!(store.lock(key, TTL).is_locked().await.unwrap(), "{key}");
    }
}

#[laravel::test(app = create)]
async fn the_owner_releases_it_and_only_from_the_same_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let globex = Tenants::create("globex", &[]).await.unwrap();

    let owner = Tenancy::run(&acme, async {
        let lock = cache_lock_on("memory", "report", TTL).unwrap();
        assert!(lock.acquire().await.unwrap());
        lock.owner().to_owned()
    })
    .await
    .unwrap();

    let release = |owner: String| async move {
        restore_cache_lock_on("memory", "report", &owner)
            .unwrap()
            .release()
            .await
            .unwrap()
    };
    Tenancy::run(&globex, async {
        assert!(!release(owner.clone()).await, "not this tenant's lock");
    })
    .await
    .unwrap();
    assert!(!release(owner.clone()).await, "nor central's");
    Tenancy::run(&acme, async {
        assert!(!release("somebody-else".to_owned()).await);
        assert!(release(owner.clone()).await);
        assert!(acquire("report").await, "free again");
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn a_lock_keeps_the_tenant_it_was_made_for(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let lock = Tenancy::run(&acme, async {
        cache_lock_on("memory", "report", TTL).unwrap()
    })
    .await
    .unwrap();
    assert!(lock.acquire().await.unwrap());

    assert!(acquire("report").await, "central was not taken");
    Tenancy::run(&acme, async { assert!(!acquire("report").await) })
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn flushing_the_tenant_cache_keeps_its_locks(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        assert!(acquire("report").await);
        laravel::cache::store("tenant")
            .unwrap()
            .flush()
            .await
            .unwrap();
        assert!(!acquire("report").await);
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn the_tenant_store_itself_refuses_locks(app: Application) {
    common::prepare(&app).await;

    assert!(
        cache_lock_on("tenant", "report", TTL)
            .unwrap()
            .acquire()
            .await
            .is_err(),
        "failing is safer than a lock that excludes nobody"
    );
    assert!(cache_lock_on("missing", "report", TTL).is_err());
}
