mod common;

use laravel::db;
use laravel::model::{create, model};
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::testing::prelude::*;
use serde::{Deserialize, Serialize};
use tenancy::{Tenancy, Tenants, tenant_scoped};

#[derive(Queueable, Serialize, Deserialize)]
struct WriteNote;

#[job]
impl WriteNote {
    fn middleware(&self) -> impl IntoMiddleware {
        tenant_scoped
    }

    async fn handle(self) -> laravel::Result<()> {
        db::query!("INSERT INTO notes (body) VALUES ('from job')")
            .statement()
            .await?;
        Ok(())
    }
}

fn create() -> Application {
    common::with_notes().create()
}

#[laravel::test(app = create)]
async fn a_job_dispatched_inside_a_tenant_runs_in_that_tenant(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        WriteNote.dispatch().await.unwrap();
    })
    .await
    .unwrap();

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 0);
}

/// What a real worker sees: the tenant id arrives in the context, but the connection is the
/// central one. `resume` (used by the job middleware) turns the id back into a tenant scope.
/// `Application::job` opens a fresh context, so the middleware is covered through `resume`.
#[laravel::test(app = create)]
async fn resume_rebuilds_the_scope_from_the_context(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    laravel::context::add(Tenancy::CONTEXT_KEY, "acme".to_owned());
    Tenancy::resume(async {
        db::query!("INSERT INTO notes (body) VALUES ('from worker')")
            .statement()
            .await
            .unwrap();
    })
    .await
    .unwrap();
    // The tenant is the context's own, so it is still there once the scope has ended.
    assert_eq!(Tenancy::tenant_id().as_deref(), Some("acme"));
    laravel::context::forget(Tenancy::CONTEXT_KEY);

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 0);
}

#[laravel::test(app = create)]
async fn resume_in_the_central_context_changes_nothing(app: Application) {
    common::prepare(&app).await;
    let value = Tenancy::resume(async { 7 }).await.unwrap();
    assert_eq!(value, 7);
    assert!(Tenancy::tenant_id().is_none());
}

#[laravel::test(app = create)]
async fn tenant_lookup_inside_a_scope_reads_the_central_database(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let found = Tenancy::run(&acme, async {
        Tenancy::tenant().await.unwrap().unwrap().id
    })
    .await
    .unwrap();
    assert_eq!(found, "acme");
}

#[laravel::test(app = create)]
async fn spawned_tasks_inherit_the_tenant_scope(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    Tenancy::run(&acme, async {
        db::query!("INSERT INTO notes (body) VALUES ('x')")
            .statement()
            .await
            .unwrap();
        // `task::spawn` carries both the context and the connection override.
        let count = laravel::task::spawn(async { common::note_count().await })
            .await
            .unwrap();
        assert_eq!(count, 1);
    })
    .await
    .unwrap();
}

fn create_with_database_queue() -> Application {
    common::with_database_queue(true).create()
}

/// A real worker: the job goes to the `jobs` table, `queue:work` takes it in a fresh context
/// with the central connection, and only the `tenant_scoped` middleware puts it back in the
/// tenant it was dispatched from.
#[laravel::test(app = create_with_database_queue)]
async fn a_worker_runs_the_job_in_the_tenant_that_dispatched_it(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();

    Tenancy::run(&acme, async {
        WriteNote.dispatch().await.unwrap();
    })
    .await
    .unwrap();
    // Queued, not run: the worker has not started.
    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 0);

    app.command("queue:work --stop-when-empty")
        .await
        .assert_successful();

    assert_eq!(Tenancy::run(&acme, common::note_count()).await.unwrap(), 1);
    assert_eq!(Tenancy::run(&beta, common::note_count()).await.unwrap(), 0);
}

fn create_with_unpinned_database_queue() -> Application {
    common::with_database_queue(false).create()
}

/// Without the pin, the job would be written into the tenant's database (it was: the first version
/// of the worker test failed with `no such table: jobs (Connection: tenant_acme)`). The boot check
/// stops the application before that can happen.
#[laravel::test(app = create_with_unpinned_database_queue)]
#[should_panic(expected = "set DB_QUEUE_CONNECTION to a central connection")]
async fn an_unpinned_database_queue_stops_the_application_from_booting(_app: Application) {}

