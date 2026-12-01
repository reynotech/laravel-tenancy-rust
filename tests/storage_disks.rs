mod common;

use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::model::create;
use laravel::testing::prelude::*;
use std::path::PathBuf;
use tenancy::{
    DiskSettings, Error, Secret, StorageDisk, Tenancy, TenancyConfig, TenantDisk, Tenants,
};

fn create() -> Application {
    let base = common::unique_dir("base");
    let allowed = common::unique_dir("allowed");
    common::with_notes()
        .with_config(move |config, _| {
            config
                .section_mut::<Filesystems>()
                .add_disk("files", LocalDisk::new(base.clone()));
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.storage_disk = Some("files".into());
            tenancy.storage_local_roots = vec![allowed.clone()];
        })
        .create()
}

/// Where tenants may keep their own local disks.
fn allowed() -> PathBuf {
    laravel::config::config()
        .section::<TenancyConfig>()
        .storage_local_roots[0]
        .clone()
}

fn media() -> TenantDisk {
    TenantDisk::for_purpose("media")
}

fn shared() -> TenantDisk {
    TenantDisk::disk("files").unwrap()
}

fn local(root: PathBuf) -> DiskSettings {
    DiskSettings::Local { root }
}

async fn add(tenant: &str, root: PathBuf, purpose: &str, default: bool) -> StorageDisk {
    StorageDisk::create_for(tenant, "disk", local(root), purpose, default, "")
        .await
        .unwrap()
}

fn invalid(error: &laravel::Error) -> bool {
    matches!(
        error.downcast_ref::<Error>(),
        Some(Error::InvalidStorageDisk(_))
    )
}

#[laravel::test(app = create)]
async fn a_tenant_without_a_disk_uses_the_shared_disk_under_its_directory(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        media().put("logo.txt", "managed").await.unwrap()
    })
    .await
    .unwrap();

    assert!(shared().exists("tenants/acme/logo.txt").await.unwrap());
}

#[laravel::test(app = create)]
async fn a_tenant_with_its_own_local_disk_writes_there_and_nowhere_else(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let root = allowed().join("acme-media");
    add("acme", root.clone(), "media", true).await;

    Tenancy::run(&acme, async {
        media().put("logo.txt", "own disk").await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        media().put("logo.txt", "beta managed").await.unwrap()
    })
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(root.join("logo.txt")).unwrap(),
        "own disk"
    );
    assert!(
        !shared().exists("tenants/acme/logo.txt").await.unwrap(),
        "acme left the shared disk"
    );
    assert!(
        shared().exists("tenants/beta/logo.txt").await.unwrap(),
        "beta still uses it"
    );
}

#[laravel::test(app = create)]
async fn each_purpose_has_its_own_default_disk(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    add("acme", allowed().join("media"), "media", true).await;
    add("acme", allowed().join("exports"), "exports", true).await;

    Tenancy::run(&acme, async {
        TenantDisk::for_purpose("media")
            .put("a.txt", "m")
            .await
            .unwrap();
        TenantDisk::for_purpose("exports")
            .put("a.txt", "e")
            .await
            .unwrap();
        // A purpose without a disk falls back to the shared one.
        TenantDisk::for_purpose("backups")
            .put("a.txt", "b")
            .await
            .unwrap();
    })
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(allowed().join("media/a.txt")).unwrap(),
        "m"
    );
    assert_eq!(
        std::fs::read_to_string(allowed().join("exports/a.txt")).unwrap(),
        "e"
    );
    assert!(shared().exists("tenants/acme/a.txt").await.unwrap());
}

#[laravel::test(app = create)]
async fn the_path_prefix_places_files_inside_the_disk(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let root = allowed().join("acme");
    StorageDisk::create_for(
        "acme",
        "disk",
        local(root.clone()),
        "media",
        true,
        "/files/v1/",
    )
    .await
    .unwrap();

    Tenancy::run(&acme, async {
        media().put("x.txt", "prefixed").await.unwrap()
    })
    .await
    .unwrap();

    assert_eq!(
        std::fs::read_to_string(root.join("files/v1/x.txt")).unwrap(),
        "prefixed"
    );
}

#[laravel::test(app = create)]
async fn a_new_default_takes_effect_at_once_and_the_old_row_is_kept(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let old = add("acme", allowed().join("old"), "media", true).await;

    // Resolve once so the old disk is cached.
    Tenancy::run(&acme, async { media().put("one.txt", "1").await.unwrap() })
        .await
        .unwrap();
    add("acme", allowed().join("new"), "media", true).await;
    Tenancy::run(&acme, async { media().put("two.txt", "2").await.unwrap() })
        .await
        .unwrap();

    assert!(allowed().join("old/one.txt").exists());
    assert!(
        allowed().join("new/two.txt").exists(),
        "no restart or TTL wait needed"
    );
    assert!(!allowed().join("old/two.txt").exists());

    let rows = Tenancy::central(async { StorageDisk::query().get().await.unwrap() }).await;
    assert_eq!(rows.len(), 2, "the old row is kept");
    let old_now = rows.iter().find(|r| r.id == old.id).unwrap();
    assert!(!old_now.is_default);
    assert_eq!(rows.iter().filter(|r| r.is_default).count(), 1);
}

