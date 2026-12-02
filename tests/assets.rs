mod common;

use laravel::config::filesystems::{Filesystems, LocalDisk};
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use tenancy::{
    DiskSettings, StorageDisk, Tenancy, TenancyConfig, TenantDisk, Tenants, initialize_by_domain,
    tenant_asset,
};

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        route.middleware(initialize_by_domain).group(|route| {
            route.get("/tenancy/assets/{*path}", tenant_asset);
        });
        // The same handler without identification: there is no tenant to serve from.
        route.get("/central/assets/{*path}", tenant_asset);
    });
}

fn base(purpose: &str) -> ApplicationBuilder {
    let (files, allowed) = (common::unique_dir("base"), common::unique_dir("allowed"));
    let purpose = purpose.to_owned();
    common::with_notes()
        .with_config(move |config, _| {
            config
                .section_mut::<Filesystems>()
                .add_disk("files", LocalDisk::new(files.clone()));
            let tenancy = config.section_mut::<TenancyConfig>();
            tenancy.storage_disk = Some("files".into());
            tenancy.storage_local_roots = vec![allowed.clone()];
            tenancy.asset_purpose = purpose.clone();
        })
        .with_routing(routes)
}

fn create() -> Application {
    base("public").create()
}

fn media_assets() -> Application {
    base("media").create()
}

fn public() -> TenantDisk {
    TenantDisk::for_purpose("public")
}

async fn put_as(tenant: &str, path: &str, contents: &str) {
    Tenancy::run_for(tenant, async {
        public().put(path, contents.to_owned()).await.unwrap()
    })
    .await
    .unwrap();
}

