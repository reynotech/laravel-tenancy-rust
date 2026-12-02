mod common;

use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use tenancy::{
    DELETING_KEY, DeletingTenant, DeprovisionTenant, Error, NewTenant, PROVISIONING_KEY, Tenancy,
    TenantCreated, TenantDeletionFailed, TenantProvisioningFailed, Tenants, initialize_by_domain,
};

pub async fn whoami() -> String {
    Tenancy::tenant_id().unwrap_or_default()
}

fn routes(routing: &mut laravel::routing::Routing, _: &laravel::config::Config) {
    routing.web(|route| {
        route.middleware(initialize_by_domain).group(|route| {
            route.get("/whoami", whoami);
        });
    });
}

/// `created:<id>` and `failed:<id>:<message>`, in the order they were dispatched.
static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// While set, deleting the tenant `qfail` fails: a listener of `DeletingTenant` refuses it.
static REFUSE_DELETE: AtomicBool = AtomicBool::new(false);

fn register(app: &mut laravel::container::Registrar) {
    app.events()
        .listen_at_dispatch(|event: Event<DeletingTenant>| {
            let refuse = event.0 == "qfail" && REFUSE_DELETE.load(Ordering::SeqCst);
            async move {
                if refuse {
                    return Err(laravel::Error::msg("deletion refused on purpose"));
                }
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<TenantDeletionFailed>| {
            let line = format!("deletefailed:{}:{}", event.tenant_id, event.message);
            async move {
                EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<TenantCreated>| {
            let line = format!("created:{}", event.0.id);
            async move {
                EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
    app.events()
        .listen_at_dispatch(|event: Event<TenantProvisioningFailed>| {
            let line = format!("failed:{}:{}", event.tenant_id, event.message);
            async move {
                EVENTS.lock().unwrap().push(line);
                Ok(())
            }
        });
}

fn observed(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_routing(routes).with_providers(|providers| {
        providers.add(
            spatie_package_tools::Package::new("tenancy-provisioning-tests").register(register),
        );
    })
}

fn queued_app() -> Application {
    observed(common::with_database_queue(true)).create()
}

fn failing_app() -> Application {
    observed(common::with_database_queue_failing()).create()
}

fn broken_queue_app() -> Application {
    observed(common::with_broken_database_queue()).create()
}

/// The default test queue is `sync`: a job runs the moment it is dispatched.
fn sync_app() -> Application {
    observed(common::with_notes()).create()
}

fn seen(prefix: &str) -> usize {
    EVENTS
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.starts_with(prefix))
        .count()
}

fn failure_of(id: &str) -> Option<String> {
    EVENTS
        .lock()
        .unwrap()
        .iter()
        .find(|line| line.starts_with(&format!("failed:{id}:")))
        .cloned()
}

async fn work(app: &Application) -> laravel::testing::TestCommandResult {
    app.command("queue:work --stop-when-empty").await
}

#[laravel::test(app = queued_app)]
async fn a_queued_tenant_exists_at_once_but_has_no_database_yet(app: Application) {
    common::prepare(&app).await;

    let tenant = Tenants::create_with(NewTenant::new().id("qa").domain("qa.test").queued())
        .await
        .unwrap();

    assert!(tenant.is_provisioning());
    assert!(Tenants::find("qa").await.unwrap().is_some());
    assert_eq!(Tenants::domains("qa").await.unwrap().len(), 1);
    assert!(!common::database_exists("qa").await, "the job has not run");
    assert_eq!(
        seen("created:qa"),
        0,
        "TenantCreated waits for the database"
    );
}

#[laravel::test(app = queued_app)]
async fn while_it_is_being_made_the_tenant_answers_503_and_is_left_alone(app: Application) {
    common::prepare(&app).await;
    Tenants::create("ready", &["ready.test"]).await.unwrap();
    Tenants::create_with(NewTenant::new().id("qb").domain("qb.test").queued())
        .await
        .unwrap();

    app.get("http://qb.test/whoami").await.assert_status(503);
    app.get("http://ready.test/whoami").await.assert_ok();
    // Identification by id says the same.
    let by_id = tenancy::resolve_tenant_id("qb").await.unwrap_err();
    assert!(
        matches!(
            by_id.downcast_ref::<Error>(),
            Some(Error::TenantIsProvisioning(_))
        ),
        "{by_id}"
    );
    assert_eq!(tenancy::resolve_tenant_id("ready").await.unwrap(), "ready");

    // Bulk helpers skip it, the list marks it.
    let ids = Tenants::run_for_all(|tenant| async move { Ok(tenant.id) })
        .await
        .unwrap();
    assert_eq!(ids, ["ready"]);
    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("qb  qb.test  (provisioning)");
    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_output_contains("Tenant: ready")
        .assert_output_missing("Tenant: qb");
}

#[laravel::test(app = queued_app)]
async fn the_worker_makes_the_database_and_the_tenant_starts_to_work(app: Application) {
    common::prepare(&app).await;
    let queued = Tenants::create_with(NewTenant::new().id("qc").domain("qc.test").queued())
        .await
        .unwrap();
    app.get("http://qc.test/whoami").await.assert_status(503);

    work(&app).await.assert_successful();

    assert!(common::database_exists("qc").await);
    let tenant = Tenants::find("qc").await.unwrap().unwrap();
    assert!(!tenant.is_provisioning());
    assert_eq!(
        Tenancy::run(&queued, common::note_count()).await.unwrap(),
        0,
        "migrated"
    );
    app.get("http://qc.test/whoami")
        .await
        .assert_ok()
        .assert_see("qc");
    assert_eq!(seen("created:qc"), 1);
    assert!(
        tenant
            .data
            .is_none_or(|data| data.0.get(PROVISIONING_KEY).is_none()),
        "the marker is gone"
    );
}

#[laravel::test(app = queued_app)]
async fn finishing_twice_does_nothing_the_second_time(app: Application) {
    common::prepare(&app).await;
    Tenants::create_with(NewTenant::new().id("qd").queued())
        .await
        .unwrap();
    work(&app).await.assert_successful();
    assert_eq!(seen("created:qd"), 1);

    Tenants::finish_provisioning("qd").await.unwrap();

    assert_eq!(seen("created:qd"), 1, "no second announcement");
    // A tenant that is gone is not an error either.
    Tenants::finish_provisioning("never-existed").await.unwrap();
}

#[laravel::test(app = failing_app)]
async fn a_failing_migration_deletes_the_tenant_and_says_so(app: Application) {
    common::prepare(&app).await;
    Tenants::create_with(NewTenant::new().id("qe").domain("qe.test").queued())
        .await
        .unwrap();

    work(&app).await.assert_successful();

    assert!(
        Tenants::find("qe").await.unwrap().is_none(),
        "the tenant was deleted again"
    );
    assert!(Tenants::domains("qe").await.unwrap().is_empty());
    assert!(!common::database_exists("qe").await);
    assert_eq!(seen("created:qe"), 0);
    let failure = failure_of("qe").expect("TenantProvisioningFailed was dispatched");
    assert!(
        failure.len() > "failed:qe:".len(),
        "it carries the reason: {failure}"
    );
    // The domain is free again.
    app.get("http://qe.test/whoami").await.assert_status(404);
}

#[laravel::test(app = queued_app)]
async fn a_domain_that_is_taken_is_refused_at_once_and_nothing_is_left(app: Application) {
    common::prepare(&app).await;
    Tenants::create("owner", &["taken.test"]).await.unwrap();

    let error = Tenants::create_with(NewTenant::new().id("qf").domain("taken.test").queued())
        .await
        .unwrap_err();

    assert!(
        matches!(
            error.downcast_ref::<Error>(),
            Some(Error::DomainOccupied(_))
        ),
        "{error}"
    );
    assert!(Tenants::find("qf").await.unwrap().is_none());
}

#[laravel::test(app = broken_queue_app)]
async fn when_the_job_cannot_be_queued_the_creation_is_undone(app: Application) {
    common::prepare(&app).await;

    let result = Tenants::create_with(NewTenant::new().id("qg").domain("qg.test").queued()).await;

    assert!(result.is_err(), "the queue has no `jobs` table");
    assert!(Tenants::find("qg").await.unwrap().is_none());
    assert!(Tenants::domains("qg").await.unwrap().is_empty());
}

#[laravel::test(app = queued_app)]
async fn deleting_a_tenant_that_is_still_being_made_leaves_the_job_with_nothing_to_do(
    app: Application,
) {
    common::prepare(&app).await;
    Tenants::create_with(NewTenant::new().id("qh").domain("qh.test").queued())
        .await
        .unwrap();

    Tenants::delete("qh").await.unwrap();
    work(&app).await.assert_successful();

    assert!(Tenants::find("qh").await.unwrap().is_none());
    assert!(
        !common::database_exists("qh").await,
        "the job did not recreate it"
    );
    assert_eq!(seen("created:qh"), 0);
}

#[laravel::test(app = sync_app)]
async fn with_the_sync_queue_a_queued_tenant_is_ready_when_the_call_returns(app: Application) {
    common::prepare(&app).await;

    Tenants::create_with(NewTenant::new().id("qi").domain("qi.test").queued())
        .await
        .unwrap();

    assert!(common::database_exists("qi").await);
    assert!(
        !Tenants::find("qi")
            .await
            .unwrap()
            .unwrap()
            .is_provisioning()
    );
    app.get("http://qi.test/whoami")
        .await
        .assert_ok()
        .assert_see("qi");
    assert_eq!(seen("created:qi"), 1);
}

#[laravel::test(app = queued_app)]
async fn the_marker_and_the_combinations_are_guarded(app: Application) {
    common::prepare(&app).await;

    let combined = Tenants::create_with(NewTenant::new().id("qj").queued().pending())
        .await
        .unwrap_err();
    assert!(
        matches!(
            combined.downcast_ref::<Error>(),
            Some(Error::CannotCombine(_, _))
        ),
        "{combined}"
    );
    assert!(Tenants::find("qj").await.unwrap().is_none());

    let forged = Tenants::create_with(NewTenant::new().id("qk").with(PROVISIONING_KEY, true))
        .await
        .unwrap_err();
    assert!(
        matches!(
            forged.downcast_ref::<Error>(),
            Some(Error::ReservedDataKey(_))
        ),
        "{forged}"
    );

    Tenants::create("ql", &[]).await.unwrap();
    let set = Tenants::set("ql", PROVISIONING_KEY, "x").await.unwrap_err();
    assert!(
        matches!(set.downcast_ref::<Error>(), Some(Error::ReservedDataKey(_))),
        "{set}"
    );
}

#[laravel::test(app = queued_app)]
async fn the_command_can_queue_a_tenant(app: Application) {
    common::prepare(&app).await;

    app.command("tenants:create qm --domain qm.test --queue")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `qm` queued.");
    assert!(
        Tenants::find("qm")
            .await
            .unwrap()
            .unwrap()
            .is_provisioning()
    );

    work(&app).await.assert_successful();
    assert!(
        !Tenants::find("qm")
            .await
            .unwrap()
            .unwrap()
            .is_provisioning()
    );
}

// ---- queued deletion

#[laravel::test(app = queued_app)]
async fn a_queued_deletion_hides_the_tenant_at_once_and_keeps_its_data_until_the_job_runs(
    app: Application,
) {
    common::prepare(&app).await;
    Tenants::create("ready", &["ready.test"]).await.unwrap();
    Tenants::create("qn", &["qn.test"]).await.unwrap();

    Tenants::delete_queued("qn").await.unwrap();

    let tenant = Tenants::find("qn").await.unwrap().expect("still there");
    assert!(tenant.is_deleting());
    assert!(common::database_exists("qn").await, "the job has not run");
    app.get("http://qn.test/whoami").await.assert_status(404);
    app.get("http://ready.test/whoami").await.assert_ok();
    let by_id = tenancy::resolve_tenant_id("qn").await.unwrap_err();
    assert!(
        matches!(
            by_id.downcast_ref::<Error>(),
            Some(Error::TenantIsDeleting(_))
        ),
        "{by_id}"
    );
    let ids = Tenants::run_for_all(|tenant| async move { Ok(tenant.id) })
        .await
        .unwrap();
    assert_eq!(ids, ["ready"], "bulk helpers skip it");
    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("qn  qn.test  (deleting)");
    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_output_contains("Tenant: ready")
        .assert_output_missing("Tenant: qn");
}

#[laravel::test(app = queued_app)]
async fn the_worker_deletes_the_tenant_with_its_database_and_domains(app: Application) {
    common::prepare(&app).await;
    Tenants::create("ready", &["ready.test"]).await.unwrap();
    Tenants::create("qo", &["qo.test"]).await.unwrap();

    Tenants::delete_queued("qo").await.unwrap();
    work(&app).await.assert_successful();

    assert!(Tenants::find("qo").await.unwrap().is_none());
    assert!(Tenants::domains("qo").await.unwrap().is_empty());
    assert!(!common::database_exists("qo").await);
    assert!(
        Tenants::find("ready").await.unwrap().is_some(),
        "others are untouched"
    );
    app.get("http://ready.test/whoami").await.assert_ok();
}

#[laravel::test(app = queued_app)]
async fn the_job_leaves_a_tenant_that_was_not_marked(app: Application) {
    common::prepare(&app).await;
    Tenants::create("qp", &[]).await.unwrap();

    // The job on its own, without `delete_queued` having marked the tenant.
    DeprovisionTenant {
        tenant_id: "qp".into(),
    }
    .dispatch()
    .await
    .unwrap();
    work(&app).await.assert_successful();

    assert!(Tenants::find("qp").await.unwrap().is_some());
    // And a tenant that is already gone is not an error.
    DeprovisionTenant {
        tenant_id: "never-existed".into(),
    }
    .dispatch()
    .await
    .unwrap();
    work(&app).await.assert_successful();
}

#[laravel::test(app = queued_app)]
async fn a_deletion_that_keeps_failing_is_reported_and_can_be_retried(app: Application) {
    common::prepare(&app).await;
    Tenants::create("qfail", &["qfail.test"]).await.unwrap();
    REFUSE_DELETE.store(true, Ordering::SeqCst);

    Tenants::delete_queued("qfail").await.unwrap();
    for _ in 0..4 {
        work(&app).await;
    }

    let failure = EVENTS
        .lock()
        .unwrap()
        .iter()
        .find(|line| line.starts_with("deletefailed:qfail:"))
        .cloned()
        .expect("TenantDeletionFailed was dispatched");
    assert!(failure.contains("refused on purpose"), "{failure}");
    let tenant = Tenants::find("qfail").await.unwrap().expect("still there");
    assert!(tenant.is_deleting(), "and still hidden");
    app.get("http://qfail.test/whoami").await.assert_status(404);

    // The cause is gone: asking again finishes the job.
    REFUSE_DELETE.store(false, Ordering::SeqCst);
    Tenants::delete_queued("qfail").await.unwrap();
    work(&app).await.assert_successful();
    assert!(Tenants::find("qfail").await.unwrap().is_none());
}

#[laravel::test(app = broken_queue_app)]
async fn when_the_deletion_cannot_be_queued_the_tenant_is_not_left_hidden(app: Application) {
    common::prepare(&app).await;
    Tenants::create("qq", &["qq.test"]).await.unwrap();

    assert!(
        Tenants::delete_queued("qq").await.is_err(),
        "the queue has no `jobs` table"
    );

    assert!(!Tenants::find("qq").await.unwrap().unwrap().is_deleting());
    app.get("http://qq.test/whoami").await.assert_ok();
}

#[laravel::test(app = sync_app)]
async fn with_the_sync_queue_a_queued_deletion_is_done_when_the_call_returns(app: Application) {
    common::prepare(&app).await;
    Tenants::create("qr", &["qr.test"]).await.unwrap();

    Tenants::delete_queued("qr").await.unwrap();

    assert!(Tenants::find("qr").await.unwrap().is_none());
    assert!(!common::database_exists("qr").await);
}

#[laravel::test(app = queued_app)]
async fn deleting_something_that_does_not_exist_or_is_unsafe_is_refused(app: Application) {
    common::prepare(&app).await;

    let missing = Tenants::delete_queued("nobody").await.unwrap_err();
    assert!(
        matches!(
            missing.downcast_ref::<Error>(),
            Some(Error::NoSuchTenant(_))
        ),
        "{missing}"
    );
    let unsafe_id = Tenants::delete_queued("../x").await.unwrap_err();
    assert!(
        matches!(unsafe_id.downcast_ref::<Error>(), Some(Error::InvalidId(_))),
        "{unsafe_id}"
    );

    Tenants::create("qs", &[]).await.unwrap();
    let forged = Tenants::set("qs", DELETING_KEY, "x").await.unwrap_err();
    assert!(
        matches!(
            forged.downcast_ref::<Error>(),
            Some(Error::ReservedDataKey(_))
        ),
        "{forged}"
    );
}

#[laravel::test(app = queued_app)]
async fn the_delete_command_asks_for_force_and_can_queue(app: Application) {
    common::prepare(&app).await;
    Tenants::create("qt", &["qt.test"]).await.unwrap();
    Tenants::create("qu", &["qu.test"]).await.unwrap();

    app.command("tenants:delete qt").await.assert_failed();
    assert!(
        Tenants::find("qt").await.unwrap().is_some(),
        "nothing without --force"
    );

    app.command("tenants:delete qt --force")
        .await
        .assert_successful()
        .assert_error_output_contains("deleted");
    assert!(Tenants::find("qt").await.unwrap().is_none());

    app.command("tenants:delete qu --force --queue")
        .await
        .assert_successful()
        .assert_error_output_contains("queued for deletion");
    assert!(Tenants::find("qu").await.unwrap().unwrap().is_deleting());
    work(&app).await.assert_successful();
    assert!(Tenants::find("qu").await.unwrap().is_none());

    app.command("tenants:delete nobody --force")
        .await
        .assert_failed();
}