#[model(table = "notes")]
struct Note {
    id: i64,
    body: String,
}

/// A job that carries a model: the worker reads the row before any middleware runs, on the
/// central connection. Carry the key (`note_id: i64`) and load the row in `handle` instead.
#[derive(Queueable)]
struct TouchNote {
    note: Note,
}

#[job]
impl TouchNote {
    fn middleware(&self) -> impl IntoMiddleware {
        tenant_scoped
    }

    async fn handle(self) -> laravel::Result<()> {
        db::query!("INSERT INTO notes (body) VALUES ('touched')")
            .statement()
            .await?;
        Ok(())
    }
}

#[laravel::test(app = create_with_database_queue)]
async fn a_job_that_carries_a_model_is_restored_before_the_tenant_scope_exists(app: Application) {
    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();

    let note = Tenancy::run(&acme, async {
        create!(Note {
            body: "original".to_owned()
        })
        .await
        .unwrap()
    })
    .await
    .unwrap();
    Tenancy::run(&acme, async {
        TouchNote { note }.dispatch().await.unwrap();
    })
    .await
    .unwrap();

    app.command("queue:work --stop-when-empty")
        .await
        .assert_error_output_contains("TouchNote failed");

    // Framework limit (see UPSTREAM.md): the restore ran on the central connection, found no
    // `notes` table there, and the job never reached `handle`.
    assert_eq!(
        Tenancy::run(&acme, common::note_count()).await.unwrap(),
        1,
        "only the original note: `handle` did not run"
    );
}

/// Tasks started with `task::spawn` share one context ("clones share one context"). Two of them
/// inside different tenants at the same moment must each see their own tenant, and the context must
/// end up as it was found. The order is forced: acme enters first, beta second, acme leaves first and
/// beta last, which is the order that used to leave acme's id behind.
#[laravel::test(app = create)]
async fn sibling_tasks_in_different_tenants_do_not_overwrite_each_other(app: Application) {
    use std::sync::Arc;
    use tokio::sync::Notify;

    common::prepare(&app).await;
    let acme = Tenants::create("acme", &[]).await.unwrap();
    let beta = Tenants::create("beta", &[]).await.unwrap();
    let (acme_in, beta_in, acme_out) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );

    let first = {
        let (acme_in, beta_in, acme_out) = (acme_in.clone(), beta_in.clone(), acme_out.clone());
        laravel::task::spawn(async move {
            let seen = Tenancy::run(&acme, async {
                acme_in.notify_one();
                beta_in.notified().await;
                db::query!("INSERT INTO notes (body) VALUES ('mine')")
                    .statement()
                    .await
                    .unwrap();
                (Tenancy::tenant_id(), common::note_count().await)
            })
            .await
            .unwrap();
            acme_out.notify_one();
            seen
        })
    };
    let second = laravel::task::spawn(async move {
        acme_in.notified().await;
        Tenancy::run(&beta, async {
            beta_in.notify_one();
            // acme has entered and now leaves; this task is still inside beta.
            acme_out.notified().await;
            let in_the_context = laravel::context::get::<String>(Tenancy::CONTEXT_KEY);
            (
                Tenancy::tenant_id(),
                common::note_count().await,
                in_the_context,
            )
        })
        .await
        .unwrap()
    });
    let first = first.await.unwrap();
    let second = second.await.unwrap();

    assert_eq!(first, (Some("acme".to_owned()), 1));
    assert_eq!(second.0.as_deref(), Some("beta"));
    assert_eq!(second.1, 0, "beta has none of acme's rows");
    assert_eq!(
        second.2.as_deref(),
        Some("beta"),
        "acme leaving did not take beta's id out of the context"
    );
    assert!(
        Tenancy::tenant_id().is_none(),
        "the parent is still central"
    );
    assert!(
        !laravel::context::has(Tenancy::CONTEXT_KEY),
        "and the shared context was left clean, not with acme's id"
    );
}
