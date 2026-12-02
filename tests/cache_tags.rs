mod common;

use laravel::config::cache::{Cache, StoreConfig};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tenancy::{Error, Tenancy, TenantCacheSettings, Tenants, cache_tags_on};

const TTL: Duration = Duration::from_secs(60);

fn builder() -> ApplicationBuilder {
    common::with_notes().with_config(|config, _| {
        config.section_mut::<Cache>().add_store(
            "tenant",
            StoreConfig::custom("tenant").settings(TenantCacheSettings::new("memory")),
        );
    })
}

fn create() -> Application {
    builder().create()
}

fn tags<const N: usize>(names: [&str; N]) -> tenancy::TaggedCache {
    cache_tags_on("tenant", names).unwrap()
}

async fn get(tagged: &tenancy::TaggedCache, key: &str) -> Option<String> {
    tagged.get::<String>(key).await.unwrap()
}

#[laravel::test(app = create)]
async fn entries_are_read_back_only_with_the_same_set_of_tags(app: Application) {
    common::prepare(&app).await;

    tags(["reports", "daily"])
        .put("totals", "42", TTL)
        .await
        .unwrap();

    assert_eq!(
        get(&tags(["reports", "daily"]), "totals").await.as_deref(),
        Some("42")
    );
    assert_eq!(
        get(&tags(["daily", "reports"]), "totals").await.as_deref(),
        Some("42"),
        "the order of the tags does not matter"
    );
    assert_eq!(
        get(&tags(["reports"]), "totals").await,
        None,
        "another set, another entry"
    );
    assert_eq!(get(&tags(["daily"]), "totals").await, None);
    assert_eq!(get(&tags(["reports", "weekly"]), "totals").await, None);
    assert!(tags(["reports", "daily"]).has("totals").await.unwrap());
    assert!(!tags(["reports"]).has("totals").await.unwrap());
}

#[laravel::test(app = create)]
async fn flushing_a_tag_drops_every_entry_that_has_it_and_only_those(app: Application) {
    common::prepare(&app).await;
    tags(["reports"])
        .put("a", "only reports", TTL)
        .await
        .unwrap();
    tags(["reports", "daily"])
        .put("b", "reports and daily", TTL)
        .await
        .unwrap();
    tags(["daily"]).put("c", "only daily", TTL).await.unwrap();
    tags(["users"]).put("d", "users", TTL).await.unwrap();

    tags(["reports"]).flush().await.unwrap();

    assert_eq!(get(&tags(["reports"]), "a").await, None);
    assert_eq!(
        get(&tags(["reports", "daily"]), "b").await,
        None,
        "an entry that also has other tags goes too"
    );
    assert_eq!(
        get(&tags(["daily"]), "c").await.as_deref(),
        Some("only daily")
    );
    assert_eq!(get(&tags(["users"]), "d").await.as_deref(), Some("users"));

    // The tag works again, with fresh entries.
    tags(["reports"]).put("a", "new", TTL).await.unwrap();
    assert_eq!(get(&tags(["reports"]), "a").await.as_deref(), Some("new"));
}

#[laravel::test(app = create)]
async fn flushing_a_set_flushes_each_tag_of_it(app: Application) {
    common::prepare(&app).await;
    tags(["a"]).put("k", "in a", TTL).await.unwrap();
    tags(["b"]).put("k", "in b", TTL).await.unwrap();
    tags(["c"]).put("k", "in c", TTL).await.unwrap();

    tags(["a", "b"]).flush().await.unwrap();

    assert_eq!(get(&tags(["a"]), "k").await, None);
    assert_eq!(get(&tags(["b"]), "k").await, None);
    assert_eq!(get(&tags(["c"]), "k").await.as_deref(), Some("in c"));
}

#[laravel::test(app = create)]
async fn tenants_have_their_own_entries_and_their_own_tag_ids(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        tags(["reports"]).put("totals", "acme", TTL).await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        tags(["reports"]).put("totals", "beta", TTL).await.unwrap()
    })
    .await
    .unwrap();
    tags(["reports"])
        .put("totals", "central", TTL)
        .await
        .unwrap();

    // Flushing the tag in one tenant leaves the other tenants and the central context alone.
    Tenancy::run(&beta, async { tags(["reports"]).flush().await.unwrap() })
        .await
        .unwrap();

    let read = |tenant| async move {
        Tenancy::run(tenant, async { get(&tags(["reports"]), "totals").await })
            .await
            .unwrap()
    };
    assert_eq!(read(&acme).await.as_deref(), Some("acme"));
    assert_eq!(read(&beta).await, None);
    assert_eq!(
        get(&tags(["reports"]), "totals").await.as_deref(),
        Some("central")
    );
}

#[laravel::test(app = create)]
async fn remember_computes_once_until_the_tag_is_flushed(app: Application) {
    common::prepare(&app).await;
    let calls = AtomicUsize::new(0);
    let compute = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok::<_, laravel::Error>("computed".to_owned())
    };

    let reports = tags(["reports"]);
    assert_eq!(
        reports.remember("k", TTL, compute).await.unwrap(),
        "computed"
    );
    assert_eq!(
        reports.remember("k", TTL, compute).await.unwrap(),
        "computed"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    reports.flush().await.unwrap();
    assert_eq!(
        reports.remember("k", TTL, compute).await.unwrap(),
        "computed"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[laravel::test(app = create)]
async fn forgetting_one_entry_leaves_the_others_of_the_tags(app: Application) {
    common::prepare(&app).await;
    let reports = tags(["reports"]);
    reports.put("one", "1", TTL).await.unwrap();
    reports.put("two", "2", TTL).await.unwrap();

    assert!(reports.forget("one").await.unwrap());

    assert_eq!(get(&reports, "one").await, None);
    assert_eq!(get(&reports, "two").await.as_deref(), Some("2"));
}

#[laravel::test(app = create)]
async fn concurrent_first_uses_of_a_tag_agree_on_its_id(app: Application) {
    common::prepare(&app).await;

    let mut writers = Vec::new();
    for n in 0..8 {
        writers.push(laravel::task::spawn(async move {
            tags(["race"])
                .put(&format!("k{n}"), "v", TTL)
                .await
                .unwrap();
        }));
    }
    for writer in writers {
        writer.await.unwrap();
    }

    for n in 0..8 {
        assert_eq!(
            get(&tags(["race"]), &format!("k{n}")).await.as_deref(),
            Some("v"),
            "k{n} was written under the same id everyone reads with"
        );
    }
}

#[laravel::test(app = create)]
async fn tag_names_that_could_break_keys_and_empty_sets_are_refused(app: Application) {
    common::prepare(&app).await;

    for bad in ["", "a:b", "a|b", "has space"] {
        let error = cache_tags_on("tenant", [bad]).err().expect("refused");
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::InvalidCacheTag(_))
            ),
            "{bad:?}: {error}"
        );
    }
    let none: [&str; 0] = [];
    let empty = cache_tags_on("tenant", none).err().expect("refused");
    assert!(matches!(
        empty.downcast_ref::<Error>(),
        Some(Error::InvalidCacheTag(_))
    ));
    assert!(cache_tags_on("no-such-store", ["a"]).is_err());
}

#[laravel::test(app = create)]
async fn a_tag_named_twice_is_one_tag(app: Application) {
    common::prepare(&app).await;

    tags(["reports", "reports"])
        .put("k", "v", TTL)
        .await
        .unwrap();

    assert_eq!(get(&tags(["reports"]), "k").await.as_deref(), Some("v"));
    assert_eq!(tags(["b", "a", "b"]).tags(), ["a", "b"]);
}