#[laravel::test(app = create)]
async fn paths_still_cannot_escape_a_custom_disk(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    add("acme", allowed().join("acme"), "media", true).await;
    std::fs::write(allowed().join("neighbour.txt"), "not yours").unwrap();

    Tenancy::run(&acme, async {
        for path in ["../neighbour.txt", "/etc/passwd", "a/../../neighbour.txt"] {
            assert!(
                media().get(path).await.is_err(),
                "{path:?} must be rejected"
            );
            assert!(media().put(path, "x").await.is_err());
        }
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(allowed().join("neighbour.txt")).unwrap(),
        "not yours"
    );
}

#[laravel::test(app = create)]
async fn local_roots_outside_the_allowed_directories_are_refused(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let outside = common::unique_dir("outside");

    // A symlink inside the allowed directory that points outside it.
    let link = allowed().join("link");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    let refused = [
        outside.clone(),
        PathBuf::from("/etc"),
        PathBuf::from("relative/dir"),
        allowed().join("../escape"),
        link.join("sub"),
        PathBuf::from("/"),
    ];
    for root in refused {
        let error = StorageDisk::create_for("acme", "disk", local(root.clone()), "media", true, "")
            .await
            .unwrap_err();
        assert!(invalid(&error), "{root:?} should be refused, got: {error}");
    }
    assert!(
        Tenancy::central(async { StorageDisk::query().get().await.unwrap() })
            .await
            .is_empty()
    );
}

#[laravel::test(app = create)]
async fn the_allowed_directory_itself_and_anything_below_it_are_accepted(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    for root in [allowed(), allowed().join("a/b/c")] {
        StorageDisk::create_for("acme", "disk", local(root), "media", false, "")
            .await
            .unwrap();
    }
}

fn nothing_allowed() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().storage_local_roots = Vec::new();
        })
        .create()
}

#[laravel::test(app = nothing_allowed)]
async fn without_allowed_roots_no_tenant_may_have_a_local_disk(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    let error = StorageDisk::create_for(
        "acme",
        "d",
        local(common::unique_dir("any")),
        "media",
        true,
        "",
    )
    .await
    .unwrap_err();
    assert!(invalid(&error), "{error}");
}

/// A row written around the model (a bad import, a direct insert) is still checked when the disk
/// is built, so it cannot be used to read the server's files.
#[laravel::test(app = create)]
async fn a_row_written_around_the_model_is_checked_again_when_used(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let cipher = local(PathBuf::from("/etc")).encrypt().unwrap();
    Tenancy::central(async {
        create!(StorageDisk {
            tenant_id: "acme".to_owned(),
            label: "sneaky".to_owned(),
            driver: "local".to_owned(),
            settings: cipher,
            path_prefix: String::new(),
            purpose: "media".to_owned(),
            is_default: true,
            verified_at: None,
        })
        .await
        .unwrap();
    })
    .await;

    let error = Tenancy::run(&acme, async { media().get("passwd").await.unwrap_err() })
        .await
        .unwrap();

    assert!(invalid(&error), "{error}");
}

#[laravel::test(app = create)]
async fn bad_purposes_prefixes_and_drivers_are_refused(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let root = allowed().join("x");

    for purpose in ["", "a/b", "media ", "../x"] {
        let error = StorageDisk::create_for("acme", "d", local(root.clone()), purpose, true, "")
            .await
            .unwrap_err();
        assert!(invalid(&error), "purpose {purpose:?}: {error}");
    }
    for prefix in ["../up", "a/../../b", "/abs/../x"] {
        let error =
            StorageDisk::create_for("acme", "d", local(root.clone()), "media", true, prefix)
                .await
                .unwrap_err();
        assert!(invalid(&error), "prefix {prefix:?}: {error}");
    }
    // A row written around `create_for` with an unknown driver is stopped by the model hook.
    let cipher = local(root).encrypt().unwrap();
    let error = Tenancy::central(async {
        create!(StorageDisk {
            tenant_id: "acme".to_owned(),
            label: "d".to_owned(),
            driver: "ftp".to_owned(),
            settings: cipher,
            path_prefix: String::new(),
            purpose: "media".to_owned(),
            is_default: true,
            verified_at: None,
        })
        .await
        .unwrap_err()
    })
    .await;
    assert!(invalid(&error), "{error}");
}

