mod common;

use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::path::{Path, PathBuf};
use tenancy::{Error, StorageLinks, TenancyConfig, Tenants};

/// A disk and a public directory, both new, and the application that uses them.
struct Layout {
    files: PathBuf,
    public: PathBuf,
}

fn layout() -> Layout {
    Layout {
        files: common::unique_dir("link-files"),
        public: common::unique_dir("link-public").join("tenants"),
    }
}

fn builder(layout: &Layout, subdir: &'static str) -> ApplicationBuilder {
    let (files, public) = (layout.files.clone(), layout.public.clone());
    common::with_notes().with_config(move |config, _| {
        config
            .section_mut::<Filesystems>()
            .add_disk("files", LocalDisk::new(files.clone()));
        let tenancy = config.section_mut::<TenancyConfig>();
        tenancy.storage_disk = Some("files".into());
        tenancy.tenant_link_dir = Some(public.clone());
        tenancy.tenant_link_subdir = subdir.into();
    })
}

fn create() -> Application {
    builder(&layout(), "public").create()
}

/// The disk root and the public directory of the running application, read from its configuration.
fn paths() -> (PathBuf, PathBuf) {
    let app_config = laravel::config::config();
    let public = app_config
        .section::<TenancyConfig>()
        .tenant_link_dir
        .clone()
        .expect("the layout sets the link directory");
    let files = match app_config.section::<Filesystems>().disks.get("files") {
        Some(laravel::config::filesystems::DiskConfig::Local(local)) => local.root.clone(),
        _ => panic!("the layout sets a local disk"),
    };
    (files, public)
}

fn is_link_to(link: &Path, target: &Path) -> bool {
    std::fs::symlink_metadata(link)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false)
        && std::fs::read_link(link).ok().as_deref() == Some(target)
}

#[laravel::test(app = create)]
async fn creating_a_tenant_links_its_public_folder(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();

    Tenants::create("acme", &[]).await.unwrap();

    let target = files.join("tenants/acme/public");
    assert!(target.is_dir(), "the folder behind the link was made");
    assert!(is_link_to(&public.join("acme"), &target));
}

#[laravel::test(app = create)]
async fn only_the_public_folder_is_reachable_through_the_link(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    let root = files.join("tenants/acme");
    std::fs::write(root.join("public/logo.png"), "logo").unwrap();
    std::fs::write(root.join("private.txt"), "secret").unwrap();

    let through_link = public.join("acme");
    assert_eq!(
        std::fs::read_to_string(through_link.join("logo.png")).unwrap(),
        "logo"
    );
    let listed: Vec<String> = std::fs::read_dir(&through_link)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        listed,
        ["logo.png"],
        "the private file is not in the linked folder"
    );
}

#[laravel::test(app = create)]
async fn linking_again_is_harmless_and_fixes_a_link_that_points_elsewhere(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    let target = files.join("tenants/acme/public");

    StorageLinks::link("acme").unwrap();
    assert!(is_link_to(&public.join("acme"), &target));

    // Someone repoints it: linking puts it back.
    std::fs::remove_file(public.join("acme")).unwrap();
    let elsewhere = common::unique_dir("elsewhere");
    std::os::unix::fs::symlink(&elsewhere, public.join("acme")).unwrap();
    StorageLinks::link("acme").unwrap();
    assert!(is_link_to(&public.join("acme"), &target));
}

#[laravel::test(app = create)]
async fn a_real_folder_where_the_link_should_go_is_never_replaced(app: Application) {
    common::prepare(&app).await;
    let (_, public) = paths();
    std::fs::create_dir_all(public.join("acme")).unwrap();
    std::fs::write(public.join("acme/precious.txt"), "keep").unwrap();

    // Creating the tenant fails and rolls back, and the folder is untouched.
    let error = Tenants::create("acme", &[]).await.unwrap_err();
    assert!(
        matches!(error.downcast_ref::<Error>(), Some(Error::StorageLink(_))),
        "{error}"
    );
    assert_eq!(
        std::fs::read_to_string(public.join("acme/precious.txt")).unwrap(),
        "keep"
    );
    assert!(Tenants::find("acme").await.unwrap().is_none());
}