#[laravel::test(app = create)]
async fn a_tenant_serves_its_own_files_with_their_content_type(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    put_as("acme", "hello.txt", "hello from acme").await;
    put_as("acme", "css/app.css", "body { color: red }").await;
    put_as("acme", "data.json", r#"{"a":1}"#).await;

    let text = app.get("http://acme.test/tenancy/assets/hello.txt").await;
    text.assert_ok().assert_see("hello from acme");
    assert!(
        text.header("content-type")
            .unwrap_or_default()
            .starts_with("text/plain")
    );
    let css = app.get("http://acme.test/tenancy/assets/css/app.css").await;
    css.assert_ok().assert_see("color: red");
    assert!(
        css.header("content-type")
            .unwrap_or_default()
            .starts_with("text/css")
    );
    let json = app.get("http://acme.test/tenancy/assets/data.json").await;
    assert!(
        json.header("content-type")
            .unwrap_or_default()
            .starts_with("application/json")
    );
}

#[laravel::test(app = create)]
async fn each_tenant_serves_only_its_own_copy(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();
    put_as("acme", "logo.txt", "acme logo").await;
    put_as("beta", "logo.txt", "beta logo").await;
    put_as("beta", "only-beta.txt", "beta secret").await;

    app.get("http://acme.test/tenancy/assets/logo.txt")
        .await
        .assert_ok()
        .assert_see("acme logo");
    app.get("http://beta.test/tenancy/assets/logo.txt")
        .await
        .assert_ok()
        .assert_see("beta logo");
    app.get("http://acme.test/tenancy/assets/only-beta.txt")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn missing_files_directories_and_unknown_hosts_are_404(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    put_as("acme", "css/app.css", "x").await;

    app.get("http://acme.test/tenancy/assets/nope.txt")
        .await
        .assert_not_found();
    app.get("http://acme.test/tenancy/assets/css")
        .await
        .assert_not_found();
    app.get("http://acme.test/tenancy/assets/css/")
        .await
        .assert_not_found();
    app.get("http://nobody.test/tenancy/assets/css/app.css")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn paths_that_try_to_leave_the_tenant_directory_serve_nothing(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    Tenants::create("beta", &["beta.test"]).await.unwrap();
    put_as("beta", "secret.txt", "beta secret").await;
    for path in [
        "%2e%2e/beta/secret.txt",
        "..%2fbeta%2fsecret.txt",
        "a/%2e%2e/%2e%2e/beta/secret.txt",
        "%2fetc%2fpasswd",
        "..%5cbeta%5csecret.txt",
        "tenants/beta/secret.txt",
    ] {
        let response = app
            .get(format!("http://acme.test/tenancy/assets/{path}"))
            .await;
        assert!(
            matches!(response.status().as_u16(), 400 | 404),
            "{path:?} answered {}",
            response.status()
        );
        response.assert_dont_see("beta secret");
    }
}

#[laravel::test(app = create)]
async fn hidden_files_and_directories_are_never_served(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    put_as("acme", ".env", "SECRET=1").await;
    put_as("acme", "cache/.hidden/data.txt", "hidden").await;
    put_as("acme", "visible/.gitkeep", "x").await;

    for path in [
        ".env",
        "%2eenv",
        "cache/.hidden/data.txt",
        "visible/.gitkeep",
    ] {
        app.get(format!("http://acme.test/tenancy/assets/{path}"))
            .await
            .assert_not_found();
    }
}

#[laravel::test(app = create)]
async fn without_a_tenant_the_central_disk_is_not_exposed(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    // A file at the root of the shared disk: the central application's own.
    TenantDisk::disk("files")
        .unwrap()
        .put("central-secret.txt", "central only")
        .await
        .unwrap();

    // Central code sees the whole disk, so without a tenant the handler must refuse to serve it.
    app.get("http://central.test/central/assets/central-secret.txt")
        .await
        .assert_not_found();
    // And a tenant cannot reach it either.
    app.get("http://acme.test/tenancy/assets/central-secret.txt")
        .await
        .assert_not_found();
}

#[laravel::test(app = create)]
async fn a_tenant_with_its_own_disk_serves_from_it(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    let root = laravel::config::config()
        .section::<TenancyConfig>()
        .storage_local_roots[0]
        .join("acme-public");
    StorageDisk::create_for(
        "acme",
        "own",
        DiskSettings::Local { root: root.clone() },
        "public",
        true,
        "",
    )
    .await
    .unwrap();
    put_as("acme", "logo.txt", "from the tenant's own disk").await;

    app.get("http://acme.test/tenancy/assets/logo.txt")
        .await
        .assert_ok()
        .assert_see("from the tenant's own disk");
    assert!(
        root.join("logo.txt").exists(),
        "the file lives on the tenant's disk"
    );
}

#[laravel::test(app = media_assets)]
async fn the_purpose_it_serves_from_is_configurable(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    let allowed = laravel::config::config()
        .section::<TenancyConfig>()
        .storage_local_roots[0]
        .clone();
    // Only the `media` purpose has a disk of its own, so the two purposes hold different files.
    StorageDisk::create_for(
        "acme",
        "media",
        DiskSettings::Local {
            root: allowed.join("media"),
        },
        "media",
        true,
        "",
    )
    .await
    .unwrap();
    Tenancy::run_for("acme", async {
        TenantDisk::for_purpose("media")
            .put("m.txt", "media file")
            .await
            .unwrap();
        TenantDisk::for_purpose("public")
            .put("p.txt", "public file")
            .await
            .unwrap();
    })
    .await
    .unwrap();

    app.get("http://acme.test/tenancy/assets/m.txt")
        .await
        .assert_ok()
        .assert_see("media file");
    app.get("http://acme.test/tenancy/assets/p.txt")
        .await
        .assert_not_found();
}

// ---- building the URL of an asset (`tenant_asset()` / ViteBundler)

#[laravel::test(app = create)]
async fn asset_paths_are_built_under_the_prefix_and_encoded(app: Application) {
    common::prepare(&app).await;

    assert_eq!(
        Tenancy::asset_path("css/app.css").unwrap(),
        "/tenancy/assets/css/app.css"
    );
    assert_eq!(
        Tenancy::asset_path("/css/app.css").unwrap(),
        "/tenancy/assets/css/app.css",
        "a leading slash is dropped"
    );
    assert_eq!(
        Tenancy::asset_path("img/my logo?.png").unwrap(),
        "/tenancy/assets/img/my%20logo%3F.png"
    );
    assert_eq!(
        Tenancy::asset_path("a/é.txt").unwrap(),
        "/tenancy/assets/a/%C3%A9.txt"
    );
}

#[laravel::test(app = create)]
async fn asset_paths_that_the_handler_would_refuse_are_refused_up_front(app: Application) {
    common::prepare(&app).await;

    for bad in [
        "",
        "/",
        "../secret",
        "a/../b",
        "./a",
        ".env",
        "a/.hidden/b",
        "a//b",
        "a\\b",
        "a\0b",
    ] {
        let error = Tenancy::asset_path(bad).unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<tenancy::Error>(),
                Some(tenancy::Error::InvalidAssetPath(_))
            ),
            "{bad:?}: {error}"
        );
    }
}

#[laravel::test(app = create)]
async fn the_built_path_is_the_one_the_handler_serves(app: Application) {
    common::prepare(&app).await;
    Tenants::create("acme", &["acme.test"]).await.unwrap();
    put_as("acme", "img/my logo.txt", "the logo").await;

    let path = Tenancy::asset_path("img/my logo.txt").unwrap();

    app.get(format!("http://acme.test{path}"))
        .await
        .assert_ok()
        .assert_see("the logo");
    let url = Tenancy::run_for("acme", async { Tenancy::asset_url("img/my logo.txt") })
        .await
        .unwrap()
        .unwrap();
    assert!(url.ends_with("/tenancy/assets/img/my%20logo.txt"), "{url}");
}

fn with_another_prefix() -> Application {
    common::with_notes()
        .with_config(|config, _| {
            config.section_mut::<TenancyConfig>().asset_url_prefix = "/files/".into();
        })
        .create()
}

#[laravel::test(app = with_another_prefix)]
async fn the_prefix_is_configurable_and_its_trailing_slash_does_not_double(app: Application) {
    common::prepare(&app).await;
    assert_eq!(Tenancy::asset_path("a.css").unwrap(), "/files/a.css");
}