#[laravel::test(app = create)]
async fn settings_are_encrypted_at_rest_and_secrets_stay_out_of_debug(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let root = allowed().join("acme");
    let disk = add("acme", root.clone(), "media", true).await;

    assert!(
        !disk.settings.contains("acme"),
        "the stored settings are not readable text"
    );
    assert!(!disk.settings.contains(root.to_str().unwrap()));
    assert_eq!(disk.disk_settings().unwrap(), local(root));
    assert_eq!(disk.driver, "local");

    let s3 = DiskSettings::S3 {
        bucket: "b".into(),
        region: "r".into(),
        endpoint: None,
        key: "k".into(),
        secret: Secret::new("super-secret-value"),
        path_style: false,
        public_url: None,
    };
    assert!(
        !format!("{s3:?}").contains("super-secret-value"),
        "Debug redacts the secret"
    );
    assert!(!s3.encrypt().unwrap().contains("super-secret-value"));
}

#[laravel::test(app = create)]
async fn verify_records_a_working_disk_and_rejects_a_broken_one(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let root = allowed().join("verify");
    let mut disk = add("acme", root.clone(), "media", true).await;
    assert!(disk.verified_at.is_none());

    disk.verify().await.unwrap();
    assert!(disk.verified_at.is_some());
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        0,
        "the probe file is removed"
    );

    // Make the root unwritable: the probe cannot be written and nothing is recorded.
    let mut broken = add("acme", allowed().join("ro"), "exports", true).await;
    std::fs::create_dir_all(allowed().join("ro")).unwrap();
    std::fs::set_permissions(
        allowed().join("ro"),
        std::os::unix::fs::PermissionsExt::from_mode(0o555),
    )
    .unwrap();
    let result = broken.verify().await;
    std::fs::set_permissions(
        allowed().join("ro"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    assert!(result.is_err());
    assert!(broken.verified_at.is_none());
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_removes_its_disk_rows_but_not_the_files_on_its_own_disk(
    app: Application,
) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let root = allowed().join("acme");
    add("acme", root.clone(), "media", true).await;
    add("beta", allowed().join("beta"), "media", true).await;
    Tenancy::run(&acme, async {
        media().put("keep.txt", "theirs").await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        shared().put("tenant-file.txt", "x").await.unwrap()
    })
    .await
    .unwrap();

    Tenants::delete("acme").await.unwrap();

    let rows = Tenancy::central(async { StorageDisk::query().get().await.unwrap() }).await;
    assert_eq!(
        rows.iter()
            .map(|r| r.tenant_id.as_str())
            .collect::<Vec<_>>(),
        ["beta"]
    );
    assert!(
        root.join("keep.txt").exists(),
        "the tenant's own disk is not ours to empty"
    );
}

#[laravel::test(app = create)]
async fn s3_endpoints_that_point_inside_are_refused(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();

    let endpoints = [
        "http://127.0.0.1:9000",
        "http://localhost:9000",
        "http://169.254.169.254/latest",
        "http://10.0.0.5",
        "http://172.16.0.1",
        "http://192.168.1.1",
        "http://100.64.0.1",
        "http://0.0.0.0",
        "http://[::1]:9000",
        "http://[::ffff:127.0.0.1]:9000",
        "http://[fd00::1]",
        "http://[fe80::1]",
        "http://2130706433",
        "ftp://example.com",
        "file:///etc/passwd",
        "http://user:pass@example.com",
        "http://",
    ];
    for endpoint in endpoints {
        let settings = DiskSettings::S3 {
            bucket: "b".into(),
            region: "us-east-1".into(),
            endpoint: Some(endpoint.into()),
            key: "k".into(),
            secret: Secret::new("s"),
            path_style: true,
            public_url: None,
        };
        let error = StorageDisk::create_for("acme", "d", settings, "media", true, "")
            .await
            .unwrap_err();
        assert!(
            invalid(&error),
            "{endpoint} should be refused, got: {error}"
        );
    }

    // The same check applies to the public URL.
    let settings = DiskSettings::S3 {
        bucket: "b".into(),
        region: "us-east-1".into(),
        endpoint: None,
        key: "k".into(),
        secret: Secret::new("s"),
        path_style: false,
        public_url: Some("http://169.254.169.254".into()),
    };
    assert!(
        StorageDisk::create_for("acme", "d", settings, "media", true, "")
            .await
            .is_err()
    );
}

fn allow_private() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config
                .section_mut::<TenancyConfig>()
                .storage_allow_private_endpoints = true;
        })
        .create()
}

#[laravel::test(app = allow_private)]
async fn private_endpoints_are_accepted_when_explicitly_allowed(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    let settings = DiskSettings::S3 {
        bucket: "b".into(),
        region: "us-east-1".into(),
        endpoint: Some("http://127.0.0.1:33083".into()),
        key: "k".into(),
        secret: Secret::new("s"),
        path_style: true,
        public_url: None,
    };
    StorageDisk::create_for("acme", "d", settings, "media", true, "")
        .await
        .unwrap();
}

#[laravel::test(app = create)]
async fn the_central_context_uses_the_shared_disk_as_given(app: Application) {
    common::prepare(&app).await;
    media().put("central.txt", "c").await.unwrap();
    assert!(shared().exists("central.txt").await.unwrap());
}