#[laravel::test(app = create)]
async fn unlinking_removes_the_link_and_not_the_files(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    std::fs::write(files.join("tenants/acme/public/logo.png"), "logo").unwrap();

    assert!(StorageLinks::unlink("acme").unwrap());

    assert!(std::fs::symlink_metadata(public.join("acme")).is_err());
    assert!(files.join("tenants/acme/public/logo.png").exists());
    assert!(
        !StorageLinks::unlink("acme").unwrap(),
        "nothing left to remove"
    );
}

#[laravel::test(app = create)]
async fn unlinking_leaves_a_real_folder_alone(app: Application) {
    common::prepare(&app).await;
    let (_, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    std::fs::remove_file(public.join("acme")).unwrap();
    std::fs::create_dir_all(public.join("acme")).unwrap();

    assert!(StorageLinks::unlink("acme").is_err());
    assert!(public.join("acme").is_dir());
}

#[laravel::test(app = create)]
async fn deleting_a_tenant_removes_its_link_and_its_files(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();

    Tenants::delete("acme").await.unwrap();

    assert!(std::fs::symlink_metadata(public.join("acme")).is_err());
    assert!(!files.join("tenants/acme").exists());
    assert!(
        std::fs::symlink_metadata(public.join("beta")).is_ok(),
        "beta keeps its link"
    );
}

#[laravel::test(app = create)]
async fn the_commands_make_and_remove_links(app: Application) {
    common::prepare(&app).await;
    let (files, public) = paths();
    Tenants::create("acme", &[]).await.unwrap();
    Tenants::create("beta", &[]).await.unwrap();
    std::fs::remove_file(public.join("acme")).unwrap();
    std::fs::remove_file(public.join("beta")).unwrap();

    app.command("tenants:link --tenants acme")
        .await
        .assert_successful()
        .assert_output_contains("acme");
    assert!(is_link_to(
        &public.join("acme"),
        &files.join("tenants/acme/public")
    ));
    assert!(
        std::fs::symlink_metadata(public.join("beta")).is_err(),
        "only acme was named"
    );

    app.command("tenants:link").await.assert_successful();
    assert!(std::fs::symlink_metadata(public.join("beta")).is_ok());

    app.command("tenants:link --remove")
        .await
        .assert_successful()
        .assert_output_contains("link removed");
    assert!(std::fs::symlink_metadata(public.join("acme")).is_err());
    assert!(std::fs::symlink_metadata(public.join("beta")).is_err());
}

#[laravel::test(app = create)]
async fn an_id_that_could_climb_out_of_the_directory_has_no_link(app: Application) {
    common::prepare(&app).await;
    for id in ["../escape", "a/b", ""] {
        let error = StorageLinks::paths(id).unwrap_err();
        assert!(
            matches!(error.downcast_ref::<Error>(), Some(Error::InvalidId(_))),
            "{id:?}: {error}"
        );
    }
}

// ---- configuration that cannot work

fn without_a_link_directory() -> Application {
    common::with_notes().create()
}

#[laravel::test(app = without_a_link_directory)]
async fn without_a_link_directory_there_is_nothing_to_link(app: Application) {
    common::prepare(&app).await;
    // Creating tenants works as before.
    Tenants::create("acme", &[]).await.unwrap();
    let error = StorageLinks::link("acme").unwrap_err();
    assert!(error.to_string().contains("tenant_link_dir"), "{error}");
}

fn with_a_bad_subdir() -> Application {
    let layout = layout();
    builder(&layout, "../outside").create()
}

#[laravel::test(app = with_a_bad_subdir)]
async fn the_linked_folder_must_be_a_plain_name(app: Application) {
    common::prepare(&app).await;
    let error = StorageLinks::paths("acme").unwrap_err();
    assert!(error.to_string().contains("tenant_link_subdir"), "{error}");
}
