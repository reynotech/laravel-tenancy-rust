mod common;

use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::path::PathBuf;
use tenancy::{Tenancy, TenancyConfig, TenantDisk, Tenants};

/// Each test gets a local disk called `files` in its own directory.
fn builder() -> (ApplicationBuilder, PathBuf) {
    let root = common::unique_dir("files");
    let configured = root.clone();
    let builder = common::with_notes().with_config(move |config, _| {
        config
            .section_mut::<Filesystems>()
            .add_disk("files", LocalDisk::new(configured.clone()));
        config.section_mut::<TenancyConfig>().storage_disk = Some("files".into());
    });
    (builder, root)
}

fn create() -> Application {
    builder().0.create()
}

fn disk() -> TenantDisk {
    TenantDisk::disk("files").unwrap()
}

#[laravel::test(app = create)]
async fn tenants_have_separate_files_for_the_same_path(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        disk().put("logo.txt", "acme logo").await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        disk().put("logo.txt", "beta logo").await.unwrap()
    })
    .await
    .unwrap();

    let read = |tenant| async move {
        Tenancy::run(&tenant, async {
            String::from_utf8(disk().get("logo.txt").await.unwrap().to_vec()).unwrap()
        })
        .await
        .unwrap()
    };
    assert_eq!(read(acme).await, "acme logo");
    assert_eq!(read(beta).await, "beta logo");
}

#[laravel::test(app = create)]
async fn the_layout_on_the_underlying_disk_is_tenants_slash_id(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        disk().put("docs/a.txt", "x").await.unwrap()
    })
    .await
    .unwrap();

    // The central context uses paths as given and sees the whole disk.
    assert!(disk().exists("tenants/acme/docs/a.txt").await.unwrap());
    assert!(!disk().exists("docs/a.txt").await.unwrap());
}

#[laravel::test(app = create)]
async fn a_tenant_cannot_read_central_or_other_tenants_files(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    disk().put("central-secret.txt", "central").await.unwrap();
    Tenancy::run(&beta, async {
        disk().put("secret.txt", "beta secret").await.unwrap()
    })
    .await
    .unwrap();

    Tenancy::run(&acme, async {
        assert!(
            !disk().exists("central-secret.txt").await.unwrap(),
            "no central file at the tenant root"
        );
        assert!(
            !disk().exists("secret.txt").await.unwrap(),
            "no file of another tenant"
        );
        assert!(disk().get("secret.txt").await.is_err());
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn paths_that_escape_the_tenant_directory_are_rejected(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&beta, async {
        disk().put("secret.txt", "beta secret").await.unwrap()
    })
    .await
    .unwrap();

    let attempts = [
        "../beta/secret.txt",
        "docs/../../beta/secret.txt",
        "..",
        "/tenants/beta/secret.txt",
        "/etc/passwd",
        "a\\b",
        "a\0b",
    ];
    Tenancy::run(&acme, async {
        for path in attempts {
            let read = disk().get(path).await.unwrap_err();
            assert!(
                matches!(
                    read.downcast_ref::<tenancy::Error>(),
                    Some(tenancy::Error::InvalidPath(_))
                ),
                "read of {path:?} should be rejected, got: {read}"
            );
            assert!(
                disk().put(path, "pwned").await.is_err(),
                "write to {path:?} should be rejected"
            );
            assert!(
                disk().delete(path).await.is_err(),
                "delete of {path:?} should be rejected"
            );
        }
        // Destinations are checked too.
        disk().put("mine.txt", "mine").await.unwrap();
        assert!(disk().copy("mine.txt", "../beta/stolen.txt").await.is_err());
        assert!(
            disk()
                .move_to("mine.txt", "../beta/stolen.txt")
                .await
                .is_err()
        );
    })
    .await
    .unwrap();

    assert!(!disk().exists("tenants/beta/stolen.txt").await.unwrap());
    assert!(
        disk().exists("tenants/beta/secret.txt").await.unwrap(),
        "beta's file is intact"
    );
}

#[laravel::test(app = create)]
async fn copy_move_json_and_size_stay_inside_the_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        disk().put("data.json", r#"{"plan":"pro"}"#).await.unwrap();
        disk().copy("data.json", "backup/data.json").await.unwrap();
        disk().move_to("data.json", "moved.json").await.unwrap();

        let value: serde_json::Value = disk().json("moved.json").await.unwrap();
        assert_eq!(value["plan"], "pro");
        assert_eq!(disk().size("backup/data.json").await.unwrap(), 14);
        assert!(disk().missing("data.json").await.unwrap());
    })
    .await
    .unwrap();

    assert!(
        disk()
            .exists("tenants/acme/backup/data.json")
            .await
            .unwrap()
    );
    assert!(disk().exists("tenants/acme/moved.json").await.unwrap());
}

#[laravel::test(app = create)]
async fn directories_are_scoped_too(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        disk().make_directory("reports").await.unwrap()
    })
    .await
    .unwrap();

    assert!(
        Tenancy::run(&acme, async {
            disk().directory_exists("reports").await.unwrap()
        })
        .await
        .unwrap()
    );
    assert!(
        !Tenancy::run(&beta, async {
            disk().directory_exists("reports").await.unwrap()
        })
        .await
        .unwrap()
    );

    Tenancy::run(&acme, async {
        disk().delete_directory("reports").await.unwrap()
    })
    .await
    .unwrap();
    assert!(
        !disk()
            .directory_exists("tenants/acme/reports")
            .await
            .unwrap()
    );
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_removes_only_its_files(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        disk().put("a/file.txt", "a").await.unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&beta, async {
        disk().put("b/file.txt", "b").await.unwrap()
    })
    .await
    .unwrap();

    Tenants::delete("acme").await.unwrap();

    assert!(!disk().directory_exists("tenants/acme").await.unwrap());
    assert!(disk().exists("tenants/beta/b/file.txt").await.unwrap());
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_without_files_is_fine(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::delete("acme").await.unwrap();
}

#[laravel::test(app = create)]
async fn the_disk_follows_the_tenant_in_spawned_tasks(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        disk().put("note.txt", "from parent").await.unwrap();
        let exists = laravel::task::spawn(async { disk().exists("note.txt").await.unwrap() })
            .await
            .unwrap();
        assert!(exists);
    })
    .await
    .unwrap();
}
