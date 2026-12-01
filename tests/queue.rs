mod common;

use laravel::db;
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
