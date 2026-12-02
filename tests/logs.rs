mod common;

use laravel::testing::prelude::*;
use std::path::{Path, PathBuf};
use tenancy::{Tenancy, TenantLogLayer, Tenants};
use tracing::instrument::WithSubscriber;
use tracing_subscriber::prelude::*;

fn create() -> Application {
    common::with_notes().create()
}

/// Run `work` with a logger that has only the tenant layer, writing under `dir`.
async fn logged<F: Future>(dir: &Path, work: F) -> F::Output {
    let subscriber = tracing_subscriber::registry().with(TenantLogLayer::new(dir));
    work.with_subscriber(subscriber).await
}

fn today() -> String {
    laravel::time::Timestamp::now()
        .to_string()
        .split('T')
        .next()
        .unwrap()
        .to_owned()
}

fn lines(dir: &Path, tenant: &str) -> Vec<serde_json::Value> {
    let file = dir.join(tenant).join(format!("{}.log", today()));
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).expect("each line is a JSON object"))
        .collect()
}

fn dir() -> PathBuf {
    common::unique_dir("logs")
}

#[laravel::test(app = create)]
async fn a_line_logged_inside_a_tenant_goes_to_that_tenants_file(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let dir = dir();

    logged(&dir, async {
        Tenancy::run(&acme, async {
            tracing::info!(order = 7, shipped = true, "order shipped");
        })
        .await
        .unwrap();
        Tenancy::run(&beta, async { tracing::warn!("disk almost full") })
            .await
            .unwrap();
    })
    .await;

    let acme_lines = lines(&dir, "acme");
    assert_eq!(acme_lines.len(), 1);
    assert_eq!(acme_lines[0]["message"], "order shipped");
    assert_eq!(acme_lines[0]["level"], "info");
    assert_eq!(acme_lines[0]["tenant"], "acme");
    assert_eq!(acme_lines[0]["fields"]["order"], 7);
    assert_eq!(acme_lines[0]["fields"]["shipped"], true);
    let beta_lines = lines(&dir, "beta");
    assert_eq!(beta_lines.len(), 1, "beta has its own file");
    assert_eq!(beta_lines[0]["message"], "disk almost full");
    assert_eq!(beta_lines[0]["level"], "warn");
}

#[laravel::test(app = create)]
async fn lines_outside_a_tenant_scope_are_not_written(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let dir = dir();

    logged(&dir, async {
        tracing::info!("central work");
        Tenancy::run(&acme, async {
            // `central` keeps the context's tenant id, so this line still belongs to acme.
            tracing::info!("inside");
        })
        .await
        .unwrap();
        tracing::info!("central again");
    })
    .await;

    let messages: Vec<String> = lines(&dir, "acme")
        .iter()
        .map(|line| line["message"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(messages, ["inside"]);
    let folders: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
    assert_eq!(folders.len(), 1, "no folder for the central context");
}

#[laravel::test(app = create)]
async fn nested_scopes_write_to_the_tenant_that_is_active(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let dir = dir();

    logged(&dir, async {
        Tenancy::run(&acme, async {
            tracing::info!("a1");
            Tenancy::run(&beta, async { tracing::info!("b1") })
                .await
                .unwrap();
            tracing::info!("a2");
        })
        .await
        .unwrap();
    })
    .await;

    let messages = |tenant: &str| -> Vec<String> {
        lines(&dir, tenant)
            .iter()
            .map(|line| line["message"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(messages("acme"), ["a1", "a2"]);
    assert_eq!(messages("beta"), ["b1"]);
}

#[laravel::test(app = create)]
async fn a_second_run_appends_to_the_same_file(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let dir = dir();

    for text in ["first", "second"] {
        logged(&dir, async {
            Tenancy::run(&acme, async move { tracing::info!("{text}") })
                .await
                .unwrap();
        })
        .await;
    }

    assert_eq!(lines(&dir, "acme").len(), 2);
}

#[laravel::test(app = create)]
async fn a_context_id_that_could_leave_the_directory_writes_nothing(app: Application) {
    common::prepare(&app).await;
    let dir = dir();
    let inside = dir.join("logs");
    std::fs::create_dir_all(&inside).unwrap();

    logged(&inside, async {
        for hostile in ["../escape", "a/b", ".."] {
            laravel::context::add(Tenancy::CONTEXT_KEY, hostile.to_owned());
            tracing::info!("hostile");
        }
        laravel::context::forget(Tenancy::CONTEXT_KEY);
    })
    .await;

    assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 0);
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "nothing was written next to the log directory either"
    );
}

#[laravel::test(app = create)]
async fn many_tenants_in_a_row_reopen_their_files_without_losing_lines(app: Application) {
    common::prepare(&app).await;
    let dir = dir();
    let tenants = 70; // more than the layer keeps open at once

    logged(&dir, async {
        for round in 0..2 {
            for n in 0..tenants {
                laravel::context::add(Tenancy::CONTEXT_KEY, format!("t{n}"));
                tracing::info!(round, "line");
            }
        }
        laravel::context::forget(Tenancy::CONTEXT_KEY);
    })
    .await;

    for n in 0..tenants {
        assert_eq!(lines(&dir, &format!("t{n}")).len(), 2, "tenant t{n}");
    }
}

/// Events also come from threads that have no application context (the database driver's own
/// workers do). The layer must ignore them, not panic: a panic there takes the thread down.
#[laravel::test(app = create)]
async fn an_event_from_a_thread_outside_the_application_is_ignored(app: Application) {
    common::prepare(&app).await;
    let dir = dir();
    let subscriber = tracing_subscriber::registry().with(TenantLogLayer::new(&dir));

    let outcome = std::thread::spawn(move || {
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!("from a thread of the driver");
        });
    })
    .join();

    assert!(outcome.is_ok(), "the layer did not panic");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
}
