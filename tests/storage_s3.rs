//! Per-tenant S3 disks against a real S3-compatible server: the `tenancy-s3` Quay service
//! (docker-compose.yml, port 33083, buckets `tenancy-a` and `tenancy-b`).
//!
//! `cargo test --features sqlite,s3 --test storage_s3`
#![cfg(feature = "s3")]

mod common;

use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::testing::prelude::*;
use tenancy::{DiskSettings, Secret, StorageDisk, Tenancy, TenancyConfig, TenantDisk, Tenants};

fn create() -> Application {
    let base = common::unique_dir("base");
    common::with_notes()
        .with_config(move |config, _| {
            config
                .section_mut::<Filesystems>()
                .add_disk("files", LocalDisk::new(base.clone()));
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.storage_disk = Some("files".into());
            // The test server listens on loopback.
            tenancy.storage_allow_private_endpoints = true;
        })
        .create()
}

fn s3(bucket: &str, secret: &str) -> DiskSettings {
    DiskSettings::S3 {
        bucket: bucket.into(),
        region: "us-east-1".into(),
        endpoint: Some("http://127.0.0.1:33083".into()),
        key: "tenancy".into(),
        secret: Secret::new(secret),
        path_style: true,
        public_url: None,
    }
}

async fn add(tenant: &str, bucket: &str, prefix: &str) -> StorageDisk {
    StorageDisk::create_for(
        tenant,
        "s3",
        s3(bucket, "tenancy-secret"),
        "media",
        true,
        prefix,
    )
    .await
    .unwrap()
}

fn media() -> TenantDisk {
    TenantDisk::for_purpose("media")
}

/// The server keeps objects while it runs, so every run uses names of its own.
fn name(file: &str) -> String {
    format!("run-{}/{file}", std::process::id())
}

async fn read(tenant: &tenancy::Tenant, path: String) -> String {
    Tenancy::run(tenant, async {
        String::from_utf8(media().get(&path).await.unwrap().to_vec()).unwrap()
    })
    .await
    .unwrap()
}

#[laravel::test(app = create)]
async fn two_tenants_use_two_buckets_for_the_same_path(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    add("acme", "tenancy-a", "").await;
    add("beta", "tenancy-b", "").await;
    let path = name("logo.txt");

    Tenancy::run(&acme, async {
        media().put(&path, "acme bucket").await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        media().put(&path, "beta bucket").await.unwrap()
    })
    .await
    .unwrap();

    assert_eq!(read(&acme, path.clone()).await, "acme bucket");
    assert_eq!(read(&beta, path.clone()).await, "beta bucket");
}

#[laravel::test(app = create)]
async fn a_tenant_cannot_see_an_object_that_only_exists_in_another_tenants_bucket(
    app: Application,
) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    add("acme", "tenancy-a", "").await;
    add("beta", "tenancy-b", "").await;
    let path = name("only-in-a.txt");

    Tenancy::run(&acme, async { media().put(&path, "secret").await.unwrap() })
        .await
        .unwrap();

    assert!(
        Tenancy::run(&acme, async { media().exists(&path).await.unwrap() })
            .await
            .unwrap()
    );
    assert!(
        !Tenancy::run(&beta, async { media().exists(&path).await.unwrap() })
            .await
            .unwrap()
    );
}

#[laravel::test(app = create)]
async fn tenants_can_share_a_bucket_when_their_prefixes_differ(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    add("acme", "tenancy-a", "acme-root").await;
    add("beta", "tenancy-a", "beta-root").await;
    let path = name("shared.txt");

    Tenancy::run(&acme, async {
        media().put(&path, "from acme").await.unwrap()
    })
    .await
    .unwrap();

    assert!(
        !Tenancy::run(&beta, async { media().exists(&path).await.unwrap() })
            .await
            .unwrap()
    );
    assert_eq!(read(&acme, path).await, "from acme");
}

#[laravel::test(app = create)]
async fn the_wrapper_operations_work_on_s3(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    add("acme", "tenancy-a", "").await;
    let (json, copy, moved) = (name("data.json"), name("copy.json"), name("moved.json"));

    Tenancy::run(&acme, async {
        media().put(&json, r#"{"plan":"pro"}"#).await.unwrap();
        media().copy(&json, &copy).await.unwrap();
        media().move_to(&copy, &moved).await.unwrap();

        let value: serde_json::Value = media().json(&moved).await.unwrap();
        assert_eq!(value["plan"], "pro");
        assert_eq!(media().size(&json).await.unwrap(), 14);
        assert!(media().missing(&copy).await.unwrap());

        media().delete(&moved).await.unwrap();
        media().delete(&json).await.unwrap();
        assert!(!media().exists(&moved).await.unwrap());
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn paths_cannot_escape_a_tenant_s3_prefix(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    add("acme", "tenancy-a", "acme-root").await;

    Tenancy::run(&acme, async {
        for path in ["../beta-root/x", "/abs", "a/../../b"] {
            assert!(media().get(path).await.is_err(), "{path:?}");
            assert!(media().put(path, "x").await.is_err(), "{path:?}");
        }
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn verify_accepts_working_credentials_and_rejects_wrong_ones(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let mut good = add("acme", "tenancy-a", "").await;
    good.verify().await.unwrap();
    assert!(good.verified_at.is_some());

    let mut bad = StorageDisk::create_for(
        "acme",
        "bad",
        s3("tenancy-a", "wrong-secret"),
        "exports",
        true,
        "",
    )
    .await
    .unwrap();
    assert!(
        bad.verify().await.is_err(),
        "the server rejects the signature"
    );
    assert!(bad.verified_at.is_none());

    let mut missing_bucket = StorageDisk::create_for(
        "acme",
        "gone",
        s3("no-such-bucket", "tenancy-secret"),
        "backups",
        true,
        "",
    )
    .await
    .unwrap();
    assert!(missing_bucket.verify().await.is_err());
}

#[laravel::test(app = create)]
async fn switching_the_default_disk_moves_new_writes_at_once(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    add("acme", "tenancy-a", "").await;
    let (first, second) = (name("first.txt"), name("second.txt"));

    Tenancy::run(&acme, async { media().put(&first, "in a").await.unwrap() })
        .await
        .unwrap();
    add("acme", "tenancy-b", "").await;
    Tenancy::run(&acme, async { media().put(&second, "in b").await.unwrap() })
        .await
        .unwrap();

    // The first file stayed in bucket A, which is no longer the default.
    assert!(
        !Tenancy::run(&acme, async { media().exists(&first).await.unwrap() })
            .await
            .unwrap()
    );
    assert!(
        Tenancy::run(&acme, async { media().exists(&second).await.unwrap() })
            .await
            .unwrap()
    );
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_leaves_the_objects_in_its_own_bucket(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let ghost = Tenants::create("ghost", &[]).await.unwrap();
    add("acme", "tenancy-a", "").await;
    add("ghost", "tenancy-a", "").await;
    let path = name("kept.txt");
    Tenancy::run(&acme, async {
        media().put(&path, "still here").await.unwrap()
    })
    .await
    .unwrap();

    Tenants::delete("acme").await.unwrap();

    // Another tenant that points at the same bucket still reads the object.
    assert_eq!(read(&ghost, path).await, "still here");
}
